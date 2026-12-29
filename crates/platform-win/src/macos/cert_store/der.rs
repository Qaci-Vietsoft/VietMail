//! The little DER the Keychain adapter needs: the two forms in which macOS hands over elliptic
//! curve values, and the certificate extensions `SecTrust` does not report on.

use zeroize::Zeroizing;

const BOOLEAN: u8 = 0x01;
const INTEGER: u8 = 0x02;
const OCTET_STRING: u8 = 0x04;
const OBJECT_ID: u8 = 0x06;
const SEQUENCE: u8 = 0x30;
const EXPLICIT_0: u8 = 0xA0;
const EXPLICIT_3: u8 = 0xA3;

/// `id-ce-extKeyUsage`.
const EXTENDED_KEY_USAGE: &[u8] = &[0x55, 0x1D, 0x25];
/// `anyExtendedKeyUsage`.
const ANY_USAGE: &[u8] = &[0x55, 0x1D, 0x25, 0x00];
/// `id-kp-emailProtection` (1.3.6.1.5.5.7.3.4).
const EMAIL_PROTECTION: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x04];
/// `id-pe-authorityInfoAccess`.
const AUTHORITY_INFO_ACCESS: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x01, 0x01];
/// `id-ad-ocsp`.
const OCSP: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01];
const CURVE_P256: &[u8] = &[OBJECT_ID, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07];
const CURVE_P384: &[u8] = &[OBJECT_ID, 0x05, 0x2B, 0x81, 0x04, 0x00, 0x22];

/// Takes one element off the front of `input`: its tag and its content.
fn next<'a>(input: &mut &'a [u8]) -> Option<(u8, &'a [u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let (bytes, rest) = rest.split_at_checked(usize::from(first & 0x7F))?;
        // DER: the shortest form only, and nothing near the size of a certificate needs more.
        if bytes.is_empty() || bytes.len() > 4 || bytes.first() == Some(&0) {
            return None;
        }
        let len = bytes.iter().fold(0usize, |n, &b| (n << 8) | usize::from(b));
        if len < 0x80 {
            return None;
        }
        (len, rest)
    };
    let (content, rest) = rest.split_at_checked(len)?;
    *input = rest;
    Some((tag, content))
}

/// Takes the next element, which must have `tag`.
fn expect<'a>(input: &mut &'a [u8], tag: u8) -> Option<&'a [u8]> {
    next(input).filter(|(found, _)| *found == tag).map(|(_, content)| content)
}

/// `ECDSA-Sig-Value` (`SEQUENCE { r, s }`) as `r ‖ s`, each half `half` bytes wide. `None` when it
/// is not exactly that, or a value is wider than the curve.
pub fn ecdsa_raw(signature: &[u8], half: usize) -> Option<Vec<u8>> {
    let mut outer = signature;
    let mut body = expect(&mut outer, SEQUENCE)?;
    let mut raw = Vec::with_capacity(half * 2);
    for _ in 0..2 {
        let value = expect(&mut body, INTEGER)?;
        // A set top bit would be a negative number.
        if value.first().is_none_or(|b| b & 0x80 != 0) {
            return None;
        }
        let value = value.strip_prefix(&[0]).unwrap_or(value);
        raw.resize(raw.len() + half.checked_sub(value.len())?, 0);
        raw.extend_from_slice(value);
    }
    (outer.is_empty() && body.is_empty()).then_some(raw)
}

/// `ECPrivateKey` (RFC 5915) from the `04 ‖ X ‖ Y ‖ K` macOS exports for a P-256 or P-384 key.
pub fn ec_private_key(external: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let (curve, half) = match external.len() {
        97 => (CURVE_P256, 32),
        145 => (CURVE_P384, 48),
        _ => return None,
    };
    let point = external.strip_prefix(&[4])?;
    let secret = point.get(half * 2..)?;
    // version 1, the secret, `[0]` the curve. Every length fits one byte.
    let len = 3 + 2 + secret.len() + 2 + curve.len();
    let mut out = Zeroizing::new(Vec::with_capacity(2 + len));
    out.extend_from_slice(&[SEQUENCE, u8::try_from(len).ok().filter(|l| *l < 0x80)?, INTEGER, 1, 1]);
    out.extend_from_slice(&[OCTET_STRING, u8::try_from(secret.len()).ok()?]);
    out.extend_from_slice(secret);
    out.extend_from_slice(&[EXPLICIT_0, u8::try_from(curve.len()).ok()?]);
    out.extend_from_slice(curve);
    Some(out)
}

/// The value of the extension `id`: outer `None` for an unreadable certificate, inner `None` when
/// the certificate does not have it.
fn extension<'a>(certificate: &'a [u8], id: &[u8]) -> Option<Option<&'a [u8]>> {
    let mut outer = certificate;
    let mut signed = expect(&mut outer, SEQUENCE)?;
    let mut tbs = expect(&mut signed, SEQUENCE)?;
    while !tbs.is_empty() {
        let (tag, content) = next(&mut tbs)?;
        if tag != EXPLICIT_3 {
            continue;
        }
        let mut content = content;
        let mut list = expect(&mut content, SEQUENCE)?;
        let mut found = None;
        while !list.is_empty() {
            let mut entry = expect(&mut list, SEQUENCE)?;
            let entry_id = expect(&mut entry, OBJECT_ID)?;
            let value = match next(&mut entry)? {
                (BOOLEAN, _) => expect(&mut entry, OCTET_STRING)?,
                (OCTET_STRING, value) => value,
                _ => return None,
            };
            // The same extension twice has no defined meaning.
            if entry_id == id && found.replace(value).is_some() {
                return None;
            }
        }
        return Some(found);
    }
    Some(None)
}

/// Whether a certificate may issue for email protection: no extended key usage at all, or one that
/// lists email protection or any usage. `None` when the certificate cannot be read.
pub fn allows_email_protection(certificate: &[u8]) -> Option<bool> {
    let Some(mut value) = extension(certificate, EXTENDED_KEY_USAGE)? else { return Some(true) };
    let mut usages = expect(&mut value, SEQUENCE)?;
    let mut allowed = false;
    while !usages.is_empty() {
        let usage = expect(&mut usages, OBJECT_ID)?;
        allowed |= usage == EMAIL_PROTECTION || usage == ANY_USAGE;
    }
    Some(allowed)
}

/// Whether a certificate names an OCSP responder. An unreadable one names none.
pub fn names_ocsp_responder(certificate: &[u8]) -> bool {
    fn find(certificate: &[u8]) -> Option<bool> {
        let mut value = extension(certificate, AUTHORITY_INFO_ACCESS)??;
        let mut list = expect(&mut value, SEQUENCE)?;
        while !list.is_empty() {
            let mut access = expect(&mut list, SEQUENCE)?;
            if expect(&mut access, OBJECT_ID)? == OCSP {
                return Some(true);
            }
        }
        Some(false)
    }
    find(certificate).unwrap_or(false)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use rcgen::{CertificateParams, CustomExtension, ExtendedKeyUsagePurpose, KeyPair};

    use super::*;

    fn der(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        if content.len() >= 0x80 {
            out.push(0x81);
        }
        out.push(u8::try_from(content.len()).unwrap());
        out.extend_from_slice(content);
        out
    }

    fn signature(r: &[u8], s: &[u8]) -> Vec<u8> {
        der(SEQUENCE, &[der(INTEGER, r), der(INTEGER, s)].concat())
    }

    #[test]
    fn ecdsa_values_become_two_halves_of_the_curve_width() {
        // A short value is padded; the leading zero of a high one is dropped.
        let mut high = vec![0u8];
        high.extend([0xFF; 32]);
        let raw = ecdsa_raw(&signature(&[7], &high), 32).unwrap();
        assert_eq!((&raw[..31], raw[31], &raw[32..]), (&[0u8; 31][..], 7, &[0xFF; 32][..]));
        // P-384 halves are 48 bytes, so the sequence needs a two-byte length.
        let long = [0x7F; 48];
        assert_eq!(ecdsa_raw(&signature(&long, &long), 48).unwrap(), [0x7F; 96]);
    }

    #[test]
    fn malformed_ecdsa_values_are_refused() {
        let ok = signature(&[1], &[2]);
        for bad in [
            Vec::new(),
            ok[..ok.len() - 1].to_vec(),
            [ok.clone(), vec![0]].concat(),
            signature(&[], &[2]),
            signature(&[0x80], &[2]),
            signature(&[1; 33], &[2]),
            der(SEQUENCE, &der(INTEGER, &[1])),
            der(SEQUENCE, &[der(INTEGER, &[1]), der(INTEGER, &[2]), der(INTEGER, &[3])].concat()),
        ] {
            assert_eq!(ecdsa_raw(&bad, 32), None, "{bad:02X?}");
        }
    }

    #[test]
    fn exported_ec_keys_become_rfc_5915_keys() {
        for (half, curve) in [(32usize, CURVE_P256), (48, CURVE_P384)] {
            let external = [vec![4], vec![1; half * 2], vec![9; half]].concat();
            let key = ec_private_key(&external).unwrap();
            let mut outer = key.as_slice();
            let mut body = expect(&mut outer, SEQUENCE).unwrap();
            assert!(outer.is_empty());
            assert_eq!(expect(&mut body, INTEGER), Some(&[1u8][..]));
            assert_eq!(expect(&mut body, OCTET_STRING), Some(vec![9; half].as_slice()));
            assert_eq!(expect(&mut body, EXPLICIT_0), Some(curve));
            assert!(body.is_empty());
        }
        assert!(ec_private_key(&[4; 65]).is_none(), "a public point alone is not a key");
    }

    fn certificate(edit: impl FnOnce(&mut CertificateParams)) -> Vec<u8> {
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        edit(&mut params);
        params.self_signed(&KeyPair::generate().unwrap()).unwrap().der().to_vec()
    }

    #[test]
    fn an_issuer_limited_to_other_usages_is_recognized() {
        assert_eq!(allows_email_protection(&certificate(|_| ())), Some(true));
        let with = |usages: Vec<ExtendedKeyUsagePurpose>| certificate(|p| p.extended_key_usages = usages);
        assert_eq!(allows_email_protection(&with(vec![ExtendedKeyUsagePurpose::ServerAuth])), Some(false));
        assert_eq!(
            allows_email_protection(&with(vec![ExtendedKeyUsagePurpose::ServerAuth, ExtendedKeyUsagePurpose::EmailProtection])),
            Some(true)
        );
        assert_eq!(allows_email_protection(&with(vec![ExtendedKeyUsagePurpose::Any])), Some(true));
        assert_eq!(allows_email_protection(b"not a certificate"), None);
    }

    #[test]
    fn only_an_ocsp_address_counts_as_a_responder() {
        let with = |method: &[u8]| {
            let access = der(SEQUENCE, &[der(OBJECT_ID, method), der(0x86, b"http://example.test/")].concat());
            certificate(|p| {
                p.custom_extensions.push(CustomExtension::from_oid_content(&[1, 3, 6, 1, 5, 5, 7, 1, 1], der(SEQUENCE, &access)));
            })
        };
        assert!(names_ocsp_responder(&with(OCSP)));
        // `id-ad-caIssuers`: where to fetch the issuer, not its status.
        assert!(!names_ocsp_responder(&with(&[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x02])));
        assert!(!names_ocsp_responder(&certificate(|_| ())));
        assert!(!names_ocsp_responder(b"not a certificate"));
    }
}
