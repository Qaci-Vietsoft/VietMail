//! `GpgAgent` against an in-process stand-in for `gpg-agent`: the same transports (Windows: a socket
//! file with port + nonce on 127.0.0.1; Unix: a socket, or a file naming one) and the same Assuan
//! dialogue as GnuPG 2.4, with throw-away test
//! keys from `testdata/crypto/pgp`. The PGP/MIME round trip runs through `vietmail-openpgp`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use pgp::composed::{Deserializable, PlainSessionKey, SignedSecretKey};
use pgp::crypto::hash::HashAlgorithm;
use pgp::types::{
    DecryptionKey, EskType, KeyDetails, Mpi, Password, PkeskBytes, PlainSecretParams, SecretParams, SignatureBytes,
    SigningKey,
};
use vietmail_core_types::{EmailAddress, ErrorCode, PlatformService, SignatureCoverage, SignatureStatus, UtcTimestamp};
use vietmail_mime_codec::{ParseLimits, SecurePart, secure_parts};
use vietmail_openpgp::{KeyOrigin, OwnKey, PublicKeyring, VerifyContext, decrypt, encrypt_entity, sign_entity, verify_detached};
use vietmail_platform_win::gpg_agent::GpgAgent;
use vietmail_ports::{KeyHandle, KeyProvider, SignatureAlgorithm};

fn fx(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/../../testdata/crypto/pgp/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

fn atom(out: &mut Vec<u8>, b: &[u8]) {
    out.extend_from_slice(format!("{}:", b.len()).as_bytes());
    out.extend_from_slice(b);
}

/// The atom following `(<len>:<key>` in a canonical S-expression.
fn field(sexp: &[u8], key: &[u8]) -> Vec<u8> {
    let mut pat = format!("({}:", key.len()).into_bytes();
    pat.extend_from_slice(key);
    let at = sexp.windows(pat.len()).position(|w| w == pat).unwrap() + pat.len();
    let colon = at + sexp[at..].iter().position(|&b| b == b':').unwrap();
    let len: usize = std::str::from_utf8(&sexp[at..colon]).unwrap().parse().unwrap();
    sexp[colon + 1..colon + 1 + len].to_vec()
}

fn escape(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for &b in data {
        if matches!(b, b'%' | b'\r' | b'\n') {
            out.extend_from_slice(format!("%{b:02X}").as_bytes());
        } else {
            out.push(b);
        }
    }
    out
}

fn unescape(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        if data[i] == b'%' {
            out.push(u8::from_str_radix(std::str::from_utf8(&data[i + 1..i + 3]).unwrap(), 16).unwrap());
            i += 3;
        } else {
            out.push(data[i]);
            i += 1;
        }
    }
    out
}

/// The stand-in agent: keys by keygrip (here the key's fingerprint), and every line the client
/// sent.
struct StandIn {
    keys: Vec<SignedSecretKey>,
    transcript: Arc<Mutex<Vec<String>>>,
    ask_passphrase: bool,
    /// What the client must send first; nothing over a Unix socket.
    nonce: Option<[u8; 16]>,
}

type Reader = BufReader<Box<dyn Read>>;

impl StandIn {
    fn serve(self: Arc<Self>, reader: impl Read + 'static, mut writer: impl Write) {
        let mut reader: Reader = BufReader::new(Box::new(reader));
        if let Some(expected) = self.nonce {
            let mut nonce = [0u8; 16];
            if reader.read_exact(&mut nonce).is_err() || nonce != expected {
                return; // wrong nonce: hang up, as the real agent does
            }
        }
        writer.write_all(b"OK Pleased to meet you\n").unwrap();
        let (mut grip, mut digest) = (String::new(), Vec::new());
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            let line = line.trim_end().to_owned();
            self.transcript.lock().unwrap().push(line.clone());
            let mut send = |s: &[u8]| writer.write_all(s).unwrap();
            // Client lines may carry binary data (`D` lines): read bytes, log them lossily.
            let read_client = |reader: &mut Reader| {
                let mut l = Vec::new();
                reader.read_until(b'\n', &mut l).unwrap();
                l.pop();
                self.transcript.lock().unwrap().push(String::from_utf8_lossy(&l).into_owned());
                l
            };
            let (cmd, arg) = line.split_once(' ').unwrap_or((&line, ""));
            match cmd {
                "KEYINFO" => {
                    for k in &self.keys {
                        for fp in std::iter::once(k.primary_key.fingerprint()).chain(k.secret_subkeys.iter().map(|s| s.key.fingerprint())) {
                            send(format!("S KEYINFO {} D - - - P - - -\n", hex(fp.as_bytes())).as_bytes());
                        }
                    }
                    send(b"OK\n");
                }
                "READKEY" => {
                    let mut s = b"(10:public-key(3:fpr".to_vec();
                    atom(&mut s, arg.as_bytes());
                    s.extend_from_slice(b"))");
                    send(&[b"D ".as_slice(), &escape(&s), b"\nOK\n"].concat());
                }
                "SIGKEY" | "SETKEY" => {
                    if self.keys.iter().any(|k| hex(k.primary_key.fingerprint().as_bytes()) == arg
                        || k.secret_subkeys.iter().any(|s| hex(s.key.fingerprint().as_bytes()) == arg))
                    {
                        grip = arg.to_owned();
                        send(b"OK\n");
                    } else {
                        send(b"ERR 67108881 No secret key <GPG Agent>\n");
                    }
                }
                "SETHASH" => {
                    let (algo, h) = arg.split_once(' ').unwrap();
                    assert_eq!(algo, "8", "SHA-256 by its OpenPGP number");
                    digest = (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect();
                    send(b"OK\n");
                }
                "PKSIGN" => {
                    if self.ask_passphrase {
                        send(b"INQUIRE PASSPHRASE\n");
                        assert_eq!(read_client(&mut reader), b"CAN");
                        send(b"ERR 83886179 Operation cancelled <GPG Agent>\n");
                        continue;
                    }
                    send(b"INQUIRE PINENTRY_LAUNCHED 4242 w32 1.3.1 - - -\n");
                    assert_eq!(read_client(&mut reader), b"END");
                    let key = self.keys.iter().find(|k| hex(k.primary_key.fingerprint().as_bytes()) == grip).unwrap();
                    let sig = SigningKey::sign(&key.primary_key, &Password::empty(), HashAlgorithm::Sha256, &digest).unwrap();
                    let mut s = b"(7:sig-val".to_vec();
                    match sig {
                        SignatureBytes::Mpis(m) if m.len() == 2 => {
                            s.extend_from_slice(b"(5:eddsa(1:r");
                            atom(&mut s, m[0].as_ref());
                            s.extend_from_slice(b")(1:s");
                            atom(&mut s, m[1].as_ref());
                            s.extend_from_slice(b"))");
                        }
                        SignatureBytes::Mpis(m) => {
                            // A leading zero, as libgcrypt may print a positive MPI.
                            s.extend_from_slice(b"(3:rsa(1:s");
                            atom(&mut s, &[&[0u8][..], m[0].as_ref()].concat());
                            s.extend_from_slice(b"))");
                        }
                        SignatureBytes::Native(_) => panic!("v4 keys only"),
                    }
                    s.push(b')');
                    send(&[b"D ".as_slice(), &escape(&s), b"\nOK\n"].concat());
                }
                "PKDECRYPT" => {
                    send(b"INQUIRE CIPHERTEXT\n");
                    let mut ct = Vec::new();
                    loop {
                        let l = read_client(&mut reader);
                        if l == b"END" {
                            break;
                        }
                        ct.extend(unescape(l.strip_prefix(b"D ").unwrap()));
                    }
                    let sub = self.keys.iter().flat_map(|k| k.secret_subkeys.iter()).find(|s| hex(s.key.fingerprint().as_bytes()) == grip).unwrap();
                    let value = if ct.starts_with(b"(7:enc-val(3:rsa") {
                        let values = PkeskBytes::Rsa { mpi: Mpi::from_slice(&field(&ct, b"a")) };
                        let sk = sub.key.decrypt(&Password::empty(), &values, EskType::V3_4).unwrap().unwrap();
                        let PlainSessionKey::V3_4 { sym_alg, key } = &sk else { panic!() };
                        let sum = key.as_ref().iter().fold(0u16, |a, b| a.wrapping_add(u16::from(*b)));
                        // The raw PKCS #1 frame (leading zero dropped), as a software key returns it.
                        [&[2u8][..], &[0x55; 16], &[0], &[u8::from(*sym_alg)], key.as_ref(), &sum.to_be_bytes()].concat()
                    } else {
                        let SecretParams::Plain(PlainSecretParams::ECDH(pgp::crypto::ecdh::SecretKey::Curve25519Legacy(s))) =
                            sub.key.secret_params()
                        else {
                            panic!("not cv25519")
                        };
                        let e: [u8; 32] = field(&ct, b"e")[1..].try_into().unwrap();
                        let shared = x25519_dalek::StaticSecret::from(*s.as_bytes()).diffie_hellman(&x25519_dalek::PublicKey::from(e));
                        [&[0x40u8][..], shared.as_bytes()].concat()
                    };
                    let mut s = b"(5:value".to_vec();
                    atom(&mut s, &value);
                    s.push(b')');
                    send(&[b"D ".as_slice(), &escape(&s), b"\nOK\n"].concat());
                }
                _ => send(b"OK\n"),
            }
        }
    }
}

struct Agent {
    agent: GpgAgent,
    transcript: Arc<Mutex<Vec<String>>>,
    _dir: tempfile::TempDir,
}

/// How the client reaches the stand-in.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Transport {
    Tcp,
    TcpWithWrongNonce,
    #[cfg(unix)]
    Socket,
    #[cfg(unix)]
    RedirectedSocket,
}

/// Every transport of this system over which the agent serves.
const TRANSPORTS: &[Transport] = &[
    Transport::Tcp,
    #[cfg(unix)]
    Transport::Socket,
    #[cfg(unix)]
    Transport::RedirectedSocket,
];

fn start(names: &[&str], ask_passphrase: bool, transport: Transport) -> Agent {
    let keys = names.iter().map(|n| SignedSecretKey::from_reader_single(fx(&format!("{n}.sec.asc")).as_slice()).unwrap().0).collect();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("S.gpg-agent");
    let nonce = [0x5A; 16];
    let tcp = matches!(transport, Transport::Tcp | Transport::TcpWithWrongNonce);
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let stand_in = Arc::new(StandIn { keys, transcript: Arc::clone(&transcript), ask_passphrase, nonce: tcp.then_some(nonce) });
    #[cfg(unix)]
    if !tcp {
        let socket = if transport == Transport::Socket { path.clone() } else { dir.path().join("elsewhere") };
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        if socket != path {
            std::fs::write(&path, format!("%Assuan%\nsocket={}\n", socket.display())).unwrap();
        }
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let s = Arc::clone(&stand_in);
                std::thread::spawn(move || s.serve(stream.try_clone().unwrap(), stream));
            }
        });
        return Agent { agent: GpgAgent::new(path), transcript, _dir: dir };
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let s = Arc::clone(&stand_in);
            std::thread::spawn(move || s.serve(stream.try_clone().unwrap(), stream));
        }
    });
    let mut file = format!("{port}\n").into_bytes();
    file.extend_from_slice(&if transport == Transport::TcpWithWrongNonce { [0; 16] } else { nonce });
    std::fs::write(&path, file).unwrap();
    Agent { agent: GpgAgent::new(path), transcript, _dir: dir }
}

/// Keygrips of the stand-in: the signing primary key and the encryption subkey.
fn handles(name: &str) -> (KeyHandle, KeyHandle) {
    let k = SignedSecretKey::from_reader_single(fx(&format!("{name}.sec.asc")).as_slice()).unwrap().0;
    let enc = k.secret_subkeys.iter().find(|s| s.key.algorithm().can_encrypt()).unwrap();
    (KeyHandle(hex(k.primary_key.fingerprint().as_bytes())), KeyHandle(hex(enc.key.fingerprint().as_bytes())))
}

// ---- email-encryption › Ký và mã hóa PGP/MIME qua gpg-agent trên Windows

#[test]
fn pgp_mime_sign_encrypt_and_decrypt_go_through_the_agent_without_any_pin() {
    for transport in TRANSPORTS {
        round_trip(*transport);
    }
}

fn round_trip(transport: Transport) {
    let a = start(&["alice", "bob"], false, transport);
    let (alice_pub, bob_pub) = (fx("alice.pub.asc"), fx("bob.pub.asc"));
    let ((a_sign, a_dec), (b_sign, b_dec)) = (handles("alice"), handles("bob"));
    let alice = OwnKey { provider: &a.agent, certificate: &alice_pub, signing: &a_sign, decryption: &a_dec };
    let bob = OwnKey { provider: &a.agent, certificate: &bob_pub, signing: &b_sign, decryption: &b_dec };
    let entity = fx("entity.txt");
    let mut keyring = PublicKeyring::default();
    let fps = keyring.add(&alice_pub, KeyOrigin::Imported).unwrap();
    keyring.confirm(&fps[0]).unwrap();
    let from = [EmailAddress { name: None, addr: "alice@example.com".into() }];
    let now = UtcTimestamp::from_unix_seconds(1_811_808_000);
    let ctx = VerifyContext { from: &from, keyring: &keyring, now, coverage: SignatureCoverage::Whole };

    // Encrypted to Bob (RSA) and to Alice's own copy (Curve25519), signed by Alice (Ed25519).
    let wrapped = encrypt_entity(&entity, &[&bob_pub], &alice, true).unwrap();
    let SecurePart::PgpEncrypted { data } = secure_parts(&wrapped, &ParseLimits::default()).unwrap().remove(0) else {
        panic!("not multipart/encrypted")
    };
    for own in [&bob, &alice] {
        let out = decrypt(&data, own, &ctx).unwrap();
        assert_eq!(out.entity.as_slice(), entity.as_slice());
        assert_eq!(out.signature.unwrap().unwrap().report.status, SignatureStatus::Verified);
    }
    // GnuPG's own message (RSA PKCS #1 session key for Bob).
    assert_eq!(decrypt(&fx("entity.alice-to-bob.asc"), &bob, &ctx).unwrap().entity.as_slice(), entity.as_slice());

    // Bob signs (RSA): the agent's leading zero is dropped and the signature verifies.
    let signed = sign_entity(&entity, &bob).unwrap();
    let SecurePart::Signed { content, signature, .. } = secure_parts(&signed, &ParseLimits::default()).unwrap().remove(0) else {
        panic!("not multipart/signed")
    };
    keyring.add(&bob_pub, KeyOrigin::Imported).unwrap();
    let from_bob = [EmailAddress { name: None, addr: "bob@example.com".into() }];
    let ctx = VerifyContext { from: &from_bob, keyring: &keyring, now, coverage: SignatureCoverage::Whole };
    assert_eq!(verify_detached(&content, &signature, &ctx).unwrap().report.status, SignatureStatus::ValidUntrustedSigner);

    let t = a.transcript.lock().unwrap();
    for cmd in ["PKSIGN", "PKDECRYPT", "END"] {
        assert!(t.iter().any(|l| l == cmd), "{cmd} in {t:?}");
    }
    assert!(
        !t.iter().any(|l| l.contains("PASSPHRASE") || l.contains("loopback") || l.starts_with("OPTION")),
        "no PIN or passphrase ever leaves the client: {t:?}"
    );
}

#[test]
fn a_pin_inquiry_is_cancelled_never_answered() {
    for transport in TRANSPORTS {
        let a = start(&["alice"], true, *transport);
        let (sign, _) = handles("alice");
        assert_eq!(
            a.agent.sign_digest(&sign, SignatureAlgorithm::Ed25519, &[7; 32]),
            Err(ErrorCode::PlatformFailure { service: PlatformService::GpgAgent }),
            "{transport:?}"
        );
        assert!(a.transcript.lock().unwrap().iter().any(|l| l == "CAN"), "{transport:?}");
    }
}

#[test]
fn agent_keys_are_listed_and_unknown_keygrips_are_reported() {
    for transport in TRANSPORTS {
        let a = start(&["alice"], false, *transport);
        let keys = a.agent.list_keys().unwrap();
        let (sign, dec) = handles("alice");
        assert!(keys.iter().any(|k| k.handle == sign) && keys.iter().any(|k| k.handle == dec), "{transport:?} {keys:?}");
        assert_eq!(
            a.agent.sign_digest(&KeyHandle("0".repeat(40)), SignatureAlgorithm::Ed25519, &[7; 32]),
            Err(ErrorCode::CryptoIdentityMissing),
            "{transport:?}"
        );
    }
}

#[test]
fn a_socket_file_with_the_wrong_nonce_gets_no_service() {
    let a = start(&["alice"], false, Transport::TcpWithWrongNonce);
    assert_eq!(a.agent.list_keys(), Err(ErrorCode::PlatformFailure { service: PlatformService::GpgAgent }));
    assert!(a.transcript.lock().unwrap().is_empty());
}
