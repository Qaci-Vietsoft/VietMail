//! Recipients' public keys and the trust the user gave them.
//!
//! Keys arrive by manual import, as attachments or headers of incoming mail (collected), or from
//! a `gpg --export` the user pipes in. Every new key starts [`KeyTrust::Unverified`]: only the
//! user's explicit fingerprint confirmation makes it [`KeyTrust::Verified`]. A signature by an
//! unverified key is at best `ValidUntrustedSigner`, and encryption refuses unverified keys.

use pgp::composed::{Deserializable, SignedPublicKey};
use pgp::ser::Serialize as _;
use pgp::types::KeyDetails;
use serde::{Deserialize, Serialize};
use vietmail_core_types::{EntityKind, ErrorCode, RecipientKeyProblem};

use crate::policy;

/// Whether the user vouched for a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyTrust {
    /// Collected or imported, fingerprint not confirmed by the user.
    Unverified,
    /// The user compared and confirmed the fingerprint.
    Verified,
}

/// How a key entered the keyring.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyOrigin {
    /// Taken automatically from an incoming message.
    Collected,
    /// Imported by the user (a file, a `gpg --export`).
    Imported,
}

/// One public key (certificate) and its trust.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyringEntry {
    /// Primary key fingerprint, upper-case hex.
    pub fingerprint: String,
    /// Lower-case addresses of the key's user IDs.
    pub emails: Vec<String>,
    pub trust: KeyTrust,
    pub origin: KeyOrigin,
    /// The transferable public key, binary.
    pub key: Vec<u8>,
}

impl KeyringEntry {
    pub(crate) fn parsed(&self) -> Result<SignedPublicKey, ErrorCode> {
        parse_one(&self.key)
    }
}

/// The user's collection of other people's public keys (persisted by the engine).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicKeyring {
    pub entries: Vec<KeyringEntry>,
}

pub(crate) fn fingerprint_hex(fp: &[u8]) -> String {
    use std::fmt::Write;
    fp.iter().fold(String::with_capacity(fp.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02X}");
        s
    })
}

fn parse_one(bytes: &[u8]) -> Result<SignedPublicKey, ErrorCode> {
    SignedPublicKey::from_reader_single(bytes).map(|(k, _)| k).map_err(|_| ErrorCode::CryptoMalformed)
}

/// Every key of an armored or binary key block, with valid self-signatures.
pub(crate) fn parse_keys(data: &[u8]) -> Result<Vec<SignedPublicKey>, ErrorCode> {
    let (iter, _) = SignedPublicKey::from_reader_many(data).map_err(|_| ErrorCode::CryptoMalformed)?;
    let mut out = Vec::new();
    for key in iter {
        let key = key.map_err(|_| ErrorCode::CryptoMalformed)?;
        key.verify_bindings().map_err(|_| ErrorCode::CryptoMalformed)?;
        out.push(key);
    }
    if out.is_empty() {
        return Err(ErrorCode::CryptoMalformed);
    }
    Ok(out)
}

/// The address part of a user ID (`Name <addr>` or a bare address), lower-cased.
pub(crate) fn emails(key: &SignedPublicKey) -> Vec<String> {
    let mut out: Vec<String> = key
        .details
        .users
        .iter()
        .filter_map(|u| {
            let id = String::from_utf8_lossy(u.id.id()).into_owned();
            let addr = match (id.rfind('<'), id.rfind('>')) {
                (Some(a), Some(b)) if a < b => id.get(a + 1..b)?.trim().to_owned(),
                _ => id.trim().to_owned(),
            };
            addr.contains('@').then(|| addr.to_ascii_lowercase())
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

impl PublicKeyring {
    /// Adds every key of `data` (armored or binary). A known key keeps its trust and takes the
    /// newer material (new user IDs, subkeys, revocations); a new key starts `Unverified`.
    /// Returns the fingerprints added or refreshed.
    ///
    /// # Errors
    /// `crypto_malformed` for unreadable keys or broken self-signatures (nothing is added).
    pub fn add(&mut self, data: &[u8], origin: KeyOrigin) -> Result<Vec<String>, ErrorCode> {
        let keys = parse_keys(data)?;
        let mut added = Vec::with_capacity(keys.len());
        for key in keys {
            let fingerprint = fingerprint_hex(key.primary_key.fingerprint().as_bytes());
            let bytes = key.to_bytes().map_err(|_| ErrorCode::CryptoMalformed)?;
            let emails = emails(&key);
            match self.entries.iter_mut().find(|e| e.fingerprint == fingerprint) {
                Some(e) => {
                    e.key = bytes;
                    e.emails = emails;
                }
                None => self.entries.push(KeyringEntry {
                    fingerprint: fingerprint.clone(),
                    emails,
                    trust: KeyTrust::Unverified,
                    origin,
                    key: bytes,
                }),
            }
            added.push(fingerprint);
        }
        Ok(added)
    }

    /// The user confirmed this fingerprint (compared out of band).
    ///
    /// # Errors
    /// `not_found { key }` for an unknown fingerprint.
    pub fn confirm(&mut self, fingerprint: &str) -> Result<(), ErrorCode> {
        let fp = fingerprint.replace(' ', "").to_ascii_uppercase();
        let entry = self.entries.iter_mut().find(|e| e.fingerprint == fp).ok_or(ErrorCode::NotFound { entity: EntityKind::Key })?;
        entry.trust = KeyTrust::Verified;
        Ok(())
    }

    #[must_use]
    pub fn get(&self, fingerprint: &str) -> Option<&KeyringEntry> {
        self.entries.iter().find(|e| e.fingerprint == fingerprint)
    }

    /// The key to encrypt to `address`: a verified one, never an unconfirmed collected key.
    ///
    /// # Errors
    /// `crypto_recipient_key { missing | unconfirmed }`.
    pub fn encryption_key(&self, address: &str) -> Result<&KeyringEntry, ErrorCode> {
        let addr = address.to_ascii_lowercase();
        let mut candidates = self.entries.iter().filter(|e| e.emails.contains(&addr)).peekable();
        if candidates.peek().is_none() {
            return Err(ErrorCode::CryptoRecipientKey { address: address.to_owned(), problem: RecipientKeyProblem::Missing });
        }
        candidates
            .find(|e| e.trust == KeyTrust::Verified && e.parsed().is_ok_and(|k| policy::encryption_subkey(&k).is_ok()))
            .ok_or_else(|| ErrorCode::CryptoRecipientKey { address: address.to_owned(), problem: RecipientKeyProblem::Unconfirmed })
    }

    /// The entry and parsed key holding the (sub)key that issued a signature.
    pub(crate) fn signer(&self, issuer_fps: &[Vec<u8>], issuer_ids: &[Vec<u8>]) -> Option<(&KeyringEntry, SignedPublicKey)> {
        self.entries.iter().find_map(|e| {
            let key = e.parsed().ok()?;
            let primary = (key.primary_key.fingerprint().as_bytes().to_vec(), key.primary_key.legacy_key_id().as_ref().to_vec());
            let mut ids = std::iter::once(primary)
                .chain(key.public_subkeys.iter().map(|s| (s.key.fingerprint().as_bytes().to_vec(), s.key.legacy_key_id().as_ref().to_vec())));
            ids.any(|(fp, id)| issuer_fps.contains(&fp) || issuer_ids.contains(&id)).then_some((e, key))
        })
    }
}
