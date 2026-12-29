//! `KeyProvider` over `gpg-agent` (Gpg4win / GnuPG 2.4) through the Assuan protocol.
//!
//! On Windows the agent listens on `127.0.0.1`; its socket file (`S.gpg-agent`) holds the port
//! as decimal text, a line feed and a 16-byte nonce that the client sends first. On macOS and
//! other Unix systems `S.gpg-agent` is a Unix socket, or a file that names one, and there is no
//! nonce: access to the socket file is the protection. Then, the same everywhere:
//!
//! - signing: `SIGKEY <keygrip>`, `SETHASH <algo> <hex digest>`, `PKSIGN` → `(sig-val …)`;
//! - unwrapping: `SETKEY <keygrip>`, `PKDECRYPT`, answering `INQUIRE CIPHERTEXT` with
//!   `(enc-val …)` → `(value …)`.
//!
//! The agent asks for the PIN itself (pinentry). This client never sends, stores or reads a PIN:
//! `INQUIRE PINENTRY_LAUNCHED` is acknowledged with an empty answer and any other inquiry
//! (`PASSPHRASE`, `NEEDPIN`, …) is cancelled. Key handles are keygrips (40 hex digits, as
//! `gpg --with-keygrip -K` shows them), checked before they reach the wire.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use vietmail_core_types::{CryptoFeature, ErrorCode, PlatformService};
use vietmail_ports::{KeyEncryptionAlgorithm, KeyHandle, KeyInfo, KeyProvider, SecretBytes, SignatureAlgorithm};
use zeroize::Zeroizing;

/// Assuan lines are at most 1000 bytes; a little slack for the terminator.
const MAX_LINE: u64 = 1002;
/// Raw bytes per `D` line: each may become 3 when escaped, staying under the line limit.
const DATA_CHUNK: usize = 300;
/// Bound on data received for one command (public keys and signatures are a few KiB).
const MAX_DATA: usize = 64 * 1024;
/// Waiting for the user at the PIN prompt is allowed, but not forever.
const TIMEOUT: Duration = Duration::from_secs(600);
/// libgpg-error `GPG_ERR_NO_SECKEY`.
const NO_SECKEY: u32 = 17;

fn agent_failure() -> ErrorCode {
    ErrorCode::PlatformFailure { service: PlatformService::GpgAgent }
}

/// Parses a native Windows Assuan socket file: `<port>\n<16-byte nonce>`.
fn parse_socket_file(bytes: &[u8]) -> Option<(u16, [u8; 16])> {
    let lf = bytes.iter().position(|&b| b == b'\n')?;
    let (port, rest) = bytes.split_at(lf);
    let port: u16 = std::str::from_utf8(port).ok()?.trim().parse().ok().filter(|p| *p != 0)?;
    let nonce: [u8; 16] = rest.get(1..)?.try_into().ok()?;
    Some((port, nonce))
}

/// The socket named by a libassuan redirect file (`%Assuan%`, then `socket=<path>`). `${NAME}` in
/// the path is a variable looked up with `env`. Only an absolute path is accepted.
#[cfg(any(unix, test))]
fn parse_redirect_file(bytes: &[u8], env: impl Fn(&str) -> Option<String>) -> Option<String> {
    let mut lines = std::str::from_utf8(bytes).ok()?.lines();
    if lines.next()? != "%Assuan%" {
        return None;
    }
    let mut rest = lines.find_map(|line| line.strip_prefix("socket="))?;
    let mut path = String::new();
    while let Some((before, after)) = rest.split_once("${") {
        let (name, after) = after.split_once('}')?;
        path.push_str(before);
        path.push_str(&env(name)?);
        rest = after;
    }
    path.push_str(rest);
    path.starts_with('/').then_some(path)
}

/// A keygrip: exactly 40 hex digits (nothing else may reach an Assuan command line).
fn keygrip(handle: &KeyHandle) -> Result<&str, ErrorCode> {
    let g = handle.0.as_str();
    if g.len() == 40 && g.bytes().all(|b| b.is_ascii_hexdigit()) { Ok(g) } else { Err(ErrorCode::CryptoIdentityMissing) }
}

fn escape_into(out: &mut Vec<u8>, data: &[u8]) {
    for &b in data {
        match b {
            b'%' | b'\r' | b'\n' => out.extend_from_slice(format!("%{b:02X}").as_bytes()),
            _ => out.push(b),
        }
    }
}

fn unescape_into(out: &mut Vec<u8>, data: &[u8]) -> Result<(), ErrorCode> {
    let mut i = data.iter();
    while let Some(&b) = i.next() {
        if b == b'%' {
            let hex = [*i.next().ok_or(ErrorCode::CryptoMalformed)?, *i.next().ok_or(ErrorCode::CryptoMalformed)?];
            let s = std::str::from_utf8(&hex).map_err(|_| ErrorCode::CryptoMalformed)?;
            out.push(u8::from_str_radix(s, 16).map_err(|_| ErrorCode::CryptoMalformed)?);
        } else {
            out.push(b);
        }
    }
    Ok(())
}

/// A canonical S-expression (`(3:rsa(1:n256:…))`).
#[derive(Debug, PartialEq, Eq)]
enum Sexp {
    Atom(Vec<u8>),
    List(Vec<Sexp>),
}

impl Sexp {
    fn parse(data: &[u8]) -> Result<Self, ErrorCode> {
        let mut pos = 0;
        let s = Self::parse_at(data, &mut pos, 0)?;
        if pos == data.len() { Ok(s) } else { Err(ErrorCode::CryptoMalformed) }
    }

    fn parse_at(data: &[u8], pos: &mut usize, depth: usize) -> Result<Self, ErrorCode> {
        const MAX_DEPTH: usize = 16;
        let bad = ErrorCode::CryptoMalformed;
        match data.get(*pos) {
            Some(b'(') if depth < MAX_DEPTH => {
                *pos += 1;
                let mut items = Vec::new();
                while data.get(*pos) != Some(&b')') {
                    if *pos >= data.len() {
                        return Err(bad);
                    }
                    items.push(Self::parse_at(data, pos, depth + 1)?);
                }
                *pos += 1;
                Ok(Self::List(items))
            }
            Some(b'0'..=b'9') => {
                let colon = data.get(*pos..).and_then(|r| r.iter().position(|&b| b == b':')).ok_or(bad.clone())?;
                let len: usize = std::str::from_utf8(data.get(*pos..*pos + colon).ok_or(bad.clone())?)
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .ok_or(bad.clone())?;
                let start = *pos + colon + 1;
                let atom = data.get(start..start.checked_add(len).ok_or(bad.clone())?).ok_or(bad)?;
                *pos = start + len;
                Ok(Self::Atom(atom.to_vec()))
            }
            _ => Err(bad),
        }
    }

    /// The value of the first sub-list `(key value)`, searched depth-first.
    fn find(&self, key: &[u8]) -> Option<&[u8]> {
        let Self::List(items) = self else { return None };
        if let [Self::Atom(k), Self::Atom(v), ..] = items.as_slice()
            && k == key
        {
            return Some(v);
        }
        items.iter().find_map(|i| i.find(key))
    }
}

/// Canonical encoding of an atom.
fn atom(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(format!("{}:", bytes.len()).as_bytes());
    out.extend_from_slice(bytes);
}

/// `bytes` without leading zeros, left-padded to `len`.
fn fixed(bytes: &[u8], len: usize) -> Result<Vec<u8>, ErrorCode> {
    let trimmed = bytes.iter().position(|&b| b != 0).and_then(|i| bytes.get(i..)).unwrap_or(&[]);
    if trimmed.len() > len {
        return Err(ErrorCode::CryptoMalformed);
    }
    let mut out = vec![0u8; len - trimmed.len()];
    out.extend_from_slice(trimmed);
    Ok(out)
}

/// What one command returned.
struct Reply {
    data: Zeroizing<Vec<u8>>,
    status: Vec<String>,
}

/// One Assuan connection.
struct Session {
    reader: BufReader<Box<dyn Read>>,
    writer: Box<dyn Write>,
}

impl Session {
    /// The Windows transport: a local TCP port that wants the nonce of the socket file first.
    fn over_tcp(socket_file: &Path) -> Result<Self, ErrorCode> {
        let file = std::fs::read(socket_file).map_err(|_| agent_failure())?;
        let (port, nonce) = parse_socket_file(&file).ok_or_else(agent_failure)?;
        let mut stream = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), Duration::from_secs(5))
            .map_err(|_| agent_failure())?;
        stream.set_read_timeout(Some(TIMEOUT)).map_err(|_| agent_failure())?;
        stream.write_all(&nonce).map_err(|_| agent_failure())?;
        let writer = stream.try_clone().map_err(|_| agent_failure())?;
        Ok(Self { reader: BufReader::new(Box::new(stream)), writer: Box::new(writer) })
    }

    /// The Unix transport.
    #[cfg(unix)]
    fn over_socket(socket: &Path) -> Result<Self, ErrorCode> {
        let stream = std::os::unix::net::UnixStream::connect(socket).map_err(|_| agent_failure())?;
        stream.set_read_timeout(Some(TIMEOUT)).map_err(|_| agent_failure())?;
        let writer = stream.try_clone().map_err(|_| agent_failure())?;
        Ok(Self { reader: BufReader::new(Box::new(stream)), writer: Box::new(writer) })
    }

    fn line(&mut self) -> Result<Zeroizing<Vec<u8>>, ErrorCode> {
        let mut line = Zeroizing::new(Vec::new());
        (&mut self.reader).take(MAX_LINE).read_until(b'\n', &mut line).map_err(|_| agent_failure())?;
        if line.pop() != Some(b'\n') {
            return Err(agent_failure());
        }
        Ok(line)
    }

    fn send(&mut self, line: &[u8]) -> Result<(), ErrorCode> {
        let mut buf = Zeroizing::new(Vec::with_capacity(line.len() + 1));
        buf.extend_from_slice(line);
        buf.push(b'\n');
        self.writer.write_all(&buf).map_err(|_| agent_failure())
    }

    fn send_data(&mut self, data: &[u8]) -> Result<(), ErrorCode> {
        for chunk in data.chunks(DATA_CHUNK) {
            let mut line = Zeroizing::new(b"D ".to_vec());
            escape_into(&mut line, chunk);
            self.send(&line)?;
        }
        self.send(b"END")
    }

    /// Sends `command` and reads until `OK` / `ERR`. `ciphertext` answers `INQUIRE CIPHERTEXT`.
    fn transact(&mut self, command: &str, ciphertext: Option<&[u8]>, on_error: &dyn Fn(u32) -> ErrorCode) -> Result<Reply, ErrorCode> {
        self.send(command.as_bytes())?;
        let mut reply = Reply { data: Zeroizing::new(Vec::new()), status: Vec::new() };
        loop {
            let line = self.line()?;
            let (word, rest) = match line.iter().position(|&b| b == b' ') {
                Some(i) => (line.get(..i).unwrap_or(&[]), line.get(i + 1..).unwrap_or(&[])),
                None => (line.as_slice(), &[][..]),
            };
            match word {
                b"OK" => return Ok(reply),
                b"ERR" => {
                    let code = std::str::from_utf8(rest).ok().and_then(|r| r.split(' ').next()).and_then(|c| c.parse::<u32>().ok());
                    return Err(on_error(code.unwrap_or(0) & 0xFFFF));
                }
                b"D" => {
                    unescape_into(&mut reply.data, rest)?;
                    if reply.data.len() > MAX_DATA {
                        return Err(ErrorCode::CryptoMalformed);
                    }
                }
                b"S" => reply.status.push(String::from_utf8_lossy(rest).into_owned()),
                b"INQUIRE" => {
                    let keyword = rest.split(|&b| b == b' ').next().unwrap_or(&[]);
                    match (keyword, ciphertext) {
                        (b"CIPHERTEXT", Some(c)) => self.send_data(c)?,
                        // The agent's own pinentry is up: nothing to answer.
                        (b"PINENTRY_LAUNCHED", _) => self.send(b"END")?,
                        // A PIN / passphrase or anything unexpected: never answered.
                        _ => self.send(b"CAN")?,
                    }
                }
                b"" | b"#" => {}
                _ if word.first() == Some(&b'#') => {}
                _ => return Err(agent_failure()),
            }
        }
    }
}

/// `gpg-agent` reached through its Assuan socket file.
#[derive(Debug, Clone)]
pub struct GpgAgent {
    socket_file: PathBuf,
}

impl GpgAgent {
    #[must_use]
    pub fn new(socket_file: PathBuf) -> Self {
        Self { socket_file }
    }

    /// The agent of the GnuPG home (`$GNUPGHOME`, else `~/.gnupg`), if its socket exists. An app
    /// opened from the Dock has only the variables of the login session, so `GNUPGHOME` counts
    /// when it is set there or in the terminal that started VietMail.
    #[cfg(unix)]
    #[must_use]
    pub fn discover() -> Option<Self> {
        Self::discover_in(std::env::var_os("GNUPGHOME").map(PathBuf::from), std::env::home_dir())
    }

    #[cfg(unix)]
    fn discover_in(gnupg_home: Option<PathBuf>, home: Option<PathBuf>) -> Option<Self> {
        let dir = gnupg_home.filter(|d| d.is_absolute()).or_else(|| Some(home?.join(".gnupg")))?;
        let socket = dir.join("S.gpg-agent");
        // Anything but a folder: a socket is not a regular file, a redirect is.
        std::fs::metadata(&socket).is_ok_and(|m| !m.is_dir()).then(|| Self::new(socket))
    }

    /// The agent of the default GnuPG home (`%LOCALAPPDATA%\gnupg` or `%APPDATA%\gnupg`, where
    /// Gpg4win puts `S.gpg-agent`), if its socket file exists.
    #[cfg(not(unix))]
    #[must_use]
    pub fn discover() -> Option<Self> {
        ["LOCALAPPDATA", "APPDATA"]
            .iter()
            .filter_map(std::env::var_os)
            .map(|dir| Path::new(&dir).join("gnupg").join("S.gpg-agent"))
            .find(|p| p.is_file())
            .map(Self::new)
    }

    fn connect(&self) -> Result<Session, ErrorCode> {
        #[cfg(unix)]
        let opened = match self.unix_socket() {
            Some(socket) => Session::over_socket(&socket),
            None => Session::over_tcp(&self.socket_file),
        };
        #[cfg(not(unix))]
        let opened = Session::over_tcp(&self.socket_file);
        let mut session = opened?;
        // Greeting: "OK Pleased to meet you".
        if !session.line()?.starts_with(b"OK") {
            return Err(agent_failure());
        }
        Ok(session)
    }

    /// The Unix socket behind the socket file: the file itself or the one a redirect names.
    #[cfg(unix)]
    fn unix_socket(&self) -> Option<PathBuf> {
        use std::os::unix::fs::FileTypeExt;

        if std::fs::metadata(&self.socket_file).ok()?.file_type().is_socket() {
            return Some(self.socket_file.clone());
        }
        let file = std::fs::read(&self.socket_file).ok()?;
        parse_redirect_file(&file, |name| std::env::var(name).ok()).map(PathBuf::from)
    }
}

fn key_error(code: u32) -> ErrorCode {
    if code == NO_SECKEY { ErrorCode::CryptoIdentityMissing } else { agent_failure() }
}

fn decrypt_error(code: u32) -> ErrorCode {
    if code == NO_SECKEY { ErrorCode::CryptoNoDecryptionKey } else { ErrorCode::CryptoDecryptionFailed }
}

/// Removes PKCS #1 v1.5 type-2 padding (`[00] 02 PS 00 M`).
fn unpad_pkcs1(frame: &[u8]) -> Result<SecretBytes, ErrorCode> {
    let frame = frame.strip_prefix(&[0]).unwrap_or(frame);
    let body = frame.strip_prefix(&[2]).ok_or(ErrorCode::CryptoDecryptionFailed)?;
    let zero = body.iter().position(|&b| b == 0).filter(|&i| i >= 8).ok_or(ErrorCode::CryptoDecryptionFailed)?;
    Ok(Zeroizing::new(body.get(zero + 1..).unwrap_or(&[]).to_vec()))
}

impl KeyProvider for GpgAgent {
    /// The agent's keys (`KEYINFO --list`), each with its public key (`READKEY`) as a canonical
    /// S-expression.
    fn list_keys(&self) -> Result<Vec<KeyInfo>, ErrorCode> {
        let mut s = self.connect()?;
        let listed = s.transact("KEYINFO --list", None, &key_error)?;
        let grips: Vec<String> = listed
            .status
            .iter()
            .filter_map(|l| l.strip_prefix("KEYINFO ")?.split(' ').next().map(str::to_owned))
            .filter(|g| keygrip(&KeyHandle(g.clone())).is_ok())
            .collect();
        let mut keys = Vec::with_capacity(grips.len());
        for g in grips {
            if let Ok(r) = s.transact(&format!("READKEY {g}"), None, &key_error) {
                keys.push(KeyInfo { handle: KeyHandle(g), public: r.data.to_vec() });
            }
        }
        Ok(keys)
    }

    fn sign_digest(&self, key: &KeyHandle, algorithm: SignatureAlgorithm, digest: &[u8]) -> Result<Vec<u8>, ErrorCode> {
        let grip = keygrip(key)?;
        // OpenPGP / libgcrypt digest identifiers.
        let hash = match digest.len() {
            32 => 8,
            48 => 9,
            64 => 10,
            _ => return Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::Algorithm }),
        };
        let half = match algorithm {
            SignatureAlgorithm::RsaPkcs1Sha256 | SignatureAlgorithm::RsaPkcs1Sha384 | SignatureAlgorithm::RsaPkcs1Sha512 => None,
            SignatureAlgorithm::Ed25519 | SignatureAlgorithm::EcdsaP256Sha256 => Some(32),
            SignatureAlgorithm::EcdsaP384Sha384 => Some(48),
            SignatureAlgorithm::RsaPssSha256 => return Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::Algorithm }),
        };
        let hex: String = digest.iter().map(|b| format!("{b:02X}")).collect();
        let mut s = self.connect()?;
        s.transact(&format!("SIGKEY {grip}"), None, &key_error)?;
        s.transact(&format!("SETHASH {hash} {hex}"), None, &key_error)?;
        let reply = s.transact("PKSIGN", None, &key_error)?;
        let sig = Sexp::parse(&reply.data)?;
        match half {
            None => Ok(sig.find(b"s").ok_or(ErrorCode::CryptoMalformed)?.iter().copied().skip_while(|&b| b == 0).collect()),
            Some(n) => {
                let mut out = fixed(sig.find(b"r").ok_or(ErrorCode::CryptoMalformed)?, n)?;
                out.extend(fixed(sig.find(b"s").ok_or(ErrorCode::CryptoMalformed)?, n)?);
                Ok(out)
            }
        }
    }

    fn decrypt_key(&self, key: &KeyHandle, algorithm: KeyEncryptionAlgorithm, wrapped: &[u8]) -> Result<SecretBytes, ErrorCode> {
        let grip = keygrip(key)?;
        // GnuPG 2.4 forms: RSA hands over the encrypted integer; ECDH the ephemeral point, and the
        // agent returns the shared point (the caller runs the KDF and key unwrap).
        let mut ciphertext = b"(7:enc-val(".to_vec();
        match algorithm {
            KeyEncryptionAlgorithm::RsaPkcs1v15 => {
                ciphertext.extend_from_slice(b"3:rsa(1:a");
                atom(&mut ciphertext, wrapped);
            }
            KeyEncryptionAlgorithm::X25519 | KeyEncryptionAlgorithm::EcdhP256 | KeyEncryptionAlgorithm::EcdhP384 => {
                ciphertext.extend_from_slice(b"4:ecdh(1:e");
                atom(&mut ciphertext, wrapped);
            }
            KeyEncryptionAlgorithm::RsaOaepSha1 | KeyEncryptionAlgorithm::RsaOaepSha256 => {
                return Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::Algorithm });
            }
        }
        ciphertext.extend_from_slice(b")))");
        let mut s = self.connect()?;
        s.transact(&format!("SETKEY {grip}"), None, &decrypt_error)?;
        let reply = s.transact("PKDECRYPT", Some(&ciphertext), &decrypt_error)?;
        let value = Sexp::parse(&reply.data)?;
        let value = value.find(b"value").ok_or(ErrorCode::CryptoMalformed)?;
        match algorithm {
            KeyEncryptionAlgorithm::RsaPkcs1v15 => {
                // `S PADDING 0`: the agent already removed the padding (smart cards); otherwise
                // the raw frame comes back and is unpadded here, as GnuPG does.
                if reply.status.iter().any(|l| l.trim() == "PADDING 0") {
                    Ok(Zeroizing::new(value.to_vec()))
                } else {
                    unpad_pkcs1(value)
                }
            }
            _ => {
                // `0x40 ‖ x` (Curve25519) or `0x04 ‖ x ‖ y` (NIST curves): the shared x-coordinate.
                let x = match value.split_first() {
                    Some((0x40, x)) => x,
                    Some((0x04, xy)) => xy.get(..xy.len() / 2).ok_or(ErrorCode::CryptoMalformed)?,
                    _ => value,
                };
                Ok(Zeroizing::new(x.to_vec()))
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn socket_file_is_port_line_feed_and_sixteen_byte_nonce() {
        let mut f = b"52731\n".to_vec();
        f.extend_from_slice(&[0xAB; 16]);
        assert_eq!(parse_socket_file(&f), Some((52731, [0xAB; 16])));
        assert_eq!(parse_socket_file(b"52731\nshort"), None);
        assert_eq!(parse_socket_file(b"!<socket >52731 s 1-2-3-4"), None, "the Cygwin form is not the agent's");
        let mut zero = b"0\n".to_vec();
        zero.extend_from_slice(&[0; 16]);
        assert_eq!(parse_socket_file(&zero), None);
    }

    #[test]
    fn a_redirect_file_names_an_absolute_socket() {
        let env = |name: &str| (name == "HOME").then(|| "/Users/alice".to_owned());
        assert_eq!(parse_redirect_file(b"%Assuan%\nsocket=/tmp/S.gpg-agent\n", env).as_deref(), Some("/tmp/S.gpg-agent"));
        assert_eq!(
            parse_redirect_file(b"%Assuan%\nsocket=${HOME}/run/S.gpg-agent", env).as_deref(),
            Some("/Users/alice/run/S.gpg-agent")
        );
        for bad in [
            &b"%Assuan%\nsocket=S.gpg-agent\n"[..],
            b"%Assuan%\nsocket=${MISSING}/S.gpg-agent\n",
            b"%Assuan%\nsocket=${HOME/S.gpg-agent\n",
            b"%Assuan%\n",
            b"socket=/tmp/S.gpg-agent\n",
            b"52731\n0123456789abcdef",
        ] {
            assert_eq!(parse_redirect_file(bad, env), None);
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_agent_is_looked_for_in_the_gnupg_home_then_in_the_default_one() {
        let dir = tempfile::tempdir().unwrap();
        let (custom, home) = (dir.path().join("custom"), dir.path().join("home"));
        let found = |gnupg_home: Option<&Path>| {
            GpgAgent::discover_in(gnupg_home.map(Path::to_owned), Some(home.clone())).map(|a| a.socket_file)
        };
        std::fs::create_dir_all(home.join(".gnupg")).unwrap();
        std::fs::create_dir(&custom).unwrap();
        assert_eq!(found(None), None, "no agent has run yet");
        let default = home.join(".gnupg/S.gpg-agent");
        let _default = std::os::unix::net::UnixListener::bind(&default).unwrap();
        assert_eq!(found(None).as_ref(), Some(&default));
        // Another home was chosen: the default one belongs to other keys.
        assert_eq!(found(Some(&custom)), None);
        std::fs::write(custom.join("S.gpg-agent"), "%Assuan%\nsocket=/tmp/x\n").unwrap();
        assert_eq!(found(Some(&custom)), Some(custom.join("S.gpg-agent")));
    }

    #[test]
    fn handles_other_than_keygrips_never_reach_the_wire() {
        let agent = GpgAgent::new(PathBuf::from("does-not-exist"));
        for bad in ["", "ABCD", &format!("{}\nPKSIGN", "A".repeat(40)), &"G".repeat(40)] {
            assert_eq!(
                agent.sign_digest(&KeyHandle(bad.to_owned()), SignatureAlgorithm::Ed25519, &[0; 32]),
                Err(ErrorCode::CryptoIdentityMissing),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn data_lines_are_percent_escaped_both_ways() {
        let raw = b"a%b\r\nc";
        let mut esc = Vec::new();
        escape_into(&mut esc, raw);
        assert_eq!(esc, b"a%25b%0D%0Ac");
        let mut back = Vec::new();
        unescape_into(&mut back, &esc).unwrap();
        assert_eq!(back, raw);
        assert!(unescape_into(&mut Vec::new(), b"%4").is_err());
    }

    #[test]
    fn canonical_s_expressions_are_parsed_with_bounds() {
        let s = Sexp::parse(b"(7:sig-val(5:eddsa(1:r3:\x00\x01\x02)(1:s2:\x03\x04)))").unwrap();
        assert_eq!(s.find(b"r"), Some(&[0, 1, 2][..]));
        assert_eq!(fixed(s.find(b"r").unwrap(), 4).unwrap(), vec![0, 0, 1, 2]);
        assert!(Sexp::parse(b"(1:a").is_err());
        assert!(Sexp::parse(b"(5:ab)").is_err());
        assert!(Sexp::parse(&[b'('; 40]).is_err(), "nesting is bounded");
        assert!(Sexp::parse(b"(1:a)x").is_err());
    }

    #[test]
    fn pkcs1_type_2_padding_is_removed_and_checked() {
        let mut frame = vec![2u8];
        frame.extend_from_slice(&[0x55; 10]);
        frame.push(0);
        frame.extend_from_slice(b"key");
        assert_eq!(unpad_pkcs1(&frame).unwrap().as_slice(), b"key");
        assert_eq!(unpad_pkcs1(&[2, 1, 0, 9]).unwrap_err(), ErrorCode::CryptoDecryptionFailed, "padding too short");
        assert_eq!(unpad_pkcs1(&[1, 0x55, 0]).unwrap_err(), ErrorCode::CryptoDecryptionFailed);
    }
}
