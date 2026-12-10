//! Remembering an OAuth sign-in across restarts within the OS vault's size limit
//! (multi-account › "Lưu và khôi phục phiên đăng nhập an toàn vượt qua giới hạn kích thước").
//!
//! A refresh token that fits the vault (≈ 2.5 KiB on Windows) is stored as is. A larger one is
//! sealed with AES-256-GCM under a fresh 32-byte master key: the key goes to the vault, the
//! ciphertext to `<dir>/<account>.tokens` (authenticated against the account id, so a sealed
//! file copied to another account does not open). OAuth sessions use a separate vault entry and
//! keep the complete grant together so refresh-token rotation is an atomic replacement.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use vietmail_core_types::{AccountId, ErrorCode, PlatformService};
use vietmail_ports::{SecretKey, SecretKind, SecretStore};
use zeroize::Zeroizing;

/// File format marker and version.
const MAGIC: &[u8; 6] = b"VMTOK1";
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;
/// Largest sealed file read back.
const MAX_SEALED: u64 = 1024 * 1024;

fn crypto_failure() -> ErrorCode {
    ErrorCode::PlatformFailure { service: PlatformService::CredentialStore }
}

fn io_failure(e: std::io::Error) -> ErrorCode {
    ErrorCode::from(e)
}

fn random<const N: usize>() -> Result<Zeroizing<[u8; N]>, ErrorCode> {
    let mut b = Zeroizing::new([0_u8; N]);
    getrandom::fill(b.as_mut_slice()).map_err(|_| ErrorCode::PlatformFailure { service: PlatformService::RandomNumbers })?;
    Ok(b)
}

/// Seals `secret` for `account`: `MAGIC ‖ nonce ‖ ciphertext+tag`.
///
/// # Errors
/// `platform_failure` when encryption or randomness fails.
pub fn seal(key: &[u8], account: AccountId, secret: &[u8]) -> Result<Vec<u8>, ErrorCode> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| crypto_failure())?;
    let nonce_bytes = random::<NONCE_LEN>()?;
    let nonce = Nonce::from(*nonce_bytes);
    let aad = account.to_string();
    let ct = cipher.encrypt(&nonce, Payload { msg: secret, aad: aad.as_bytes() }).map_err(|_| crypto_failure())?;
    let mut out = Vec::with_capacity(MAGIC.len() + NONCE_LEN + ct.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(nonce_bytes.as_slice());
    out.extend_from_slice(&ct);
    Ok(out)
}

/// Opens what [`seal`] produced.
///
/// # Errors
/// `platform_failure { credential_store }` for a wrong key, another account's file, or any
/// tampering.
pub fn open(key: &[u8], account: AccountId, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, ErrorCode> {
    let rest = sealed.strip_prefix(MAGIC.as_slice()).ok_or_else(crypto_failure)?;
    let (nonce_bytes, ct) = rest.split_at_checked(NONCE_LEN).ok_or_else(crypto_failure)?;
    let nonce_arr: [u8; NONCE_LEN] = nonce_bytes.try_into().map_err(|_| crypto_failure())?;
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| crypto_failure())?;
    let aad = account.to_string();
    cipher
        .decrypt(&Nonce::from(nonce_arr), Payload { msg: ct, aad: aad.as_bytes() })
        .map(Zeroizing::new)
        .map_err(|_| crypto_failure())
}

/// Refresh-token persistence on top of a [`SecretStore`].
pub struct TokenVault {
    store: Arc<dyn SecretStore>,
    dir: PathBuf,
}

impl TokenVault {
    /// `dir` holds sealed bundles (the app's data directory).
    #[must_use]
    pub fn new(store: Arc<dyn SecretStore>, dir: &Path) -> Self {
        Self { store, dir: dir.to_path_buf() }
    }

    fn sealed_path(&self, account: AccountId) -> PathBuf {
        self.dir.join(format!("{account}.tokens"))
    }

    fn key(account: AccountId, kind: SecretKind) -> SecretKey {
        SecretKey { account, kind }
    }

    /// Stores the refresh token compactly when it fits the vault, sealed otherwise. The other
    /// form is removed so only one copy exists.
    ///
    /// # Errors
    /// Vault, randomness or file errors; nothing is half-written in the sealed file.
    pub fn save_refresh_token(&self, account: AccountId, token: &str) -> Result<(), ErrorCode> {
        if token.len() <= self.store.max_secret_len() {
            self.store.put(&Self::key(account, SecretKind::RefreshToken), token.as_bytes())?;
            self.store.delete(&Self::key(account, SecretKind::MasterKey))?;
            return remove_if_present(&self.sealed_path(account));
        }
        let key = random::<KEY_LEN>()?;
        let sealed = seal(key.as_slice(), account, token.as_bytes())?;
        write_atomically(&self.dir, &self.sealed_path(account), &sealed)?;
        self.store.put(&Self::key(account, SecretKind::MasterKey), key.as_slice())?;
        self.store.delete(&Self::key(account, SecretKind::RefreshToken))
    }

    /// The remembered refresh token, if any.
    ///
    /// # Errors
    /// Vault errors; `platform_failure { credential_store }` for a sealed file that no longer
    /// opens (the user must sign in again).
    pub fn load_refresh_token(&self, account: AccountId) -> Result<Option<Zeroizing<String>>, ErrorCode> {
        if let Some(raw) = self.store.get(&Self::key(account, SecretKind::RefreshToken))? {
            return utf8(raw.to_vec()).map(Some);
        }
        let Some(key) = self.store.get(&Self::key(account, SecretKind::MasterKey))? else { return Ok(None) };
        let path = self.sealed_path(account);
        let sealed = match fs::metadata(&path) {
            Ok(m) if m.len() <= MAX_SEALED => fs::read(&path).map_err(io_failure)?,
            Ok(_) => return Err(crypto_failure()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_failure(e)),
        };
        let plain = open(&key, account, &sealed)?;
        utf8(plain.to_vec()).map(Some)
    }

    /// Stores an OAuth session as one vault value, or seals it under a separate vault key.
    ///
    /// # Errors
    /// Vault, randomness or file errors.
    pub fn save_oauth_session(&self, account: AccountId, session: &[u8]) -> Result<(), ErrorCode> {
        let value_key = Self::key(account, SecretKind::OAuthSession);
        let master_key = Self::key(account, SecretKind::OAuthSessionKey);
        let existing_key = self.store.get(&master_key)?;
        if existing_key.is_none() && session.len() <= self.store.max_secret_len() {
            return self.store.put(&value_key, session);
        }
        if u64::try_from(session.len()).unwrap_or(u64::MAX) > MAX_SEALED - 64 {
            return Err(ErrorCode::LimitExceeded { limit: vietmail_core_types::LimitKind::SecretSize });
        }
        let key = match existing_key {
            Some(key) => key,
            None => {
                let key = random::<KEY_LEN>()?;
                self.store.put(&master_key, key.as_slice())?;
                Zeroizing::new(key.to_vec())
            }
        };
        let path = self.oauth_path(account);
        write_atomically(&self.dir, &path, &seal(&key, account, session)?)?;
        self.store.delete(&value_key)
    }

    /// Loads the current OAuth session. During a size transition the sealed value is newer.
    ///
    /// # Errors
    /// Vault or file errors, or a malformed sealed session.
    pub fn load_oauth_session(&self, account: AccountId) -> Result<Option<Zeroizing<Vec<u8>>>, ErrorCode> {
        if let Some(key) = self.store.get(&Self::key(account, SecretKind::OAuthSessionKey))? {
            let path = self.oauth_path(account);
            match fs::metadata(&path) {
                Ok(metadata) if metadata.len() <= MAX_SEALED => return open(&key, account, &fs::read(path)?).map(Some),
                Ok(_) => return Err(crypto_failure()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
        self.store.get(&Self::key(account, SecretKind::OAuthSession))
    }

    fn oauth_path(&self, account: AccountId) -> PathBuf {
        self.dir.join(format!("{account}.oauth.tokens"))
    }

    /// Account removal: every secret of the account leaves the vault and the disk.
    ///
    /// # Errors
    /// Vault or file errors.
    pub fn forget(&self, account: AccountId) -> Result<(), ErrorCode> {
        self.store.delete_all_for(account)?;
        remove_if_present(&self.sealed_path(account))?;
        remove_if_present(&self.oauth_path(account))
    }
}

fn utf8(bytes: Vec<u8>) -> Result<Zeroizing<String>, ErrorCode> {
    String::from_utf8(bytes).map(Zeroizing::new).map_err(|e| {
        drop(Zeroizing::new(e.into_bytes()));
        crypto_failure()
    })
}

fn remove_if_present(path: &Path) -> Result<(), ErrorCode> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io_failure(e)),
        _ => Ok(()),
    }
}

/// Writes to a temporary sibling, flushes, then renames over the target.
fn write_atomically(dir: &Path, path: &Path, bytes: &[u8]) -> Result<(), ErrorCode> {
    fs::create_dir_all(dir).map_err(io_failure)?;
    let tmp = path.with_extension("tokens.tmp");
    let result = (|| {
        let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(io_failure(e));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use vietmail_ports::SecretBytes;

    use super::*;

    /// An in-memory vault with the Windows size limit.
    #[derive(Default)]
    struct MemoryVault(Mutex<HashMap<SecretKey, Vec<u8>>>);

    impl SecretStore for MemoryVault {
        fn max_secret_len(&self) -> usize {
            2560
        }
        fn put(&self, key: &SecretKey, secret: &[u8]) -> Result<(), ErrorCode> {
            assert!(secret.len() <= 2560, "the vault refuses oversized secrets");
            self.0.lock().unwrap().insert(*key, secret.to_vec());
            Ok(())
        }
        fn get(&self, key: &SecretKey) -> Result<Option<SecretBytes>, ErrorCode> {
            Ok(self.0.lock().unwrap().get(key).map(|v| Zeroizing::new(v.clone())))
        }
        fn delete(&self, key: &SecretKey) -> Result<(), ErrorCode> {
            self.0.lock().unwrap().remove(key);
            Ok(())
        }
        fn delete_all_for(&self, account: AccountId) -> Result<(), ErrorCode> {
            self.0.lock().unwrap().retain(|k, _| k.account != account);
            Ok(())
        }
    }

    fn setup() -> (Arc<MemoryVault>, TokenVault, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(MemoryVault::default());
        let vault = TokenVault::new(mem.clone(), dir.path());
        (mem, vault, dir)
    }

    #[test]
    fn compact_token_goes_straight_to_the_vault() {
        let (mem, vault, dir) = setup();
        let acc = AccountId::new();
        vault.save_refresh_token(acc, "1//short-refresh-token").unwrap();
        assert_eq!(vault.load_refresh_token(acc).unwrap().unwrap().as_str(), "1//short-refresh-token");
        assert!(mem.get(&SecretKey { account: acc, kind: SecretKind::MasterKey }).unwrap().is_none());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0, "nothing on disk");
    }

    /// multi-account › Lưu và khôi phục phiên đăng nhập vượt giới hạn kích thước Windows.
    #[test]
    fn oversized_token_is_sealed_under_a_vaulted_master_key() {
        let (mem, vault, dir) = setup();
        let acc = AccountId::new();
        let big = "x".repeat(6000);
        vault.save_refresh_token(acc, &big).unwrap();
        let key = mem.get(&SecretKey { account: acc, kind: SecretKind::MasterKey }).unwrap().unwrap();
        assert_eq!(key.len(), 32);
        assert!(mem.get(&SecretKey { account: acc, kind: SecretKind::RefreshToken }).unwrap().is_none());
        let on_disk = fs::read(dir.path().join(format!("{acc}.tokens"))).unwrap();
        assert!(!String::from_utf8_lossy(&on_disk).contains("xxxx"), "the token is never written in clear");
        assert_eq!(vault.load_refresh_token(acc).unwrap().unwrap().as_str(), big);

        // Shrinking back to a compact token removes the sealed copy.
        vault.save_refresh_token(acc, "small").unwrap();
        assert!(!dir.path().join(format!("{acc}.tokens")).exists());
        assert_eq!(vault.load_refresh_token(acc).unwrap().unwrap().as_str(), "small");
    }

    #[test]
    fn a_growing_oauth_grant_rotates_in_one_vault_slot_and_is_removed() {
        let (mem, vault, dir) = setup();
        let account = AccountId::new();
        let direct = SecretKey { account, kind: SecretKind::OAuthSession };
        let master = SecretKey { account, kind: SecretKind::OAuthSessionKey };
        vault.save_oauth_session(account, b"short-grant").unwrap();
        assert_eq!(mem.get(&direct).unwrap().unwrap().as_slice(), b"short-grant");
        assert!(mem.get(&master).unwrap().is_none());

        let large = vec![b'x'; 5000];
        vault.save_oauth_session(account, &large).unwrap();
        let sealed = dir.path().join(format!("{account}.oauth.tokens"));
        assert!(mem.get(&direct).unwrap().is_none());
        assert!(mem.get(&master).unwrap().is_some());
        assert_ne!(fs::read(sealed).unwrap(), large);
        assert_eq!(vault.load_oauth_session(account).unwrap().unwrap().as_slice(), large);

        vault.save_oauth_session(account, b"rotated").unwrap();
        assert_eq!(vault.load_oauth_session(account).unwrap().unwrap().as_slice(), b"rotated");
        vault.forget(account).unwrap();
        assert!(vault.load_oauth_session(account).unwrap().is_none());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn sealed_bundles_are_bound_to_their_account_and_tamper_evident() {
        let key = [7_u8; 32];
        let (a, b) = (AccountId::new(), AccountId::new());
        let mut sealed = seal(&key, a, b"refresh").unwrap();
        assert_eq!(open(&key, a, &sealed).unwrap().as_slice(), b"refresh");
        assert!(open(&key, b, &sealed).is_err(), "another account's file does not open");
        assert!(open(&[8_u8; 32], a, &sealed).is_err());
        let last = sealed.len() - 1;
        sealed[last] ^= 1;
        assert!(open(&key, a, &sealed).is_err());
        assert!(open(&key, a, b"VMTOK1").is_err());
    }

    /// multi-account › Gỡ bỏ tài khoản khỏi ứng dụng (secrets and sealed file removed).
    #[test]
    fn forgetting_an_account_removes_every_secret() {
        let (mem, vault, dir) = setup();
        let (gone, kept) = (AccountId::new(), AccountId::new());
        vault.save_refresh_token(gone, &"y".repeat(4000)).unwrap();
        mem.put(&SecretKey { account: gone, kind: SecretKind::Password }, b"pw").unwrap();
        vault.save_refresh_token(kept, "keep-me").unwrap();
        vault.forget(gone).unwrap();
        assert!(vault.load_refresh_token(gone).unwrap().is_none());
        assert!(mem.get(&SecretKey { account: gone, kind: SecretKind::Password }).unwrap().is_none());
        assert!(!dir.path().join(format!("{gone}.tokens")).exists());
        assert_eq!(vault.load_refresh_token(kept).unwrap().unwrap().as_str(), "keep-me");
        vault.forget(gone).unwrap();
    }
}
