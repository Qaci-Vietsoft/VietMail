//! Finding the user's own OpenPGP key in `gpg-agent`: the keygrips of the signing key and the
//! encryption subkey of a certificate, matched by their public key material.
//!
//! The agent lists its keys as canonical S-expressions (`READKEY`): `(public-key (rsa (n …)
//! (e …)))`, `(public-key (ecc (curve …) (q …)))`. A key matches when one of its long atoms (the
//! modulus or the public point, at least 32 bytes) is the certificate key's own material, as
//! the certificate stores it. Nothing secret is read.

use pgp::ser::Serialize;
use pgp::types::{KeyDetails, Timestamp};
use vietmail_core_types::{CryptoFeature, ErrorCode};
use vietmail_ports::{KeyHandle, KeyInfo};

use crate::message::own_certificate;
use crate::policy;

/// Public key material shorter than this is not compared (exponents, curve names, flags).
const MIN_MATERIAL: usize = 32;

/// The atoms of a canonical S-expression (`len:bytes`), in order; `None` when malformed.
fn atoms(sexp: &[u8]) -> Option<Vec<&[u8]>> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(&b) = sexp.get(i) {
        match b {
            b'(' | b')' => i += 1,
            b'0'..=b'9' => {
                let colon = i + sexp.get(i..)?.iter().position(|&c| c == b':')?;
                let len: usize = std::str::from_utf8(sexp.get(i..colon)?).ok()?.parse().ok()?;
                let start = colon + 1;
                out.push(sexp.get(start..start.checked_add(len)?)?);
                i = start + len;
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Whether the agent key `sexp` carries `material` (a certificate key's serialized public part).
fn carries(sexp: &[u8], material: &[u8]) -> bool {
    let contains = |needle: &[u8]| needle.len() >= MIN_MATERIAL && material.windows(needle.len()).any(|w| w == needle);
    atoms(sexp).is_some_and(|atoms| {
        atoms.into_iter().any(|atom| {
            let unpadded = atom.iter().position(|&b| b != 0).and_then(|at| atom.get(at..)).unwrap_or_default();
            // Curve25519 points carry a 0x40 prefix in the agent and in legacy OpenPGP keys only.
            let native = (unpadded.len() == 33 && unpadded.first() == Some(&0x40)).then(|| unpadded.get(1..)).flatten();
            contains(unpadded) || native.is_some_and(contains)
        })
    })
}

fn material(key: &impl KeyDetails) -> Result<Vec<u8>, ErrorCode> {
    key.public_params().to_bytes().map_err(|_| ErrorCode::CryptoMalformed)
}

fn find(keys: &[KeyInfo], material: &[u8]) -> Result<KeyHandle, ErrorCode> {
    keys.iter().find(|k| carries(&k.public, material)).map(|k| k.handle.clone()).ok_or(ErrorCode::CryptoIdentityMissing)
}

/// The agent handles (keygrips) of the signing key and the encryption subkey of the user's
/// `certificate` (armored or binary), among the agent's `keys`.
///
/// # Errors
/// `crypto_malformed` for an unreadable certificate; `crypto_unsupported { key_type }` when it
/// has no usable signing key or encryption subkey; `crypto_identity_missing` when the agent does
/// not hold the secret half of one of them (the certificate of someone else, or a key not
/// imported in Gpg4win).
pub fn own_key_handles(certificate: &[u8], keys: &[KeyInfo]) -> Result<(KeyHandle, KeyHandle), ErrorCode> {
    let cert = own_certificate(certificate)?;
    let signing = if cert.primary_key.algorithm().can_sign() {
        material(&cert.primary_key)?
    } else {
        let now = policy::to_utc(Timestamp::now());
        let sub = cert
            .public_subkeys
            .iter()
            .find(|s| policy::signing_subkey_valid(s, now))
            .ok_or(ErrorCode::CryptoUnsupported { feature: CryptoFeature::KeyType })?;
        material(&sub.key)?
    };
    let decryption = material(&policy::encryption_subkey(&cert)?.key)?;
    Ok((find(keys, &signing)?, find(keys, &decryption)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sexp(parts: &[&[u8]]) -> Vec<u8> {
        let mut out = b"(10:public-key(3:ecc".to_vec();
        for p in parts {
            out.extend_from_slice(format!("({}:", p.len()).as_bytes());
            out.extend_from_slice(p);
            out.push(b')');
        }
        out.extend_from_slice(b"))");
        out
    }

    #[test]
    fn atoms_are_read_with_bounds() {
        assert_eq!(atoms(b"(3:abc(1:x))").unwrap(), [&b"abc"[..], b"x"]);
        assert!(atoms(b"(9:abc)").is_none(), "length past the end");
        assert!(atoms(b"(abc)").is_none(), "not canonical");
    }

    #[test]
    fn a_key_matches_by_its_long_material_only() {
        let point = [7u8; 32];
        let mut prefixed = vec![0x40];
        prefixed.extend_from_slice(&point);
        // A legacy OpenPGP key stores the prefixed point; a native one the bare 32 bytes.
        let legacy = [&[0x01, 0x07][..], &prefixed, &[0x03]].concat();
        assert!(carries(&sexp(&[b"Ed25519", &prefixed]), &legacy));
        assert!(carries(&sexp(&[b"Ed25519", &prefixed]), &point));
        assert!(!carries(&sexp(&[b"Ed25519", &[8u8; 33]]), &legacy), "another key");
        assert!(!carries(&sexp(&[b"Ed25519"]), b"xxEd25519xx"), "short atoms never match");
        // RSA moduli: the agent may pad with a zero byte.
        let n = [0xC3u8; 256];
        let padded = [&[0u8][..], &n].concat();
        assert!(carries(&sexp(&[&padded, &[1, 0, 1]]), &[&[0x08, 0x00][..], &n, &[0, 17, 1, 0, 1]].concat()));
    }
}
