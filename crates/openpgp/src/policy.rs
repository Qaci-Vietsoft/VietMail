//! Algorithm policy and key selection.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pgp::composed::{SignedPublicKey, SignedPublicSubKey};
use pgp::crypto::hash::HashAlgorithm;
use pgp::packet::Signature;
use pgp::types::{ExpirationDuration, KeyDetails, PublicParams, Timestamp};
use rsa::traits::PublicKeyParts;
use vietmail_core_types::{CryptoAlgorithm, CryptoFeature, ErrorCode, UtcTimestamp};

/// Smallest RSA modulus accepted (signatures, encryption).
pub const MIN_RSA_BITS: usize = 2048;

/// Refuses MD5 and SHA-1 (and anything older) as signature digests.
pub(crate) fn check_hash(hash: Option<HashAlgorithm>) -> Result<(), ErrorCode> {
    match hash {
        Some(HashAlgorithm::Sha256 | HashAlgorithm::Sha384 | HashAlgorithm::Sha512 | HashAlgorithm::Sha224)
        | Some(HashAlgorithm::Sha3_256 | HashAlgorithm::Sha3_512) => Ok(()),
        Some(HashAlgorithm::Md5) => Err(ErrorCode::CryptoWeakAlgorithm { algorithm: CryptoAlgorithm::Md5 }),
        Some(HashAlgorithm::Sha1 | HashAlgorithm::Ripemd160) => {
            Err(ErrorCode::CryptoWeakAlgorithm { algorithm: CryptoAlgorithm::Sha1 })
        }
        _ => Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::Algorithm }),
    }
}

/// Refuses RSA keys below 2048 bits.
pub(crate) fn check_key(key: &impl KeyDetails) -> Result<(), ErrorCode> {
    if let PublicParams::RSA(p) = key.public_params()
        && p.key.n().bits() < MIN_RSA_BITS
    {
        return Err(ErrorCode::CryptoWeakAlgorithm { algorithm: CryptoAlgorithm::RsaKeyTooShort });
    }
    Ok(())
}

pub(crate) fn to_utc(t: Timestamp) -> UtcTimestamp {
    let secs = SystemTime::from(t).duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    UtcTimestamp::from_unix_seconds(i64::try_from(secs).unwrap_or(i64::MAX))
}

/// The newest binding signature of a set.
fn newest(sigs: &[Signature]) -> Option<&Signature> {
    sigs.iter().max_by_key(|s| s.created().map(to_utc))
}

fn expiry(created: Timestamp, sig: Option<&Signature>) -> Option<UtcTimestamp> {
    match sig?.key_expiration_time()? {
        ExpirationDuration::NoExpiration => None,
        ExpirationDuration::Expiring { duration } => {
            let start = SystemTime::from(created).duration_since(UNIX_EPOCH).ok()?;
            let end = start.checked_add(Duration::from_secs(u64::from(duration.get())))?;
            Some(UtcTimestamp::from_unix_seconds(i64::try_from(end.as_secs()).ok()?))
        }
    }
}

/// Whether the certificate (primary key) is valid at `at`: created before, not expired, not
/// revoked by its owner.
pub(crate) fn primary_valid_at(key: &SignedPublicKey, at: UtcTimestamp) -> bool {
    let created = key.primary_key.created_at();
    let self_sig = newest(&key.details.users.iter().flat_map(|u| u.signatures.iter().cloned()).collect::<Vec<_>>()).cloned();
    let expires = expiry(created, self_sig.as_ref());
    to_utc(created) <= at && expires.is_none_or(|e| at < e) && key.details.revocation_signatures.is_empty()
}

fn subkey_usable(s: &SignedPublicSubKey, at: UtcTimestamp, encrypt: bool) -> bool {
    let binding = newest(&s.signatures);
    let flags_ok = binding.is_none_or(|b| {
        let f = b.key_flags();
        if encrypt { f.encrypt_comms() || f.encrypt_storage() } else { f.sign() }
    });
    let alg_ok = if encrypt { s.key.algorithm().can_encrypt() } else { s.key.algorithm().can_sign() };
    alg_ok && flags_ok && expiry(s.key.created_at(), binding).is_none_or(|e| at < e)
}

/// The subkey to encrypt to (valid now, flagged for encryption, policy-compliant).
///
/// # Errors
/// `crypto_weak_algorithm` for a short RSA subkey; `crypto_unsupported { key_type }` when the
/// certificate has no usable encryption subkey.
pub(crate) fn encryption_subkey(key: &SignedPublicKey) -> Result<&SignedPublicSubKey, ErrorCode> {
    let now = to_utc(Timestamp::now());
    let sub = key
        .public_subkeys
        .iter()
        .find(|s| subkey_usable(s, now, true))
        .ok_or(ErrorCode::CryptoUnsupported { feature: CryptoFeature::KeyType })?;
    check_key(&sub.key)?;
    Ok(sub)
}

/// Whether a signing subkey is valid at `at` (the primary key is checked separately).
pub(crate) fn signing_subkey_valid(s: &SignedPublicSubKey, at: UtcTimestamp) -> bool {
    subkey_usable(s, at, false)
}
