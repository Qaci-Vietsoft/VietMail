//! X.509 certificate reading: addresses, validity, public key and policy checks.

use cms::cert::IssuerAndSerialNumber;
use der::asn1::Ia5String;
use der::{Decode, DecodePem, Encode};
use rsa::RsaPublicKey;
use rsa::pkcs1::DecodeRsaPublicKey;
use rsa::traits::PublicKeyParts;
use sha2::{Digest, Sha256};
use vietmail_core_types::{CryptoAlgorithm, CryptoFeature, ErrorCode, UtcTimestamp};
use vietmail_ports::CertMetadata;
use x509_cert::Certificate;
use x509_cert::ext::pkix::{BasicConstraints, ExtendedKeyUsage, KeyUsage, SubjectAltName};
use x509_cert::ext::pkix::name::GeneralName;

use crate::oids;

/// Smallest RSA modulus accepted for signing, verifying and encrypting.
pub const MIN_RSA_BITS: usize = 2048;

/// What the Core keeps about a certificate (never a private key).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificateInfo {
    pub metadata: CertMetadata,
    /// Lower-case addresses from `subjectAltName` `rfc822Name` and the subject `emailAddress`.
    pub emails: Vec<String>,
}

/// Reads the public metadata and addresses of a DER certificate.
///
/// # Errors
/// `crypto_malformed` when the bytes are not an X.509 certificate.
pub fn certificate_info(der: &[u8]) -> Result<CertificateInfo, ErrorCode> {
    let cert = parse(der)?;
    let (not_before, not_after) = validity(&cert);
    Ok(CertificateInfo {
        metadata: CertMetadata {
            subject: cert.tbs_certificate.subject.to_string(),
            fingerprint_sha256: hex(&Sha256::digest(der)),
            not_before,
            not_after,
        },
        emails: emails(&cert),
    })
}

/// Splits unordered XML KeyInfo certificates into one signer and its supplied CA certificates.
///
/// # Errors
/// `crypto_malformed` if the set has malformed DER, multiple end entities, or no signing leaf.
pub fn document_signer_chain(mut certificates: Vec<Vec<u8>>) -> Result<(Vec<u8>, Vec<Vec<u8>>), ErrorCode> {
    certificates.sort_unstable();
    certificates.dedup();
    let mut signer = None;
    for (index, der) in certificates.iter().enumerate() {
        let cert = parse(der)?;
        let tbs = &cert.tbs_certificate;
        let constraints = tbs.get::<BasicConstraints>().map_err(|_| ErrorCode::CryptoMalformed)?;
        if constraints.is_some_and(|(_, constraints)| constraints.ca) {
            continue;
        }
        let usage = tbs.get::<KeyUsage>().map_err(|_| ErrorCode::CryptoMalformed)?;
        if signer.is_some() || usage.is_some_and(|(_, usage)| !usage.digital_signature() && !usage.non_repudiation()) {
            return Err(ErrorCode::CryptoMalformed);
        }
        signer = Some(index);
    }
    let signer = certificates.remove(signer.ok_or(ErrorCode::CryptoMalformed)?);
    Ok((signer, certificates))
}

/// Parses one PEM or DER trust anchor and returns its DER encoding. The anchor must be a
/// self-issued CA certificate. The platform chain engine validates the chain signatures.
///
/// # Errors
/// `crypto_malformed` for an invalid certificate or a certificate that cannot serve as a root CA.
pub fn root_anchor_der(bytes: &[u8]) -> Result<Vec<u8>, ErrorCode> {
    let bytes = bytes.trim_ascii_start();
    let cert = if bytes.starts_with(b"-----BEGIN CERTIFICATE-----") {
        Certificate::from_pem(bytes.trim_ascii_end()).map_err(|_| ErrorCode::CryptoMalformed)?
    } else {
        parse(bytes)?
    };
    let tbs = &cert.tbs_certificate;
    let constraints = tbs.get::<BasicConstraints>().map_err(|_| ErrorCode::CryptoMalformed)?;
    let usage = tbs.get::<KeyUsage>().map_err(|_| ErrorCode::CryptoMalformed)?;
    if tbs.issuer != tbs.subject
        || !constraints.is_some_and(|(_, ca)| ca.ca)
        || usage.is_some_and(|(_, usage)| !usage.key_cert_sign())
    {
        return Err(ErrorCode::CryptoMalformed);
    }
    cert.to_der().map_err(|_| ErrorCode::CryptoMalformed)
}

/// Whether a DER leaf explicitly includes the Email Protection extended key usage.
///
/// # Errors
/// `crypto_malformed` for an invalid certificate or EKU extension.
pub fn certificate_has_email_protection(der: &[u8]) -> Result<bool, ErrorCode> {
    has_email_protection(&parse(der)?)
}

pub(crate) fn has_email_protection(cert: &Certificate) -> Result<bool, ErrorCode> {
    const EMAIL_PROTECTION: const_oid::ObjectIdentifier = const_oid::ObjectIdentifier::new_unwrap("1.3.6.1.5.5.7.3.4");
    let usage = cert.tbs_certificate.get::<ExtendedKeyUsage>().map_err(|_| ErrorCode::CryptoMalformed)?;
    Ok(usage.is_some_and(|(_, eku)| eku.0.contains(&EMAIL_PROTECTION)))
}

pub(crate) fn parse(der: &[u8]) -> Result<Certificate, ErrorCode> {
    Certificate::from_der(der).map_err(|_| ErrorCode::CryptoMalformed)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

pub(crate) fn validity(cert: &Certificate) -> (UtcTimestamp, UtcTimestamp) {
    let v = &cert.tbs_certificate.validity;
    let secs = |t: &x509_cert::time::Time| i64::try_from(t.to_unix_duration().as_secs()).unwrap_or(i64::MAX);
    (UtcTimestamp::from_unix_seconds(secs(&v.not_before)), UtcTimestamp::from_unix_seconds(secs(&v.not_after)))
}

/// Every e-mail address the certificate vouches for, lower-cased.
pub(crate) fn emails(cert: &Certificate) -> Vec<String> {
    let mut out = Vec::new();
    for ext in cert.tbs_certificate.extensions.iter().flatten() {
        if ext.extn_id != oids::SUBJECT_ALT_NAME {
            continue;
        }
        if let Ok(san) = SubjectAltName::from_der(ext.extn_value.as_bytes()) {
            for name in san.0 {
                if let GeneralName::Rfc822Name(addr) = name {
                    out.push(addr.to_string().to_ascii_lowercase());
                }
            }
        }
    }
    for rdn in cert.tbs_certificate.subject.0.iter() {
        for atv in rdn.0.iter() {
            if atv.oid == oids::EMAIL_ADDRESS_ATTR
                && let Ok(addr) = atv.value.decode_as::<Ia5String>()
            {
                out.push(addr.to_string().to_ascii_lowercase());
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

pub(crate) fn subject_key_id(cert: &Certificate) -> Option<Vec<u8>> {
    let ext = cert.tbs_certificate.extensions.iter().flatten().find(|e| e.extn_id == oids::SUBJECT_KEY_IDENTIFIER)?;
    der::asn1::OctetString::from_der(ext.extn_value.as_bytes()).ok().map(|o| o.as_bytes().to_vec())
}

pub(crate) fn issuer_and_serial(cert: &Certificate) -> IssuerAndSerialNumber {
    IssuerAndSerialNumber {
        issuer: cert.tbs_certificate.issuer.clone(),
        serial_number: cert.tbs_certificate.serial_number.clone(),
    }
}

/// Whether `ias` names this certificate (compared on the DER encodings).
pub(crate) fn is_named_by(cert: &Certificate, ias: &IssuerAndSerialNumber) -> bool {
    cert.tbs_certificate.serial_number == ias.serial_number
        && cert.tbs_certificate.issuer.to_der().ok() == ias.issuer.to_der().ok()
}

/// A certificate's public key, already checked against the size policy.
pub(crate) enum PublicKey {
    Rsa(RsaPublicKey),
    P256(p256::ecdsa::VerifyingKey),
    P384(p384::ecdsa::VerifyingKey),
}

/// Reads the subject public key.
///
/// # Errors
/// `crypto_weak_algorithm { rsa_key_too_short }` below 2048 bits; `crypto_unsupported` for
/// other key types; `crypto_malformed` for undecodable keys.
pub(crate) fn public_key(cert: &Certificate) -> Result<PublicKey, ErrorCode> {
    let spki = &cert.tbs_certificate.subject_public_key_info;
    let key_bytes = spki.subject_public_key.as_bytes().ok_or(ErrorCode::CryptoMalformed)?;
    if spki.algorithm.oid == oids::RSA_ENCRYPTION {
        let key = RsaPublicKey::from_pkcs1_der(key_bytes).map_err(|_| ErrorCode::CryptoMalformed)?;
        if key.n().bits() < MIN_RSA_BITS {
            return Err(ErrorCode::CryptoWeakAlgorithm { algorithm: CryptoAlgorithm::RsaKeyTooShort });
        }
        return Ok(PublicKey::Rsa(key));
    }
    if spki.algorithm.oid == oids::EC_PUBLIC_KEY {
        let curve = spki
            .algorithm
            .parameters
            .as_ref()
            .and_then(|p| p.decode_as::<const_oid::ObjectIdentifier>().ok())
            .ok_or(ErrorCode::CryptoMalformed)?;
        if curve == oids::SECP256R1 {
            return p256::ecdsa::VerifyingKey::from_sec1_bytes(key_bytes)
                .map(PublicKey::P256)
                .map_err(|_| ErrorCode::CryptoMalformed);
        }
        if curve == oids::SECP384R1 {
            return p384::ecdsa::VerifyingKey::from_sec1_bytes(key_bytes)
                .map(PublicKey::P384)
                .map_err(|_| ErrorCode::CryptoMalformed);
        }
    }
    Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::KeyType })
}
