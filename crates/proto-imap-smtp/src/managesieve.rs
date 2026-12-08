//! ManageSieve (RFC 5804): upload the generated `vietmail-rules` script and pull it into the
//! active script with `include`, without overwriting the user's own (vacation) script.
//!
//! Framing and value syntax are IMAP's ([`crate::imap::FrameReader`], [`crate::imap::token`]).

use vietmail_core_types::{ErrorCode, Protocol};

use crate::imap::token::{Cursor, Value};

const P: Protocol = Protocol::ManageSieve;
const ERR: ErrorCode = ErrorCode::ProtocolViolation { protocol: P };

/// One response frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SieveResponse {
    Ok { code: Option<String>, text: Option<String> },
    No { code: Option<String>, text: Option<String> },
    Bye { code: Option<String>, text: Option<String> },
    /// A data line (capability, script listing, script content).
    Data(Vec<Value>),
}

impl SieveResponse {
    /// Parses one frame.
    ///
    /// # Errors
    /// `protocol_violation { manage_sieve }` on malformed input.
    pub fn parse(frame: &[u8]) -> Result<Self, ErrorCode> {
        let mut c = Cursor::new(frame, P);
        let first = c.value()?;
        let status = match &first {
            v if v.is_atom("OK") => Some(0),
            v if v.is_atom("NO") => Some(1),
            v if v.is_atom("BYE") => Some(2),
            _ => None,
        };
        let Some(status) = status else {
            let mut values = vec![first];
            c.skip_spaces();
            while !c.at_end() {
                values.push(c.value()?);
                c.skip_spaces();
            }
            return Ok(Self::Data(values));
        };
        let mut code = None;
        let mut text = None;
        c.skip_spaces();
        while !c.at_end() {
            match c.value()? {
                Value::List(items) => {
                    code = items.first().and_then(Value::text).map(str::to_ascii_uppercase);
                }
                v => text = v.text().map(str::to_owned),
            }
            c.skip_spaces();
        }
        Ok(match status {
            0 => Self::Ok { code, text },
            1 => Self::No { code, text },
            _ => Self::Bye { code, text },
        })
    }
}

/// Server capabilities (lines before the greeting's `OK`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SieveCaps {
    pub starttls: bool,
    pub sasl: Vec<String>,
    pub extensions: Vec<String>,
}

impl SieveCaps {
    /// Reads the capability data lines.
    #[must_use]
    pub fn from_lines(lines: &[Vec<Value>]) -> Self {
        let mut caps = Self::default();
        for line in lines {
            let name = line.first().and_then(Value::text).unwrap_or_default().to_ascii_uppercase();
            let words = || {
                line.get(1).and_then(Value::text).unwrap_or_default().split_ascii_whitespace().map(str::to_owned).collect()
            };
            match name.as_str() {
                "STARTTLS" => caps.starttls = true,
                "SASL" => caps.sasl = words(),
                "SIEVE" => caps.extensions = words(),
                _ => {}
            }
        }
        caps
    }

    /// The server's Sieve supports `include` (RFC 6609).
    #[must_use]
    pub fn supports_include(&self) -> bool {
        self.extensions.iter().any(|e| e.eq_ignore_ascii_case("include"))
    }
}

/// `LISTSCRIPTS` data lines → `(name, active)`.
///
/// # Errors
/// `protocol_violation` when a line has no name.
pub fn scripts_from(lines: &[Vec<Value>]) -> Result<Vec<(String, bool)>, ErrorCode> {
    lines
        .iter()
        .map(|l| {
            let name = l.first().and_then(Value::text).ok_or(ERR)?.to_owned();
            Ok((name, l.get(1).is_some_and(|v| v.is_atom("ACTIVE"))))
        })
        .collect()
}

/// `GETSCRIPT` data → script text.
///
/// # Errors
/// `protocol_violation` when there is no string line or it is not UTF-8.
pub fn script_from(lines: &[Vec<Value>]) -> Result<String, ErrorCode> {
    let v = lines.first().and_then(|l| l.first()).ok_or(ERR)?;
    v.text().map(str::to_owned).ok_or(ERR)
}

/// Appends a string argument: quoted when short and line-free, else a non-synchronising
/// literal (`{n+}`, mandatory for servers per RFC 5804 §4).
fn string_arg(out: &mut Vec<u8>, s: &str) {
    out.push(b' ');
    let quotable = s.len() <= 1024 && !s.contains(['\r', '\n', '\0']);
    if quotable {
        out.push(b'"');
        for c in s.bytes() {
            if c == b'"' || c == b'\\' {
                out.push(b'\\');
            }
            out.push(c);
        }
        out.push(b'"');
    } else {
        out.extend_from_slice(format!("{{{}+}}\r\n", s.len()).as_bytes());
        out.extend_from_slice(s.as_bytes());
    }
}

fn command(name: &str, args: &[&str]) -> Vec<u8> {
    let mut out = name.as_bytes().to_vec();
    for a in args {
        string_arg(&mut out, a);
    }
    out.extend_from_slice(b"\r\n");
    out
}

#[must_use]
pub fn capability() -> Vec<u8> {
    command("CAPABILITY", &[])
}

#[must_use]
pub fn starttls() -> Vec<u8> {
    command("STARTTLS", &[])
}

#[must_use]
pub fn logout() -> Vec<u8> {
    command("LOGOUT", &[])
}

/// `AUTHENTICATE "<mech>" "<initial response>"`.
#[must_use]
pub fn authenticate(mechanism: &str, initial_b64: &str) -> zeroize::Zeroizing<Vec<u8>> {
    zeroize::Zeroizing::new(command("AUTHENTICATE", &[mechanism, initial_b64]))
}

#[must_use]
pub fn listscripts() -> Vec<u8> {
    command("LISTSCRIPTS", &[])
}

#[must_use]
pub fn getscript(name: &str) -> Vec<u8> {
    command("GETSCRIPT", &[name])
}

#[must_use]
pub fn putscript(name: &str, content: &str) -> Vec<u8> {
    command("PUTSCRIPT", &[name, content])
}

#[must_use]
pub fn setactive(name: &str) -> Vec<u8> {
    command("SETACTIVE", &[name])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imap::FrameReader;

    fn frames(wire: &[u8]) -> Vec<SieveResponse> {
        let mut r = FrameReader::new(P);
        r.push(wire);
        let mut out = Vec::new();
        while let Some(f) = r.next_frame().unwrap() {
            out.push(SieveResponse::parse(&f).unwrap());
        }
        out
    }

    #[test]
    fn greeting_capabilities_and_listing() {
        let rs = frames(
            b"\"IMPLEMENTATION\" \"Stalwart\"\r\n\"SASL\" \"PLAIN XOAUTH2\"\r\n\"SIEVE\" \"fileinto include mailboxid vacation\"\r\n\"STARTTLS\"\r\nOK \"ready\"\r\n",
        );
        let data: Vec<Vec<Value>> =
            rs.iter().filter_map(|r| if let SieveResponse::Data(v) = r { Some(v.clone()) } else { None }).collect();
        let caps = SieveCaps::from_lines(&data);
        assert!(caps.starttls && caps.supports_include());
        assert_eq!(caps.sasl, vec!["PLAIN", "XOAUTH2"]);
        assert_eq!(rs.last(), Some(&SieveResponse::Ok { code: None, text: Some("ready".into()) }));

        let rs = frames(b"\"vacation\" ACTIVE\r\n\"vietmail-rules\"\r\nOK\r\n");
        let data: Vec<Vec<Value>> =
            rs.iter().filter_map(|r| if let SieveResponse::Data(v) = r { Some(v.clone()) } else { None }).collect();
        assert_eq!(scripts_from(&data).unwrap(), vec![("vacation".into(), true), ("vietmail-rules".into(), false)]);
    }

    #[test]
    fn getscript_literal_and_error_codes() {
        let rs = frames(b"{22}\r\nrequire \"vacation\";\r\nx\r\nOK\r\n");
        let SieveResponse::Data(d) = &rs[0] else { panic!() };
        assert_eq!(script_from(std::slice::from_ref(d)).unwrap(), "require \"vacation\";\r\nx");
        assert_eq!(
            frames(b"NO (QUOTA/MAXSIZE) \"too big\"\r\n")[0],
            SieveResponse::No { code: Some("QUOTA/MAXSIZE".into()), text: Some("too big".into()) }
        );
    }

    #[test]
    fn scripts_upload_as_literals_and_names_are_quoted() {
        let script = "require \"fileinto\";\r\nfileinto \"x\";";
        let cmd = putscript("vietmail-rules", script);
        assert_eq!(cmd, format!("PUTSCRIPT \"vietmail-rules\" {{{}+}}\r\n{script}\r\n", script.len()).into_bytes());
        assert_eq!(setactive("tên \"x\""), "SETACTIVE \"tên \\\"x\\\"\"\r\n".as_bytes());
    }
}
