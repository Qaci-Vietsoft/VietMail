//! Producing a detached CMS `SignedData` with the private key held by `ports::KeyProvider`.

use cms::cert::CertificateChoices;
use cms::content_info::{CmsVersion, ContentInfo};
use cms::signed_data::{
    CertificateSet, EncapsulatedContentInfo, SignedData, SignerIdentifier, SignerInfo, SignerInfos,
};
use der::asn1::{OctetString, SetOfVec, UtcTime};
use der::{Any, Encode};
use sha2::{Digest, Sha256, Sha384};
use spki::AlgorithmIdentifierOwned;
use vietmail_core_types::{ErrorCode, UtcTimestamp};
use vietmail_ports::{KeyHandle, KeyProvider, SignatureAlgorithm};
use x509_cert::attr::{Attribute, Attributes};

use crate::cert::{self, PublicKey};
use crate::oids;

/// The user's signing identity: a key in the OS store and its certificate.
pub struct Signer<'a> {
    pub provider: &'a dyn KeyProvider,
    pub key: &'a KeyHandle,
    /// The signer's certificate (DER).
    pub certificate: &'a [u8],
    /// Intermediate certificates to ship with the signature (DER).
    pub chain: &'a [Vec<u8>],
}

fn malformed<E>(_: E) -> ErrorCode {
    ErrorCode::CryptoMalformed
}

fn attribute(oid: const_oid::ObjectIdentifier, value: Any) -> Result<Attribute, ErrorCode> {
    Ok(Attribute { oid, values: SetOfVec::try_from(vec![value]).map_err(malformed)? })
}

fn alg(oid: const_oid::ObjectIdentifier, null_params: bool) -> AlgorithmIdentifierOwned {
    AlgorithmIdentifierOwned { oid, parameters: null_params.then(Any::null) }
}

/// `SMIMECapabilities` (RFC 8551 section 2.5.2): AES-256-GCM first, then AES-CBC.
fn capabilities() -> Result<Any, ErrorCode> {
    let caps: Vec<AlgorithmIdentifierOwned> =
        [oids::AES256_GCM, oids::AES128_GCM, oids::AES256_CBC, oids::AES128_CBC].into_iter().map(|o| alg(o, false)).collect();
    Any::encode_from(&caps).map_err(malformed)
}

/// Signs `content` (the canonical CRLF bytes of the MIME entity) and returns the DER
/// `ContentInfo` of a detached `SignedData`, for the second part of a `multipart/signed`.
///
/// RSA keys sign PKCS #1 v1.5 with SHA-256; P-256 with SHA-256; P-384 with SHA-384.
///
/// # Errors
/// `crypto_weak_algorithm { rsa_key_too_short }` for a signer key below 2048 bits;
/// `crypto_unsupported { key_type }` for other keys; the provider's error when signing fails.
pub fn sign_detached(content: &[u8], signer: &Signer<'_>, now: UtcTimestamp) -> Result<Vec<u8>, ErrorCode> {
    sign_with_micalg(content, signer, now).map(|(der, _)| der)
}

/// A digest function.
type Hasher = fn(&[u8]) -> Vec<u8>;

/// [`sign_detached`], plus the `micalg` parameter naming the digest (`sha-256`, `sha-384`).
pub(crate) fn sign_with_micalg(
    content: &[u8],
    signer: &Signer<'_>,
    now: UtcTimestamp,
) -> Result<(Vec<u8>, &'static str), ErrorCode> {
    let certificate = cert::parse(signer.certificate)?;
    let (digest_oid, sig_alg, scheme, hash): (_, _, _, Hasher) = match cert::public_key(&certificate)? {
        PublicKey::Rsa(_) => {
            (oids::SHA256, alg(oids::RSA_ENCRYPTION, true), SignatureAlgorithm::RsaPkcs1Sha256, |d| Sha256::digest(d).to_vec())
        }
        PublicKey::P256(_) => {
            (oids::SHA256, alg(oids::ECDSA_WITH_SHA256, false), SignatureAlgorithm::EcdsaP256Sha256, |d| Sha256::digest(d).to_vec())
        }
        PublicKey::P384(_) => {
            (oids::SHA384, alg(oids::ECDSA_WITH_SHA384, false), SignatureAlgorithm::EcdsaP384Sha384, |d| Sha384::digest(d).to_vec())
        }
    };

    let seconds = u64::try_from(now.as_unix_seconds()).map_err(malformed)?;
    let signing_time = UtcTime::from_unix_duration(std::time::Duration::from_secs(seconds)).map_err(malformed)?;
    let signed_attrs: Attributes = SetOfVec::try_from(vec![
        attribute(oids::CONTENT_TYPE, Any::encode_from(&oids::ID_DATA).map_err(malformed)?)?,
        attribute(oids::SIGNING_TIME, Any::encode_from(&signing_time).map_err(malformed)?)?,
        attribute(oids::MESSAGE_DIGEST, Any::encode_from(&OctetString::new(hash(content)).map_err(malformed)?).map_err(malformed)?)?,
        attribute(oids::SMIME_CAPABILITIES, capabilities()?)?,
    ])
    .map_err(malformed)?;

    let to_sign = hash(&signed_attrs.to_der().map_err(malformed)?);
    let raw = signer.provider.sign_digest(signer.key, scheme, &to_sign)?;
    let signature = match scheme {
        // CMS carries ECDSA signatures DER-encoded; the provider returns r ‖ s.
        SignatureAlgorithm::EcdsaP256Sha256 => {
            p256::ecdsa::Signature::from_slice(&raw).map_err(malformed)?.to_der().as_bytes().to_vec()
        }
        SignatureAlgorithm::EcdsaP384Sha384 => {
            p384::ecdsa::Signature::from_slice(&raw).map_err(malformed)?.to_der().as_bytes().to_vec()
        }
        _ => raw,
    };

    let signer_info = SignerInfo {
        version: CmsVersion::V1,
        sid: SignerIdentifier::IssuerAndSerialNumber(cert::issuer_and_serial(&certificate)),
        digest_alg: alg(digest_oid, false),
        signed_attrs: Some(signed_attrs),
        signature_algorithm: sig_alg,
        signature: OctetString::new(signature).map_err(malformed)?,
        unsigned_attrs: None,
    };
    let mut certs = vec![CertificateChoices::Certificate(certificate)];
    for der in signer.chain {
        certs.push(CertificateChoices::Certificate(cert::parse(der)?));
    }
    let signed_data = SignedData {
        version: CmsVersion::V1,
        digest_algorithms: SetOfVec::try_from(vec![alg(digest_oid, false)]).map_err(malformed)?,
        encap_content_info: EncapsulatedContentInfo { econtent_type: oids::ID_DATA, econtent: None },
        certificates: Some(CertificateSet(SetOfVec::try_from(certs).map_err(malformed)?)),
        crls: None,
        signer_infos: SignerInfos(SetOfVec::try_from(vec![signer_info]).map_err(malformed)?),
    };
    let der = ContentInfo { content_type: oids::ID_SIGNED_DATA, content: Any::encode_from(&signed_data).map_err(malformed)? }
        .to_der()
        .map_err(malformed)?;
    Ok((der, if digest_oid == oids::SHA384 { "sha-384" } else { "sha-256" }))
}
