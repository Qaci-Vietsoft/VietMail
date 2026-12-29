//! Test support: an in-process stand-in mail server at the port level (JMAP-like, Gmail-like
//! and plain-IMAP-like), a manual clock, an in-memory secret vault and an engine harness over
//! the real on-disk store.
#![allow(dead_code)]

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::{Notify, broadcast};
use vietmail_core_types::{
    AccountCapabilities, AccountId, AccountRecord, DelayedSendCapability, EmailAddress, ErrorCode, GmailMsgId,
    JmapEmailId, Keyword, LabelModel, MailboxId, MailboxRole, MessageId, Protocol, ProviderKind, PushMode,
    ServerMailboxRef, ServerMessageRef, UtcTimestamp,
};
use vietmail_engine::{
    Command, CommandResult, CryptoDeps, DomainEvent, EngineConfig, EngineDeps, EngineFacade, Query, QueryResult, SyncReport,
};
use vietmail_ports::{
    ChangeSet, ChangesOutcome, ChangesRequest, Clock, ConcurrencyGuard, MailBackend, MailStore, MailboxRecord,
    MailboxRights, MessageRecord, Notification, NotificationKind, Notifier, OpOutcome, Page, PushSignal, RemoteIdentity,
    RemoteMailbox, RemoteMessage, RemoteOp, RemoteSharedAccount, SearchCriterion, SearchPage, SecretBytes, SecretKey,
    SecretKind, SecretStore, ServerSearch, SubmitError, SubmitOutcome, SubmitRequest, SyncCursor, SyncScope,
    UnsubscribeClient, CloudAttachmentUploader, PrintService, SpellChecker, AttachmentFileWriter, CalendarBridge,
    SuiteAppLauncher, SieveScriptText,
};
use vietmail_storage::FileMailStore;

pub const ALL: Page = Page { offset: 0, limit: usize::MAX };
pub const HOUR_MS: i64 = 3_600_000;
pub const DAY_MS: i64 = 86_400_000;
/// 2026-12-08T00:00:00Z
pub const T0: i64 = 1_796_688_000_000;

// ---- clock, secrets, notifier --------------------------------------------------------------

pub struct ManualClock(AtomicI64);

impl ManualClock {
    pub fn new(ms: i64) -> Arc<Self> {
        Arc::new(Self(AtomicI64::new(ms)))
    }
    pub fn advance(&self, ms: i64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
    pub fn now(&self) -> UtcTimestamp {
        UtcTimestamp::from_millis(self.0.load(Ordering::SeqCst))
    }
}

impl Clock for ManualClock {
    fn now_utc(&self) -> UtcTimestamp {
        self.now()
    }
    fn monotonic(&self) -> Duration {
        Duration::from_millis(u64::try_from(self.0.load(Ordering::SeqCst)).unwrap_or(0))
    }
}

#[derive(Default)]
pub struct MemorySecrets(pub Mutex<HashMap<(AccountId, SecretKind), Vec<u8>>>);

impl SecretStore for MemorySecrets {
    fn max_secret_len(&self) -> usize {
        2560
    }
    fn put(&self, key: &SecretKey, secret: &[u8]) -> Result<(), ErrorCode> {
        self.0.lock().unwrap().insert((key.account, key.kind), secret.to_vec());
        Ok(())
    }
    fn get(&self, key: &SecretKey) -> Result<Option<SecretBytes>, ErrorCode> {
        Ok(self.0.lock().unwrap().get(&(key.account, key.kind)).cloned().map(zeroize::Zeroizing::new))
    }
    fn delete(&self, key: &SecretKey) -> Result<(), ErrorCode> {
        self.0.lock().unwrap().remove(&(key.account, key.kind));
        Ok(())
    }
    fn delete_all_for(&self, account: AccountId) -> Result<(), ErrorCode> {
        self.0.lock().unwrap().retain(|(a, _), _| *a != account);
        Ok(())
    }
}

#[derive(Default)]
pub struct RecordingNotifier(pub Mutex<Vec<Notification>>);

impl Notifier for RecordingNotifier {
    fn notify(&self, n: &Notification) -> Result<(), ErrorCode> {
        self.0.lock().unwrap().push(n.clone());
        Ok(())
    }
}

impl RecordingNotifier {
    pub fn kinds(&self) -> Vec<NotificationKind> {
        self.0.lock().unwrap().iter().map(|n| n.kind.clone()).collect()
    }
}

// ---- messages ------------------------------------------------------------------------------

/// A small RFC 5322 message.
pub fn mail(from: &str, to: &str, subject: &str, message_id: &str, body: &str) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\nMessage-ID: <{message_id}>\r\nDate: Tue, 8 Dec 2026 08:00:00 +0700\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{body}\r\n"
    )
    .into_bytes()
}

fn header_block(raw: &[u8]) -> Vec<u8> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").map_or(raw.len(), |p| p + 4);
    raw[..end].to_vec()
}

fn fold(s: &str) -> String {
    vietmail_search_index::normalize(s)
}

// ---- the stand-in server -------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    /// Stalwart over JMAP: account-wide state, multi-mailbox labels.
    Jmap,
    /// Gmail over IMAP: one id per message across labels.
    Gmail,
    /// Plain IMAP: one UID per mailbox, keyword labels.
    Imap,
}

#[derive(Debug, Clone)]
pub struct Msg {
    pub key: u64,
    pub raw: Vec<u8>,
    pub boxes: Vec<ServerMailboxRef>,
    pub keywords: BTreeSet<Keyword>,
    pub received_at: UtcTimestamp,
    /// State at which the message last changed.
    pub changed_at: u64,
}

pub struct State {
    pub caps: AccountCapabilities,
    pub mailboxes: Vec<RemoteMailbox>,
    pub msgs: Vec<Msg>,
    pub state: u64,
    /// (state, key, destroyed)
    pub log: Vec<(u64, u64, bool)>,
    pub uidvalidity: u32,
    pub next_key: u64,
    pub resync_once: bool,
    pub offline: bool,
    pub auth_revoked: bool,
    /// The connection hangs once the message is on the wire (a crash before the reply).
    pub hang_submit: bool,
    pub submit_script: VecDeque<Result<SubmitOutcome, SubmitError>>,
    pub submitted: Vec<SubmitRequest>,
    pub applied: Vec<RemoteOp>,
    pub cancelled: Vec<String>,
    pub installed_rules: Vec<String>,
    /// The Sieve scripts on the server (rules and vacation land here too).
    pub sieve: Vec<SieveScriptText>,
    pub signatures: Vec<(String, String, String)>,
    pub identities: Vec<RemoteIdentity>,
    pub shared: Vec<(RemoteSharedAccount, Arc<FakeServer>)>,
    pub calls: usize,
    pub list_mailbox_calls: usize,
    pub fetched_scopes: Vec<SyncScope>,
    pub wait_timeouts: Vec<Duration>,
    /// The messages asked for by each `fetch_raw_many` call.
    pub raw_batches: Vec<Vec<ServerMessageRef>>,
    /// IMAP with CONDSTORE (Gmail): an incremental pass also reports flag changes of messages
    /// older than the sync window, flags only (no header), as `UID FETCH … CHANGEDSINCE` does.
    pub condstore_past_window: bool,
}

pub struct FakeServer {
    pub flavor: Flavor,
    pub st: Mutex<State>,
    pub address: String,
    changed: Notify,
    /// Maps local mailbox ids to server names (IMAP), as the composition root does.
    directory: Mutex<Option<(std::sync::Weak<dyn MailStore>, AccountId)>>,
    pub wait_calls: AtomicUsize,
}

fn mbox(flavor: Flavor, name: &str, role: Option<MailboxRole>) -> RemoteMailbox {
    let server = match flavor {
        Flavor::Jmap => ServerMailboxRef::Jmap { id: format!("mb-{}", fold(name).replace(' ', "-")) },
        _ => ServerMailboxRef::Imap { name: name.into(), delimiter: Some('/') },
    };
    RemoteMailbox { server, name: name.into(), parent: None, role, rights: MailboxRights::OWNER }
}

impl Flavor {
    /// The provider a real account of this kind would have.
    pub fn provider(self) -> ProviderKind {
        match self {
            Self::Jmap => ProviderKind::Stalwart,
            Self::Gmail => ProviderKind::Gmail,
            Self::Imap => ProviderKind::GenericImap,
        }
    }
}

impl FakeServer {
    pub fn new(flavor: Flavor, address: &str) -> Arc<Self> {
        let (caps, boxes) = match flavor {
            Flavor::Jmap => (
                AccountCapabilities {
                    sieve: true,
                    delayed_send: Some(DelayedSendCapability { max_seconds: 7 * 86_400 }),
                    sharing: true,
                    label_model: LabelModel::JmapMultiMailbox,
                    server_threading: true,
                    push_mode: PushMode::JmapEventSource,
                    cloud_upload_limit: None,
                    max_message_size: None,
                    vacation_sieve: true,
                },
                vec![
                    mbox(flavor, "Inbox", Some(MailboxRole::Inbox)),
                    mbox(flavor, "Sent", Some(MailboxRole::Sent)),
                    mbox(flavor, "Drafts", Some(MailboxRole::Drafts)),
                    mbox(flavor, "Trash", Some(MailboxRole::Trash)),
                    mbox(flavor, "Junk", Some(MailboxRole::Junk)),
                ],
            ),
            Flavor::Gmail => (
                AccountCapabilities {
                    sieve: false,
                    delayed_send: None,
                    sharing: false,
                    label_model: LabelModel::GmailLabels,
                    server_threading: true,
                    push_mode: PushMode::ImapIdle,
                    cloud_upload_limit: None,
                    max_message_size: None,
                    vacation_sieve: false,
                },
                vec![
                    mbox(flavor, "INBOX", Some(MailboxRole::Inbox)),
                    mbox(flavor, "[Gmail]/Sent Mail", Some(MailboxRole::Sent)),
                    mbox(flavor, "[Gmail]/Drafts", Some(MailboxRole::Drafts)),
                    mbox(flavor, "[Gmail]/Trash", Some(MailboxRole::Trash)),
                    mbox(flavor, "[Gmail]/Spam", Some(MailboxRole::Junk)),
                ],
            ),
            Flavor::Imap => (
                AccountCapabilities { push_mode: PushMode::ImapIdle, ..AccountCapabilities::default() },
                vec![
                    mbox(flavor, "INBOX", Some(MailboxRole::Inbox)),
                    mbox(flavor, "Sent", Some(MailboxRole::Sent)),
                    mbox(flavor, "Drafts", Some(MailboxRole::Drafts)),
                    mbox(flavor, "Trash", Some(MailboxRole::Trash)),
                    mbox(flavor, "Junk", Some(MailboxRole::Junk)),
                ],
            ),
        };
        Arc::new(Self {
            flavor,
            address: address.into(),
            st: Mutex::new(State {
                caps,
                mailboxes: boxes,
                msgs: Vec::new(),
                state: 1,
                log: Vec::new(),
                uidvalidity: 1,
                next_key: 1,
                resync_once: false,
                offline: false,
                auth_revoked: false,
                hang_submit: false,
                submit_script: VecDeque::new(),
                submitted: Vec::new(),
                applied: Vec::new(),
                cancelled: Vec::new(),
                installed_rules: Vec::new(),
                sieve: Vec::new(),
                signatures: Vec::new(),
                identities: vec![RemoteIdentity {
                    id: format!("id-{address}"),
                    name: address.into(),
                    email: EmailAddress::new(address),
                    text_signature: String::new(),
                    html_signature: String::new(),
                }],
                shared: Vec::new(),
                calls: 0,
                list_mailbox_calls: 0,
                fetched_scopes: Vec::new(),
                wait_timeouts: Vec::new(),
                raw_batches: Vec::new(),
                condstore_past_window: false,
            }),
            changed: Notify::new(),
            directory: Mutex::new(None),
            wait_calls: AtomicUsize::new(0),
        })
    }

    pub fn bind(&self, store: Arc<dyn MailStore>, account: AccountId) {
        *self.directory.lock().unwrap() = Some((Arc::downgrade(&store), account));
    }

    pub fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.st.lock().unwrap()
    }

    pub fn take_fetched_scopes(&self) -> Vec<SyncScope> {
        std::mem::take(&mut self.st().fetched_scopes)
    }

    /// The server reference of a mailbox by name.
    pub fn mailbox(&self, name: &str) -> ServerMailboxRef {
        self.st().mailboxes.iter().find(|m| m.name == name).map(|m| m.server.clone()).unwrap()
    }

    pub fn add_mailbox(&self, name: &str) -> ServerMailboxRef {
        let mb = mbox(self.flavor, name, None);
        let r = mb.server.clone();
        self.st().mailboxes.push(mb);
        r
    }

    /// Delivers a message into mailboxes (by name); returns its key.
    pub fn deliver(&self, raw: Vec<u8>, boxes: &[&str], received_at: UtcTimestamp) -> u64 {
        let key = self.deliver_silently(raw, boxes, received_at);
        self.changed.notify_waiters();
        key
    }

    pub fn deliver_silently(&self, raw: Vec<u8>, boxes: &[&str], received_at: UtcTimestamp) -> u64 {
        let refs: Vec<ServerMailboxRef> = boxes.iter().map(|b| self.mailbox(b)).collect();
        {
            let mut st = self.st();
            st.state += 1;
            let key = st.next_key;
            st.next_key += 1;
            let changed_at = st.state;
            st.msgs.push(Msg { key, raw, boxes: refs, keywords: BTreeSet::new(), received_at, changed_at });
            st.log.push((changed_at, key, false));
            key
        }
    }

    /// Another client changes a message's keywords.
    pub fn touch_keywords(&self, key: u64, set: &[&str], unset: &[&str]) {
        let mut st = self.st();
        st.state += 1;
        let now = st.state;
        let m = st.msgs.iter_mut().find(|m| m.key == key).unwrap();
        for k in unset {
            m.keywords.remove(&Keyword::new(k).unwrap());
        }
        for k in set {
            m.keywords.insert(Keyword::new(k).unwrap());
        }
        m.changed_at = now;
        st.log.push((now, key, false));
    }

    /// Another client files a message into one more mailbox (label).
    pub fn add_to(&self, key: u64, name: &str) {
        let r = self.mailbox(name);
        let mut st = self.st();
        let m = st.msgs.iter_mut().find(|m| m.key == key).unwrap();
        m.boxes.push(r);
        Self::bump(&mut st, key, false);
    }

    /// Another device saves a newer version of a draft (a new message replacing the old).
    pub fn replace_draft(&self, old: u64, raw: Vec<u8>) -> u64 {
        let drafts = self.st().mailboxes.iter().find(|m| m.role == Some(MailboxRole::Drafts)).map(|m| m.name.clone()).unwrap();
        self.destroy(old);
        let key = self.deliver(raw, &[drafts.as_str()], UtcTimestamp::from_millis(T0));
        self.touch_keywords(key, &[Keyword::DRAFT, Keyword::SEEN], &[]);
        key
    }

    /// Raw bodies of the messages in a mailbox, as text.
    pub fn texts_in(&self, name: &str) -> Vec<String> {
        self.msgs_in(name).iter().map(|m| String::from_utf8_lossy(&m.raw).into_owned()).collect()
    }

    /// Destroys a message server-side (another device / expunge).
    pub fn destroy(&self, key: u64) {
        let mut st = self.st();
        st.state += 1;
        let now = st.state;
        st.msgs.retain(|m| m.key != key);
        st.log.push((now, key, true));
    }

    pub fn msg(&self, key: u64) -> Option<Msg> {
        self.st().msgs.iter().find(|m| m.key == key).cloned()
    }

    pub fn keywords(&self, key: u64) -> Vec<String> {
        self.msg(key).map(|m| m.keywords.iter().map(|k| k.as_str().to_owned()).collect()).unwrap_or_default()
    }

    pub fn msgs_in(&self, name: &str) -> Vec<Msg> {
        let r = self.mailbox(name);
        self.st().msgs.iter().filter(|m| m.boxes.contains(&r)).cloned().collect()
    }

    pub fn add_shared(&self, account_id: &str, name: &str, read_only: bool, server: Arc<FakeServer>) {
        self.st().shared.push((RemoteSharedAccount { account_id: account_id.into(), name: name.into(), read_only }, server));
    }

    fn gate(&self, account: AccountId) -> Result<(), ErrorCode> {
        let mut st = self.st();
        st.calls += 1;
        if st.auth_revoked {
            return Err(ErrorCode::AuthRequired { account });
        }
        if st.offline {
            return Err(ErrorCode::NetworkUnavailable);
        }
        Ok(())
    }

    fn account_id(&self) -> AccountId {
        self.directory.lock().unwrap().as_ref().map_or_else(AccountId::new, |(_, a)| *a)
    }

    fn local_mailbox(&self, id: MailboxId) -> Option<MailboxRecord> {
        let dir = self.directory.lock().unwrap();
        let (store, account) = dir.as_ref()?;
        store.upgrade()?.mailboxes(*account).ok()?.into_iter().find(|m| m.id == id)
    }

    fn local_id(&self, r: &ServerMailboxRef) -> Option<MailboxId> {
        let dir = self.directory.lock().unwrap();
        let (store, account) = dir.as_ref()?;
        store.upgrade()?.mailboxes(*account).ok()?.into_iter().find(|m| m.server.as_ref() == Some(r)).map(|m| m.id)
    }

    fn msg_ref(&self, m: &Msg, scope_mailbox: Option<MailboxId>, uidvalidity: u32) -> ServerMessageRef {
        match self.flavor {
            Flavor::Jmap => ServerMessageRef::Jmap { id: JmapEmailId(format!("M{}", m.key)) },
            Flavor::Gmail => ServerMessageRef::Gmail { msgid: GmailMsgId(m.key) },
            Flavor::Imap => ServerMessageRef::Imap {
                mailbox: scope_mailbox.or_else(|| m.boxes.first().and_then(|b| self.local_id(b))).unwrap_or_default(),
                uidvalidity,
                uid: u32::try_from(m.key).unwrap(),
            },
        }
    }

    fn remote(&self, m: &Msg, scope_mailbox: Option<MailboxId>, uidvalidity: u32) -> RemoteMessage {
        RemoteMessage {
            server: self.msg_ref(m, scope_mailbox, uidvalidity),
            mailboxes: m.boxes.clone(),
            keywords: m.keywords.iter().cloned().collect(),
            server_thread_id: None,
            received_at: m.received_at,
            size: m.raw.len() as u64,
            headers: Some(header_block(&m.raw)),
        }
    }

    fn key_of(r: &ServerMessageRef) -> u64 {
        match r {
            ServerMessageRef::Jmap { id } => id.0.trim_start_matches('M').parse().unwrap_or(0),
            ServerMessageRef::Gmail { msgid } => msgid.0,
            ServerMessageRef::Imap { uid, .. } => u64::from(*uid),
        }
    }

    fn find(&self, r: &ServerMessageRef) -> Option<usize> {
        let st = self.st();
        let key = Self::key_of(r);
        if let ServerMessageRef::Imap { uidvalidity, .. } = r
            && *uidvalidity != st.uidvalidity
        {
            return None;
        }
        st.msgs.iter().position(|m| m.key == key)
    }

    fn bump(st: &mut State, key: u64, destroyed: bool) {
        st.state += 1;
        let now = st.state;
        if let Some(m) = st.msgs.iter_mut().find(|m| m.key == key) {
            m.changed_at = now;
        }
        st.log.push((now, key, destroyed));
    }

    /// Plain IMAP `UIDVALIDITY` reset: every UID renumbered.
    pub fn reset_uidvalidity(&self) {
        let mut st = self.st();
        st.uidvalidity += 1;
        let base = st.next_key + 100;
        for (i, m) in st.msgs.iter_mut().enumerate() {
            m.key = base + i as u64;
        }
        st.next_key = base + 1000;
    }
}

#[async_trait]
impl MailBackend for FakeServer {
    async fn capabilities(&self) -> Result<AccountCapabilities, ErrorCode> {
        self.gate(self.account_id())?;
        Ok(self.st().caps.clone())
    }

    async fn list_mailboxes(&self) -> Result<Vec<RemoteMailbox>, ErrorCode> {
        self.gate(self.account_id())?;
        let mut st = self.st();
        st.list_mailbox_calls += 1;
        Ok(st.mailboxes.clone())
    }

    async fn fetch_changes(&self, req: &ChangesRequest) -> Result<ChangesOutcome, ErrorCode> {
        self.gate(self.account_id())?;
        self.st().fetched_scopes.push(req.scope.clone());
        let window = req.window_start.unwrap_or(UtcTimestamp::from_millis(i64::MIN));
        match (&req.scope, self.flavor) {
            (SyncScope::Account, Flavor::Jmap) => {
                let mut st = self.st();
                let since = match &req.since {
                    None => None,
                    Some(SyncCursor::Jmap { state }) => Some(state.parse::<u64>().unwrap()),
                    Some(_) => return Err(ErrorCode::ProtocolViolation { protocol: Protocol::Jmap }),
                };
                if since.is_some() && std::mem::take(&mut st.resync_once) {
                    return Ok(ChangesOutcome::ResyncRequired);
                }
                let cursor = SyncCursor::Jmap { state: st.state.to_string() };
                let msgs = st.msgs.clone();
                let log = st.log.clone();
                drop(st);
                let (upserted, destroyed) = match since {
                    None => (msgs.iter().filter(|m| m.received_at >= window).map(|m| self.remote(m, None, 0)).collect(), Vec::new()),
                    Some(s) => {
                        let touched: BTreeSet<u64> = log.iter().filter(|(st, _, _)| *st > s).map(|(_, k, _)| *k).collect();
                        let up = msgs.iter().filter(|m| touched.contains(&m.key)).map(|m| self.remote(m, None, 0)).collect();
                        let gone = touched
                            .iter()
                            .filter(|k| !msgs.iter().any(|m| m.key == **k))
                            .map(|k| ServerMessageRef::Jmap { id: JmapEmailId(format!("M{k}")) })
                            .collect();
                        (up, gone)
                    }
                };
                Ok(ChangesOutcome::Changes { changes: ChangeSet { upserted, destroyed, cursor, has_more: false, present: None } })
            }
            (SyncScope::Mailbox { id }, Flavor::Gmail | Flavor::Imap) => {
                let local = self.local_mailbox(*id).ok_or(ErrorCode::NotFound { entity: vietmail_core_types::EntityKind::Mailbox })?;
                let server_ref = local.server.clone().unwrap();
                let st = self.st();
                let uidvalidity = st.uidvalidity;
                if let Some(SyncCursor::Imap { uidvalidity: seen, .. }) = &req.since
                    && *seen != uidvalidity
                {
                    return Ok(ChangesOutcome::ResyncRequired);
                }
                let cursor = SyncCursor::Imap { uidvalidity, uid_next: u32::try_from(st.next_key).unwrap(), highest_modseq: Some(st.state) };
                let in_box: Vec<Msg> = st.msgs.iter().filter(|m| m.boxes.contains(&server_ref)).cloned().collect();
                let changed_since = match &req.since {
                    Some(SyncCursor::Imap { highest_modseq: Some(m), .. }) if st.condstore_past_window => Some(*m),
                    _ => None,
                };
                drop(st);
                let mut upserted: Vec<RemoteMessage> =
                    in_box.iter().filter(|m| m.received_at >= window).map(|m| self.remote(m, Some(*id), uidvalidity)).collect();
                if let Some(since) = changed_since {
                    upserted.extend(in_box.iter().filter(|m| m.received_at < window && m.changed_at > since).map(|m| RemoteMessage {
                        headers: None,
                        ..self.remote(m, Some(*id), uidvalidity)
                    }));
                }
                let present = Some(in_box.iter().map(|m| self.msg_ref(m, Some(*id), uidvalidity)).collect());
                Ok(ChangesOutcome::Changes { changes: ChangeSet { upserted, destroyed: Vec::new(), cursor, has_more: false, present } })
            }
            _ => Err(ErrorCode::InvalidInput { field: vietmail_core_types::InputField::Mailbox }),
        }
    }

    async fn fetch_raw(&self, message: &ServerMessageRef) -> Result<Vec<u8>, ErrorCode> {
        self.gate(self.account_id())?;
        let i = self.find(message).ok_or(ErrorCode::NotFound { entity: vietmail_core_types::EntityKind::Message })?;
        Ok(self.st().msgs[i].raw.clone())
    }

    async fn fetch_raw_many(&self, messages: &[ServerMessageRef]) -> Vec<Result<Vec<u8>, ErrorCode>> {
        self.st().raw_batches.push(messages.to_vec());
        let mut out = Vec::with_capacity(messages.len());
        for message in messages {
            out.push(self.fetch_raw(message).await);
        }
        out
    }

    async fn apply_op(&self, op: &RemoteOp) -> Result<OpOutcome, ErrorCode> {
        self.gate(self.account_id())?;
        self.st().applied.push(op.clone());
        let applied = OpOutcome::Applied { created: None };
        match op {
            RemoteOp::SetKeyword { target, keyword } | RemoteOp::UnsetKeyword { target, keyword } => {
                let Some(i) = self.find(target) else { return Ok(OpOutcome::TargetGone) };
                let mut st = self.st();
                let key = st.msgs[i].key;
                if matches!(op, RemoteOp::SetKeyword { .. }) {
                    st.msgs[i].keywords.insert(keyword.clone());
                } else {
                    st.msgs[i].keywords.remove(keyword);
                }
                Self::bump(&mut st, key, false);
                Ok(applied)
            }
            RemoteOp::PatchKeywords { target, set, unset, guard } => {
                let Some(i) = self.find(target) else { return Ok(OpOutcome::TargetGone) };
                let mut st = self.st();
                let key = st.msgs[i].key;
                // Like the real backends: a conflict only if *this* message changed since the
                // guard (JMAP retries silently when only other messages did).
                let seen_state = match guard {
                    Some(ConcurrencyGuard::JmapState { state }) => Some(state.parse::<u64>().unwrap()),
                    Some(ConcurrencyGuard::ImapModseq { modseq }) => Some(*modseq),
                    None => None,
                };
                if seen_state.is_some_and(|s| st.msgs[i].changed_at > s) {
                    return Ok(OpOutcome::Conflict);
                }
                for k in unset {
                    st.msgs[i].keywords.remove(k);
                }
                st.msgs[i].keywords.extend(set.iter().cloned());
                Self::bump(&mut st, key, false);
                Ok(applied)
            }
            RemoteOp::PatchMailboxes { target, add, remove } => {
                let Some(i) = self.find(target) else { return Ok(OpOutcome::TargetGone) };
                let mut st = self.st();
                let key = st.msgs[i].key;
                st.msgs[i].boxes.retain(|b| !remove.contains(b));
                for a in add {
                    if !st.msgs[i].boxes.contains(a) {
                        st.msgs[i].boxes.push(a.clone());
                    }
                }
                if self.flavor == Flavor::Imap {
                    // MOVE gives the message a new UID in the destination.
                    let new_key = st.next_key;
                    st.next_key += 1;
                    st.msgs[i].key = new_key;
                    let at_state = st.state;
                    st.log.push((at_state, key, true));
                    Self::bump(&mut st, new_key, false);
                    let uidvalidity = st.uidvalidity;
                    let m = st.msgs[i].clone();
                    drop(st);
                    let dest = add.first().and_then(|a| self.local_id(a));
                    return Ok(OpOutcome::Applied { created: Some(self.msg_ref(&m, dest, uidvalidity)) });
                }
                Self::bump(&mut st, key, false);
                Ok(applied)
            }
            RemoteOp::Delete { target } => {
                let Some(i) = self.find(target) else { return Ok(OpOutcome::TargetGone) };
                if matches!(target, ServerMessageRef::Gmail { .. }) && self.st().msgs[i].keywords.contains(&kw(Keyword::DRAFT)) {
                    return Ok(applied);
                }
                let key = self.st().msgs[i].key;
                self.destroy(key);
                Ok(applied)
            }
            RemoteOp::UpsertDraft { replaces, mailbox, raw } => {
                let old = replaces.as_ref().and_then(|r| self.find(r)).map(|i| self.st().msgs[i].key);
                let mut st = self.st();
                st.state += 1;
                let key = st.next_key;
                st.next_key += 1;
                let changed_at = st.state;
                let keywords = [Keyword::DRAFT, Keyword::SEEN].iter().map(|k| Keyword::new(k).unwrap()).collect();
                let m = Msg { key, raw: raw.clone(), boxes: vec![mailbox.clone()], keywords, received_at: UtcTimestamp::from_millis(T0), changed_at };
                st.msgs.push(m.clone());
                st.log.push((changed_at, key, false));
                let uidvalidity = st.uidvalidity;
                drop(st);
                // Gmail APPEND returns a Drafts UID. Expunging via All Mail leaves the draft intact.
                if let Some(old) = old
                    && !matches!(replaces, Some(ServerMessageRef::Gmail { .. }))
                {
                    self.destroy(old);
                }
                let dest = self.local_id(mailbox);
                let created = if matches!(self.flavor, Flavor::Gmail) {
                    ServerMessageRef::Imap { mailbox: dest.unwrap(), uidvalidity, uid: u32::try_from(key).unwrap() }
                } else {
                    self.msg_ref(&m, dest, uidvalidity)
                };
                Ok(OpOutcome::Applied { created: Some(created) })
            }
        }
    }

    async fn submit(&self, request: &SubmitRequest) -> Result<SubmitOutcome, SubmitError> {
        let before = |code| SubmitError { code, phase: vietmail_ports::SubmitPhase::BeforeCommit };
        self.gate(self.account_id()).map_err(before)?;
        let (scripted, hang) = {
            let mut st = self.st();
            st.submitted.push(request.clone());
            (st.submit_script.pop_front(), st.hang_submit)
        };
        if hang {
            std::future::pending::<()>().await;
        }
        if let Some(result) = scripted {
            return result;
        }
        // The server files its copy in Sent (JMAP onSuccessUpdateEmail / Gmail auto-save).
        if self.flavor != Flavor::Imap {
            let sent = self.st().mailboxes.iter().find(|m| m.role == Some(MailboxRole::Sent)).map(|m| m.name.clone());
            if let Some(sent) = sent {
                self.deliver(request.raw.clone(), &[sent.as_str()], UtcTimestamp::from_millis(T0));
            }
        }
        let n = self.st().submitted.len();
        Ok(SubmitOutcome { scheduled_on_server: request.send_at.is_some(), submission_id: Some(format!("sub-{n}")) })
    }

    async fn cancel_submission(&self, submission_id: &str) -> Result<(), ErrorCode> {
        self.gate(self.account_id())?;
        self.st().cancelled.push(submission_id.into());
        Ok(())
    }

    async fn search(&self, query: &ServerSearch, page: Page) -> Result<SearchPage, ErrorCode> {
        self.gate(self.account_id())?;
        let msgs = self.st().msgs.clone();
        let mailbox = query.mailbox.as_ref().and_then(|r| self.local_id(r));
        let validity = self.st().uidvalidity;
        let mut hits: Vec<RemoteMessage> = msgs
            .iter()
            .filter(|m| query.mailbox.as_ref().is_none_or(|r| m.boxes.contains(r)))
            .filter(|m| {
                let text = fold(&String::from_utf8_lossy(&m.raw));
                query.criteria.iter().all(|c| match c {
                    SearchCriterion::Text(t) | SearchCriterion::Subject(t) | SearchCriterion::From(t) | SearchCriterion::To(t) => {
                        fold(t).split(' ').all(|w| text.contains(w))
                    }
                    SearchCriterion::Before(date) => m.received_at < *date,
                    SearchCriterion::After(date) => m.received_at >= *date,
                    _ => true,
                })
            })
            .map(|m| self.remote(m, mailbox, validity))
            .collect();
        hits.sort_by_key(|m| std::cmp::Reverse(m.received_at));
        let total = hits.len() as u64;
        Ok(SearchPage { hits: hits.into_iter().skip(page.offset).take(page.limit).collect(), total: Some(total) })
    }

    async fn create_mailbox(&self, name: &str, parent: Option<&ServerMailboxRef>) -> Result<ServerMailboxRef, ErrorCode> {
        self.gate(self.account_id())?;
        let full = match (self.flavor, parent) {
            (Flavor::Jmap, _) | (_, None) => name.to_owned(),
            (_, Some(ServerMailboxRef::Imap { name: p, .. })) => format!("{p}/{name}"),
            (_, Some(_)) => name.to_owned(),
        };
        let mut mb = mbox(self.flavor, &full, None);
        mb.name = name.into();
        if let ServerMailboxRef::Imap { name: n, .. } = &mut mb.server {
            n.clone_from(&full);
        }
        mb.parent = parent.cloned();
        let r = mb.server.clone();
        self.st().mailboxes.push(mb);
        Ok(r)
    }

    async fn rename_mailbox(
        &self,
        target: &ServerMailboxRef,
        new_name: &str,
        new_parent: Option<Option<&ServerMailboxRef>>,
    ) -> Result<ServerMailboxRef, ErrorCode> {
        self.gate(self.account_id())?;
        let mut st = self.st();
        let i = st.mailboxes.iter().position(|m| &m.server == target).ok_or(ErrorCode::NotFound {
            entity: vietmail_core_types::EntityKind::Mailbox,
        })?;
        st.mailboxes[i].name = new_name.into();
        if let Some(p) = new_parent {
            st.mailboxes[i].parent = p.cloned();
        }
        let new_ref = match (target, &st.mailboxes[i].parent) {
            (ServerMailboxRef::Imap { delimiter, .. }, Some(ServerMailboxRef::Imap { name: p, .. })) => {
                ServerMailboxRef::Imap { name: format!("{p}/{new_name}"), delimiter: *delimiter }
            }
            (ServerMailboxRef::Imap { delimiter, .. }, _) => ServerMailboxRef::Imap { name: new_name.into(), delimiter: *delimiter },
            (r, _) => r.clone(),
        };
        st.mailboxes[i].server = new_ref.clone();
        for m in &mut st.msgs {
            for b in &mut m.boxes {
                if b == target {
                    *b = new_ref.clone();
                }
            }
        }
        Ok(new_ref)
    }

    async fn delete_mailbox(&self, target: &ServerMailboxRef) -> Result<(), ErrorCode> {
        self.gate(self.account_id())?;
        let mut st = self.st();
        if st.msgs.iter().any(|m| m.boxes.contains(target)) {
            return Err(ErrorCode::ServerRejected { protocol: Protocol::Jmap });
        }
        st.mailboxes.retain(|m| &m.server != target);
        Ok(())
    }

    async fn identities(&self) -> Result<Vec<RemoteIdentity>, ErrorCode> {
        self.gate(self.account_id())?;
        if self.flavor != Flavor::Jmap {
            return Err(ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::Identities });
        }
        Ok(self.st().identities.clone())
    }

    async fn set_signature(&self, identity_id: &str, text: &str, html: &str) -> Result<(), ErrorCode> {
        self.gate(self.account_id())?;
        self.st().signatures.push((identity_id.into(), text.into(), html.into()));
        Ok(())
    }

    async fn install_rules(&self, script: &str) -> Result<(), ErrorCode> {
        self.gate(self.account_id())?;
        self.st().installed_rules.push(script.into());
        self.install_included(vietmail_model::RULES_SCRIPT_NAME, script).await
    }

    async fn install_included(&self, name: &str, script: &str) -> Result<(), ErrorCode> {
        self.gate(self.account_id())?;
        let mut st = self.st();
        if !st.caps.sieve {
            return Err(ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::Sieve });
        }
        match st.sieve.iter_mut().find(|s| s.name == name) {
            Some(s) => s.content = script.into(),
            None => st.sieve.push(SieveScriptText { name: name.into(), active: false, content: script.into() }),
        }
        match st.sieve.iter_mut().find(|s| s.active) {
            Some(active) => active.content = vietmail_model::with_include(Some(&active.content), name),
            None => st.sieve.push(SieveScriptText {
                name: "vietmail-main".into(),
                active: true,
                content: vietmail_model::with_include(None, name),
            }),
        }
        Ok(())
    }

    async fn sieve_scripts(&self) -> Result<Vec<SieveScriptText>, ErrorCode> {
        self.gate(self.account_id())?;
        let st = self.st();
        if !st.caps.sieve {
            return Err(ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::Sieve });
        }
        Ok(st.sieve.clone())
    }

    async fn put_sieve_script(&self, name: &str, content: &str) -> Result<(), ErrorCode> {
        self.gate(self.account_id())?;
        let mut st = self.st();
        let script = st.sieve.iter_mut().find(|s| s.name == name).ok_or(ErrorCode::NotFound { entity: vietmail_core_types::EntityKind::SieveScript })?;
        script.content = content.into();
        Ok(())
    }

    async fn shared_accounts(&self) -> Result<Vec<RemoteSharedAccount>, ErrorCode> {
        self.gate(self.account_id())?;
        Ok(self.st().shared.iter().map(|(r, _)| r.clone()).collect())
    }

    async fn wait_for_change(&self, timeout: Duration) -> Result<PushSignal, ErrorCode> {
        self.gate(self.account_id())?;
        let notified = self.changed.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        self.st().wait_timeouts.push(timeout);
        self.wait_calls.fetch_add(1, Ordering::SeqCst);
        match tokio::time::timeout(timeout, notified).await {
            Ok(()) => Ok(PushSignal::Changed),
            Err(_) => Ok(PushSignal::Idle),
        }
    }

    fn open_shared(&self, shared: &RemoteSharedAccount) -> Result<Arc<dyn MailBackend>, ErrorCode> {
        let st = self.st();
        let (_, server) = st.shared.iter().find(|(r, _)| r.account_id == shared.account_id).ok_or(ErrorCode::NotFound {
            entity: vietmail_core_types::EntityKind::Account,
        })?;
        Ok(Arc::clone(server) as Arc<dyn MailBackend>)
    }
}

/// Records every one-click unsubscribe request instead of sending it.
#[derive(Default)]
pub struct RecordingUnsubscribe(pub Mutex<Vec<String>>);

#[async_trait]
impl UnsubscribeClient for RecordingUnsubscribe {
    async fn one_click(&self, url: &str) -> Result<(), ErrorCode> {
        self.0.lock().unwrap().push(url.to_owned());
        Ok(())
    }
}

// ---- harness -------------------------------------------------------------------------------

pub struct Harness {
    pub engine: EngineFacade,
    pub store: Arc<FileMailStore>,
    pub clock: Arc<ManualClock>,
    pub secrets: Arc<MemorySecrets>,
    pub notes: Arc<RecordingNotifier>,
    pub events: broadcast::Receiver<DomainEvent>,
    pub dir: Arc<tempfile::TempDir>,
    pub background: bool,
    pub push_timeout: Duration,
    pub crypto: Option<CryptoDeps>,
    pub adapters: Adapters,
}

/// Optional web / compose adapters wired into the engine.
#[derive(Clone, Default)]
pub struct Adapters {
    pub unsubscribe: Option<Arc<dyn UnsubscribeClient>>,
    pub spell_checker: Option<Arc<dyn SpellChecker>>,
    pub cloud_uploader: Option<Arc<dyn CloudAttachmentUploader>>,
    pub print_service: Option<Arc<dyn PrintService>>,
    pub calendar_bridge: Option<Arc<dyn CalendarBridge>>,
    pub suite_launcher: Option<Arc<dyn SuiteAppLauncher>>,
    pub attachment_writer: Option<Arc<dyn AttachmentFileWriter>>,
    pub attachment_text: Option<Arc<dyn vietmail_ports::AttachmentTextExtractor>>,
    pub ai: Option<Arc<dyn vietmail_ports::AiProvider>>,
    pub speech: Option<Arc<dyn vietmail_ports::SpeechEngine>>,
}

impl Harness {
    pub fn new() -> Self {
        Self::with_adapters(Adapters::default())
    }

    /// An engine whose one-click unsubscribe requests go to `client`.
    pub fn with_unsubscribe(client: Arc<dyn UnsubscribeClient>) -> Self {
        Self::with_adapters(Adapters { unsubscribe: Some(client), ..Adapters::default() })
    }

    pub fn with_adapters(adapters: Adapters) -> Self {
        Self::open(
            Arc::new(tempfile::tempdir().unwrap()),
            ManualClock::new(T0),
            Arc::default(),
            false,
            EngineConfig::default().push_timeout,
            None,
            adapters,
        )
    }

    pub fn background() -> Self {
        Self::background_with_push_timeout(EngineConfig::default().push_timeout)
    }

    pub fn background_with_push_timeout(push_timeout: Duration) -> Self {
        Self::open(
            Arc::new(tempfile::tempdir().unwrap()),
            ManualClock::new(T0),
            Arc::default(),
            true,
            push_timeout,
            None,
            Adapters::default(),
        )
    }

    /// An engine with key providers, its clock at `now_ms`.
    pub fn with_crypto(crypto: CryptoDeps, now_ms: i64) -> Self {
        Self::with_crypto_and_adapters(crypto, now_ms, Adapters::default())
    }

    /// An engine with key providers and adapters, its clock at `now_ms`.
    pub fn with_crypto_and_adapters(crypto: CryptoDeps, now_ms: i64, adapters: Adapters) -> Self {
        Self::open(
            Arc::new(tempfile::tempdir().unwrap()),
            ManualClock::new(now_ms),
            Arc::default(),
            false,
            EngineConfig::default().push_timeout,
            Some(crypto),
            adapters,
        )
    }

    fn open(
        dir: Arc<tempfile::TempDir>,
        clock: Arc<ManualClock>,
        secrets: Arc<MemorySecrets>,
        background: bool,
        push_timeout: Duration,
        crypto: Option<CryptoDeps>,
        adapters: Adapters,
    ) -> Self {
        let store = Arc::new(FileMailStore::open(dir.path()).unwrap());
        let notes = Arc::new(RecordingNotifier::default());
        let config = EngineConfig {
            background,
            push_timeout,
            outbox_tick: Duration::from_millis(50),
            attachment_open_dir: Some(dir.path().join("open")),
            ..EngineConfig::default()
        };
        let engine = EngineFacade::new(
            EngineDeps {
                store: Arc::clone(&store) as Arc<dyn MailStore>,
                secrets: Arc::clone(&secrets) as Arc<dyn SecretStore>,
                clock: Arc::clone(&clock) as Arc<dyn Clock>,
                notifier: Some(Arc::clone(&notes) as Arc<dyn Notifier>),
                crypto: crypto.clone(),
                unsubscribe: adapters.unsubscribe.clone(),
                spell_checker: adapters.spell_checker.clone(),
                cloud_uploader: adapters.cloud_uploader.clone(),
                print_service: adapters.print_service.clone(),
                calendar_bridge: adapters.calendar_bridge.clone(),
                suite_launcher: adapters.suite_launcher.clone(),
                attachment_writer: adapters.attachment_writer.clone(),
                attachment_text: adapters.attachment_text.clone(),
                ai: adapters.ai.clone(),
                speech: adapters.speech.clone(),
            },
            config,
        )
        .unwrap();
        let events = engine.subscribe();
        Self { engine, store, clock, secrets, notes, events, dir, background, push_timeout, crypto, adapters }
    }

    /// Simulates closing and reopening the application (same disk, same clock).
    pub async fn restart(self) -> Self {
        let Self { engine, store, clock, secrets, dir, background, push_timeout, crypto, adapters, .. } = self;
        drop(engine);
        // Background tasks may still hold the store for a moment.
        let mut store = store;
        for _ in 0..200 {
            match Arc::try_unwrap(store) {
                Ok(s) => {
                    drop(s);
                    break;
                }
                Err(s) => {
                    store = s;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        }
        let h = Self::open(dir, clock, secrets, background, push_timeout, crypto, adapters);
        h.engine.start().await.unwrap();
        h
    }

    pub async fn add(&self, address: &str, provider: ProviderKind, server: &Arc<FakeServer>) -> AccountId {
        let record = AccountRecord::new(EmailAddress::new(address), provider);
        self.attach(record, server).await
    }

    pub async fn attach(&self, record: AccountRecord, server: &Arc<FakeServer>) -> AccountId {
        server.bind(Arc::clone(&self.store) as Arc<dyn MailStore>, record.id);
        let rec = self.engine.attach_account(record, Arc::clone(server) as Arc<dyn MailBackend>).await.unwrap();
        rec.id
    }

    pub async fn exec(&self, cmd: Command) -> CommandResult {
        self.engine.execute(cmd).await.unwrap()
    }

    pub async fn try_exec(&self, cmd: Command) -> Result<CommandResult, ErrorCode> {
        self.engine.execute(cmd).await
    }

    pub async fn sync(&self, account: AccountId) -> SyncReport {
        match self.exec(Command::SyncNow { account }).await {
            CommandResult::Synced { report } => report,
            other => panic!("unexpected {other:?}"),
        }
    }

    pub async fn query(&self, q: Query) -> QueryResult {
        self.engine.query(q).await.unwrap()
    }

    pub fn mailboxes(&self, account: AccountId) -> Vec<MailboxRecord> {
        self.store.mailboxes(account).unwrap()
    }

    pub fn mailbox_named(&self, account: AccountId, name: &str) -> MailboxId {
        self.mailboxes(account).into_iter().find(|m| m.name == name).unwrap_or_else(|| panic!("no mailbox {name}")).id
    }

    pub fn role(&self, account: AccountId, role: MailboxRole) -> MailboxId {
        self.mailboxes(account).into_iter().find(|m| m.role == Some(role)).unwrap().id
    }

    pub fn messages(&self, account: AccountId, mailbox: MailboxId) -> Vec<MessageRecord> {
        self.store.messages_in_mailbox(account, mailbox, ALL).unwrap()
    }

    pub fn message(&self, account: AccountId, id: MessageId) -> Option<MessageRecord> {
        self.store.message(account, id).unwrap()
    }

    pub fn by_subject(&self, account: AccountId, mailbox: MailboxId, subject: &str) -> MessageRecord {
        self.messages(account, mailbox).into_iter().find(|m| m.subject == subject).unwrap_or_else(|| panic!("no {subject}"))
    }

    pub fn pending(&self, account: AccountId) -> usize {
        self.store.pending_ops(account).unwrap().len()
    }

    pub fn drain(&mut self) -> Vec<DomainEvent> {
        let mut out = Vec::new();
        while let Ok(e) = self.events.try_recv() {
            out.push(e);
        }
        out
    }
}

pub fn kw(k: &str) -> Keyword {
    Keyword::new(k).unwrap()
}
