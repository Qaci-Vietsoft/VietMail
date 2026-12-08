//! The MIME wrappers of RFC 8551: `multipart/signed` and `application/pkcs7-mime`.
//!
//! Each function takes a complete MIME entity (its `Content-*` headers, a blank line, the body;
//! CRLF line ends) and returns the protected entity in the same form. The caller puts the
//! message headers (`From`, `To`, `Subject`…) back on top.

use base64::Engine as _;
use sha2::{Digest, Sha256};
use vietmail_core_types::{ErrorCode, UtcTimestamp};

use crate::envelope::{self, ContentCipher};
use crate::sign::{Signer, sign_with_micalg};

/// Base64 with CRLF every 76 characters (RFC 2045).
fn base64_lines(data: &[u8]) -> Vec<u8> {
    let encoded = base64::engine::general_purpose::STANDARD.encode(data);
    let mut out = Vec::with_capacity(encoded.len() + encoded.len() / 38 + 2);
    for chunk in encoded.as_bytes().chunks(76) {
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// A boundary derived from the signature: it cannot occur in the signed entity by accident and
/// keeps the output deterministic.
fn boundary(seed: &[u8]) -> String {
    let digest = Sha256::digest(seed);
    let hex: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
    format!("vm-signed-{hex}")
}

/// Signs `entity` and returns the `multipart/signed` entity (RFC 8551 section 3.5.3).
///
/// # Errors
/// As [`crate::sign_detached`].
pub fn sign_entity(entity: &[u8], signer: &Signer<'_>, now: UtcTimestamp) -> Result<Vec<u8>, ErrorCode> {
    let (der, micalg) = sign_with_micalg(entity, signer, now)?;
    let b = boundary(&der);
    let mut out = format!(
        "Content-Type: multipart/signed; protocol=\"application/pkcs7-signature\"; micalg={micalg};\r\n \
         boundary=\"{b}\"\r\n\r\nThis is a cryptographically signed message in MIME format.\r\n\r\n--{b}\r\n"
    )
    .into_bytes();
    out.extend_from_slice(entity);
    out.extend_from_slice(
        format!(
            "\r\n--{b}\r\nContent-Type: application/pkcs7-signature; name=\"smime.p7s\"\r\n\
             Content-Transfer-Encoding: base64\r\nContent-Disposition: attachment; filename=\"smime.p7s\"\r\n\r\n"
        )
        .as_bytes(),
    );
    out.extend_from_slice(&base64_lines(&der));
    out.extend_from_slice(format!("--{b}--\r\n").as_bytes());
    Ok(out)
}

/// Encrypts `entity` and returns the `application/pkcs7-mime` entity.
///
/// # Errors
/// As [`crate::encrypt`].
pub fn encrypt_entity(entity: &[u8], recipients: &[&[u8]], cipher: ContentCipher) -> Result<Vec<u8>, ErrorCode> {
    let der = envelope::encrypt(entity, recipients, cipher)?;
    let smime_type = match cipher {
        ContentCipher::Aes256Cbc => "enveloped-data",
        ContentCipher::Aes256Gcm => "authEnveloped-data",
    };
    let mut out = format!(
        "Content-Type: application/pkcs7-mime; smime-type={smime_type}; name=\"smime.p7m\"\r\n\
         Content-Transfer-Encoding: base64\r\nContent-Disposition: attachment; filename=\"smime.p7m\"\r\n\r\n"
    )
    .into_bytes();
    out.extend_from_slice(&base64_lines(&der));
    Ok(out)
}
