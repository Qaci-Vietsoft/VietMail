//! S/MIME and OpenPGP in the engine (email-encryption spec): identities, correspondents' keys,
//! reading (decryption, verification, EFAIL-safe rendering) and securing outgoing mail.
//!
//! Decrypted plaintext only lives in RAM, in the [`MessageView`] returned to the caller: the
//! stored blob, the store and the search index only ever see the encrypted message. Private
//! keys stay in the OS key store or `gpg-agent` behind `ports::KeyProvider`.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use vietmail_core_types::{
    AccountId, EmailAddress, ErrorCode, MessageId, PlatformService, RecipientKeyProblem, SafeFileName, SignatureCoverage,
    SignatureReport, SignatureStatus, UnverifiableReason,
};
use vietmail_html_blocks::{InlineImage, MAX_HTML_BYTES, MessagePart, PartBody, RenderOptions, render_message};
use vietmail_mime_codec::{ParseLimits, SecurePart, SignatureProtocol, join_entity, secure_parts, split_entity};
use vietmail_openpgp::{KeyOrigin, OwnKey, PublicKeyring};
use vietmail_ports::{CertChainVerifier, CertMetadata, KeyHandle, KeyInfo, KeyProvider, RevocationMode, StoreMutation};
use vietmail_smime::{ContentCipher, Signer};
use zeroize::Zeroizing;

use crate::api::{
    BodyPart,
    CommandResult, Draft, MessageView, Pkcs12Password, QueryResult, SecureProtocol, SecurityOptions, SignatureView,
    SmimeCandidate,
};
use crate::core::{Core, put_setting};
use crate::protection::Assessment;

const IDENTITY: &str = "crypto/identity";
const SMIME_CERTS: &str = "crypto/smime-certs";
const PGP_KEYRING: &str = "crypto/pgp-keyring";
const REMOTE_IMAGES: &str = "display/remote-images";
/// Signed inside encrypted inside signed…: deeper nesting is not unwrapped.
const MAX_NESTING: usize = 4;

/// The OS key services, wired by the composition root.
#[derive(Clone)]
pub struct CryptoDeps {
    pub smime: Option<SmimeDeps>,
    /// OpenPGP private keys (`gpg-agent`). Public-key verification is independent of the agent.
    pub pgp: Option<Arc<dyn KeyProvider>>,
}

/// The private keys and certificate trust policy used for S/MIME.
#[derive(Clone)]
pub struct SmimeDeps {
    /// S/MIME private keys (Windows CNG).
    pub smime_keys: Arc<dyn KeyProvider>,
    /// Certificate chains and `.p12` import (CryptoAPI).
    pub chain: Arc<dyn CertChainVerifier>,
    pub revocation: RevocationMode,
}

/// The account's own keys: public halves and the providers' handles only.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Identity {
    smime: Option<SmimeIdentity>,
    pgp: Option<PgpIdentity>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SmimeIdentity {
    handle: KeyHandle,
    certificate: Vec<u8>,
    metadata: CertMetadata,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PgpIdentity {
    certificate: Vec<u8>,
    signing: KeyHandle,
    decryption: KeyHandle,
}

/// A correspondent's certificate, collected from an intact signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CollectedCert {
    certificate: Vec<u8>,
    emails: Vec<String>,
    /// The sender's client announced AES-GCM in `SMIMECapabilities`.
    aes_gcm: bool,
}

/// One displayable part found while unwrapping.
struct Part {
    html: bool,
    text: Zeroizing<String>,
    decrypted: bool,
}

/// The state of one reading pass.
struct Reading<'a> {
    deps: Option<&'a CryptoDeps>,
    identity: &'a Identity,
    keyring: &'a PublicKeyring,
    from: &'a [EmailAddress],
    now: vietmail_core_types::UtcTimestamp,
    parts: Vec<Part>,
    signatures: Vec<SignatureView>,
    problems: Vec<ErrorCode>,
    collected: Vec<CollectedCert>,
    attachments: Vec<SafeFileName>,
    inline_images: BTreeMap<String, Arc<[u8]>>,
    collect_images: bool,
    decrypted: bool,
}

fn smime_deps(deps: Option<&CryptoDeps>) -> Result<&SmimeDeps, ErrorCode> {
    deps.and_then(|deps| deps.smime.as_ref()).ok_or(ErrorCode::CryptoIdentityMissing)
}

fn pgp_provider(deps: Option<&CryptoDeps>) -> Result<&dyn KeyProvider, ErrorCode> {
    deps.and_then(|deps| deps.pgp.as_deref()).ok_or(ErrorCode::PlatformFailure { service: PlatformService::GpgAgent })
}

/// A store certificate as offered for S/MIME (`None`: not a readable X.509 certificate).
fn smime_candidate(key: KeyInfo) -> Option<SmimeCandidate> {
    let metadata = vietmail_smime::certificate_info(&key.public).ok()?.metadata;
    let email_protection = vietmail_smime::certificate_has_email_protection(&key.public).unwrap_or(false);
    Some(SmimeCandidate { handle: key.handle, metadata, email_protection })
}

/// A verification that failed outright, as a report the reader can show.
fn refused(error: &ErrorCode, coverage: SignatureCoverage) -> SignatureReport {
    let reason = match error {
        ErrorCode::CryptoWeakAlgorithm { .. } => UnverifiableReason::WeakAlgorithm,
        _ => UnverifiableReason::Malformed,
    };
    SignatureReport::new(SignatureStatus::Unverifiable { reason }, false, coverage)
}

impl Reading<'_> {
    fn walk(&mut self, entity: &[u8], decrypted: bool, whole: bool, depth: usize) {
        if depth > MAX_NESTING {
            self.problems.push(ErrorCode::CryptoMalformed);
            return;
        }
        let parts = match secure_parts(entity, &ParseLimits::default()) {
            Ok(p) => p,
            Err(e) => return self.problems.push(e),
        };
        if self.collect_images && parts.iter().any(|p| matches!(p, SecurePart::Text { html: true, .. }))
            && let Ok(parsed) = vietmail_mime_codec::parse(entity, &ParseLimits::default())
        {
            for part in parsed.attachments {
                if part.inline && let Some(cid) = part.content_id
                    && vietmail_html_blocks::inline_image_state(&part.data) == vietmail_core_types::ImageState::Decoded
                {
                    self.inline_images.entry(cid).or_insert_with(|| part.data.into());
                }
            }
        }
        // A signature covers what is displayed only when nothing is shown beside it.
        let whole = whole && parts.len() == 1;
        let coverage = if whole { SignatureCoverage::Whole } else { SignatureCoverage::Partial };
        for part in parts {
            match part {
                SecurePart::Text { html, text } => self.parts.push(Part { html, text: Zeroizing::new(text), decrypted }),
                SecurePart::Signed { protocol, content, signature } => {
                    self.verify(protocol, &content, &signature, coverage);
                    self.walk(&content, decrypted, whole, depth + 1);
                }
                SecurePart::SmimeOpaque { der } => self.smime_opaque(&der, decrypted, whole, coverage, depth),
                SecurePart::PgpEncrypted { data } => self.pgp_encrypted(&data, whole, coverage, depth),
                SecurePart::Attachment { filename } => {
                    self.attachments.push(SafeFileName::sanitize(filename.as_deref().unwrap_or_default()));
                }
            }
        }
    }

    fn smime_verify_context<'b>(&'b self, deps: &'b SmimeDeps, coverage: SignatureCoverage) -> vietmail_smime::VerifyContext<'b> {
        vietmail_smime::VerifyContext {
            from: self.from,
            now: self.now,
            revocation: deps.revocation,
            chain: deps.chain.as_ref(),
            coverage,
        }
    }

    fn record_smime(&mut self, result: Result<vietmail_smime::Verification, ErrorCode>, coverage: SignatureCoverage) -> Option<Vec<u8>> {
        match result {
            Ok(v) => {
                let signer_info = v.signer_certificate.as_deref().and_then(|c| vietmail_smime::certificate_info(c).ok());
                if v.is_intact()
                    && let (Some(cert), Some(info)) = (&v.signer_certificate, &signer_info)
                {
                    self.collected.push(CollectedCert {
                        certificate: cert.clone(),
                        emails: info.emails.clone(),
                        aes_gcm: v.capabilities.aes_gcm,
                    });
                }
                self.signatures.push(SignatureView {
                    protocol: SecureProtocol::Smime,
                    report: v.report,
                    signer: signer_info.map(|i| i.metadata.subject),
                });
                v.content
            }
            Err(e) => {
                self.signatures.push(SignatureView { protocol: SecureProtocol::Smime, report: refused(&e, coverage), signer: None });
                self.problems.push(e);
                None
            }
        }
    }

    fn record_pgp(&mut self, result: Result<vietmail_openpgp::Verification, ErrorCode>, coverage: SignatureCoverage) {
        match result {
            Ok(v) => self.signatures.push(SignatureView { protocol: SecureProtocol::OpenPgp, report: v.report, signer: v.signer }),
            Err(e) => {
                self.signatures.push(SignatureView { protocol: SecureProtocol::OpenPgp, report: refused(&e, coverage), signer: None });
                self.problems.push(e);
            }
        }
    }

    fn pgp_context(&self, coverage: SignatureCoverage) -> vietmail_openpgp::VerifyContext<'_> {
        vietmail_openpgp::VerifyContext { from: self.from, keyring: self.keyring, now: self.now, coverage }
    }

    fn verify(&mut self, protocol: SignatureProtocol, content: &[u8], signature: &[u8], coverage: SignatureCoverage) {
        match protocol {
            SignatureProtocol::Smime => {
                let result = match smime_deps(self.deps) {
                    Ok(deps) => vietmail_smime::verify_detached(content, signature, &self.smime_verify_context(deps, coverage)),
                    Err(e) => Err(e),
                };
                self.record_smime(result, coverage);
            }
            SignatureProtocol::OpenPgp => {
                let result = vietmail_openpgp::verify_detached(content, signature, &self.pgp_context(coverage));
                self.record_pgp(result, coverage);
            }
        }
    }

    fn smime_opaque(&mut self, der: &[u8], decrypted: bool, whole: bool, coverage: SignatureCoverage, depth: usize) {
        let deps = match smime_deps(self.deps) {
            Ok(d) => d,
            Err(e) => return self.problems.push(e),
        };
        if vietmail_smime::is_encrypted(der) {
            let Some(id) = &self.identity.smime else { return self.problems.push(ErrorCode::CryptoNoDecryptionKey) };
            let keys = [vietmail_ports::KeyInfo { handle: id.handle.clone(), public: id.certificate.clone() }];
            match vietmail_smime::decrypt(der, deps.smime_keys.as_ref(), &keys) {
                Ok(entity) => {
                    self.decrypted = true;
                    self.walk(&entity, true, whole, depth + 1);
                }
                Err(e) => self.problems.push(e),
            }
        } else {
            let result = vietmail_smime::verify_opaque(der, &self.smime_verify_context(deps, coverage));
            if let Some(content) = self.record_smime(result, coverage) {
                self.walk(&content, decrypted, whole, depth + 1);
            }
        }
    }

    fn pgp_encrypted(&mut self, data: &[u8], whole: bool, coverage: SignatureCoverage, depth: usize) {
        let (provider, id) = match (pgp_provider(self.deps), &self.identity.pgp) {
            (Ok(d), Some(id)) => (d, id),
            (Err(e), _) => return self.problems.push(e),
            (_, None) => return self.problems.push(ErrorCode::CryptoNoDecryptionKey),
        };
        let own = OwnKey { provider, certificate: &id.certificate, signing: &id.signing, decryption: &id.decryption };
        match vietmail_openpgp::decrypt(data, &own, &self.pgp_context(coverage)) {
            Ok(out) => {
                self.decrypted = true;
                if let Some(sig) = out.signature {
                    self.record_pgp(sig, coverage);
                }
                self.walk(&out.entity, true, whole, depth + 1);
            }
            Err(e) => self.problems.push(e),
        }
    }
}

/// Whether a message is encrypted, and with which protocol.
pub(crate) fn encrypted_protocol(raw: &[u8]) -> Option<SecureProtocol> {
    secure_parts(raw, &ParseLimits::default()).ok()?.iter().find_map(|p| match p {
        SecurePart::SmimeOpaque { der } if vietmail_smime::is_encrypted(der) => Some(SecureProtocol::Smime),
        SecurePart::PgpEncrypted { .. } => Some(SecureProtocol::OpenPgp),
        _ => None,
    })
}

fn lower(a: &EmailAddress) -> String {
    a.addr.to_ascii_lowercase()
}

pub(crate) enum ReadMode {
    Pane,
    Print,
    Query,
}

impl Core {
    fn identity(&self, account: AccountId) -> Result<Identity, ErrorCode> {
        Ok(self.setting(account, IDENTITY)?.unwrap_or_default())
    }

    fn keyring(&self, account: AccountId) -> Result<PublicKeyring, ErrorCode> {
        Ok(self.setting(account, PGP_KEYRING)?.unwrap_or_default())
    }

    fn collected_certs(&self, account: AccountId) -> Result<Vec<CollectedCert>, ErrorCode> {
        Ok(self.setting(account, SMIME_CERTS)?.unwrap_or_default())
    }

    pub(crate) async fn cmd_read_message(&self, account: AccountId, message: MessageId) -> Result<CommandResult, ErrorCode> {
        let raw = match self.cmd_load_body(account, message).await? {
            CommandResult::Body { raw } => raw,
            _ => return Err(ErrorCode::NotFound { entity: vietmail_core_types::EntityKind::Message }),
        };
        Ok(CommandResult::Reading { view: Box::new(self.read_view(account, message, &raw, ReadMode::Pane)?) })
    }

    /// Builds the reading view. A speech/reader query uses the cached body and does not learn keys.
    pub(crate) fn read_view(
        &self,
        account: AccountId,
        message: MessageId,
        raw: &[u8],
        mode: ReadMode,
    ) -> Result<MessageView, ErrorCode> {
        let record = self.message(account, message)?;
        let learn_keys = !matches!(mode, ReadMode::Query);
        let in_junk = self.is_junk(account, &record)?;
        let pane = matches!(mode, ReadMode::Pane);
        let identity = self.identity(account)?;
        let mut keyring = self.keyring(account)?;
        let mut reading = Reading {
            deps: self.crypto.as_ref(),
            identity: &identity,
            keyring: &keyring,
            from: &record.from,
            now: self.now(),
            parts: Vec::new(),
            signatures: Vec::new(),
            problems: Vec::new(),
            collected: Vec::new(),
            attachments: Vec::new(),
            inline_images: BTreeMap::new(),
            collect_images: pane && !in_junk,
            decrypted: false,
        };
        // Private-key operations may wait for a PIN: off the async workers.
        self.blocking(|| reading.walk(raw, false, true, 0));
        let Reading { parts, signatures, problems, collected, attachments, decrypted, inline_images, .. } = reading;

        let allowed: Vec<String> = if pane { Vec::new() } else { self.setting(account, REMOTE_IMAGES)?.unwrap_or_default() };
        let options = RenderOptions {
            allow_remote_images: pane || record.from.iter().any(|f| allowed.contains(&lower(f))),
            in_junk,
            has_decrypted_part: decrypted,
        };
        // Speech only receives sanitized HTML, including when the visual reader uses the
        // literal-text fallback for an oversized message.
        let shown: Vec<MessagePart<'_>> = parts
            .iter()
            .map(|p| MessagePart {
                body: if p.html && p.text.len() <= MAX_HTML_BYTES {
                    PartBody::Html(&p.text)
                } else if p.html && !learn_keys {
                    let mut end = MAX_HTML_BYTES;
                    while !p.text.is_char_boundary(end) {
                        end -= 1;
                    }
                    PartBody::Html(p.text.get(..end).unwrap_or_default())
                } else {
                    PartBody::Text(&p.text)
                },
                decrypted: p.decrypted,
            })
            .collect();
        let images: Vec<_> = inline_images.iter().map(|(content_id, bytes)| InlineImage { content_id, bytes }).collect();
        let blocks = render_message(&shown, &images, &options)?;
        let Assessment { suspicious, warnings, auth_warnings, unsubscribe } = self.assess(account, &record, raw, &blocks)?;
        let invitation = self.invitation(account, &record, raw, suspicious)?;
        let read_receipt = if in_junk { None } else { self.read_receipt_request(account, &record, raw)? };

        // Keys learned from this message: certificates of intact S/MIME signatures, OpenPGP keys
        // attached to it (always `Unverified`).
        let mut txn: Vec<StoreMutation> = Vec::new();
        if learn_keys && !collected.is_empty() {
            let mut certs = self.collected_certs(account)?;
            for c in collected {
                certs.retain(|old| old.certificate != c.certificate);
                certs.push(c);
            }
            txn.push(put_setting(SMIME_CERTS.into(), &certs, Vec::new())?);
        }
        if learn_keys && let Ok(parsed) = vietmail_mime_codec::parse(raw, &ParseLimits::default()) {
            let before = keyring.clone();
            for a in parsed.attachments.iter().filter(|a| a.content_type.eq_ignore_ascii_case("application/pgp-keys")) {
                // An unreadable key is just not collected.
                let _ = keyring.add(&a.data, KeyOrigin::Collected);
            }
            if keyring != before {
                txn.push(put_setting(PGP_KEYRING.into(), &keyring, Vec::new())?);
            }
        }
        if learn_keys {
            self.commit(account, txn)?;
        }
        let bodies = if decrypted {
            Vec::new()
        } else {
            parts.iter().map(|p| BodyPart { html: p.html, text: p.text.as_str().into() }).collect()
        };
        Ok(MessageView {
            blocks,
            bodies,
            inline_images,
            attachments,
            signatures,
            decrypted,
            problems,
            warnings,
            auth_warnings,
            unsubscribe,
            invitation,
            read_receipt,
        })
    }

    pub(crate) fn cmd_import_pkcs12(&self, account: AccountId, pfx: Vec<u8>, password: &Pkcs12Password) -> Result<CommandResult, ErrorCode> {
        let deps = smime_deps(self.crypto.as_ref())?;
        let pfx = Zeroizing::new(pfx);
        let metadata = self.blocking(|| deps.chain.import_pkcs12(&pfx, &password.0))?;
        let keys = self.blocking(|| deps.smime_keys.list_keys())?;
        let key = keys
            .into_iter()
            .find(|k| vietmail_smime::certificate_info(&k.public).is_ok_and(|i| i.metadata.fingerprint_sha256 == metadata.fingerprint_sha256))
            .ok_or(ErrorCode::CryptoIdentityMissing)?;
        self.save_smime_identity(account, key, metadata)
    }

    pub(crate) fn cmd_set_smime_identity(&self, account: AccountId, handle: &KeyHandle) -> Result<CommandResult, ErrorCode> {
        let deps = smime_deps(self.crypto.as_ref())?;
        let keys = self.blocking(|| deps.smime_keys.list_keys())?;
        let key = keys.into_iter().find(|key| &key.handle == handle).ok_or(ErrorCode::CryptoIdentityMissing)?;
        if !vietmail_smime::certificate_has_email_protection(&key.public)? {
            return Err(ErrorCode::CryptoIdentityMissing);
        }
        let metadata = vietmail_smime::certificate_info(&key.public)?.metadata;
        self.save_smime_identity(account, key, metadata)
    }

    fn save_smime_identity(&self, account: AccountId, key: KeyInfo, metadata: CertMetadata) -> Result<CommandResult, ErrorCode> {
        let mut identity = self.identity(account)?;
        identity.smime = Some(SmimeIdentity { handle: key.handle, certificate: key.public, metadata: metadata.clone() });
        self.commit(account, vec![put_setting(IDENTITY.into(), &identity, Vec::new())?])?;
        Ok(CommandResult::Certificate { metadata })
    }

    pub(crate) fn cmd_set_pgp_identity(
        &self,
        account: AccountId,
        certificate: Vec<u8>,
        signing: KeyHandle,
        decryption: KeyHandle,
    ) -> Result<CommandResult, ErrorCode> {
        let fingerprint = vietmail_openpgp::certificate_fingerprint(&certificate)?;
        // One's own key is trusted by definition.
        let mut keyring = self.keyring(account)?;
        keyring.add(&certificate, KeyOrigin::Imported)?;
        keyring.confirm(&fingerprint)?;
        let mut identity = self.identity(account)?;
        identity.pgp = Some(PgpIdentity { certificate, signing, decryption });
        self.commit(
            account,
            vec![put_setting(IDENTITY.into(), &identity, Vec::new())?, put_setting(PGP_KEYRING.into(), &keyring, Vec::new())?],
        )?;
        Ok(CommandResult::Keys { fingerprints: vec![fingerprint] })
    }

    pub(crate) fn cmd_use_own_pgp_key(&self, account: AccountId, certificate: Vec<u8>) -> Result<CommandResult, ErrorCode> {
        self.record(account)?;
        let provider = pgp_provider(self.crypto.as_ref())?;
        let keys = self.blocking(|| provider.list_keys())?;
        let (signing, decryption) = vietmail_openpgp::own_key_handles(&certificate, &keys)?;
        self.cmd_set_pgp_identity(account, certificate, signing, decryption)
    }

    /// The identities in use and the Windows store's certificates S/MIME could use.
    pub(crate) fn query_own_keys(&self, account: AccountId) -> Result<QueryResult, ErrorCode> {
        self.record(account)?;
        let identity = self.identity(account)?;
        let pgp = identity.pgp.as_ref().and_then(|p| vietmail_openpgp::certificate_fingerprint(&p.certificate).ok());
        let listed = smime_deps(self.crypto.as_ref()).and_then(|deps| self.blocking(|| deps.smime_keys.list_keys()));
        let (candidates, store_error) = match listed {
            Ok(keys) => (keys.into_iter().filter_map(smime_candidate).collect(), None),
            Err(e) => (Vec::new(), Some(e)),
        };
        Ok(QueryResult::OwnKeys { smime: identity.smime.map(|s| s.metadata), pgp, candidates, store_error })
    }

    pub(crate) fn cmd_import_public_key(&self, account: AccountId, data: &[u8]) -> Result<CommandResult, ErrorCode> {
        let mut keyring = self.keyring(account)?;
        let fingerprints = keyring.add(data, KeyOrigin::Imported)?;
        self.commit(account, vec![put_setting(PGP_KEYRING.into(), &keyring, Vec::new())?])?;
        Ok(CommandResult::Keys { fingerprints })
    }

    pub(crate) fn cmd_confirm_fingerprint(&self, account: AccountId, fingerprint: &str) -> Result<CommandResult, ErrorCode> {
        let mut keyring = self.keyring(account)?;
        keyring.confirm(fingerprint)?;
        self.commit(account, vec![put_setting(PGP_KEYRING.into(), &keyring, Vec::new())?])?;
        Ok(CommandResult::Done)
    }

    pub(crate) fn cmd_allow_remote_images(&self, account: AccountId, sender: &str, allow: bool) -> Result<CommandResult, ErrorCode> {
        let sender = sender.to_ascii_lowercase();
        let mut allowed: Vec<String> = self.setting(account, REMOTE_IMAGES)?.unwrap_or_default();
        allowed.retain(|s| *s != sender);
        if allow {
            allowed.push(sender);
        }
        self.commit(account, vec![put_setting(REMOTE_IMAGES.into(), &allowed, Vec::new())?])?;
        Ok(CommandResult::Done)
    }

    /// The default security of a reply: an encrypted original is answered encrypted, and its
    /// decrypted text is not quoted into the (stored, synchronised) draft.
    pub(crate) fn reply_security(raw: &[u8]) -> Option<SecurityOptions> {
        encrypted_protocol(raw).map(|p| SecurityOptions { protocol: Some(p), sign: false, encrypt: true })
    }

    /// Signs and / or encrypts the outgoing message as the draft asks. Encryption covers every
    /// recipient (Bcc included) and the sender's own key, so the Sent copy stays readable.
    ///
    /// # Errors
    /// `crypto_identity_missing` without an identity for the protocol;
    /// `crypto_recipient_key { missing | unconfirmed }` for a recipient without a usable key.
    pub(crate) fn secure_outgoing(&self, draft: &Draft, raw: Vec<u8>) -> Result<Vec<u8>, ErrorCode> {
        let s = draft.content.security;
        let Some(protocol) = s.protocol.filter(|_| s.sign || s.encrypt) else { return Ok(raw) };
        let account = draft.account;
        let identity = self.identity(account)?;
        let recipients: Vec<&EmailAddress> =
            draft.content.to.iter().chain(&draft.content.cc).chain(&draft.content.bcc).collect();
        let (outer, mut entity) = split_entity(&raw);
        match protocol {
            SecureProtocol::Smime => {
                let deps = smime_deps(self.crypto.as_ref())?;
                let id = identity.smime.as_ref().ok_or(ErrorCode::CryptoIdentityMissing)?;
                if s.sign {
                    let signer = Signer { provider: deps.smime_keys.as_ref(), key: &id.handle, certificate: &id.certificate, chain: &[] };
                    entity = self.blocking(|| vietmail_smime::sign_entity(&entity, &signer, self.now()))?;
                }
                if s.encrypt {
                    let certs = self.collected_certs(account)?;
                    let mut chosen = Vec::with_capacity(recipients.len());
                    for r in &recipients {
                        let addr = lower(r);
                        let cert = certs.iter().rev().find(|c| c.emails.contains(&addr)).ok_or_else(|| {
                            ErrorCode::CryptoRecipientKey { address: r.addr.clone(), problem: RecipientKeyProblem::Missing }
                        })?;
                        chosen.push(cert);
                    }
                    // AES-GCM only when every recipient announced it; AES-CBC otherwise.
                    let cipher = if chosen.iter().all(|c| c.aes_gcm) { ContentCipher::Aes256Gcm } else { ContentCipher::Aes256Cbc };
                    let mut list: Vec<&[u8]> = chosen.iter().map(|c| c.certificate.as_slice()).collect();
                    list.push(&id.certificate);
                    entity = vietmail_smime::encrypt_entity(&entity, &list, cipher)?;
                }
            }
            SecureProtocol::OpenPgp => {
                let provider = pgp_provider(self.crypto.as_ref())?;
                let id = identity.pgp.as_ref().ok_or(ErrorCode::CryptoIdentityMissing)?;
                let own = OwnKey { provider, certificate: &id.certificate, signing: &id.signing, decryption: &id.decryption };
                entity = if s.encrypt {
                    let keyring = self.keyring(account)?;
                    let mut keys = Vec::with_capacity(recipients.len());
                    for r in &recipients {
                        keys.push(keyring.encryption_key(&r.addr)?.key.as_slice());
                    }
                    self.blocking(|| vietmail_openpgp::encrypt_entity(&entity, &keys, &own, s.sign))?
                } else {
                    self.blocking(|| vietmail_openpgp::sign_entity(&entity, &own))?
                };
            }
        }
        Ok(join_entity(&outer, &entity))
    }
}
