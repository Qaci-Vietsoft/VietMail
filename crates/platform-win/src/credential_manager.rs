//! `SecretStore` on Windows Credential Manager (generic credentials, local-machine persistence:
//! the user's own vault, protected by DPAPI and never roaming).
//!
//! Targets are `<prefix>/<account uuid>/<kind>`; removing an account enumerates
//! `<prefix>/<account uuid>/*` and deletes every match.
#![allow(unsafe_code)]

use std::ptr;

use vietmail_core_types::{AccountId, ErrorCode, PlatformService};
use vietmail_ports::{SecretBytes, SecretKey, SecretKind, SecretStore};
use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
use windows_sys::Win32::Security::Credentials::{
    CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW,
    CredEnumerateW, CredFree, CredReadW, CredWriteW,
};
use zeroize::Zeroizing;

fn failure() -> ErrorCode {
    ErrorCode::PlatformFailure { service: PlatformService::CredentialStore }
}

/// NUL-terminated UTF-16.
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

const fn kind_name(kind: SecretKind) -> &'static str {
    match kind {
        SecretKind::Password => "password",
        SecretKind::RefreshToken => "refresh-token",
        SecretKind::MasterKey => "master-key",
        SecretKind::OAuthSession => "oauth-session",
        SecretKind::OAuthSessionKey => "oauth-session-key",
        SecretKind::AiApiKey => "ai-api-key",
        SecretKind::GeminiGrant => "gemini-grant",
    }
}

/// The Windows Credential Manager vault.
#[derive(Debug, Clone)]
pub struct CredentialManager {
    prefix: String,
}

impl Default for CredentialManager {
    fn default() -> Self {
        Self::with_prefix("VietMail")
    }
}

impl CredentialManager {
    /// A vault namespace (tests use a unique one so they never touch real entries).
    #[must_use]
    pub fn with_prefix(prefix: &str) -> Self {
        Self { prefix: prefix.to_owned() }
    }

    fn target(&self, key: &SecretKey) -> String {
        format!("{}/{}/{}", self.prefix, key.account, kind_name(key.kind))
    }

    fn delete_target(target: &[u16]) -> Result<(), ErrorCode> {
        // SAFETY: `target` is a NUL-terminated UTF-16 buffer that outlives the call.
        let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok != 0 {
            return Ok(());
        }
        // SAFETY: reads the calling thread's last-error value; no preconditions.
        let err = unsafe { GetLastError() };
        if err == ERROR_NOT_FOUND { Ok(()) } else { Err(failure()) }
    }
}

impl SecretStore for CredentialManager {
    fn max_secret_len(&self) -> usize {
        CRED_MAX_CREDENTIAL_BLOB_SIZE as usize
    }

    fn put(&self, key: &SecretKey, secret: &[u8]) -> Result<(), ErrorCode> {
        if secret.len() > self.max_secret_len() {
            return Err(ErrorCode::LimitExceeded { limit: vietmail_core_types::LimitKind::SecretSize });
        }
        let mut target = wide(&self.target(key));
        let mut user = wide(&key.account.to_string());
        // The API takes a mutable blob pointer but only reads it; keep a private copy anyway.
        let mut blob = Zeroizing::new(secret.to_vec());
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            CredentialBlobSize: u32::try_from(blob.len()).map_err(|_| failure())?,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: user.as_mut_ptr(),
            ..CREDENTIALW::default()
        };
        // SAFETY: every pointer in `cred` refers to a live, correctly sized buffer owned by this
        // frame (`target`, `user`, `blob`), NUL-terminated where the API requires it.
        let ok = unsafe { CredWriteW(&raw const cred, 0) };
        if ok == 0 { Err(failure()) } else { Ok(()) }
    }

    fn get(&self, key: &SecretKey) -> Result<Option<SecretBytes>, ErrorCode> {
        let target = wide(&self.target(key));
        let mut found: *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `target` is NUL-terminated UTF-16; `found` is a valid out-pointer.
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &raw mut found) };
        if ok == 0 {
            // SAFETY: reads the calling thread's last-error value; no preconditions.
            let err = unsafe { GetLastError() };
            return if err == ERROR_NOT_FOUND { Ok(None) } else { Err(failure()) };
        }
        if found.is_null() {
            return Err(failure());
        }
        // SAFETY: on success `found` points to a CREDENTIALW allocated by the system, whose
        // `CredentialBlob` holds `CredentialBlobSize` bytes (or is null when the size is 0).
        // The bytes are copied before the allocation is released exactly once by `CredFree`.
        let secret = unsafe {
            let c = &*found;
            let bytes = if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()
            };
            CredFree(found.cast());
            bytes
        };
        Ok(Some(Zeroizing::new(secret)))
    }

    fn delete(&self, key: &SecretKey) -> Result<(), ErrorCode> {
        Self::delete_target(&wide(&self.target(key)))
    }

    fn delete_all_for(&self, account: AccountId) -> Result<(), ErrorCode> {
        let filter = wide(&format!("{}/{account}/*", self.prefix));
        let mut count: u32 = 0;
        let mut list: *mut *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `filter` is NUL-terminated UTF-16; `count` and `list` are valid out-pointers.
        let ok = unsafe { CredEnumerateW(filter.as_ptr(), 0, &raw mut count, &raw mut list) };
        if ok == 0 {
            // SAFETY: reads the calling thread's last-error value; no preconditions.
            let err = unsafe { GetLastError() };
            return if err == ERROR_NOT_FOUND { Ok(()) } else { Err(failure()) };
        }
        // SAFETY: on success `list` points to `count` credential pointers allocated by the
        // system; each `TargetName` is a NUL-terminated UTF-16 string. They are copied out
        // before the single `CredFree` of the whole array.
        let targets: Vec<Vec<u16>> = unsafe {
            let entries = if list.is_null() { &[][..] } else { std::slice::from_raw_parts(list, count as usize) };
            let mut out = Vec::with_capacity(entries.len());
            for &entry in entries {
                if entry.is_null() || (*entry).TargetName.is_null() {
                    continue;
                }
                let name = (*entry).TargetName;
                let mut len = 0_usize;
                while *name.add(len) != 0 {
                    len += 1;
                }
                let mut w = std::slice::from_raw_parts(name, len).to_vec();
                w.push(0);
                out.push(w);
            }
            if !list.is_null() {
                CredFree(list.cast());
            }
            out
        };
        targets.iter().try_for_each(|t| Self::delete_target(t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> CredentialManager {
        CredentialManager::with_prefix(&format!("VietMail-test-{}", AccountId::new()))
    }

    /// multi-account › Secure Credential Storage on the real Windows vault (test namespace).
    #[test]
    fn secrets_round_trip_through_the_windows_vault() {
        let v = vault();
        let acc = AccountId::new();
        let key = SecretKey { account: acc, kind: SecretKind::RefreshToken };
        assert!(v.get(&key).unwrap().is_none());
        v.put(&key, b"1//refresh").unwrap();
        assert_eq!(v.get(&key).unwrap().unwrap().as_slice(), b"1//refresh");
        v.put(&key, b"1//rotated").unwrap();
        assert_eq!(v.get(&key).unwrap().unwrap().as_slice(), b"1//rotated");
        v.delete(&key).unwrap();
        v.delete(&key).unwrap();
        assert!(v.get(&key).unwrap().is_none());
    }

    #[test]
    fn oversized_secrets_are_refused_up_front() {
        let v = vault();
        let key = SecretKey { account: AccountId::new(), kind: SecretKind::RefreshToken };
        assert!(v.put(&key, &vec![b'x'; 2561]).is_err());
        v.put(&key, &vec![b'x'; 2560]).unwrap();
        v.delete(&key).unwrap();
    }

    /// multi-account › Gỡ bỏ tài khoản khỏi ứng dụng (Credential Manager).
    #[test]
    fn removing_an_account_deletes_all_its_secrets_only() {
        let v = vault();
        let (gone, kept) = (AccountId::new(), AccountId::new());
        for kind in [
            SecretKind::Password, SecretKind::RefreshToken, SecretKind::MasterKey, SecretKind::AiApiKey, SecretKind::GeminiGrant,
            SecretKind::OAuthSession, SecretKind::OAuthSessionKey,
        ] {
            v.put(&SecretKey { account: gone, kind }, b"s").unwrap();
        }
        let keep = SecretKey { account: kept, kind: SecretKind::Password };
        v.put(&keep, b"k").unwrap();
        v.delete_all_for(gone).unwrap();
        for kind in [
            SecretKind::Password, SecretKind::RefreshToken, SecretKind::MasterKey, SecretKind::AiApiKey, SecretKind::GeminiGrant,
            SecretKind::OAuthSession, SecretKind::OAuthSessionKey,
        ] {
            assert!(v.get(&SecretKey { account: gone, kind }).unwrap().is_none());
        }
        assert!(v.get(&keep).unwrap().is_some());
        v.delete_all_for(kept).unwrap();
        v.delete_all_for(kept).unwrap();
    }
}
