//! What the codes of the Security framework mean for VietMail: the verdict on a chain and the
//! user action behind a failed key operation.

use vietmail_core_types::{ErrorCode, KeyTokenIssue};
use vietmail_ports::{ChainFailure, ChainVerdict};

pub const CREATE_CHAIN_FAILED: i32 = -25318;
pub const INVALID_EXTENDED_KEY_USAGE: i32 = -67609;
pub const TRUST_SETTING_DENY: i32 = -67654;
pub const CERTIFICATE_EXPIRED: i32 = -67818;
pub const CERTIFICATE_NOT_VALID_YET: i32 = -67819;
pub const CERTIFICATE_REVOKED: i32 = -67820;
pub const CERTIFICATE_SUSPENDED: i32 = -67821;
pub const NOT_TRUSTED: i32 = -67843;

const USER_CANCELED: i32 = -128;
const AUTH_FAILED: i32 = -25293;
const INTERACTION_NOT_ALLOWED: i32 = -25308;
const INTERACTION_REQUIRED: i32 = -25315;
/// `CSSMERR_CSP_USER_CANCELED` and `CSSMERR_CSP_NO_USER_INTERACTION`, which the file keychain
/// still returns.
const CSP_USER_CANCELED: i32 = 0x8001_08E1_u32 as i32;
const CSP_NO_USER_INTERACTION: i32 = 0x8001_08E0_u32 as i32;

/// What an evaluation showed. macOS names only the gravest problem of a chain, so the others that
/// decide the verdict are looked up in the chain itself.
#[derive(Debug, Clone, Copy, Default)]
pub struct ChainFacts {
    /// The status `SecTrust` failed with; `None` when it trusts the chain.
    pub error: Option<i32>,
    /// Certificates in the chain, the leaf and the root included.
    pub elements: usize,
    /// Some certificate of the chain could not be read.
    pub unreadable: bool,
    /// Some certificate is outside its validity at the evaluation time.
    pub expired: bool,
    /// Some issuer may not issue for email protection.
    pub usage_excluded: bool,
    /// The chain ends in a root that may anchor it.
    pub anchored: bool,
    /// macOS reports that the revocation status was obtained.
    pub revocation_checked: bool,
    /// macOS reports why a certificate was revoked: the answer came from a revocation check and
    /// not from a list of blocked certificates.
    pub revocation_reason: bool,
    /// Every intermediate names an OCSP responder. macOS leaves out the ones that do not and still
    /// reports the chain as checked.
    pub responders_known: bool,
}

/// The verdict, with the failures in the order the Windows adapter gives them.
pub fn chain_verdict(facts: &ChainFacts) -> ChainVerdict {
    let error = facts.error;
    let failure = if matches!(error, Some(CERTIFICATE_REVOKED | CERTIFICATE_SUSPENDED)) {
        Some(ChainFailure::Revoked)
    } else if facts.unreadable || error == Some(TRUST_SETTING_DENY) {
        Some(ChainFailure::Malformed)
    } else if facts.expired || matches!(error, Some(CERTIFICATE_EXPIRED | CERTIFICATE_NOT_VALID_YET)) {
        Some(ChainFailure::Expired)
    } else if facts.usage_excluded || error == Some(INVALID_EXTENDED_KEY_USAGE) {
        Some(ChainFailure::MissingEmailProtectionEku)
    } else if matches!(error, Some(NOT_TRUSTED | CREATE_CHAIN_FAILED)) || (error.is_none() && !facts.anchored) {
        Some(ChainFailure::UntrustedRoot)
    } else if error.is_some() {
        Some(ChainFailure::Malformed)
    } else {
        None
    };
    let revocation_checked = match failure {
        None => facts.revocation_checked && facts.responders_known && facts.elements >= 2,
        Some(ChainFailure::Revoked) => facts.revocation_checked || facts.revocation_reason,
        Some(_) => false,
    };
    ChainVerdict { trusted: failure.is_none(), revocation_checked, failure }
}

/// A verdict reached before any chain was built.
pub fn untrusted(failure: ChainFailure) -> ChainVerdict {
    ChainVerdict { trusted: false, revocation_checked: false, failure: Some(failure) }
}

/// The user action behind the failure `code` of the error domain `domain`, else `fallback`.
pub fn key_operation_error(domain: &str, code: i64, fallback: ErrorCode) -> ErrorCode {
    let issue = match domain {
        "NSOSStatusErrorDomain" => match i32::try_from(code) {
            Ok(USER_CANCELED | CSP_USER_CANCELED) => KeyTokenIssue::Cancelled,
            Ok(INTERACTION_NOT_ALLOWED | INTERACTION_REQUIRED | CSP_NO_USER_INTERACTION) => KeyTokenIssue::PinRequired,
            Ok(AUTH_FAILED) => KeyTokenIssue::PinRejected,
            _ => return fallback,
        },
        // `TKError`: smart cards and USB tokens.
        "CryptoTokenKit" => match code {
            -2 | -6 | -7 => KeyTokenIssue::DeviceUnavailable,
            -4 => KeyTokenIssue::Cancelled,
            -5 => KeyTokenIssue::PinRejected,
            -9 => KeyTokenIssue::PinRequired,
            _ => return fallback,
        },
        // `LAError`: Touch ID and the password sheet.
        "com.apple.LocalAuthentication" => match code {
            -2 | -4 | -9 => KeyTokenIssue::Cancelled,
            -1 => KeyTokenIssue::PinRejected,
            -1004 => KeyTokenIssue::PinRequired,
            _ => return fallback,
        },
        _ => return fallback,
    };
    ErrorCode::CryptoToken { issue }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const CHECKED: ChainFacts = ChainFacts {
        error: None,
        elements: 3,
        unreadable: false,
        expired: false,
        usage_excluded: false,
        anchored: true,
        revocation_checked: true,
        revocation_reason: false,
        responders_known: true,
    };

    #[test]
    fn revocation_is_reported_checked_only_when_it_really_was() {
        assert_eq!(chain_verdict(&CHECKED), ChainVerdict { trusted: true, revocation_checked: true, failure: None });
        for facts in [
            ChainFacts { revocation_checked: false, ..CHECKED },
            ChainFacts { responders_known: false, ..CHECKED },
            ChainFacts { elements: 1, ..CHECKED },
        ] {
            let v = chain_verdict(&facts);
            assert!(v.trusted && !v.revocation_checked, "{facts:?}");
        }
        let revoked = ChainFacts { error: Some(CERTIFICATE_REVOKED), revocation_checked: false, ..CHECKED };
        let v = chain_verdict(&revoked);
        assert_eq!((v.trusted, v.revocation_checked, v.failure), (false, false, Some(ChainFailure::Revoked)), "a blocked certificate");
        let v = chain_verdict(&ChainFacts { revocation_reason: true, ..revoked });
        assert_eq!((v.trusted, v.revocation_checked, v.failure), (false, true, Some(ChainFailure::Revoked)));
    }

    #[test]
    fn failures_have_the_same_order_as_on_windows() {
        let all = ChainFacts { unreadable: true, expired: true, usage_excluded: true, anchored: false, ..CHECKED };
        let failure = |facts: ChainFacts| {
            let v = chain_verdict(&facts);
            assert!(!v.trusted && (v.failure == Some(ChainFailure::Revoked) || !v.revocation_checked), "{facts:?}");
            v.failure.unwrap()
        };
        assert_eq!(failure(ChainFacts { error: Some(CERTIFICATE_REVOKED), ..all }), ChainFailure::Revoked);
        assert_eq!(failure(ChainFacts { error: Some(NOT_TRUSTED), ..all }), ChainFailure::Malformed);
        assert_eq!(failure(ChainFacts { error: Some(NOT_TRUSTED), unreadable: false, ..all }), ChainFailure::Expired);
        let usage = ChainFacts { unreadable: false, expired: false, ..all };
        assert_eq!(failure(ChainFacts { error: Some(CREATE_CHAIN_FAILED), ..usage }), ChainFailure::MissingEmailProtectionEku);
        assert_eq!(failure(ChainFacts { usage_excluded: false, ..usage }), ChainFailure::UntrustedRoot);
        for (error, expected) in [
            (CERTIFICATE_EXPIRED, ChainFailure::Expired),
            (CERTIFICATE_NOT_VALID_YET, ChainFailure::Expired),
            (INVALID_EXTENDED_KEY_USAGE, ChainFailure::MissingEmailProtectionEku),
            (NOT_TRUSTED, ChainFailure::UntrustedRoot),
            (CREATE_CHAIN_FAILED, ChainFailure::UntrustedRoot),
            (TRUST_SETTING_DENY, ChainFailure::Malformed),
            // Anything VietMail does not know is still a failure.
            (-1, ChainFailure::Malformed),
        ] {
            assert_eq!(failure(ChainFacts { error: Some(error), ..CHECKED }), expected, "{error}");
        }
    }

    #[test]
    fn token_and_prompt_errors_keep_the_user_action() {
        for (domain, code, issue) in [
            ("NSOSStatusErrorDomain", -128, KeyTokenIssue::Cancelled),
            ("NSOSStatusErrorDomain", i64::from(CSP_USER_CANCELED), KeyTokenIssue::Cancelled),
            ("NSOSStatusErrorDomain", -25308, KeyTokenIssue::PinRequired),
            ("NSOSStatusErrorDomain", -25293, KeyTokenIssue::PinRejected),
            ("CryptoTokenKit", -7, KeyTokenIssue::DeviceUnavailable),
            ("CryptoTokenKit", -4, KeyTokenIssue::Cancelled),
            ("CryptoTokenKit", -5, KeyTokenIssue::PinRejected),
            ("com.apple.LocalAuthentication", -2, KeyTokenIssue::Cancelled),
        ] {
            assert_eq!(key_operation_error(domain, code, ErrorCode::CryptoDecryptionFailed), ErrorCode::CryptoToken { issue });
        }
        for (domain, code) in [("NSOSStatusErrorDomain", -50), ("CryptoTokenKit", -1), ("elsewhere", -128)] {
            assert_eq!(key_operation_error(domain, code, ErrorCode::CryptoDecryptionFailed), ErrorCode::CryptoDecryptionFailed);
        }
    }
}
