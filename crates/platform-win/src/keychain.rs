//! `SecretStore` on the user's macOS login Keychain (generic passwords).
//!
//! An entry's service is `<prefix>/<account uuid>` and its account name the kind of secret.

use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};
use vietmail_core_types::{AccountId, ErrorCode, LimitKind, PlatformService};
use vietmail_ports::{SecretBytes, SecretKey, SecretKind, SecretStore};
use zeroize::Zeroizing;

use crate::secret_names::kind_name;

/// `errSecItemNotFound`.
const NOT_FOUND: i32 = -25300;
/// The Keychain has no small limit of its own; far above any token bundle VietMail stores.
const MAX_SECRET_LEN: usize = 64 * 1024;
/// Every kind of secret, for removing an account.
const KINDS: [SecretKind; 7] = [
    SecretKind::Password,
    SecretKind::RefreshToken,
    SecretKind::MasterKey,
    SecretKind::OAuthSession,
    SecretKind::OAuthSessionKey,
    SecretKind::AiApiKey,
    SecretKind::GeminiGrant,
];

fn failure() -> ErrorCode {
    ErrorCode::PlatformFailure { service: PlatformService::CredentialStore }
}

/// The login Keychain.
#[derive(Debug, Clone)]
pub struct Keychain {
    prefix: String,
}

impl Default for Keychain {
    fn default() -> Self {
        Self::with_prefix("VietMail")
    }
}

impl Keychain {
    /// A vault namespace (tests use a unique one so they never touch real entries).
    #[must_use]
    pub fn with_prefix(prefix: &str) -> Self {
        Self { prefix: prefix.to_owned() }
    }

    fn service(&self, account: AccountId) -> String {
        format!("{}/{account}", self.prefix)
    }
}

impl SecretStore for Keychain {
    fn max_secret_len(&self) -> usize {
        MAX_SECRET_LEN
    }

    fn put(&self, key: &SecretKey, secret: &[u8]) -> Result<(), ErrorCode> {
        if secret.len() > MAX_SECRET_LEN {
            return Err(ErrorCode::LimitExceeded { limit: LimitKind::SecretSize });
        }
        set_generic_password(&self.service(key.account), kind_name(key.kind), secret).map_err(|_| failure())
    }

    fn get(&self, key: &SecretKey) -> Result<Option<SecretBytes>, ErrorCode> {
        match get_generic_password(&self.service(key.account), kind_name(key.kind)) {
            Ok(secret) => Ok(Some(Zeroizing::new(secret))),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(_) => Err(failure()),
        }
    }

    fn delete(&self, key: &SecretKey) -> Result<(), ErrorCode> {
        match delete_generic_password(&self.service(key.account), kind_name(key.kind)) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == NOT_FOUND => Ok(()),
            Err(_) => Err(failure()),
        }
    }

    fn delete_all_for(&self, account: AccountId) -> Result<(), ErrorCode> {
        // Every kind is tried even when one fails, so that no more than needed is left behind.
        KINDS.into_iter().map(|kind| self.delete(&SecretKey { account, kind })).fold(Ok(()), Result::and)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> Keychain {
        Keychain::with_prefix(&format!("VietMail-test-{}", AccountId::new()))
    }

    #[test]
    fn secrets_round_trip_through_the_login_keychain() {
        let v = vault();
        let key = SecretKey { account: AccountId::new(), kind: SecretKind::RefreshToken };
        assert!(v.get(&key).unwrap().is_none());
        v.put(&key, b"1//refresh").unwrap();
        v.put(&key, b"1//rotated").unwrap();
        assert_eq!(v.get(&key).unwrap().unwrap().as_slice(), b"1//rotated");
        v.delete(&key).unwrap();
        v.delete(&key).unwrap();
        assert!(v.get(&key).unwrap().is_none());
    }

    #[test]
    fn oversized_secrets_are_refused_up_front() {
        let key = SecretKey { account: AccountId::new(), kind: SecretKind::RefreshToken };
        assert!(vault().put(&key, &vec![b'x'; MAX_SECRET_LEN + 1]).is_err());
    }

    #[test]
    fn removing_an_account_deletes_all_its_secrets_only() {
        let v = vault();
        let (gone, kept) = (AccountId::new(), AccountId::new());
        for kind in KINDS {
            v.put(&SecretKey { account: gone, kind }, b"s").unwrap();
        }
        let keep = SecretKey { account: kept, kind: SecretKind::Password };
        v.put(&keep, b"k").unwrap();
        v.delete_all_for(gone).unwrap();
        for kind in KINDS {
            assert!(v.get(&SecretKey { account: gone, kind }).unwrap().is_none());
        }
        assert!(v.get(&keep).unwrap().is_some());
        v.delete_all_for(kept).unwrap();
        v.delete_all_for(kept).unwrap();
    }
}
