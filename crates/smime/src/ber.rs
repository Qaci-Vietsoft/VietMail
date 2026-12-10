//! BER → DER normalisation of incoming CMS structures.
//!
//! Streaming encoders (OpenSSL `-stream`, NSS/Thunderbird) emit BER: indefinite lengths and
//! OCTET STRINGs split into constructed chunks. The `der` crate only reads DER, so input is
//! re-encoded first: every length becomes definite and minimal, and chunked OCTET STRINGs are
//! joined. That includes the `[0] IMPLICIT` `encryptedContent` of an `EncryptedContentInfo`,
//! recognised by its shape (`SEQUENCE { OID, AlgorithmIdentifier, [0] }`), which is how it differs
//! from an `[0] EXPLICIT OCTET STRING` such as `eContent`.
//!
//! DER input comes out byte-for-byte unchanged. Nesting and element counts are bounded.

use vietmail_core_types::ErrorCode;

const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 100_000;

const TAG_OCTET_STRING: u8 = 0x04;
const TAG_OID: u8 = 0x06;
const TAG_SEQUENCE: u8 = 0x30;
const CONSTRUCTED: u8 = 0x20;
const CONTEXT_0_CONSTRUCTED: u8 = 0xA0;
const CONTEXT_0_PRIMITIVE: u8 = 0x80;

enum Body<'a> {
    Primitive(&'a [u8]),
    Constructed(Vec<Node<'a>>),
}

struct Node<'a> {
    /// The identifier octets as read (one byte, or more for high tag numbers).
    ident: &'a [u8],
    body: Body<'a>,
}

impl Node<'_> {
    fn first_ident_byte(&self) -> u8 {
        self.ident.first().copied().unwrap_or(0)
    }
}

struct Parser<'a> {
    buf: &'a [u8],
    pos: usize,
    nodes: usize,
}

fn malformed() -> ErrorCode {
    ErrorCode::CryptoMalformed
}

impl<'a> Parser<'a> {
    fn byte(&mut self) -> Result<u8, ErrorCode> {
        let b = *self.buf.get(self.pos).ok_or_else(malformed)?;
        self.pos += 1;
        Ok(b)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ErrorCode> {
        let end = self.pos.checked_add(n).ok_or_else(malformed)?;
        let s = self.buf.get(self.pos..end).ok_or_else(malformed)?;
        self.pos = end;
        Ok(s)
    }

    fn at_end_of_contents(&self) -> bool {
        self.buf.get(self.pos..self.pos.saturating_add(2)) == Some(&[0, 0])
    }

    fn node(&mut self, depth: usize) -> Result<Node<'a>, ErrorCode> {
        if depth > MAX_DEPTH {
            return Err(malformed());
        }
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(malformed());
        }
        let start = self.pos;
        let first = self.byte()?;
        if first & 0x1f == 0x1f {
            // High tag number: base-128 continuation bytes, at most four.
            let mut more = 0;
            loop {
                let b = self.byte()?;
                more += 1;
                if b & 0x80 == 0 {
                    break;
                }
                if more >= 4 {
                    return Err(malformed());
                }
            }
        }
        let ident = self.buf.get(start..self.pos).ok_or_else(malformed)?;
        let constructed = first & CONSTRUCTED != 0;
        let len_byte = self.byte()?;
        let body = if len_byte == 0x80 {
            // Indefinite length: children up to the end-of-contents octets.
            if !constructed {
                return Err(malformed());
            }
            let mut children = Vec::new();
            while !self.at_end_of_contents() {
                children.push(self.node(depth + 1)?);
            }
            self.pos += 2;
            Body::Constructed(children)
        } else {
            let len = if len_byte < 0x80 {
                usize::from(len_byte)
            } else {
                let n = usize::from(len_byte & 0x7f);
                if n > 4 {
                    return Err(malformed());
                }
                self.take(n)?.iter().fold(0usize, |acc, b| (acc << 8) | usize::from(*b))
            };
            let content = self.take(len)?;
            if constructed {
                let mut inner = Parser { buf: content, pos: 0, nodes: self.nodes };
                let mut children = Vec::new();
                while inner.pos < content.len() {
                    children.push(inner.node(depth + 1)?);
                }
                self.nodes = inner.nodes;
                Body::Constructed(children)
            } else {
                Body::Primitive(content)
            }
        };
        Ok(Node { ident, body })
    }
}

fn push_len(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(u8::try_from(len).unwrap_or(0));
    } else {
        let bytes = len.to_be_bytes();
        let skip = bytes.iter().take_while(|b| **b == 0).count();
        let significant = bytes.get(skip..).unwrap_or_default();
        out.push(0x80 | u8::try_from(significant.len()).unwrap_or(0));
        out.extend_from_slice(significant);
    }
}

/// Joins the primitive OCTET STRING chunks of a constructed string.
fn join_chunks(children: &[Node<'_>], out: &mut Vec<u8>) -> Result<(), ErrorCode> {
    for c in children {
        if c.first_ident_byte() & !CONSTRUCTED != TAG_OCTET_STRING {
            return Err(malformed());
        }
        match &c.body {
            Body::Primitive(p) => out.extend_from_slice(p),
            Body::Constructed(grand) => join_chunks(grand, out)?,
        }
    }
    Ok(())
}

/// `SEQUENCE { OID, SEQUENCE, [0] … }`: an `EncryptedContentInfo`, whose `[0]` is IMPLICIT.
fn is_encrypted_content_info(children: &[Node<'_>]) -> bool {
    matches!(children, [oid, alg, content]
        if oid.first_ident_byte() == TAG_OID
            && alg.first_ident_byte() == TAG_SEQUENCE
            && content.first_ident_byte() == CONTEXT_0_CONSTRUCTED)
}

fn emit(node: &Node<'_>, implicit_octets: bool, out: &mut Vec<u8>) -> Result<(), ErrorCode> {
    match &node.body {
        Body::Primitive(p) => {
            out.extend_from_slice(node.ident);
            push_len(out, p.len());
            out.extend_from_slice(p);
        }
        Body::Constructed(children) => {
            let ident = node.first_ident_byte();
            if ident == TAG_OCTET_STRING | CONSTRUCTED || (implicit_octets && ident == CONTEXT_0_CONSTRUCTED) {
                let mut joined = Vec::new();
                join_chunks(children, &mut joined)?;
                out.push(if ident == CONTEXT_0_CONSTRUCTED { CONTEXT_0_PRIMITIVE } else { TAG_OCTET_STRING });
                push_len(out, joined.len());
                out.extend_from_slice(&joined);
                return Ok(());
            }
            let eci = ident == TAG_SEQUENCE && is_encrypted_content_info(children);
            let mut inner = Vec::new();
            for (i, c) in children.iter().enumerate() {
                emit(c, eci && i == 2, &mut inner)?;
            }
            out.extend_from_slice(node.ident);
            push_len(out, inner.len());
            out.extend_from_slice(&inner);
        }
    }
    Ok(())
}

/// Re-encodes one BER (or DER) element as DER; bytes after the element are refused.
pub(crate) fn to_der(input: &[u8]) -> Result<Vec<u8>, ErrorCode> {
    let mut p = Parser { buf: input, pos: 0, nodes: 0 };
    let root = p.node(0)?;
    if p.pos != input.len() {
        return Err(malformed());
    }
    let mut out = Vec::with_capacity(input.len());
    emit(&root, false, &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn der_passes_through_unchanged() {
        let der = [0x30, 0x06, 0x02, 0x01, 0x05, 0x04, 0x01, 0xAA];
        assert_eq!(to_der(&der).unwrap(), der);
    }

    #[test]
    fn indefinite_lengths_and_chunked_octet_strings_become_der() {
        // SEQUENCE (indefinite) { OCTET STRING constructed (indefinite) { "ab", "c" } }
        let ber = [0x30, 0x80, 0x24, 0x80, 0x04, 0x02, b'a', b'b', 0x04, 0x01, b'c', 0, 0, 0, 0];
        assert_eq!(to_der(&ber).unwrap(), [0x30, 0x05, 0x04, 0x03, b'a', b'b', b'c']);
    }

    #[test]
    fn implicit_encrypted_content_is_joined_but_explicit_wrappers_are_kept() {
        // EncryptedContentInfo { OID, SEQUENCE {}, [0] constructed { "xy", "z" } }
        let eci = [0x30, 0x80, 0x06, 0x01, 0x2a, 0x30, 0x00, 0xA0, 0x80, 0x04, 0x02, b'x', b'y', 0x04, 0x01, b'z', 0, 0, 0, 0];
        assert_eq!(to_der(&eci).unwrap(), [0x30, 0x0A, 0x06, 0x01, 0x2a, 0x30, 0x00, 0x80, 0x03, b'x', b'y', b'z']);
        // EncapsulatedContentInfo { OID, [0] EXPLICIT OCTET STRING }: the [0] stays a wrapper.
        let encap = [0x30, 0x80, 0x06, 0x01, 0x2a, 0xA0, 0x80, 0x04, 0x01, b'q', 0, 0, 0, 0];
        assert_eq!(to_der(&encap).unwrap(), [0x30, 0x08, 0x06, 0x01, 0x2a, 0xA0, 0x03, 0x04, 0x01, b'q']);
    }

    proptest::proptest! {
        #[test]
        fn ber_depth_limit_applies_to_well_formed_sequences(over in 1..24usize) {
            use proptest::prelude::*;

            let nested = |depth| [b"\x30\x80".repeat(depth), b"\x00\x00".repeat(depth)].concat();
            prop_assert!(to_der(&nested(MAX_DEPTH + 1)).is_ok());
            prop_assert_eq!(to_der(&nested(MAX_DEPTH + 1 + over)), Err(ErrorCode::CryptoMalformed));
        }
    }

    #[test]
    fn truncated_or_trailing_or_too_deep_input_is_refused() {
        assert_eq!(to_der(&[0x30, 0x05, 0x02]), Err(ErrorCode::CryptoMalformed));
        assert_eq!(to_der(&[0x02, 0x01, 0x01, 0xFF]), Err(ErrorCode::CryptoMalformed));
        assert_eq!(to_der(&[0x04, 0x80, 0, 0]), Err(ErrorCode::CryptoMalformed));
        let mut deep = Vec::new();
        for _ in 0..100 {
            deep.extend_from_slice(&[0x30, 0x80]);
        }
        assert_eq!(to_der(&deep), Err(ErrorCode::CryptoMalformed));
    }
}
