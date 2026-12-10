//! Shared engine state and the helpers every feature module uses.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::{Notify, broadcast};
use vietmail_core_types::{
    AccountId, AccountRecord, EntityKind, ErrorCode, IoKind, MailboxId, MailboxRole, MessageId, StatusWorkflowConfig,
    UtcTimestamp,
};
use vietmail_ports::{
    AiProvider, AttachmentFileWriter, AttachmentTextExtractor, BlobRef, CalendarBridge, Clock, CloudAttachmentUploader, MailBackend, MailStore,
    MailboxRecord, MailboxRights, MessageRecord, Notification, NotificationKind, Notifier, Page, PrintService,
    SecretStore, SpeechEngine, SpellChecker, StoreMutation, SuiteAppLauncher, UnsubscribeClient,
};
use vietmail_search_index::SearchIndex;

use crate::api::DomainEvent;

/// Every message of a mailbox.
pub(crate) const ALL: Page = Page { offset: 0, limit: usize::MAX };

/// The ports the engine runs on, wired by the composition root.
pub struct EngineDeps {
    pub store: Arc<dyn MailStore>,
    pub secrets: Arc<dyn SecretStore>,
    pub clock: Arc<dyn Clock>,
    pub notifier: Option<Arc<dyn Notifier>>,
    /// The OS key stores for S/MIME and OpenPGP; without them secure mail is refused
    /// (`crypto_identity_missing`) and encrypted messages show as undecryptable.
    pub crypto: Option<crate::crypto::CryptoDeps>,
    /// HTTPS for RFC 8058 one-click unsubscribe; without it only `mailto:` unsubscribing is offered.
    pub unsubscribe: Option<Arc<dyn UnsubscribeClient>>,
    /// `vs-proof-vi`; without it spell checking answers `capability_missing`.
    pub spell_checker: Option<Arc<dyn SpellChecker>>,
    /// Organisation storage for large attachments; without it they stay inside the message.
    pub cloud_uploader: Option<Arc<dyn CloudAttachmentUploader>>,
    /// The OS print spooler; without it messages can still be exported for printing.
    pub print_service: Option<Arc<dyn PrintService>>,
    /// `VietCalendar` (contract pending); without it RSVP replies are still sent.
    pub calendar_bridge: Option<Arc<dyn CalendarBridge>>,
    /// Starts VietWord / VietCell / VietSlide / VietPDF; without it attachments only save.
    pub suite_launcher: Option<Arc<dyn SuiteAppLauncher>>,
    /// Writes attachments to disk with Mark-of-the-Web (saving, and opening in a Suite app).
    pub attachment_writer: Option<Arc<dyn AttachmentFileWriter>>,
    /// Reads TXT / PDF / DOCX / XLSX attachments for search; without it only their names are
    /// searchable.
    pub attachment_text: Option<Arc<dyn AttachmentTextExtractor>>,
    /// The AI assistant's HTTP adapter (BYOK cloud / local model); without it every AI command
    /// answers `capability_missing { ai_assistant }`. Each account still chooses its provider.
    pub ai: Option<Arc<dyn AiProvider>>,
    /// OS-native recognition and synthesis. Reading clean text works without this port.
    pub speech: Option<Arc<dyn SpeechEngine>>,
}

/// Tunables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineConfig {
    /// Run the per-account sync/push loops and the outbox worker. Off: everything happens on
    /// explicit commands (tests, one-shot CLI runs).
    pub background: bool,
    /// The user's time zone for `after:`/`before:` (Vietnam: 420).
    pub utc_offset_minutes: i32,
    /// Shared-mailbox workflow keywords.
    pub workflow: StatusWorkflowConfig,
    /// How long one push wait (IMAP IDLE / EventSource) lasts before a routine resync.
    pub push_timeout: std::time::Duration,
    /// How often the outbox worker looks for due items.
    pub outbox_tick: std::time::Duration,
    /// Automatic retries of a transiently failed submission before the user must retry.
    pub max_send_retries: u32,
    /// Attachments weighing more than this in all are offered as cloud links (bytes).
    pub cloud_link_threshold: u64,
    /// The quarantined folder attachments are copied to before a Suite application opens them.
    pub attachment_open_dir: Option<std::path::PathBuf>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            background: true,
            utc_offset_minutes: 420,
            workflow: StatusWorkflowConfig::default(),
            push_timeout: std::time::Duration::from_secs(300),
            outbox_tick: std::time::Duration::from_secs(1),
            max_send_retries: 5,
            cloud_link_threshold: 20 * 1024 * 1024,
            attachment_open_dir: None,
        }
    }
}

/// The live, in-memory side of one account (never persisted: credentials stay in RAM here
/// and in the OS secret store only).
pub(crate) struct AccountRuntime {
    pub backend: Arc<dyn MailBackend>,
    pub auth_required: bool,
    /// One sync pass at a time per account.
    pub sync_lock: Arc<tokio::sync::Mutex<()>>,
    /// One outbox run at a time per account: an item is never dispatched twice.
    pub outbox_lock: Arc<tokio::sync::Mutex<()>>,
    /// Wakes the account's background loop (new local operation, resumed credentials).
    pub kick: Arc<Notify>,
    pub worker: Option<tokio::task::JoinHandle<()>>,
}

/// Engine state shared by the facade and its background tasks.
pub(crate) struct Core {
    /// Itself, for spawning background tasks from `&self`.
    pub me: std::sync::Weak<Core>,
    pub store: Arc<dyn MailStore>,
    pub secrets: Arc<dyn SecretStore>,
    pub clock: Arc<dyn Clock>,
    pub notifier: Option<Arc<dyn Notifier>>,
    pub crypto: Option<crate::crypto::CryptoDeps>,
    pub unsubscribe: Option<Arc<dyn UnsubscribeClient>>,
    pub spell_checker: Option<Arc<dyn SpellChecker>>,
    pub cloud_uploader: Option<Arc<dyn CloudAttachmentUploader>>,
    pub print_service: Option<Arc<dyn PrintService>>,
    pub calendar_bridge: Option<Arc<dyn CalendarBridge>>,
    pub suite_launcher: Option<Arc<dyn SuiteAppLauncher>>,
    pub attachment_writer: Option<Arc<dyn AttachmentFileWriter>>,
    pub attachment_text: Option<Arc<dyn AttachmentTextExtractor>>,
    pub ai: Option<Arc<dyn AiProvider>>,
    pub speech: Option<Arc<dyn SpeechEngine>>,
    /// Attachment text already read (memory only).
    pub text_cache: Mutex<crate::search::TextCache>,
    pub config: EngineConfig,
    pub events: broadcast::Sender<DomainEvent>,
    pub accounts: Mutex<HashMap<AccountId, AccountRuntime>>,
    /// Offline search indexes, built on first use and then kept up to date.
    pub indexes: Mutex<HashMap<AccountId, SearchIndex>>,
}

/// Locks a std mutex; a poisoned one means a task panicked mid-update.
pub(crate) fn lock<T>(m: &Mutex<T>) -> Result<MutexGuard<'_, T>, ErrorCode> {
    m.lock().map_err(|_| ErrorCode::StorageIo { kind: IoKind::Other })
}

/// Failures worth retrying later on their own.
pub(crate) const fn is_transient(e: &ErrorCode) -> bool {
    matches!(e, ErrorCode::NetworkUnavailable | ErrorCode::ServerTemporarilyUnavailable { .. })
}

/// Failures that need the user to sign in again.
pub(crate) const fn is_auth(e: &ErrorCode) -> bool {
    matches!(e, ErrorCode::AuthRequired { .. })
}

impl Core {
    pub(crate) fn emit(&self, event: DomainEvent) {
        // No subscriber is not an error.
        let _ = self.events.send(event);
    }

    pub(crate) fn notify(&self, account: AccountId, kind: NotificationKind) {
        if let Some(n) = &self.notifier {
            // A failed toast must never fail the operation that triggered it.
            let _ = n.notify(&Notification { account: Some(account), kind });
        }
    }

    pub(crate) fn now(&self) -> UtcTimestamp {
        self.clock.now_utc()
    }

    /// Runs a blocking port call (disk, OS vault) without stalling the async workers.
    pub(crate) fn blocking<R>(&self, f: impl FnOnce() -> R) -> R {
        tokio::task::block_in_place(f)
    }

    // ---- accounts ----------------------------------------------------------------------

    pub(crate) fn record(&self, account: AccountId) -> Result<AccountRecord, ErrorCode> {
        let all = self.blocking(|| self.store.accounts())?;
        all.into_iter().find(|a| a.id == account).ok_or(ErrorCode::NotFound { entity: EntityKind::Account })
    }

    /// The account's server, unless it is detached or waiting for a new sign-in.
    pub(crate) fn backend(&self, account: AccountId) -> Result<Arc<dyn MailBackend>, ErrorCode> {
        let map = lock(&self.accounts)?;
        let rt = map.get(&account).ok_or(ErrorCode::NetworkUnavailable)?;
        if rt.auth_required {
            return Err(ErrorCode::AuthRequired { account });
        }
        Ok(Arc::clone(&rt.backend))
    }

    pub(crate) fn sync_lock(&self, account: AccountId) -> Result<Arc<tokio::sync::Mutex<()>>, ErrorCode> {
        let map = lock(&self.accounts)?;
        map.get(&account).map(|rt| Arc::clone(&rt.sync_lock)).ok_or(ErrorCode::NetworkUnavailable)
    }

    pub(crate) fn outbox_lock(&self, account: AccountId) -> Result<Arc<tokio::sync::Mutex<()>>, ErrorCode> {
        let map = lock(&self.accounts)?;
        map.get(&account).map(|rt| Arc::clone(&rt.outbox_lock)).ok_or(ErrorCode::NetworkUnavailable)
    }

    /// Wakes the account's background loop, if it runs.
    pub(crate) fn kick(&self, account: AccountId) {
        if let Ok(map) = lock(&self.accounts)
            && let Some(rt) = map.get(&account)
        {
            rt.kick.notify_one();
        }
    }

    /// Records a refused sign-in: stop every automatic retry and tell the user.
    pub(crate) fn auth_failed(&self, account: AccountId) {
        let newly = match lock(&self.accounts) {
            Ok(mut map) => map.get_mut(&account).is_some_and(|rt| !std::mem::replace(&mut rt.auth_required, true)),
            Err(_) => false,
        };
        if newly {
            self.emit(DomainEvent::AuthRequired { account });
            self.notify(account, NotificationKind::AuthRequired);
        }
    }

    /// Routes an error of a server call: auth failures park the account.
    pub(crate) fn on_server_error(&self, account: AccountId, e: &ErrorCode) {
        if is_auth(e) {
            self.auth_failed(account);
        }
    }

    // ---- store -------------------------------------------------------------------------

    /// Applies a transaction and keeps the search index in step.
    pub(crate) fn commit(&self, account: AccountId, txn: Vec<StoreMutation>) -> Result<(), ErrorCode> {
        if txn.is_empty() {
            return Ok(());
        }
        let touched: Vec<(MessageId, bool)> = txn
            .iter()
            .filter_map(|m| match m {
                StoreMutation::UpsertMessage { message } => Some((message.id, true)),
                StoreMutation::RemoveMessage { id } => Some((*id, false)),
                _ => None,
            })
            .collect();
        self.blocking(|| self.store.apply(account, txn))?;
        if !touched.is_empty() {
            self.reindex(account, &touched);
        }
        Ok(())
    }

    pub(crate) fn mailboxes(&self, account: AccountId) -> Result<Vec<MailboxRecord>, ErrorCode> {
        self.blocking(|| self.store.mailboxes(account))
    }

    pub(crate) fn mailbox(&self, account: AccountId, id: MailboxId) -> Result<MailboxRecord, ErrorCode> {
        self.mailboxes(account)?
            .into_iter()
            .find(|m| m.id == id)
            .ok_or(ErrorCode::NotFound { entity: EntityKind::Mailbox })
    }

    pub(crate) fn mailbox_by_role(&self, account: AccountId, role: MailboxRole) -> Result<MailboxRecord, ErrorCode> {
        self.mailboxes(account)?
            .into_iter()
            .find(|m| m.role == Some(role))
            .ok_or(ErrorCode::NotFound { entity: EntityKind::Mailbox })
    }

    pub(crate) fn message(&self, account: AccountId, id: MessageId) -> Result<MessageRecord, ErrorCode> {
        self.blocking(|| self.store.message(account, id))?.ok_or(ErrorCode::NotFound { entity: EntityKind::Message })
    }

    pub(crate) fn messages_in(&self, account: AccountId, mailbox: MailboxId) -> Result<Vec<MessageRecord>, ErrorCode> {
        self.blocking(|| self.store.messages_in_mailbox(account, mailbox, ALL))
    }

    /// Every message of the account (each once, whatever the number of its mailboxes).
    pub(crate) fn all_messages(&self, account: AccountId) -> Result<Vec<MessageRecord>, ErrorCode> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for mb in self.mailboxes(account)? {
            for m in self.messages_in(account, mb.id)? {
                if seen.insert(m.id) {
                    out.push(m);
                }
            }
        }
        Ok(out)
    }

    pub(crate) fn put_blob(&self, account: AccountId, bytes: &[u8]) -> Result<BlobRef, ErrorCode> {
        self.blocking(|| self.store.put_blob(account, bytes))
    }

    pub(crate) fn read_blob(&self, account: AccountId, blob: &BlobRef) -> Result<Vec<u8>, ErrorCode> {
        self.blocking(|| self.store.read_blob(account, blob))
    }

    // ---- settings (engine configuration kept in the account's log) ---------------------

    pub(crate) fn setting<T: DeserializeOwned>(&self, account: AccountId, key: &str) -> Result<Option<T>, ErrorCode> {
        match self.blocking(|| self.store.setting(account, key))? {
            Some(text) => serde_json::from_str(&text).map(Some).map_err(|_| ErrorCode::StorageCorrupted),
            None => Ok(None),
        }
    }

    pub(crate) fn settings<T: DeserializeOwned>(&self, account: AccountId, prefix: &str) -> Result<Vec<T>, ErrorCode> {
        self.blocking(|| self.store.settings(account, prefix))?
            .into_iter()
            .map(|(_, text)| serde_json::from_str(&text).map_err(|_| ErrorCode::StorageCorrupted))
            .collect()
    }

    // ---- permissions -------------------------------------------------------------------

    /// Fails with `permission_denied` unless `allowed(rights)` holds for every mailbox given,
    /// and never allows writes into a read-only shared account.
    pub(crate) fn require(
        &self,
        account: &AccountRecord,
        mailboxes: &[MailboxId],
        allowed: impl Fn(&MailboxRights) -> bool,
    ) -> Result<(), ErrorCode> {
        let all = self.mailboxes(account.id)?;
        let read_only = account.shared.as_ref().is_some_and(|s| s.read_only);
        for id in mailboxes {
            let rights = all.iter().find(|m| m.id == *id).map_or(MailboxRights::OWNER, MailboxRecord::effective_rights);
            if read_only || !allowed(&rights) {
                return Err(ErrorCode::PermissionDenied { mailbox: *id });
            }
        }
        Ok(())
    }
}

/// A `PutSetting` mutation holding `value` as JSON.
pub(crate) fn put_setting<T: Serialize>(key: String, value: &T, blobs: Vec<BlobRef>) -> Result<StoreMutation, ErrorCode> {
    let value = serde_json::to_string(value).map_err(|_| ErrorCode::StorageCorrupted)?;
    Ok(StoreMutation::PutSetting { key, value, blobs })
}
