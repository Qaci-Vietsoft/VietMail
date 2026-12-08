//! The IMAP value grammar shared by responses and ManageSieve: atoms, quoted strings, literals,
//! `NIL` and parenthesised lists, parsed from one frame with bounded nesting.

use vietmail_core_types::{ErrorCode, Protocol};

/// Deepest list nesting accepted (BODYSTRUCTURE needs a handful; 32 leaves room).
const MAX_DEPTH: usize = 32;

/// One parsed value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// An atom, including bracketed sections such as `BODY[HEADER]` and flags like `\Seen`.
    Atom(Vec<u8>),
    /// A quoted string or a literal.
    Str(Vec<u8>),
    Nil,
    List(Vec<Value>),
}

impl Value {
    /// Atom or string bytes.
    #[must_use]
    pub fn bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Atom(b) | Self::Str(b) => Some(b),
            Self::Nil | Self::List(_) => None,
        }
    }

    /// Atom or string as UTF-8 text.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        self.bytes().and_then(|b| std::str::from_utf8(b).ok())
    }

    /// The atom, case-insensitively equal to `word`.
    #[must_use]
    pub fn is_atom(&self, word: &str) -> bool {
        matches!(self, Self::Atom(a) if a.eq_ignore_ascii_case(word.as_bytes()))
    }

    #[must_use]
    pub fn as_u32(&self) -> Option<u32> {
        match self {
            Self::Atom(a) => std::str::from_utf8(a).ok()?.parse().ok(),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Atom(a) => std::str::from_utf8(a).ok()?.parse().ok(),
            _ => None,
        }
    }

    #[must_use]
    pub fn list(&self) -> Option<&[Value]> {
        match self {
            Self::List(v) => Some(v),
            _ => None,
        }
    }
}

/// A cursor over one frame.
#[derive(Debug)]
pub struct Cursor<'a> {
    b: &'a [u8],
    pos: usize,
    protocol: Protocol,
}

impl<'a> Cursor<'a> {
    #[must_use]
    pub const fn new(b: &'a [u8], protocol: Protocol) -> Self {
        Self { b, pos: 0, protocol }
    }

    const fn err(&self) -> ErrorCode {
        ErrorCode::ProtocolViolation { protocol: self.protocol }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.pos).copied()
    }

    /// Skips spaces.
    pub fn skip_spaces(&mut self) {
        while self.peek() == Some(b' ') {
            self.pos += 1;
        }
    }

    /// At the end of the line (only CRLF or nothing left).
    #[must_use]
    pub fn at_end(&self) -> bool {
        matches!(self.b.get(self.pos..), Some(b"" | b"\r\n" | b"\n") | None)
    }

    /// The next byte without consuming it, after spaces.
    pub fn peek_after_spaces(&mut self) -> Option<u8> {
        self.skip_spaces();
        self.peek()
    }

    /// The rest of the line as text (trailing CRLF removed).
    pub fn rest_text(&mut self) -> String {
        self.skip_spaces();
        let rest = self.b.get(self.pos..).unwrap_or_default();
        let rest = rest.strip_suffix(b"\n").unwrap_or(rest);
        let rest = rest.strip_suffix(b"\r").unwrap_or(rest);
        self.pos = self.b.len();
        String::from_utf8_lossy(rest).into_owned()
    }

    /// Consumes `byte` if it is next (after spaces).
    pub fn eat(&mut self, byte: u8) -> bool {
        self.skip_spaces();
        if self.peek() == Some(byte) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    /// Text up to (not including) the `]` that closes a response code; consumes the `]`.
    ///
    /// # Errors
    /// `protocol_violation` when the bracket never closes.
    pub fn until_close_bracket(&mut self) -> Result<&'a [u8], ErrorCode> {
        let start = self.pos;
        let rel = self.b.get(start..).and_then(|r| r.iter().position(|&c| c == b']')).ok_or(self.err())?;
        self.pos = start + rel + 1;
        Ok(self.b.get(start..start + rel).unwrap_or_default())
    }

    /// One value.
    ///
    /// # Errors
    /// `protocol_violation` on malformed input or nesting deeper than 32.
    pub fn value(&mut self) -> Result<Value, ErrorCode> {
        self.value_at(0)
    }

    fn value_at(&mut self, depth: usize) -> Result<Value, ErrorCode> {
        if depth > MAX_DEPTH {
            return Err(self.err());
        }
        self.skip_spaces();
        match self.peek().ok_or(self.err())? {
            b'(' => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_spaces();
                    match self.peek() {
                        Some(b')') => {
                            self.pos += 1;
                            return Ok(Value::List(items));
                        }
                        Some(b'\r' | b'\n') | None => return Err(self.err()),
                        Some(_) => items.push(self.value_at(depth + 1)?),
                    }
                }
            }
            b'"' => self.quoted().map(Value::Str),
            b'{' => self.literal().map(Value::Str),
            b')' | b'\r' | b'\n' => Err(self.err()),
            _ => {
                let atom = self.atom()?;
                if atom.eq_ignore_ascii_case(b"NIL") { Ok(Value::Nil) } else { Ok(Value::Atom(atom)) }
            }
        }
    }

    fn quoted(&mut self) -> Result<Vec<u8>, ErrorCode> {
        self.pos += 1; // opening quote
        let mut out = Vec::new();
        loop {
            match self.peek().ok_or(self.err())? {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let c = self.peek().ok_or(self.err())?;
                    if c != b'"' && c != b'\\' {
                        return Err(self.err());
                    }
                    out.push(c);
                    self.pos += 1;
                }
                b'\r' | b'\n' => return Err(self.err()),
                c => {
                    out.push(c);
                    self.pos += 1;
                }
            }
        }
    }

    fn literal(&mut self) -> Result<Vec<u8>, ErrorCode> {
        let rest = self.b.get(self.pos..).unwrap_or_default();
        let close = rest.iter().position(|&c| c == b'}').ok_or(self.err())?;
        let digits = rest.get(1..close).unwrap_or_default();
        let digits = digits.strip_suffix(b"+").unwrap_or(digits);
        let n: usize = std::str::from_utf8(digits).ok().and_then(|s| s.parse().ok()).ok_or(self.err())?;
        let mut p = self.pos + close + 1;
        if self.b.get(p) == Some(&b'\r') {
            p += 1;
        }
        if self.b.get(p) != Some(&b'\n') {
            return Err(self.err());
        }
        p += 1;
        let data = self.b.get(p..p.checked_add(n).ok_or(self.err())?).ok_or(self.err())?;
        self.pos = p + n;
        Ok(data.to_vec())
    }

    /// An atom; brackets (`BODY[HEADER.FIELDS (A B)]`) are kept whole, spaces included.
    fn atom(&mut self) -> Result<Vec<u8>, ErrorCode> {
        let start = self.pos;
        let mut in_bracket = false;
        while let Some(c) = self.peek() {
            match c {
                b'[' => in_bracket = true,
                b']' => in_bracket = false,
                b' ' | b'(' | b')' if !in_bracket => break,
                b'"' | b'{' if !in_bracket => break,
                b'\r' | b'\n' => break,
                0..=0x1f | 0x7f => return Err(self.err()),
                _ => {}
            }
            self.pos += 1;
        }
        if in_bracket || self.pos == start {
            return Err(self.err());
        }
        Ok(self.b.get(start..self.pos).unwrap_or_default().to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_all(b: &[u8]) -> Result<Vec<Value>, ErrorCode> {
        let mut c = Cursor::new(b, Protocol::Imap);
        let mut out = Vec::new();
        while !c.at_end() {
            out.push(c.value()?);
            c.skip_spaces();
        }
        Ok(out)
    }

    #[test]
    fn parses_every_value_kind() {
        let v = parse_all(b"FETCH (UID 7 FLAGS (\\Seen $label) BODY[HEADER.FIELDS (A B)] {3}\r\nx\"y \"q\\\"t\" NIL)\r\n")
            .unwrap();
        assert!(v[0].is_atom("fetch"));
        let list = v[1].list().unwrap();
        assert_eq!(list[1].as_u32(), Some(7));
        assert_eq!(list[3].list().unwrap()[0], Value::Atom(b"\\Seen".to_vec()));
        assert_eq!(list[4], Value::Atom(b"BODY[HEADER.FIELDS (A B)]".to_vec()));
        assert_eq!(list[5], Value::Str(b"x\"y".to_vec()));
        assert_eq!(list[6].text(), Some("q\"t"));
        assert_eq!(list[7], Value::Nil);
    }

    #[test]
    fn rejects_hostile_shapes() {
        let deep = format!("{}{}", "(".repeat(40), ")".repeat(40));
        assert!(parse_all(deep.as_bytes()).is_err());
        assert!(parse_all(b"(unterminated\r\n").is_err());
        assert!(parse_all(b"\"bad\\x\"").is_err());
        assert!(parse_all(b"{5}\r\nab").is_err());
        assert!(parse_all(b"BODY[unclosed").is_err());
        assert!(parse_all(b"a\x01b").is_err());
        assert!(parse_all(b"{18446744073709551615}\r\n").is_err());
    }
}
