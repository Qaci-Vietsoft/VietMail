//! SMTP replies (RFC 5321 §4.2) with enhanced status codes (RFC 3463), read incrementally with
//! bounded line length and line count.

use vietmail_core_types::{ErrorCode, LimitKind, Protocol};

const MAX_LINE: usize = 4096;
const MAX_LINES: usize = 512;
const ERR: ErrorCode = ErrorCode::ProtocolViolation { protocol: Protocol::Smtp };

/// `class.subject.detail`, e.g. `5.7.139`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnhancedCode {
    pub class: u8,
    pub subject: u16,
    pub detail: u16,
}

/// One complete (possibly multi-line) reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub code: u16,
    pub enhanced: Option<EnhancedCode>,
    /// Text of each line (code and separator removed).
    pub lines: Vec<String>,
}

impl Reply {
    #[must_use]
    pub const fn is_positive(&self) -> bool {
        self.code >= 200 && self.code < 400
    }

    #[must_use]
    pub const fn is_transient(&self) -> bool {
        self.code >= 400 && self.code < 500
    }

    #[must_use]
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }
}

/// Incremental reply reader.
#[derive(Debug, Default)]
pub struct ReplyReader {
    buf: Vec<u8>,
    lines: Vec<String>,
    code: Option<u16>,
}

impl ReplyReader {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Bytes received but not yet consumed (must be 0 right after `STARTTLS`).
    #[must_use]
    pub fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// The next complete reply.
    ///
    /// # Errors
    /// `protocol_violation { smtp }` on a malformed line; `limit_exceeded` on an oversized one.
    pub fn next_reply(&mut self) -> Result<Option<Reply>, ErrorCode> {
        loop {
            let Some(eol) = self.buf.iter().position(|&b| b == b'\n') else {
                if self.buf.len() > MAX_LINE {
                    return Err(ErrorCode::LimitExceeded { limit: LimitKind::ServerResponse });
                }
                return Ok(None);
            };
            if eol > MAX_LINE || self.lines.len() >= MAX_LINES {
                return Err(ErrorCode::LimitExceeded { limit: LimitKind::ServerResponse });
            }
            let raw: Vec<u8> = self.buf.drain(..=eol).collect();
            let line = raw.strip_suffix(b"\n").unwrap_or(&raw);
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let digits = line.get(..3).ok_or(ERR)?;
            if !digits.iter().all(u8::is_ascii_digit) || digits.first().is_some_and(|d| !(b'2'..=b'5').contains(d)) {
                return Err(ERR);
            }
            let code: u16 = std::str::from_utf8(digits).ok().and_then(|s| s.parse().ok()).ok_or(ERR)?;
            if self.code.is_some_and(|c| c != code) {
                return Err(ERR);
            }
            self.code = Some(code);
            let sep = line.get(3).copied();
            let text = String::from_utf8_lossy(line.get(4..).unwrap_or_default()).into_owned();
            self.lines.push(text);
            match sep {
                Some(b'-') => {}
                Some(b' ') | None => {
                    let lines = std::mem::take(&mut self.lines);
                    self.code = None;
                    let enhanced = lines.first().and_then(|l| parse_enhanced(l, code));
                    return Ok(Some(Reply { code, enhanced, lines }));
                }
                Some(_) => return Err(ERR),
            }
        }
    }
}

/// The enhanced code at the start of `text`, when its class agrees with the basic code.
fn parse_enhanced(text: &str, code: u16) -> Option<EnhancedCode> {
    let word = text.split_ascii_whitespace().next()?;
    let mut parts = word.split('.');
    let class: u8 = parts.next()?.parse().ok()?;
    let subject: u16 = parts.next()?.parse().ok()?;
    let detail: u16 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || u16::from(class) != code / 100 {
        return None;
    }
    Some(EnhancedCode { class, subject, detail })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiline_and_enhanced_codes() {
        let mut r = ReplyReader::new();
        r.push(b"250-smtp.example greets you\r\n250-SIZE 35882577\r\n250 FUTURERELEASE 604800 2027-01-01T00:00:00Z\r\n535 5.7.139 Authentication unsuccessful");
        let ehlo = r.next_reply().unwrap().unwrap();
        assert_eq!(ehlo.code, 250);
        assert_eq!(ehlo.lines.len(), 3);
        assert_eq!(r.next_reply().unwrap(), None);
        r.push(b", SmtpClientAuthentication is disabled for the Tenant.\r\n");
        let auth = r.next_reply().unwrap().unwrap();
        assert_eq!(auth.enhanced, Some(EnhancedCode { class: 5, subject: 7, detail: 139 }));
        assert!(!auth.is_positive() && !auth.is_transient());
    }

    #[test]
    fn malformed_and_oversized_replies_fail() {
        for bad in [&b"25 x\r\n"[..], b"abc x\r\n", b"250-a\r\n251 b\r\n", b"250*x\r\n", b"650 x\r\n"] {
            let mut r = ReplyReader::new();
            r.push(bad);
            let mut got = Ok(None);
            for _ in 0..3 {
                got = r.next_reply();
                if got.is_err() {
                    break;
                }
            }
            assert!(got.is_err(), "{}", String::from_utf8_lossy(bad));
        }
        let mut r = ReplyReader::new();
        r.push(&vec![b'2'; MAX_LINE + 2]);
        assert!(r.next_reply().is_err());
    }
}
