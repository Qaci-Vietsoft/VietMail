//! Chain evaluation with `SecTrust`.
#![allow(unsafe_code)]

use std::ptr;

use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::date::CFDate;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::error::{CFError, CFErrorRef};
use core_foundation::string::{CFString, CFStringRef};
use security_framework::certificate::SecCertificate;
use security_framework::policy::{RevocationPolicy, SecPolicy};
use security_framework::trust::SecTrust;
use security_framework_sys::base::SecPolicyRef;
use security_framework_sys::certificate::kSecPolicyAppleSMIME;
use security_framework_sys::trust::{SecTrustEvaluateWithError, SecTrustRef};
use vietmail_core_types::{ErrorCode, UtcTimestamp};
use vietmail_ports::{ChainVerdict, RevocationMode};

use super::verdict::{ChainFacts, chain_verdict};
use super::{cert_store, der};

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecTrustRevocationChecked: CFStringRef;
    static kSecTrustRevocationReason: CFStringRef;
    fn SecPolicyCreateWithProperties(identifier: CFStringRef, properties: CFDictionaryRef) -> SecPolicyRef;
    fn SecTrustCopyResult(trust: SecTrustRef) -> CFDictionaryRef;
}

/// Seconds between the Unix epoch and the Core Foundation one (2001-01-01).
const CF_EPOCH: i64 = 978_307_200;

/// One question to `SecTrust`.
pub struct Query<'a> {
    pub leaf: &'a SecCertificate,
    /// Certificates the chain may go through.
    pub extra: &'a [SecCertificate],
    /// `Some`: only these roots anchor the chain. `None`: the ones macOS trusts.
    pub roots: Option<&'a [Vec<u8>]>,
    pub at: UtcTimestamp,
    pub revocation: RevocationMode,
    /// The chain must be good for email protection.
    pub email_protection: bool,
}

fn smime_policy() -> Result<SecPolicy, ErrorCode> {
    // SAFETY: the identifier is a constant of the framework and no properties are given; the
    // returned policy is owned by `SecPolicy`.
    unsafe {
        let policy = SecPolicyCreateWithProperties(kSecPolicyAppleSMIME, ptr::null());
        if policy.is_null() { Err(cert_store()) } else { Ok(SecPolicy::wrap_under_create_rule(policy)) }
    }
}

/// `None` when macOS trusts the chain, else the status it fails with.
fn evaluate(trust: &SecTrust) -> Option<i32> {
    let mut error: CFErrorRef = ptr::null_mut();
    // SAFETY: `trust` is alive for the call; `error` receives a reference owned here.
    let trusted = unsafe { SecTrustEvaluateWithError(trust.as_concrete_TypeRef(), &mut error) };
    let status = if error.is_null() {
        None
    } else {
        // SAFETY: a non-null error comes with one reference that is released on drop.
        i32::try_from(unsafe { CFError::wrap_under_create_rule(error) }.code()).ok()
    };
    if trusted { None } else { Some(status.unwrap_or(0)) }
}

/// The chain that was evaluated, leaf first, as DER.
#[allow(deprecated)] // The replacement needs macOS 12, and VietMail starts on macOS 11.
fn chain(trust: &SecTrust) -> Vec<Vec<u8>> {
    (0..trust.certificate_count()).filter_map(|i| trust.certificate_at_index(i)).map(|c| c.to_der()).collect()
}

/// Whether macOS says revocation was checked, and whether it gives a reason for a revocation.
fn revocation_result(trust: &SecTrust) -> (bool, bool) {
    // SAFETY: `trust` is alive for the call; the dictionary is owned by the wrapper, and its keys
    // are strings. The two keys are constants of the framework.
    unsafe {
        let result = SecTrustCopyResult(trust.as_concrete_TypeRef());
        if result.is_null() {
            return (false, false);
        }
        let result = CFDictionary::<CFString, CFType>::wrap_under_create_rule(result);
        let checked = result
            .find(CFString::wrap_under_get_rule(kSecTrustRevocationChecked))
            .and_then(|v| v.downcast::<CFBoolean>())
            .is_some_and(bool::from);
        (checked, result.find(CFString::wrap_under_get_rule(kSecTrustRevocationReason)).is_some())
    }
}

impl Query<'_> {
    pub fn verdict(&self) -> Result<ChainVerdict, ErrorCode> {
        let failed = |_| cert_store();
        let online = self.revocation == RevocationMode::Online;
        let purpose = if self.email_protection { smime_policy()? } else { SecPolicy::create_x509() };
        let mut methods = RevocationPolicy::OCSP_METHOD | RevocationPolicy::CRL_METHOD;
        if !online {
            // No network: only what is already cached is used.
            methods |= RevocationPolicy::NETWORK_ACCESS_DISABLED;
        }
        let policies = [purpose, SecPolicy::create_revocation(methods).map_err(failed)?];
        let mut certificates = vec![self.leaf.clone()];
        certificates.extend_from_slice(self.extra);
        let mut trust = SecTrust::create_with_certificates(&certificates, &policies).map_err(failed)?;
        // Every date a certificate can hold is exact in an `f64` of seconds.
        let at = self.at.as_unix_seconds().saturating_sub(CF_EPOCH) as f64;
        trust.set_trust_verify_date(&CFDate::new(at)).map_err(failed)?;
        trust.set_network_fetch_allowed(online).map_err(failed)?;
        if let Some(roots) = self.roots {
            let roots: Vec<_> = roots.iter().filter_map(|der| SecCertificate::from_der(der).ok()).collect();
            trust.set_anchor_certificates(&roots).map_err(failed)?;
            trust.set_trust_anchor_certificates_only(true).map_err(failed)?;
        }
        let error = evaluate(&trust);
        let chain = chain(&trust);
        // The leaf is always part of an evaluated chain: without it there was no evaluation.
        let Some((root, issuers)) = chain.split_last().map(|(root, rest)| (root, rest.get(1..).unwrap_or_default())) else {
            return Err(cert_store());
        };
        let mut facts = ChainFacts { error, elements: chain.len(), ..ChainFacts::default() };
        for certificate in &chain {
            match vietmail_smime::certificate_info(certificate) {
                Ok(info) => facts.expired |= self.at < info.metadata.not_before || self.at > info.metadata.not_after,
                Err(_) => facts.unreadable = true,
            }
        }
        if self.email_protection {
            for certificate in chain.iter().skip(1) {
                match der::allows_email_protection(certificate) {
                    Some(allowed) => facts.usage_excluded |= !allowed,
                    None => facts.unreadable = true,
                }
            }
        }
        facts.anchored = match self.roots {
            Some(roots) => roots.contains(root),
            // A certificate the user trusts by itself is not a root, and Windows does not end a
            // chain there either.
            None => vietmail_smime::root_anchor_der(root).is_ok(),
        };
        (facts.revocation_checked, facts.revocation_reason) = revocation_result(&trust);
        facts.responders_known = issuers.iter().all(|issuer| der::names_ocsp_responder(issuer));
        Ok(chain_verdict(&facts))
    }
}
