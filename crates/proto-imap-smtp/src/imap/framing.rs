//! Splits the IMAP (and ManageSieve) byte stream into whole responses.
//!
//! A response is one line, unless the line ends in a literal announcement `{n}` / `{n+}`, in
//! which case the next `n` raw bytes and the rest of the response belong to it. Both the text and
//! the literals are bounded so a hostile server cannot make the client buffer without limit.

use vietmail_core_types::{ErrorCode, LimitKind, Protocol};

/// Most text (literals excluded) one response may carry.
pub const MAX_RESPONSE_TEXT: usize = 1 << 20;
/// Default cap on the literals of one response (a whole message body fits).
pub const DEFAULT_MAX_LITERALS: usize = 64 << 20;

/// Incremental response splitter.
#[derive(Debug)]
pub struct FrameReader {
    buf: Vec<u8>,
    max_literals: usize,
    protocol: Protocol,
}

impl FrameReader {
    #[must_use]
    pub fn new(protocol: Protocol) -> Self {
        Self::with_max_literals(protocol, DEFAULT_MAX_LITERALS)
    }

    #[must_use]
    pub const fn with_max_literals(protocol: Protocol, max_literals: usize) -> Self {
        Self { buf: Vec::new(), max_literals, protocol }
    }

    /// Adds bytes read from the connection.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Bytes buffered but not yet returned (e.g. after a STARTTLS command these must be empty,
    /// or the server injected plaintext: CVE-2011-0411 style).
    #[must_use]
    pub fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// The next complete response, if one is buffered.
    ///
    /// # Errors
    /// `limit_exceeded { server_response }` when a bound is exceeded; `protocol_violation` on a
    /// malformed literal announcement.
    pub fn next_frame(&mut self) -> Result<Option<Vec<u8>>, ErrorCode> {
        let mut pos = 0;
        let mut text = 0;
        let mut literals = 0_usize;
        loop {
            let Some(rel) = self.buf.get(pos..).and_then(|rest| rest.iter().position(|&b| b == b'\n')) else {
                if text + self.buf.len().saturating_sub(pos) > MAX_RESPONSE_TEXT {
                    return Err(ErrorCode::LimitExceeded { limit: LimitKind::ServerResponse });
                }
                return Ok(None);
            };
            let eol = pos + rel;
            text += rel + 1;
            if text > MAX_RESPONSE_TEXT {
                return Err(ErrorCode::LimitExceeded { limit: LimitKind::ServerResponse });
            }
            let line = self.buf.get(pos..eol).unwrap_or_default();
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            match literal_announcement(line, self.protocol)? {
                Some(n) => {
                    literals = literals.saturating_add(n);
                    if literals > self.max_literals {
                        return Err(ErrorCode::LimitExceeded { limit: LimitKind::ServerResponse });
                    }
                    let after = eol + 1 + n;
                    if self.buf.len() < after {
                        return Ok(None);
                    }
                    pos = after;
                }
                None => {
                    let frame: Vec<u8> = self.buf.drain(..=eol).collect();
                    return Ok(Some(frame));
                }
            }
        }
    }
}

/// The size `n` when `line` ends with `{n}` or `{n+}`.
fn literal_announcement(line: &[u8], protocol: Protocol) -> Result<Option<usize>, ErrorCode> {
    let Some(body) = line.strip_suffix(b"}") else { return Ok(None) };
    let Some(open) = body.iter().rposition(|&b| b == b'{') else { return Ok(None) };
    let digits = body.get(open + 1..).unwrap_or_default();
    let digits = digits.strip_suffix(b"+").unwrap_or(digits);
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        // `{` inside ordinary text that happens to end with `}`: not a literal.
        return Ok(None);
    }
    if digits.len() > 10 {
        return Err(ErrorCode::ProtocolViolation { protocol });
    }
    let n: usize = std::str::from_utf8(digits)
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or(ErrorCode::ProtocolViolation { protocol })?;
    Ok(Some(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_lines_and_keeps_literals_whole_across_pushes() {
        let mut r = FrameReader::new(Protocol::Imap);
        r.push(b"* OK ready\r\n* 1 FETCH (BODY[] {5}\r\nab");
        assert_eq!(r.next_frame().unwrap().unwrap(), b"* OK ready\r\n");
        assert_eq!(r.next_frame().unwrap(), None);
        r.push(b"c\r\n UID 7)\r\nA1 OK done\r\n");
        assert_eq!(r.next_frame().unwrap().unwrap(), b"* 1 FETCH (BODY[] {5}\r\nabc\r\n UID 7)\r\n");
        assert_eq!(r.next_frame().unwrap().unwrap(), b"A1 OK done\r\n");
        assert_eq!(r.buffered(), 0);
    }

    #[test]
    fn literal_may_contain_crlf_and_braces() {
        let mut r = FrameReader::new(Protocol::Imap);
        r.push(b"* 1 FETCH (BODY[] {8}\r\n{3}\r\nxyz)\r\n");
        assert_eq!(r.next_frame().unwrap().unwrap(), b"* 1 FETCH (BODY[] {8}\r\n{3}\r\nxyz)\r\n");
    }

    #[test]
    fn hostile_sizes_are_refused() {
        let mut r = FrameReader::with_max_literals(Protocol::Imap, 10);
        r.push(b"* 1 FETCH (BODY[] {11}\r\n");
        assert_eq!(r.next_frame(), Err(ErrorCode::LimitExceeded { limit: LimitKind::ServerResponse }));

        let mut r = FrameReader::new(Protocol::Imap);
        r.push(&vec![b'a'; MAX_RESPONSE_TEXT + 1]);
        assert!(r.next_frame().is_err());

        let mut r = FrameReader::new(Protocol::Imap);
        r.push(b"* X {99999999999}\r\n");
        assert_eq!(r.next_frame(), Err(ErrorCode::ProtocolViolation { protocol: Protocol::Imap }));
    }

    #[test]
    fn brace_text_that_is_not_a_literal_ends_the_frame() {
        let mut r = FrameReader::new(Protocol::Imap);
        r.push(b"* OK see {here}\r\n");
        assert_eq!(r.next_frame().unwrap().unwrap(), b"* OK see {here}\r\n");
    }
}
