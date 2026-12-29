//! `SecretStore` on the desktop's keyring over the Secret Service API (GNOME Keyring, KWallet,
//! KeePassXC). There is no fallback to a file: without a keyring nothing is stored.
//!
//! An entry is found by its attributes: `application` (the prefix), `account` (its UUID) and
//! `kind`. The desktop may ask the user to unlock the keyring.

use std::collections::HashMap;

use secret_service::EncryptionType;
use secret_service::blocking::{Item, SecretService};
use vietmail_core_types::{AccountId, ErrorCode, LimitKind, PlatformService};
use vietmail_ports::{SecretBytes, SecretKey, SecretStore};
use zeroize::Zeroizing;

use crate::secret_names::kind_name;

/// The keyring has no small limit of its own; far above any token bundle VietMail stores.
const MAX_SECRET_LEN: usize = 64 * 1024;

fn failure(_: secret_service::Error) -> ErrorCode {
    ErrorCode::PlatformFailure { service: PlatformService::CredentialStore }
}

/// The user's default keyring.
#[derive(Debug, Clone)]
pub struct Keyring {
    prefix: String,
}

impl Default for Keyring {
    fn default() -> Self {
        Self::with_prefix("VietMail")
    }
}

impl Keyring {
    /// A vault namespace (tests use a unique one so they never touch real entries).
    #[must_use]
    pub fn with_prefix(prefix: &str) -> Self {
        Self { prefix: prefix.to_owned() }
    }

    fn connect() -> Result<SecretService<'static>, ErrorCode> {
        // The secret crosses the session bus encrypted.
        SecretService::connect(EncryptionType::Dh).map_err(failure)
    }

    /// Deletes every entry with these attributes.
    fn delete_matching(&self, attributes: HashMap<&str, &str>) -> Result<(), ErrorCode> {
        let service = Self::connect()?;
        let found = service.search_items(attributes).map_err(failure)?;
        // Every entry is tried even when one fails, so that no more than needed is left behind.
        let delete = |item: Item<'_>| item.unlock().and_then(|()| item.delete()).map_err(failure);
        found.locked.into_iter().chain(found.unlocked).map(delete).fold(Ok(()), Result::and)
    }
}

impl SecretStore for Keyring {
    fn max_secret_len(&self) -> usize {
        MAX_SECRET_LEN
    }

    fn put(&self, key: &SecretKey, secret: &[u8]) -> Result<(), ErrorCode> {
        if secret.len() > MAX_SECRET_LEN {
            return Err(ErrorCode::LimitExceeded { limit: LimitKind::SecretSize });
        }
        let (account, kind) = (key.account.to_string(), kind_name(key.kind));
        let service = Self::connect()?;
        let keyring = service.get_any_collection().map_err(failure)?;
        if keyring.is_locked().map_err(failure)? {
            keyring.unlock().map_err(failure)?;
        }
        let attributes = HashMap::from([("application", self.prefix.as_str()), ("account", &account), ("kind", kind)]);
        let label = format!("{} ({kind})", self.prefix);
        keyring.create_item(&label, attributes, secret, true, "application/octet-stream").map_err(failure)?;
        Ok(())
    }

    fn get(&self, key: &SecretKey) -> Result<Option<SecretBytes>, ErrorCode> {
        let account = key.account.to_string();
        let service = Self::connect()?;
        let attributes = HashMap::from([
            ("application", self.prefix.as_str()),
            ("account", &account),
            ("kind", kind_name(key.kind)),
        ]);
        let found = service.search_items(attributes).map_err(failure)?;
        let Some(item) = found.unlocked.into_iter().chain(found.locked).next() else { return Ok(None) };
        if item.is_locked().map_err(failure)? {
            item.unlock().map_err(failure)?;
        }
        item.get_secret().map(|secret| Some(Zeroizing::new(secret))).map_err(failure)
    }

    fn delete(&self, key: &SecretKey) -> Result<(), ErrorCode> {
        let account = key.account.to_string();
        self.delete_matching(HashMap::from([
            ("application", self.prefix.as_str()),
            ("account", &account),
            ("kind", kind_name(key.kind)),
        ]))
    }

    fn delete_all_for(&self, account: AccountId) -> Result<(), ErrorCode> {
        let account = account.to_string();
        self.delete_matching(HashMap::from([("application", self.prefix.as_str()), ("account", &account)]))
    }
}

/// These need a running, unlocked keyring: `scripts/test-linux.sh` starts one of its own.
#[cfg(test)]
mod tests {
    use vietmail_ports::SecretKind;

    use super::*;

    const KINDS: [SecretKind; 7] = [
        SecretKind::Password,
        SecretKind::RefreshToken,
        SecretKind::MasterKey,
        SecretKind::OAuthSession,
        SecretKind::OAuthSessionKey,
        SecretKind::AiApiKey,
        SecretKind::GeminiGrant,
    ];

    fn vault() -> Keyring {
        Keyring::with_prefix(&format!("VietMail-test-{}", AccountId::new()))
    }

    #[test]
    fn secrets_round_trip_through_the_keyring() {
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
        let refused = ErrorCode::LimitExceeded { limit: LimitKind::SecretSize };
        assert_eq!(vault().put(&key, &vec![b'x'; MAX_SECRET_LEN + 1]), Err(refused));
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
