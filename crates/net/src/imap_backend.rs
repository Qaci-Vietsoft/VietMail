//! `ports::MailBackend` over IMAP + SMTP submission (+ ManageSieve), with the Gmail extensions.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rustls::ClientConfig;
use tokio::sync::Mutex;
use vietmail_core_types::{
    AccountCapabilities, AccountId, DelayedSendCapability, EmailAddress, EntityKind, ErrorCode, GmailMsgId,
    InputField, Keyword, LabelModel, MailboxId, MailboxRole, Protocol, ProviderKind, PushMode, RequiredCapability,
    ServerMailboxRef, ServerMessageRef, UtcTimestamp,
};
use vietmail_ports::{
    ChangeSet, ChangesOutcome, ChangesRequest, Clock, ConcurrencyGuard, MailBackend, MailboxRights, OpOutcome, Page,
    PushSignal, RemoteIdentity, RemoteMailbox, RemoteMessage, RemoteOp, RemoteSharedAccount, SearchCriterion,
    SearchPage, ServerSearch, SieveScriptText, SubmitError, SubmitOutcome, SubmitPhase, SubmitRequest, SyncCursor, SyncScope,
};
use vietmail_proto_imap_smtp::imap::{
    Code, Fetch, ListEntry, MailboxSyncPlan, Namespaces, Section, StoreOp, UidSet, Untagged, flag_to_keyword,
    gmail_raw, keyword_to_flag, plan_mailbox_sync, rights_from_acl,
};
use vietmail_proto_imap_smtp::smtp::plan_hold;

use crate::auth::Credentials;
use crate::imap_client::ImapClient;
use crate::sieve_client;
use crate::smtp_client::SmtpClient;
use crate::stream::Endpoint;

const P: Protocol = Protocol::Imap;
/// Messages fetched per `fetch_changes` call.
const BATCH: usize = 500;
/// Most UIDs expanded from one server set.
const MAX_EXPAND: usize = 1_000_000;
/// Upper bound of the bodies requested by one `UID FETCH … BODY.PEEK[]` (by `RFC822.SIZE`),
/// well under the framing's literal budget; a bigger message travels alone.
const BODY_CHUNK_BYTES: u64 = 16 << 20;
/// Most messages in one body request (keeps the command line short).
const BODY_CHUNK_COUNT: usize = 200;
/// A session unused for longer is checked with `NOOP` before reuse: servers, NATs and
/// firewalls silently drop idle connections, and a dead one would otherwise cost a full
/// network timeout and fail the sync pass.
const STALE_AFTER: Duration = Duration::from_secs(60);
/// How long the stale-connection `NOOP` may take before the session is replaced.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Maps local mailbox ids to IMAP names and back (backed by the store at the composition root).
pub trait MailboxDirectory: Send + Sync {
    fn name_of(&self, id: MailboxId) -> Option<String>;
    fn id_of(&self, name: &str) -> Option<MailboxId>;
}

/// Everything an IMAP/SMTP account needs.
#[derive(Clone)]
pub struct ImapConfig {
    pub account: AccountId,
    /// Decides who stores the copy of a sent message: Gmail and Outlook save it themselves on
    /// SMTP submission, any other server gets it by `APPEND` to its `\Sent` mailbox.
    pub provider: ProviderKind,
    pub address: EmailAddress,
    pub imap: Endpoint,
    pub smtp: Endpoint,
    /// ManageSieve, when the server offers it (port 4190).
    pub managesieve: Option<Endpoint>,
    pub credentials: Credentials,
    pub tls: Arc<ClientConfig>,
    pub timeout: Duration,
    pub mailboxes: Arc<dyn MailboxDirectory>,
    pub clock: Arc<dyn Clock>,
    /// A shared tree of another user or of everyone (RFC 2342 namespace prefix plus its first
    /// level, e.g. `Other Users/support`): this backend sees only its mailboxes. `None`: the
    /// user's own mailboxes, without the shared trees.
    pub shared_root: Option<String>,
}

/// One IMAP/SMTP account.
pub struct ImapSmtpBackend {
    cfg: ImapConfig,
    session: Mutex<Option<Session>>,
    idle: Mutex<Option<Session>>,
    stop_idle: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
}

struct Session {
    client: ImapClient,
    qresync: bool,
    list: Vec<ListEntry>,
    /// Asked once per session; empty where the server has no `NAMESPACE`.
    namespaces: Option<Namespaces>,
    /// When the session last finished a command (stale-connection check).
    last_used: tokio::time::Instant,
    /// `EXISTS` of each mailbox (by name and UIDVALIDITY) after its last complete incremental
    /// pass: when the new count equals it plus the new arrivals, nothing was expunged and the
    /// full expunge scan (needed without QRESYNC, e.g. Gmail) can be skipped.
    exists_after_sync: std::collections::HashMap<(String, u32), u32>,
    /// Where the messages of the last synced batch live (mailbox, UID, `RFC822.SIZE`), so
    /// `fetch_raw_many` downloads the new ones in bulk without locating each (Gmail would
    /// otherwise `SELECT` All Mail and `SEARCH X-GM-MSGID` per message).
    located: std::collections::HashMap<ServerMessageRef, (String, u32, u64)>,
}

/// A message located on the server.
struct Located {
    mailbox: String,
    uid: u32,
}

impl ImapSmtpBackend {
    fn sieve_target(&self) -> Result<sieve_client::SieveTarget<'_>, ErrorCode> {
        let endpoint = self.cfg.managesieve.as_ref().ok_or(ErrorCode::CapabilityMissing { capability: RequiredCapability::Sieve })?;
        Ok(sieve_client::SieveTarget {
            endpoint,
            tls: self.cfg.tls.clone(),
            timeout: self.cfg.timeout,
            creds: &self.cfg.credentials,
            account: self.cfg.account,
        })
    }

    #[must_use]
    pub fn new(cfg: ImapConfig) -> Self {
        Self { cfg, session: Mutex::new(None), idle: Mutex::new(None), stop_idle: std::sync::Mutex::new(None) }
    }

    async fn open(&self) -> Result<Session, ErrorCode> {
        let mut client = ImapClient::connect(&self.cfg.imap, self.cfg.tls.clone(), self.cfg.timeout).await?;
        client.authenticate(&self.cfg.credentials, self.cfg.account).await?;
        let qresync = client.enable_qresync().await?;
        Ok(Session {
            client,
            qresync,
            list: Vec::new(),
            namespaces: None,
            last_used: tokio::time::Instant::now(),
            exists_after_sync: std::collections::HashMap::new(),
            located: std::collections::HashMap::new(),
        })
    }

    /// Runs `f` on the shared session, reconnecting first if needed and dropping the session
    /// after a transport failure. A session idle for [`STALE_AFTER`] is probed with `NOOP`
    /// first and quietly replaced when the server no longer answers, so a connection dropped
    /// while idle never fails the caller.
    async fn with<T, F>(&self, f: F) -> Result<T, ErrorCode>
    where
        F: for<'a> FnOnce(&'a Self, &'a mut Session) -> std::pin::Pin<Box<dyn Future<Output = Result<T, ErrorCode>> + Send + 'a>>,
    {
        let mut guard = self.session.lock().await;
        if let Some(s) = guard.as_mut()
            && s.last_used.elapsed() >= STALE_AFTER
        {
            let cmd = s.client.encoder().simple("NOOP");
            // A silently dropped connection never answers: do not wait the full network timeout.
            if !matches!(tokio::time::timeout(PROBE_TIMEOUT, s.client.ok(cmd)).await, Ok(Ok(_))) {
                *guard = None;
            }
        }
        if guard.is_none() {
            *guard = Some(self.open().await?);
        }
        let Some(s) = guard.as_mut() else { return Err(ErrorCode::NetworkUnavailable) };
        let r = f(self, s).await;
        s.last_used = tokio::time::Instant::now();
        if matches!(r, Err(ErrorCode::NetworkUnavailable | ErrorCode::ProtocolViolation { .. })) {
            *guard = None;
        }
        r
    }

    fn name_of(&self, id: MailboxId) -> Result<String, ErrorCode> {
        self.cfg.mailboxes.name_of(id).ok_or(ErrorCode::NotFound { entity: EntityKind::Mailbox })
    }

    fn imap_name(r: &ServerMailboxRef) -> Result<&str, ErrorCode> {
        match r {
            ServerMailboxRef::Imap { name, .. } => Ok(name),
            ServerMailboxRef::Jmap { .. } => Err(ErrorCode::InvalidInput { field: InputField::Mailbox }),
        }
    }

    async fn refresh_list(s: &mut Session) -> Result<(), ErrorCode> {
        let special = s.client.capabilities().has("SPECIAL-USE");
        let cmd = s.client.encoder().list_all(special);
        let out = s.client.ok(cmd).await?;
        s.list = out.untagged.into_iter().filter_map(|u| if let Untagged::List(e) = u { Some(e) } else { None }).collect();
        if s.namespaces.is_none() {
            let mut ns = Namespaces::default();
            if s.client.capabilities().has("NAMESPACE") {
                let cmd = s.client.encoder().namespace();
                if let Ok(out) = s.client.ok(cmd).await {
                    ns = out.untagged.into_iter().find_map(|u| if let Untagged::Namespace(n) = u { Some(n) } else { None }).unwrap_or_default();
                }
            }
            s.namespaces = Some(ns);
        }
        Ok(())
    }

    /// Whether mailbox `name` belongs to this backend's view (own mailboxes, or one shared tree).
    fn in_scope(root: Option<&str>, ns: &Namespaces, name: &str) -> bool {
        match root {
            Some(root) => ns.shared_root(name).as_deref() == Some(root),
            None => !ns.is_foreign(name),
        }
    }

    /// The rights granted on `name` (`MYRIGHTS`), full rights without ACL support.
    async fn rights_of(s: &mut Session, name: &str) -> Result<MailboxRights, ErrorCode> {
        if !s.client.capabilities().has("ACL") {
            return Ok(MailboxRights::OWNER);
        }
        let cmd = s.client.encoder().myrights(name);
        match s.client.ok(cmd).await {
            Ok(o) => Ok(o
                .untagged
                .iter()
                .find_map(|u| if let Untagged::MyRights { rights, .. } = u { Some(rights_from_acl(rights)) } else { None })
                .unwrap_or(MailboxRights::OWNER)),
            Err(ErrorCode::ServerRejected { .. }) => Ok(MailboxRights::OWNER),
            Err(err) => Err(err),
        }
    }

    /// Stores a just-submitted message in the server's `\Sent` mailbox (RFC 6154 SPECIAL-USE),
    /// marked `\Seen`. A server that advertises no `\Sent` mailbox gets no copy: guessing a
    /// folder by name could file the message in the wrong place.
    async fn append_sent_copy(&self, raw: &[u8]) -> Result<(), ErrorCode> {
        let raw = raw.to_vec();
        self.with(move |_, s| {
            Box::pin(async move {
                if s.list.is_empty() {
                    Self::refresh_list(s).await?;
                }
                let Some(sent) = s.list.iter().find(|e| e.role() == Some(MailboxRole::Sent)).map(|e| e.name.clone()) else {
                    return Ok(());
                };
                let cmd = s.client.encoder().append(&sent, &["\\Seen".into()], &raw);
                s.client.ok(cmd).await.map(|_| ())
            })
        })
        .await
    }

    /// Gmail's "All Mail" (`\All`), where every message has exactly one UID.
    async fn all_mail(s: &mut Session) -> Result<String, ErrorCode> {
        if s.list.is_empty() {
            Self::refresh_list(s).await?;
        }
        s.list
            .iter()
            .find(|e| e.attributes.iter().any(|a| a.eq_ignore_ascii_case("\\All")))
            .map(|e| e.name.clone())
            .ok_or(ErrorCode::NotFound { entity: EntityKind::Mailbox })
    }

    /// Finds a message; `None` when it no longer exists (or its UID epoch is gone).
    async fn locate(s: &mut Session, me: &Self, target: &ServerMessageRef) -> Result<Option<Located>, ErrorCode> {
        let (mailbox, uid) = match target {
            ServerMessageRef::Imap { mailbox, uidvalidity, uid } => {
                let name = me.name_of(*mailbox)?;
                let info = s.client.select(&name).await?;
                if info.uidvalidity != Some(*uidvalidity) {
                    return Ok(None);
                }
                let set = UidSet::from_uids(&[*uid]);
                let cmd = s.client.encoder().uid_fetch(&set, "(UID)", None, false);
                let out = s.client.ok(cmd).await?;
                let exists = out.untagged.iter().any(|u| matches!(u, Untagged::Fetch(f) if f.uid == Some(*uid)));
                if !exists {
                    return Ok(None);
                }
                (name, *uid)
            }
            ServerMessageRef::Gmail { msgid } => {
                let name = Self::all_mail(s).await?;
                s.client.select(&name).await?;
                let cmd = s.client.encoder().uid_search_gmail_msgid(msgid.0);
                let out = s.client.ok(cmd).await?;
                let Some(uid) = search_ids(&out.untagged).into_iter().next() else { return Ok(None) };
                (name, uid)
            }
            ServerMessageRef::Jmap { .. } => return Err(ErrorCode::InvalidInput { field: InputField::MessageBytes }),
        };
        Ok(Some(Located { mailbox, uid }))
    }

    fn metadata_items(gmail: bool, condstore: bool, with_header: bool) -> String {
        let mut items = vec!["UID", "FLAGS", "RFC822.SIZE", "INTERNALDATE"];
        if condstore {
            items.push("MODSEQ");
        }
        if gmail {
            items.extend(["X-GM-MSGID", "X-GM-THRID", "X-GM-LABELS"]);
        }
        if with_header {
            items.push("BODY.PEEK[HEADER]");
        }
        format!("({})", items.join(" "))
    }

    async fn fetch_meta(
        &self,
        s: &mut Session,
        set: &UidSet,
        scope: (MailboxId, &str, u32),
        with_header: bool,
        changed_since: Option<(u64, bool)>,
    ) -> Result<(Vec<(u32, RemoteMessage)>, Vec<ServerMessageRef>), ErrorCode> {
        if set.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let gmail = s.client.capabilities().gmail();
        let condstore = s.client.capabilities().condstore();
        let items = Self::metadata_items(gmail, condstore, with_header);
        let cmd = s.client.encoder().uid_fetch(set, &items, changed_since.map(|(m, _)| m), changed_since.is_some_and(|(_, v)| v));
        let out = s.client.ok(cmd).await?;
        let (mailbox_id, name, uidvalidity) = scope;
        let mut msgs = Vec::new();
        let mut vanished = Vec::new();
        for u in out.untagged {
            match u {
                Untagged::Fetch(f) => {
                    if let (Some(uid), Some(m)) = (f.uid, self.to_remote(&f, s, mailbox_id, name, uidvalidity)) {
                        msgs.push((uid, m));
                    }
                }
                Untagged::Vanished { uids, .. } => {
                    for uid in uids.expand(MAX_EXPAND).unwrap_or_default() {
                        vanished.push(ServerMessageRef::Imap { mailbox: mailbox_id, uidvalidity, uid });
                    }
                }
                _ => {}
            }
        }
        Ok((msgs, vanished))
    }

    fn to_remote(&self, f: &Fetch, s: &Session, mailbox: MailboxId, name: &str, uidvalidity: u32) -> Option<RemoteMessage> {
        let uid = f.uid?;
        let server = match f.gm_msgid {
            Some(id) => ServerMessageRef::Gmail { msgid: GmailMsgId(id) },
            None => ServerMessageRef::Imap { mailbox, uidvalidity, uid },
        };
        let delimiter = s.list.iter().find(|e| e.name == name).and_then(|e| e.delimiter);
        let mailboxes = match &f.gm_labels {
            Some(labels) => labels
                .iter()
                .filter_map(|l| gmail_label_to_mailbox(l, &s.list))
                .map(|n| ServerMailboxRef::Imap { delimiter: s.list.iter().find(|e| e.name == n).and_then(|e| e.delimiter), name: n })
                .collect(),
            None => vec![ServerMailboxRef::Imap { name: name.to_owned(), delimiter }],
        };
        Some(RemoteMessage {
            server,
            mailboxes,
            keywords: message_keywords(f),
            server_thread_id: f.gm_thrid.map(|t| t.to_string()),
            received_at: f.internal_date.unwrap_or(UtcTimestamp::from_millis(0)),
            size: f.size.unwrap_or(0),
            headers: f.body.as_ref().filter(|(sec, _)| *sec == Section::Header).map(|(_, b)| b.clone()),
        })
    }

    /// Remembers where the messages of a just-fetched batch live (see [`Session::located`]).
    fn remember_located(s: &mut Session, name: &str, fetched: &[(u32, RemoteMessage)]) {
        s.located = fetched.iter().map(|(uid, m)| (m.server.clone(), (name.to_owned(), *uid, m.size))).collect();
    }

    /// Downloads the messages of `wanted` found in [`Session::located`], a mailbox at a time,
    /// in a few `UID FETCH … BODY.PEEK[]` requests bounded by [`body_chunks`].
    async fn fetch_located(
        s: &mut Session,
        wanted: &[ServerMessageRef],
    ) -> Result<std::collections::HashMap<ServerMessageRef, Vec<u8>>, ErrorCode> {
        let mut by_box: std::collections::BTreeMap<String, Vec<(u32, u64, ServerMessageRef)>> = std::collections::BTreeMap::new();
        for r in wanted {
            if let Some((name, uid, size)) = s.located.get(r) {
                by_box.entry(name.clone()).or_default().push((*uid, *size, r.clone()));
            }
        }
        let mut bodies = std::collections::HashMap::new();
        for (name, items) in by_box {
            s.client.select(&name).await?;
            let sizes: Vec<(u32, u64)> = items.iter().map(|(uid, size, _)| (*uid, *size)).collect();
            let mut by_uid: std::collections::HashMap<u32, ServerMessageRef> =
                items.into_iter().map(|(uid, _, r)| (uid, r)).collect();
            for chunk in body_chunks(&sizes) {
                let cmd = s.client.encoder().uid_fetch(&UidSet::from_uids(&chunk), "(UID BODY.PEEK[])", None, false);
                let out = s.client.ok(cmd).await?;
                for u in out.untagged {
                    if let Untagged::Fetch(Fetch { uid: Some(uid), body: Some((Section::Full, raw)), .. }) = u
                        && let Some(r) = by_uid.remove(&uid)
                    {
                        bodies.insert(r, raw);
                    }
                }
            }
        }
        Ok(bodies)
    }

    async fn search_uids(s: &mut Session, criteria: &[SearchCriterion]) -> Result<Vec<u32>, ErrorCode> {
        let cmd = s.client.encoder().uid_search(criteria);
        let out = s.client.ok(cmd).await?;
        let mut ids = search_ids(&out.untagged);
        ids.sort_unstable();
        Ok(ids)
    }

    async fn search_gmail_raw(s: &mut Session, raw: &str) -> Result<Vec<u32>, ErrorCode> {
        let cmd = s.client.encoder().uid_search_gmail_raw(raw);
        let out = s.client.ok(cmd).await?;
        let mut ids = search_ids(&out.untagged);
        ids.sort_unstable();
        Ok(ids)
    }

    async fn sync_mailbox(&self, s: &mut Session, req: &ChangesRequest, id: MailboxId) -> Result<ChangesOutcome, ErrorCode> {
        let name = self.name_of(id)?;
        if s.list.is_empty() {
            Self::refresh_list(s).await?;
        }
        let info = s.client.select(&name).await?;
        let uidvalidity = info.uidvalidity.ok_or(ErrorCode::ProtocolViolation { protocol: P })?;
        let scope = (id, name.as_str(), uidvalidity);
        let window: Vec<SearchCriterion> = req.window_start.map(SearchCriterion::After).into_iter().collect();
        let gmail = s.client.capabilities().gmail();
        let changes = match plan_mailbox_sync(req.since.as_ref(), &info)? {
            MailboxSyncPlan::ResyncRequired => return Ok(ChangesOutcome::ResyncRequired),
            MailboxSyncPlan::UpToDate => {
                ChangeSet { upserted: Vec::new(), destroyed: Vec::new(), cursor: info.cursor()?, has_more: false, present: None }
            }
            MailboxSyncPlan::Full => {
                let uids = Self::search_uids(s, &window).await?;
                let (batch, more) = split_batch(&uids);
                let (fetched, _) = self.fetch_meta(s, &UidSet::from_uids(batch), scope, true, None).await?;
                Self::remember_located(s, &name, &fetched);
                let upserted = fetched.into_iter().map(|(_, m)| m).collect();
                let cursor = match (more, batch.last()) {
                    (true, Some(last)) => SyncCursor::Imap {
                        uidvalidity,
                        uid_next: last.saturating_add(1),
                        highest_modseq: info.highest_modseq,
                    },
                    _ => info.cursor()?,
                };
                if !more {
                    s.exists_after_sync.insert((name.clone(), uidvalidity), info.exists);
                }
                ChangeSet { upserted, destroyed: Vec::new(), cursor, has_more: more, present: None }
            }
            MailboxSyncPlan::Incremental { new_from, changed_since } => {
                let mut fresh: Vec<u32> = if info.uid_next == Some(new_from) {
                    Vec::new()
                } else {
                    let set = UidSet::from_onwards(new_from);
                    let cmd = s.client.encoder().uid_fetch(&set, "(UID)", None, false);
                    let out = s.client.ok(cmd).await?;
                    out
                        .untagged
                        .iter()
                        .filter_map(|u| if let Untagged::Fetch(f) = u { f.uid } else { None })
                        .filter(|&u| u >= new_from)
                        .collect()
                };
                fresh.sort_unstable();
                let (batch, more) = split_batch(&fresh);
                let (fetched, _) = self.fetch_meta(s, &UidSet::from_uids(batch), scope, true, None).await?;
                Self::remember_located(s, &name, &fetched);
                let mut upserted: Vec<RemoteMessage> = fetched.into_iter().map(|(_, m)| m).collect();
                if more {
                    let last = batch.last().copied().unwrap_or(new_from);
                    let cursor = SyncCursor::Imap { uidvalidity, uid_next: last.saturating_add(1), highest_modseq: changed_since };
                    return Ok(ChangesOutcome::Changes {
                        changes: ChangeSet { upserted, destroyed: Vec::new(), cursor, has_more: true, present: None },
                    });
                }
                let mut destroyed = Vec::new();
                let mut present = None;
                if new_from > 1 {
                    let known = UidSet::range(1, new_from - 1);
                    // Flag changes of known messages: only those modified since the cursor with
                    // CONDSTORE (and their expunges with QRESYNC), else every one in the window.
                    let (set, since) = match changed_since {
                        Some(m) => (known, Some((m, s.qresync))),
                        None => {
                            let old: Vec<u32> = Self::search_uids(s, &window).await?.into_iter().filter(|&u| u < new_from).collect();
                            (UidSet::from_uids(&old), None)
                        }
                    };
                    let (flags, vanished) = self.fetch_meta(s, &set, scope, false, since).await?;
                    upserted.extend(flags.into_iter().map(|(_, m)| m));
                    destroyed = vanished;
                    // Without QRESYNC, expunges show only in the full list of the mailbox. Skip
                    // that scan when the count proves none happened: EXISTS = before + arrivals.
                    let key = (name.clone(), uidvalidity);
                    let arrivals = u32::try_from(fresh.len()).unwrap_or(u32::MAX);
                    if !s.qresync && expunge_scan_needed(s.exists_after_sync.get(&key).copied(), arrivals, info.exists) {
                        present = Some(Self::present_refs(s, id, uidvalidity, gmail).await?);
                    }
                    s.exists_after_sync.insert(key, info.exists);
                }
                ChangeSet { upserted, destroyed, cursor: info.cursor()?, has_more: false, present }
            }
        };
        Ok(ChangesOutcome::Changes { changes })
    }

    /// Every message of the selected mailbox (expunge detection without QRESYNC).
    async fn present_refs(s: &mut Session, id: MailboxId, uidvalidity: u32, gmail: bool) -> Result<Vec<ServerMessageRef>, ErrorCode> {
        if gmail {
            let cmd = s.client.encoder().uid_fetch(&UidSet::from_onwards(1), "(UID X-GM-MSGID)", None, false);
            let out = s.client.ok(cmd).await?;
            return Ok(out
                .untagged
                .iter()
                .filter_map(|u| if let Untagged::Fetch(f) = u { f.gm_msgid } else { None })
                .map(|m| ServerMessageRef::Gmail { msgid: GmailMsgId(m) })
                .collect());
        }
        let all = Self::search_uids(s, &[]).await?;
        Ok(all.into_iter().map(|uid| ServerMessageRef::Imap { mailbox: id, uidvalidity, uid }).collect())
    }

    async fn delete_located(s: &mut Session, loc: &Located) -> Result<(), ErrorCode> {
        let set = UidSet::from_uids(&[loc.uid]);
        let cmd = s.client.encoder().uid_store_flags(&set, StoreOp::Add, &["\\Deleted".into()], None);
        s.client.ok(cmd).await?;
        // Without UIDPLUS, plain EXPUNGE also removes any other message already flagged
        // \Deleted in this mailbox: standard IMAP deletion semantics.
        let cmd = if s.client.capabilities().has("UIDPLUS") {
            s.client.encoder().uid_expunge(&set)
        } else {
            s.client.encoder().simple("EXPUNGE")
        };
        s.client.ok(cmd).await?;
        Ok(())
    }

    fn copied_ref(&self, out_codes: &[&Code], dest: &str) -> Option<ServerMessageRef> {
        out_codes.iter().find_map(|c| match c {
            Code::CopyUid { uidvalidity, destination, .. } => {
                let uid = destination.expand(1)?.into_iter().next()?;
                Some(ServerMessageRef::Imap { mailbox: self.cfg.mailboxes.id_of(dest)?, uidvalidity: *uidvalidity, uid })
            }
            Code::AppendUid { uidvalidity, uid } => {
                Some(ServerMessageRef::Imap { mailbox: self.cfg.mailboxes.id_of(dest)?, uidvalidity: *uidvalidity, uid: *uid })
            }
            _ => None,
        })
    }

    async fn apply(&self, s: &mut Session, op: &RemoteOp) -> Result<OpOutcome, ErrorCode> {
        let applied = OpOutcome::Applied { created: None };
        match op {
            RemoteOp::SetKeyword { target, keyword } | RemoteOp::UnsetKeyword { target, keyword } => {
                let Some(loc) = Self::locate(s, self, target).await? else { return Ok(OpOutcome::TargetGone) };
                let op_kind = if matches!(op, RemoteOp::SetKeyword { .. }) { StoreOp::Add } else { StoreOp::Remove };
                let cmd = s.client.encoder().uid_store_flags(&UidSet::from_uids(&[loc.uid]), op_kind, &[keyword_to_flag(keyword)], None);
                s.client.ok(cmd).await?;
                Ok(applied)
            }
            RemoteOp::PatchKeywords { target, set, unset, guard } => {
                let Some(loc) = Self::locate(s, self, target).await? else { return Ok(OpOutcome::TargetGone) };
                let mut modseq = match guard {
                    Some(ConcurrencyGuard::ImapModseq { modseq }) => {
                        if !s.client.capabilities().condstore() {
                            return Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::ConditionalStore });
                        }
                        Some(*modseq)
                    }
                    Some(ConcurrencyGuard::JmapState { .. }) => return Err(ErrorCode::InvalidInput { field: InputField::PendingOp }),
                    None => None,
                };
                let uidset = UidSet::from_uids(&[loc.uid]);
                for (kind, list) in [(StoreOp::Remove, unset), (StoreOp::Add, set)] {
                    if list.is_empty() {
                        continue;
                    }
                    let flags: Vec<String> = list.iter().map(keyword_to_flag).collect();
                    let cmd = s.client.encoder().uid_store_flags(&uidset, kind, &flags, modseq);
                    let out = s.client.ok(cmd).await?;
                    if matches!(out.code, Some(Code::Modified(_))) {
                        return Ok(OpOutcome::Conflict);
                    }
                    if modseq.is_some() {
                        let cmd = s.client.encoder().uid_fetch(&uidset, "(UID MODSEQ)", None, false);
                        let out = s.client.ok(cmd).await?;
                        modseq = out.untagged.iter().find_map(|u| if let Untagged::Fetch(f) = u { f.modseq } else { None }).or(modseq);
                    }
                }
                Ok(applied)
            }
            RemoteOp::PatchMailboxes { target, add, remove } => {
                let Some(loc) = Self::locate(s, self, target).await? else { return Ok(OpOutcome::TargetGone) };
                let set = UidSet::from_uids(&[loc.uid]);
                if s.client.capabilities().gmail() {
                    for (kind, list) in [(StoreOp::Remove, remove), (StoreOp::Add, add)] {
                        let labels: Vec<String> =
                            list.iter().map(Self::imap_name).collect::<Result<Vec<_>, _>>()?.into_iter().map(|n| mailbox_to_gmail_label(n, &s.list)).collect();
                        if !labels.is_empty() {
                            let cmd = s.client.encoder().uid_store_gmail_labels(&set, kind, &labels);
                            s.client.ok(cmd).await?;
                        }
                    }
                    return Ok(applied);
                }
                let leaves = remove.iter().filter_map(|r| Self::imap_name(r).ok()).any(|n| n == loc.mailbox);
                let dests: Vec<&str> = add.iter().map(Self::imap_name).collect::<Result<_, _>>()?;
                match (dests.as_slice(), leaves) {
                    ([dest], true) if s.client.capabilities().has("MOVE") => {
                        let cmd = s.client.encoder().uid_move(&set, dest);
                        let out = s.client.ok(cmd).await?;
                        let mut codes: Vec<&Code> = out.untagged.iter().filter_map(|u| if let Untagged::Status { code: Some(c), .. } = u { Some(c) } else { None }).collect();
                        codes.extend(out.code.iter());
                        Ok(OpOutcome::Applied { created: self.copied_ref(&codes, dest) })
                    }
                    (dests, leaves) => {
                        let mut created = None;
                        for dest in dests {
                            let cmd = s.client.encoder().uid_copy(&set, dest);
                            let out = s.client.ok(cmd).await?;
                            created = created.or_else(|| self.copied_ref(&out.code.iter().collect::<Vec<_>>(), dest));
                        }
                        if leaves {
                            Self::delete_located(s, &loc).await?;
                        }
                        Ok(OpOutcome::Applied { created })
                    }
                }
            }
            RemoteOp::Delete { target } => {
                let Some(loc) = Self::locate(s, self, target).await? else { return Ok(OpOutcome::TargetGone) };
                Self::delete_located(s, &loc).await?;
                Ok(applied)
            }
            RemoteOp::UpsertDraft { replaces, mailbox, raw } => {
                let name = Self::imap_name(mailbox)?;
                let cmd = s.client.encoder().append(name, &["\\Draft".into(), "\\Seen".into()], raw);
                let out = s.client.ok(cmd).await?;
                let created = self.copied_ref(&out.code.iter().collect::<Vec<_>>(), name);
                if let Some(old) = replaces
                    && let Some(loc) = Self::locate(s, self, old).await?
                {
                    Self::delete_located(s, &loc).await?;
                }
                Ok(OpOutcome::Applied { created })
            }
        }
    }
}

#[async_trait]
impl MailBackend for ImapSmtpBackend {
    async fn capabilities(&self) -> Result<AccountCapabilities, ErrorCode> {
        let caps = self.with(|_, s| Box::pin(async move { Ok(s.client.capabilities().clone()) })).await?;
        let (delayed_send, max_message_size) = match SmtpClient::connect(&self.cfg.smtp, self.cfg.tls.clone(), self.cfg.timeout).await {
            Ok(smtp) => {
                let (fr, size) = (smtp.capabilities().future_release, smtp.capabilities().size);
                smtp.quit().await;
                // RFC 1870: `SIZE 0` means no fixed limit.
                (fr.map(|f| DelayedSendCapability { max_seconds: f.max_interval_secs }), size.filter(|&s| s > 0))
            }
            Err(_) => (None, None),
        };
        let gmail = caps.gmail();
        Ok(AccountCapabilities {
            sieve: self.cfg.managesieve.is_some(),
            delayed_send,
            sharing: caps.has("ACL"),
            label_model: if gmail { LabelModel::GmailLabels } else { LabelModel::ImapKeywords },
            server_threading: gmail,
            push_mode: if caps.has("IDLE") { PushMode::ImapIdle } else { PushMode::None },
            cloud_upload_limit: None,
            max_message_size,
            // ManageSieve servers announce `vacation` only once connected; a script the server
            // cannot run is refused when installed.
            vacation_sieve: self.cfg.managesieve.is_some(),
        })
    }

    async fn list_mailboxes(&self) -> Result<Vec<RemoteMailbox>, ErrorCode> {
        let root = self.cfg.shared_root.clone();
        self.with(move |_, s| {
            Box::pin(async move {
                Self::refresh_list(s).await?;
                let ns = s.namespaces.clone().unwrap_or_default();
                let entries: Vec<ListEntry> =
                    s.list.iter().filter(|e| e.selectable() && Self::in_scope(root.as_deref(), &ns, &e.name)).cloned().collect();
                let mut out = Vec::with_capacity(entries.len());
                for e in entries {
                    let rights = Self::rights_of(s, &e.name).await?;
                    let raw_parent = e.delimiter.and_then(|d| e.name.rsplit_once(d)).map(|(p, _)| p.to_owned());
                    let leaf = e.delimiter.and_then(|d| e.name.rsplit(d).next()).unwrap_or(&e.name).to_owned();
                    // In a shared tree the root itself (or its `INBOX`) is that mailbox's inbox.
                    let shared_inbox = root.as_deref().is_some_and(|r| {
                        e.name == r || (leaf.eq_ignore_ascii_case("INBOX") && raw_parent.as_deref() == Some(r))
                    });
                    let parent = raw_parent
                        .filter(|p| s.list.iter().any(|x| &x.name == p && x.selectable()))
                        .map(|p| ServerMailboxRef::Imap { name: p, delimiter: e.delimiter });
                    let (name, role) = if shared_inbox { ("INBOX".to_owned(), Some(MailboxRole::Inbox)) } else { (leaf, e.role()) };
                    out.push(RemoteMailbox {
                        server: ServerMailboxRef::Imap { name: e.name.clone(), delimiter: e.delimiter },
                        name,
                        parent: if shared_inbox { None } else { parent },
                        role,
                        rights,
                    });
                }
                Ok(out)
            })
        })
        .await
    }

    async fn fetch_changes(&self, request: &ChangesRequest) -> Result<ChangesOutcome, ErrorCode> {
        let SyncScope::Mailbox { id } = request.scope else {
            return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
        };
        let request = request.clone();
        self.with(move |me, s| Box::pin(async move { me.sync_mailbox(s, &request, id).await })).await
    }

    async fn initial_page(
        &self,
        request: &ChangesRequest,
        remaining: Option<(SyncCursor, Vec<u32>)>,
    ) -> Result<(ChangesOutcome, Option<(SyncCursor, Vec<u32>)>), ErrorCode> {
        let SyncScope::Mailbox { id } = request.scope else {
            return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
        };
        let window = request.window_start;
        self.with(move |me, s| {
            Box::pin(async move {
                let name = me.name_of(id)?;
                if s.list.is_empty() {
                    Self::refresh_list(s).await?;
                }
                let info = s.client.select(&name).await?;
                let validity = info.uidvalidity.ok_or(ErrorCode::ProtocolViolation { protocol: P })?;
                let (cursor, mut uids) = match remaining {
                    Some((cursor @ SyncCursor::Imap { uidvalidity, .. }, ids)) if uidvalidity == validity => (cursor, ids),
                    Some(_) => return Ok((ChangesOutcome::ResyncRequired, None)),
                    None => {
                        let criteria: Vec<_> = window.map(SearchCriterion::After).into_iter().collect();
                        // Keep the count from the SELECT that supplied the cursor, even
                        // if new mail arrives while subsequent pages are being read.
                        let snapshot = (info.cursor()?, Self::search_uids(s, &criteria).await?);
                        s.exists_after_sync.insert((name.clone(), validity), info.exists);
                        snapshot
                    }
                };
                let page = newest_uids(&mut uids);
                let (fetched, _) = me.fetch_meta(s, &UidSet::from_uids(&page), (id, &name, validity), true, None).await?;
                Self::remember_located(s, &name, &fetched);
                let next = (!uids.is_empty()).then(|| (cursor.clone(), uids));
                let changes = ChangeSet {
                    upserted: fetched.into_iter().map(|(_, m)| m).collect(),
                    destroyed: Vec::new(),
                    cursor,
                    has_more: next.is_some(),
                    present: None,
                };
                Ok((ChangesOutcome::Changes { changes }, next))
            })
        })
        .await
    }

    async fn fetch_raw(&self, message: &ServerMessageRef) -> Result<Vec<u8>, ErrorCode> {
        let message = message.clone();
        self.with(move |me, s| {
            Box::pin(async move {
                let loc = Self::locate(s, me, &message).await?.ok_or(ErrorCode::NotFound { entity: EntityKind::Message })?;
                let cmd = s.client.encoder().uid_fetch(&UidSet::from_uids(&[loc.uid]), "(UID BODY.PEEK[])", None, false);
                let out = s.client.ok(cmd).await?;
                out.untagged
                    .into_iter()
                    .find_map(|u| match u {
                        Untagged::Fetch(Fetch { uid: Some(uid), body: Some((Section::Full, b)), .. }) if uid == loc.uid => Some(b),
                        _ => None,
                    })
                    .ok_or(ErrorCode::NotFound { entity: EntityKind::Message })
            })
        })
        .await
    }

    /// The messages of the batch just synced are downloaded in bulk from where it found them;
    /// any other one is located and fetched alone. A transport failure fails them all at once
    /// (they are left for on-demand download) instead of timing out once per message.
    async fn fetch_raw_many(&self, messages: &[ServerMessageRef]) -> Vec<Result<Vec<u8>, ErrorCode>> {
        let wanted = messages.to_vec();
        let mut bodies = match self.with(move |_, s| Box::pin(async move { Self::fetch_located(s, &wanted).await })).await {
            Ok(bodies) => bodies,
            Err(e) => return messages.iter().map(|_| Err(e.clone())).collect(),
        };
        let mut out = Vec::with_capacity(messages.len());
        for message in messages {
            out.push(match bodies.remove(message) {
                Some(raw) => Ok(raw),
                None => self.fetch_raw(message).await,
            });
        }
        out
    }

    async fn apply_op(&self, op: &RemoteOp) -> Result<OpOutcome, ErrorCode> {
        let op = op.clone();
        self.with(move |me, s| Box::pin(async move { me.apply(s, &op).await })).await
    }

    async fn submit(&self, request: &SubmitRequest) -> Result<SubmitOutcome, SubmitError> {
        let before = |code| SubmitError { code, phase: SubmitPhase::BeforeCommit };
        let mut smtp = SmtpClient::connect(&self.cfg.smtp, self.cfg.tls.clone(), self.cfg.timeout).await.map_err(before)?;
        smtp.authenticate(&self.cfg.credentials, self.cfg.account).await.map_err(before)?;
        let hold = plan_hold(self.cfg.clock.now_utc(), request.send_at, smtp.capabilities()).map_err(before)?;
        smtp.submit(&request.envelope_from, &request.recipients, &request.raw, hold).await?;
        smtp.quit().await;
        if self.cfg.provider == ProviderKind::GenericImap {
            // The message is already on its way: a failed copy must not turn into a failed send
            // (the outbox would send it again). The copy is simply missing from `Sent`.
            let _ = self.append_sent_copy(&request.raw).await;
        }
        Ok(SubmitOutcome { scheduled_on_server: hold.is_some(), submission_id: None })
    }

    async fn cancel_submission(&self, _submission_id: &str) -> Result<(), ErrorCode> {
        // SMTP FUTURERELEASE has no cancel: the outbox only schedules locally where it must cancel.
        Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::CancelSubmission })
    }

    async fn search(&self, query: &ServerSearch, page: Page) -> Result<SearchPage, ErrorCode> {
        let query = query.clone();
        self.with(move |me, s| {
            Box::pin(async move {
                let gmail = s.client.capabilities().gmail();
                if s.list.is_empty() && gmail {
                    Self::refresh_list(s).await?;
                }
                let name = match &query.mailbox {
                    Some(m) => Self::imap_name(m)?.to_owned(),
                    // Gmail: All Mail also holds archived, sent and label-only mail.
                    None if gmail => Self::all_mail(s).await.unwrap_or_else(|_| "INBOX".to_owned()),
                    None => "INBOX".to_owned(),
                };
                let id = me.cfg.mailboxes.id_of(&name).ok_or(ErrorCode::NotFound { entity: EntityKind::Mailbox })?;
                let info = s.client.select(&name).await?;
                let uidvalidity = info.uidvalidity.ok_or(ErrorCode::ProtocolViolation { protocol: P })?;
                // Gmail: its own search syntax, so hits match Gmail's web search (accents, stems).
                let mut uids = match gmail_raw(&query.criteria).filter(|_| gmail) {
                    Some(raw) => Self::search_gmail_raw(s, &raw).await?,
                    None => Self::search_uids(s, &query.criteria).await?,
                };
                uids.reverse(); // newest first
                let total = uids.len() as u64;
                let slice: Vec<u32> = uids.into_iter().skip(page.offset).take(page.limit).collect();
                let (fetched, _) = me.fetch_meta(s, &UidSet::from_uids(&slice), (id, &name, uidvalidity), true, None).await?;
                Self::remember_located(s, &name, &fetched);
                let mut hits: Vec<RemoteMessage> = fetched.into_iter().map(|(_, m)| m).collect();
                // Gmail leaves All Mail out of X-GM-LABELS: an archived hit has no label, and
                // opening it must still know where it lives.
                let delimiter = s.list.iter().find(|e| e.name == name).and_then(|e| e.delimiter);
                for hit in hits.iter_mut().filter(|h| h.mailboxes.is_empty()) {
                    hit.mailboxes.push(ServerMailboxRef::Imap { name: name.clone(), delimiter });
                }
                hits.sort_by_key(|m| std::cmp::Reverse(m.received_at));
                Ok(SearchPage { hits, total: Some(total) })
            })
        })
        .await
    }

    async fn create_mailbox(&self, name: &str, parent: Option<&ServerMailboxRef>) -> Result<ServerMailboxRef, ErrorCode> {
        let parent = parent.cloned();
        let name = name.to_owned();
        self.with(move |_, s| {
            Box::pin(async move {
                if s.list.is_empty() {
                    Self::refresh_list(s).await?;
                }
                let delimiter = match &parent {
                    Some(ServerMailboxRef::Imap { delimiter, .. }) => *delimiter,
                    _ => s.list.iter().find_map(|e| e.delimiter),
                };
                if name.trim().is_empty() || delimiter.is_some_and(|d| name.contains(d)) {
                    return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
                }
                let full = match (&parent, delimiter) {
                    (Some(p), Some(d)) => format!("{}{d}{name}", Self::imap_name(p)?),
                    _ => name.clone(),
                };
                let cmd = s.client.encoder().create(&full);
                s.client.ok(cmd).await?;
                Self::refresh_list(s).await?;
                Ok(ServerMailboxRef::Imap { name: full, delimiter })
            })
        })
        .await
    }

    async fn rename_mailbox(
        &self,
        target: &ServerMailboxRef,
        new_name: &str,
        new_parent: Option<Option<&ServerMailboxRef>>,
    ) -> Result<ServerMailboxRef, ErrorCode> {
        let target = target.clone();
        let new_name = new_name.to_owned();
        let new_parent: Option<Option<String>> =
            new_parent.map(|p| p.map(|r| Self::imap_name(r).map(str::to_owned)).transpose()).transpose()?;
        self.with(move |_, s| {
            Box::pin(async move {
                let ServerMailboxRef::Imap { name, delimiter } = &target else {
                    return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
                };
                if name.eq_ignore_ascii_case("INBOX") {
                    return Err(ErrorCode::SystemFolderProtected { role: MailboxRole::Inbox });
                }
                if new_name.trim().is_empty() || delimiter.is_some_and(|d| new_name.contains(d)) {
                    return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
                }
                let full = match (new_parent, delimiter) {
                    (Some(Some(parent)), Some(d)) => format!("{parent}{d}{new_name}"),
                    // A server without hierarchy cannot nest.
                    (Some(Some(_)), None) => return Err(ErrorCode::InvalidInput { field: InputField::Mailbox }),
                    (Some(None), _) => new_name.clone(),
                    (None, _) => match delimiter.and_then(|d| name.rsplit_once(d).map(|(p, _)| (p, d))) {
                        Some((prefix, d)) => format!("{prefix}{d}{new_name}"),
                        None => new_name.clone(),
                    },
                };
                let cmd = s.client.encoder().rename(name, &full);
                s.client.ok(cmd).await?;
                Self::refresh_list(s).await?;
                Ok(ServerMailboxRef::Imap { name: full, delimiter: *delimiter })
            })
        })
        .await
    }

    async fn delete_mailbox(&self, target: &ServerMailboxRef) -> Result<(), ErrorCode> {
        let name = Self::imap_name(target)?.to_owned();
        if name.eq_ignore_ascii_case("INBOX") {
            return Err(ErrorCode::SystemFolderProtected { role: MailboxRole::Inbox });
        }
        self.with(move |_, s| {
            Box::pin(async move {
                let cmd = s.client.encoder().delete(&name);
                s.client.ok(cmd).await?;
                Self::refresh_list(s).await
            })
        })
        .await
    }

    async fn identities(&self) -> Result<Vec<RemoteIdentity>, ErrorCode> {
        Ok(vec![RemoteIdentity {
            id: "self".into(),
            name: self.cfg.address.name.clone().unwrap_or_default(),
            email: self.cfg.address.clone(),
            text_signature: String::new(),
            html_signature: String::new(),
        }])
    }

    async fn set_signature(&self, _identity_id: &str, _text: &str, _html: &str) -> Result<(), ErrorCode> {
        Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::Identities })
    }

    async fn install_rules(&self, script: &str) -> Result<(), ErrorCode> {
        sieve_client::install_rules(&self.sieve_target()?, script).await
    }

    async fn install_included(&self, name: &str, script: &str) -> Result<(), ErrorCode> {
        sieve_client::install_included(&self.sieve_target()?, name, script).await
    }

    async fn sieve_scripts(&self) -> Result<Vec<SieveScriptText>, ErrorCode> {
        sieve_client::scripts(&self.sieve_target()?).await
    }

    async fn put_sieve_script(&self, name: &str, content: &str) -> Result<(), ErrorCode> {
        sieve_client::put_script(&self.sieve_target()?, name, content).await
    }

    async fn shared_accounts(&self) -> Result<Vec<RemoteSharedAccount>, ErrorCode> {
        if self.cfg.shared_root.is_some() {
            return Ok(Vec::new());
        }
        // Each other-user / shared tree of the NAMESPACE response is one shared account; its
        // rights are those of its first mailbox (each mailbox keeps its own rights anyway).
        self.with(|_, s| {
            Box::pin(async move {
                Self::refresh_list(s).await?;
                let ns = s.namespaces.clone().unwrap_or_default();
                let mut roots: Vec<(String, String)> = Vec::new();
                for e in s.list.iter().filter(|e| e.selectable()) {
                    if let Some(root) = ns.shared_root(&e.name)
                        && !roots.iter().any(|(r, _)| *r == root)
                    {
                        roots.push((root, e.name.clone()));
                    }
                }
                let mut out = Vec::with_capacity(roots.len());
                for (root, first) in roots {
                    let rights = Self::rights_of(s, &first).await?;
                    let name = root.rsplit(['/', '.']).next().unwrap_or(&root).to_owned();
                    let read_only = !(rights.may_add_items || rights.may_remove_items || rights.may_set_keywords);
                    out.push(RemoteSharedAccount { account_id: root, name, read_only });
                }
                Ok(out)
            })
        })
        .await
    }

    fn open_shared(&self, shared: &RemoteSharedAccount) -> Result<Arc<dyn MailBackend>, ErrorCode> {
        if shared.account_id.is_empty() || shared.account_id.chars().any(char::is_control) || self.cfg.shared_root.is_some() {
            return Err(ErrorCode::InvalidInput { field: InputField::Account });
        }
        Ok(Arc::new(Self::new(ImapConfig { shared_root: Some(shared.account_id.clone()), ..self.cfg.clone() })))
    }

    fn interrupt_idle(&self) -> bool {
        let stop = self.stop_idle.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        stop.is_some_and(|tx| tx.send(()).is_ok())
    }

    async fn wait_for_change(&self, timeout: Duration) -> Result<PushSignal, ErrorCode> {
        // The account loop has one current wait. Register before the first await so a
        // kick during setup or the IDLE handshake reaches this wait only. Completion
        // drops its receiver even when SELECT or a server response won the race.
        let (tx, mut stop) = tokio::sync::oneshot::channel();
        *self.stop_idle.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(tx);
        let mut guard = self.idle.lock().await;
        // A local kick can cancel this future mid-IDLE. Only cache a session again once
        // the server has acknowledged DONE, so a cancelled command cannot poison reuse.
        let fresh = guard.is_none();
        let mut s = match guard.take() {
            Some(s) => s,
            None => self.open().await?,
        };
        if !s.client.capabilities().has("IDLE") {
            *guard = Some(s);
            tokio::select! {
                () = tokio::time::sleep(timeout) => {}
                _ = stop => {}
            }
            return Ok(PushSignal::Idle);
        }
        let signal = if fresh {
            s.client.select("INBOX").await?;
            // Catch up on changes between the last sync and this new subscription.
            PushSignal::Changed
        } else {
            s.client.idle_until(timeout, &mut stop).await?
        };
        *guard = Some(s);
        Ok(signal)
    }
}

fn search_ids(untagged: &[Untagged]) -> Vec<u32> {
    untagged.iter().filter_map(|u| if let Untagged::Search { ids, .. } = u { Some(ids.clone()) } else { None }).flatten().collect()
}

/// Whether a mailbox must be listed in full to find expunged messages (no QRESYNC): unless
/// its `EXISTS` is exactly the count after the last complete pass plus the new arrivals, which
/// proves nothing was removed in between (any expunge lowers it).
fn expunge_scan_needed(exists_before: Option<u32>, arrivals: u32, exists_now: u32) -> bool {
    exists_before.and_then(|before| before.checked_add(arrivals)) != Some(exists_now)
}

/// Groups `(uid, size)` into body requests of at most [`BODY_CHUNK_BYTES`] and
/// [`BODY_CHUNK_COUNT`] each (a single message is never split).
fn body_chunks(wanted: &[(u32, u64)]) -> Vec<Vec<u32>> {
    let mut chunks: Vec<Vec<u32>> = Vec::new();
    let mut bytes = 0u64;
    for &(uid, size) in wanted {
        let full = chunks.last().is_none_or(|c| c.len() >= BODY_CHUNK_COUNT || bytes.saturating_add(size) > BODY_CHUNK_BYTES);
        if full {
            chunks.push(Vec::new());
            bytes = 0;
        }
        if let Some(chunk) = chunks.last_mut() {
            chunk.push(uid);
        }
        bytes = bytes.saturating_add(size);
    }
    chunks
}

fn newest_uids(uids: &mut Vec<u32>) -> Vec<u32> {
    uids.split_off(uids.len().saturating_sub(50))
}

fn split_batch(uids: &[u32]) -> (&[u32], bool) {
    if uids.len() > BATCH { (uids.get(..BATCH).unwrap_or(uids), true) } else { (uids, false) }
}

fn message_keywords(f: &Fetch) -> Vec<Keyword> {
    let mut keywords: Vec<_> = f.flags.iter().flatten().filter_map(|fl| flag_to_keyword(fl)).collect();
    // Gmail system labels carry state independently of IMAP FLAGS. A custom label
    // named "Important" (without the backslash) is just a folder.
    for label in f.gm_labels.iter().flatten() {
        let name = match label.to_ascii_lowercase().as_str() {
            "\\important" => Keyword::IMPORTANT,
            "\\starred" => Keyword::FLAGGED,
            "\\spam" => Keyword::JUNK,
            _ => continue,
        };
        if !keywords.iter().any(|k| k.as_str() == name) && let Ok(k) = Keyword::new(name) {
            keywords.push(k);
        }
    }
    keywords
}

/// Gmail label → mailbox name (`\Inbox` → `INBOX`, system labels via SPECIAL-USE).
fn gmail_label_to_mailbox(label: &str, list: &[ListEntry]) -> Option<String> {
    let attr = match label.to_ascii_lowercase().as_str() {
        "\\inbox" => return Some("INBOX".into()),
        "\\sent" => "\\Sent",
        "\\draft" => "\\Drafts",
        "\\trash" => "\\Trash",
        "\\spam" => "\\Junk",
        l if l.starts_with('\\') => return None, // \Important, \Starred: not mailboxes
        _ => return Some(label.to_owned()),
    };
    list.iter().find(|e| e.attributes.iter().any(|a| a.eq_ignore_ascii_case(attr))).map(|e| e.name.clone())
}

/// Mailbox name → Gmail label (inverse of [`gmail_label_to_mailbox`]).
fn mailbox_to_gmail_label(name: &str, list: &[ListEntry]) -> String {
    if name.eq_ignore_ascii_case("INBOX") {
        return "\\Inbox".into();
    }
    let attrs = list.iter().find(|e| e.name == name).map(|e| e.attributes.clone()).unwrap_or_default();
    for (attr, label) in [("\\Sent", "\\Sent"), ("\\Drafts", "\\Draft"), ("\\Trash", "\\Trash"), ("\\Junk", "\\Spam")] {
        if attrs.iter().any(|a| a.eq_ignore_ascii_case(attr)) {
            return label.into();
        }
    }
    name.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, attrs: &[&str]) -> ListEntry {
        ListEntry { attributes: attrs.iter().map(|a| (*a).to_owned()).collect(), delimiter: Some('/'), name: name.into() }
    }

    #[test]
    fn expunge_scan_is_skipped_only_when_the_count_proves_nothing_left() {
        assert!(expunge_scan_needed(None, 0, 10), "first pass of a session: no baseline");
        assert!(!expunge_scan_needed(Some(10), 0, 10), "nothing changed");
        assert!(!expunge_scan_needed(Some(10), 2, 12), "only arrivals");
        assert!(expunge_scan_needed(Some(10), 2, 11), "an arrival and an expunge");
        assert!(expunge_scan_needed(Some(10), 0, 9), "an expunge");
        assert!(expunge_scan_needed(Some(u32::MAX), 1, 0), "overflow never skips");
    }

    #[test]
    fn body_requests_are_bounded_by_bytes_and_count() {
        assert!(body_chunks(&[]).is_empty());
        let mb = 1 << 20;
        // 6 + 6 MiB fit together; the third 6 MiB would pass 16 MiB.
        assert_eq!(body_chunks(&[(1, 6 * mb), (2, 6 * mb), (3, 6 * mb)]), vec![vec![1, 2], vec![3]]);
        // A message bigger than a chunk travels alone.
        assert_eq!(body_chunks(&[(1, 10), (2, 20 * mb), (3, 10)]), vec![vec![1], vec![2], vec![3]]);
        let many: Vec<(u32, u64)> = (1..=450).map(|uid| (uid, 100)).collect();
        let sizes: Vec<usize> = body_chunks(&many).iter().map(Vec::len).collect();
        assert_eq!(sizes, vec![BODY_CHUNK_COUNT, BODY_CHUNK_COUNT, 50]);
    }

    /// email-messaging › Gmail: move = change source/destination labels.
    #[test]
    fn gmail_labels_map_to_mailboxes_both_ways() {
        let list = [entry("INBOX", &[]), entry("[Gmail]/Sent Mail", &["\\Sent"]), entry("[Gmail]/Spam", &["\\Junk"]), entry("Đọc sau", &[])];
        assert_eq!(gmail_label_to_mailbox("\\Inbox", &list).as_deref(), Some("INBOX"));
        assert_eq!(gmail_label_to_mailbox("\\Sent", &list).as_deref(), Some("[Gmail]/Sent Mail"));
        assert_eq!(gmail_label_to_mailbox("\\Important", &list), None);
        assert_eq!(gmail_label_to_mailbox("Đọc sau", &list).as_deref(), Some("Đọc sau"));
        assert_eq!(mailbox_to_gmail_label("INBOX", &list), "\\Inbox");
        assert_eq!(mailbox_to_gmail_label("[Gmail]/Spam", &list), "\\Spam");
        assert_eq!(mailbox_to_gmail_label("Đọc sau", &list), "Đọc sau");
    }

    #[test]
    fn gmail_importance_is_independent_of_stars_and_custom_labels() {
        let mut f = Fetch {
            gm_labels: Some(vec!["\\IMPORTANT".into(), "Starred".into()]),
            ..Fetch::default()
        };
        assert_eq!(message_keywords(&f), [Keyword::new(Keyword::IMPORTANT).unwrap()]);
        f.flags = Some(vec!["\\Flagged".into()]);
        f.gm_labels = Some(vec!["Important".into(), "\\Starred".into(), "\\Spam".into()]);
        let keys = message_keywords(&f);
        assert_eq!(keys.iter().map(Keyword::as_str).collect::<Vec<_>>(), [Keyword::FLAGGED, Keyword::JUNK]);
    }

    #[test]
    fn initial_pages_take_the_newest_uids_without_skipping_gaps() {
        let mut ids: Vec<_> = (1..=105).step_by(2).collect();
        assert_eq!(newest_uids(&mut ids), (7..=105).step_by(2).collect::<Vec<_>>());
        assert_eq!(newest_uids(&mut ids), [1, 3, 5]);
        assert!(ids.is_empty());
    }

    #[test]
    fn batches_are_bounded() {
        let many: Vec<u32> = (1..=1200).collect();
        let (b, more) = split_batch(&many);
        assert_eq!((b.len(), more), (BATCH, true));
    }
}
