//! The unified signature verdict for S/MIME and OpenPGP (design §10).

use serde::{Deserialize, Serialize};

/// One of exactly four outcomes, whatever the technology.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SignatureStatus {
    /// Intact, whole-message coverage, trusted chain / confirmed key, valid at signing time,
    /// signer matches `From`.
    Verified,
    /// Intact, but the signer is not trusted (unconfirmed OpenPGP key, chain not anchored).
    ValidUntrustedSigner,
    /// The signed content was altered after signing.
    Tampered,
    /// No verdict could be reached.
    Unverifiable { reason: UnverifiableReason },
}

/// Why a signature could not be judged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnverifiableReason {
    WeakAlgorithm,
    CertificateExpired,
    SignerMismatchesFrom,
    UntrustedChain,
    MissingSignerKey,
    Malformed,
}

/// How much of the displayed content the signature covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignatureCoverage {
    Whole,
    Partial,
}

/// The full verdict handed to frontends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureReport {
    pub status: SignatureStatus,
    /// Whether revocation (CRL/OCSP) was really checked; `false` when offline, never faked.
    pub revocation_checked: bool,
    pub coverage: SignatureCoverage,
}

impl SignatureReport {
    /// Builds a report, downgrading `Verified` to `ValidUntrustedSigner` when coverage is only
    /// partial: `Verified` is reserved for whole-content signatures.
    #[must_use]
    pub fn new(status: SignatureStatus, revocation_checked: bool, coverage: SignatureCoverage) -> Self {
        let status = match (status, coverage) {
            (SignatureStatus::Verified, SignatureCoverage::Partial) => SignatureStatus::ValidUntrustedSigner,
            (s, _) => s,
        };
        Self { status, revocation_checked, coverage }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_coverage_is_never_verified() {
        let r = SignatureReport::new(SignatureStatus::Verified, true, SignatureCoverage::Partial);
        assert_eq!(r.status, SignatureStatus::ValidUntrustedSigner);
        let r = SignatureReport::new(SignatureStatus::Verified, false, SignatureCoverage::Whole);
        assert_eq!(r.status, SignatureStatus::Verified);
        assert!(!r.revocation_checked);
    }
}
