//! Verifying CMS `SignedData` (detached `multipart/signed` and opaque `application/pkcs7-mime`).
//!
//! The verdict is the unified [`SignatureReport`]. Order of the checks:
//! 1. structure, then the signer certificate (absent → `Unverifiable { missing_signer_key }`);
//! 2. algorithm policy: MD5 / SHA-1 digests or signatures and RSA < 2048 bits are refused with
//!    `crypto_weak_algorithm` (no verdict at all is given on a weak signature);
//! 3. integrity: `messageDigest` and the signature itself (failure → `Tampered`);
//! 4. validity at the signing time, `From` address, and the OS chain with the Email Protection
//!    EKU (`ports::CertChainVerifier`). Only a trusted chain gives `Verified`, and only with
//!    whole-message coverage.

use cms::cert::CertificateChoices;
use cms::content_info::ContentInfo;
use cms::signed_data::{SignedData, SignerIdentifier, SignerInfo};
use const_oid::ObjectIdentifier;
use der::asn1::OctetString;
use der::{Any, Decode, Encode};
use rsa::Pkcs1v15Sign;
use sha2::{Digest, Sha256, Sha384, Sha512};
use vietmail_core_types::{
    CryptoAlgorithm, CryptoFeature, EmailAddress, ErrorCode, SignatureCoverage, SignatureReport, SignatureStatus,
    UnverifiableReason, UtcTimestamp,
};
use vietmail_ports::{CertChainVerifier, ChainFailure, RevocationMode};
use x509_cert::Certificate;
use x509_cert::attr::Attribute;

use crate::cert::{self, PublicKey};
use crate::{ber, oids};

/// What the verifier needs besides the signature.
pub struct VerifyContext<'a> {
    /// The message's `From` addresses: the signer certificate must vouch for one of them.
    pub from: &'a [EmailAddress],
    pub now: UtcTimestamp,
    pub revocation: RevocationMode,
    pub chain: &'a dyn CertChainVerifier,
    /// Whether the signed part is everything the reader sees.
    pub coverage: SignatureCoverage,
}

/// Content-encryption algorithms the signer announced in `SMIMECapabilities`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// AES-GCM (`AuthEnvelopedData`, RFC 5083 / 5084) is accepted by the signer's client.
    pub aes_gcm: bool,
}

/// The outcome of a verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verification {
    pub report: SignatureReport,
    /// The signer's certificate (DER), when the signature names one that is present. Collect it
    /// for encrypting to this sender only when the signature is intact.
    pub signer_certificate: Option<Vec<u8>>,
    pub capabilities: Capabilities,
    /// Opaque signed-data only: the encapsulated MIME entity.
    pub content: Option<Vec<u8>>,
}

impl Verification {
    /// The signature is intact (whatever the trust): the certificate may be collected.
    #[must_use]
    pub fn is_intact(&self) -> bool {
        matches!(self.report.status, SignatureStatus::Verified | SignatureStatus::ValidUntrustedSigner)
            || matches!(
                self.report.status,
                SignatureStatus::Unverifiable {
                    reason: UnverifiableReason::CertificateExpired
                        | UnverifiableReason::SignerMismatchesFrom
                        | UnverifiableReason::UntrustedChain
                }
            )
    }
}

/// Verifies a detached signature (`application/pkcs7-signature`) over `content`, the exact
/// bytes of the first part of a `multipart/signed`.
///
/// # Errors
/// `crypto_malformed` for undecodable input; `crypto_weak_algorithm` for MD5, SHA-1 or RSA
/// below 2048 bits; `crypto_unsupported` for unknown algorithms or key types.
pub fn verify_detached(content: &[u8], signature: &[u8], ctx: &VerifyContext<'_>) -> Result<Verification, ErrorCode> {
    verify(signature, Some(content), ctx)
}

/// Verifies opaque signed-data (`application/pkcs7-mime; smime-type=signed-data`) and returns
/// the encapsulated entity in [`Verification::content`].
///
/// # Errors
/// As [`verify_detached`].
pub fn verify_opaque(der: &[u8], ctx: &VerifyContext<'_>) -> Result<Verification, ErrorCode> {
    verify(der, None, ctx)
}

#[derive(Clone, Copy)]
enum DigestAlg {
    Sha256,
    Sha384,
    Sha512,
}

impl DigestAlg {
    fn from_oid(oid: &ObjectIdentifier) -> Result<Self, ErrorCode> {
        match *oid {
            oids::SHA256 => Ok(Self::Sha256),
            oids::SHA384 => Ok(Self::Sha384),
            oids::SHA512 => Ok(Self::Sha512),
            oids::MD5 => Err(ErrorCode::CryptoWeakAlgorithm { algorithm: CryptoAlgorithm::Md5 }),
            oids::SHA1 => Err(ErrorCode::CryptoWeakAlgorithm { algorithm: CryptoAlgorithm::Sha1 }),
            _ => Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::Algorithm }),
        }
    }

    fn digest(self, data: &[u8]) -> Vec<u8> {
        match self {
            Self::Sha256 => Sha256::digest(data).to_vec(),
            Self::Sha384 => Sha384::digest(data).to_vec(),
            Self::Sha512 => Sha512::digest(data).to_vec(),
        }
    }

    fn pkcs1(self) -> Pkcs1v15Sign {
        match self {
            Self::Sha256 => Pkcs1v15Sign::new::<Sha256>(),
            Self::Sha384 => Pkcs1v15Sign::new::<Sha384>(),
            Self::Sha512 => Pkcs1v15Sign::new::<Sha512>(),
        }
    }
}

/// Refuses weak signature algorithms; the key type itself is checked against the certificate.
fn check_signature_algorithm(oid: &ObjectIdentifier) -> Result<(), ErrorCode> {
    match *oid {
        oids::MD2_WITH_RSA | oids::MD5_WITH_RSA => {
            Err(ErrorCode::CryptoWeakAlgorithm { algorithm: CryptoAlgorithm::Md5 })
        }
        oids::SHA1_WITH_RSA | oids::ECDSA_WITH_SHA1 => {
            Err(ErrorCode::CryptoWeakAlgorithm { algorithm: CryptoAlgorithm::Sha1 })
        }
        oids::RSA_ENCRYPTION
        | oids::SHA256_WITH_RSA
        | oids::SHA384_WITH_RSA
        | oids::SHA512_WITH_RSA
        | oids::EC_PUBLIC_KEY
        | oids::ECDSA_WITH_SHA256
        | oids::ECDSA_WITH_SHA384
        | oids::ECDSA_WITH_SHA512 => Ok(()),
        _ => Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::Algorithm }),
    }
}

fn attribute(si: &SignerInfo, oid: ObjectIdentifier) -> Option<&Any> {
    si.signed_attrs.as_ref()?.iter().find(|a: &&Attribute| a.oid == oid)?.values.iter().next()
}

#[derive(der::Sequence)]
struct SmimeCapability {
    id: ObjectIdentifier,
    params: Option<Any>,
}

fn capabilities(si: &SignerInfo) -> Capabilities {
    let caps = attribute(si, oids::SMIME_CAPABILITIES)
        .and_then(|v| v.decode_as::<Vec<SmimeCapability>>().ok())
        .unwrap_or_default();
    Capabilities {
        aes_gcm: caps.iter().any(|c| [oids::AES128_GCM, oids::AES192_GCM, oids::AES256_GCM].contains(&c.id)),
    }
}

fn signing_time(si: &SignerInfo) -> Option<UtcTimestamp> {
    let t = x509_cert::time::Time::from_der(&attribute(si, oids::SIGNING_TIME)?.to_der().ok()?).ok()?;
    i64::try_from(t.to_unix_duration().as_secs()).ok().map(UtcTimestamp::from_unix_seconds)
}

fn signature_valid(key: &PublicKey, alg: DigestAlg, digest: &[u8], signature: &[u8]) -> bool {
    use p256::ecdsa::signature::hazmat::PrehashVerifier;
    match key {
        PublicKey::Rsa(k) => k.verify(alg.pkcs1(), digest, signature).is_ok(),
        PublicKey::P256(k) => {
            p256::ecdsa::Signature::from_der(signature).is_ok_and(|s| k.verify_prehash(digest, &s).is_ok())
        }
        PublicKey::P384(k) => {
            p384::ecdsa::Signature::from_der(signature).is_ok_and(|s| k.verify_prehash(digest, &s).is_ok())
        }
    }
}

/// `messageDigest` and signature checks over one candidate encoding of the content.
fn intact(si: &SignerInfo, key: &PublicKey, alg: DigestAlg, content: &[u8]) -> Result<bool, ErrorCode> {
    let content_digest = alg.digest(content);
    let signed = match &si.signed_attrs {
        Some(attrs) => {
            let md = attribute(si, oids::MESSAGE_DIGEST)
                .and_then(|v| v.decode_as::<OctetString>().ok())
                .ok_or(ErrorCode::CryptoMalformed)?;
            if md.as_bytes() != content_digest.as_slice() {
                return Ok(false);
            }
            // The signature covers the DER SET OF the attributes (RFC 5652 section 5.4).
            alg.digest(&attrs.to_der().map_err(|_| ErrorCode::CryptoMalformed)?)
        }
        None => content_digest,
    };
    Ok(signature_valid(key, alg, &signed, si.signature.as_bytes()))
}

/// Bare LF → CRLF (a copy whose line ends were rewritten after signing).
fn canonical_crlf(content: &[u8]) -> Option<Vec<u8>> {
    let has_bare_lf = content.iter().enumerate().any(|(i, b)| *b == b'\n' && (i == 0 || content.get(i - 1) != Some(&b'\r')));
    has_bare_lf.then(|| {
        let mut out = Vec::with_capacity(content.len() + content.len() / 32);
        let mut prev = 0u8;
        for &b in content {
            if b == b'\n' && prev != b'\r' {
                out.push(b'\r');
            }
            out.push(b);
            prev = b;
        }
        out
    })
}

fn report(status: SignatureStatus, revocation_checked: bool, ctx: &VerifyContext<'_>) -> SignatureReport {
    SignatureReport::new(status, revocation_checked, ctx.coverage)
}

fn unverifiable(reason: UnverifiableReason) -> SignatureStatus {
    SignatureStatus::Unverifiable { reason }
}

fn verify(der_in: &[u8], detached: Option<&[u8]>, ctx: &VerifyContext<'_>) -> Result<Verification, ErrorCode> {
    let malformed = |_| ErrorCode::CryptoMalformed;
    let der = ber::to_der(der_in)?;
    let ci = ContentInfo::from_der(&der).map_err(malformed)?;
    if ci.content_type != oids::ID_SIGNED_DATA {
        return Err(ErrorCode::CryptoMalformed);
    }
    let sd: SignedData = ci.content.decode_as().map_err(malformed)?;
    let econtent = match &sd.encap_content_info.econtent {
        Some(any) => Some(any.decode_as::<OctetString>().map_err(malformed)?.into_bytes()),
        None => None,
    };
    let content: &[u8] = match (detached, &econtent) {
        (Some(c), _) => c,
        (None, Some(e)) => e,
        (None, None) => return Err(ErrorCode::CryptoMalformed),
    };
    let certs: Vec<&Certificate> = sd
        .certificates
        .iter()
        .flat_map(|set| set.0.iter())
        .filter_map(|c| match c {
            CertificateChoices::Certificate(c) => Some(c),
            CertificateChoices::Other(_) => None,
        })
        .collect();
    let si = sd.signer_infos.0.iter().next().ok_or(ErrorCode::CryptoMalformed)?;
    let capabilities = capabilities(si);
    let signer = certs.iter().copied().find(|c| match &si.sid {
        SignerIdentifier::IssuerAndSerialNumber(ias) => cert::is_named_by(c, ias),
        SignerIdentifier::SubjectKeyIdentifier(ski) => cert::subject_key_id(c).as_deref() == Some(ski.0.as_bytes()),
    });
    let mut out = Verification {
        report: report(unverifiable(UnverifiableReason::MissingSignerKey), false, ctx),
        signer_certificate: None,
        capabilities,
        content: econtent.clone(),
    };
    let Some(signer) = signer else {
        return Ok(out);
    };
    let signer_der = signer.to_der().map_err(malformed)?;
    out.signer_certificate = Some(signer_der.clone());

    let alg = DigestAlg::from_oid(&si.digest_alg.oid)?;
    check_signature_algorithm(&si.signature_algorithm.oid)?;
    let key = cert::public_key(signer)?;

    let mut ok = intact(si, &key, alg, content)?;
    if !ok && detached.is_some()
        && let Some(canonical) = canonical_crlf(content)
    {
        ok = intact(si, &key, alg, &canonical)?;
    }
    if !ok {
        out.report = report(SignatureStatus::Tampered, false, ctx);
        return Ok(out);
    }

    // Validity at the signing time the signer claims, unless that claim lies in the future.
    let at = signing_time(si).filter(|t| *t <= ctx.now).unwrap_or(ctx.now);
    let (not_before, not_after) = cert::validity(signer);
    if at < not_before || at > not_after {
        out.report = report(unverifiable(UnverifiableReason::CertificateExpired), false, ctx);
        return Ok(out);
    }
    let vouched = cert::emails(signer);
    if !ctx.from.iter().any(|f| vouched.contains(&f.addr.to_ascii_lowercase())) {
        out.report = report(unverifiable(UnverifiableReason::SignerMismatchesFrom), false, ctx);
        return Ok(out);
    }
    if !cert::has_email_protection(signer)? {
        out.report = report(unverifiable(UnverifiableReason::UntrustedChain), false, ctx);
        return Ok(out);
    }
    let intermediates: Vec<Vec<u8>> =
        certs.iter().filter(|c| !std::ptr::eq(**c, signer)).filter_map(|c| c.to_der().ok()).collect();
    out.report = match ctx.chain.verify_email_protection(&signer_der, &intermediates, at, ctx.revocation) {
        Ok(v) if v.trusted => report(SignatureStatus::Verified, v.revocation_checked, ctx),
        Ok(v) => {
            let status = match v.failure {
                None | Some(ChainFailure::UntrustedRoot) => SignatureStatus::ValidUntrustedSigner,
                Some(ChainFailure::Expired) => unverifiable(UnverifiableReason::CertificateExpired),
                Some(ChainFailure::Revoked | ChainFailure::MissingEmailProtectionEku | ChainFailure::Malformed) => {
                    unverifiable(UnverifiableReason::UntrustedChain)
                }
            };
            report(status, v.revocation_checked, ctx)
        }
        Err(_) => report(unverifiable(UnverifiableReason::UntrustedChain), false, ctx),
    };
    Ok(out)
}
