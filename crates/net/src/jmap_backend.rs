//! `ports::MailBackend` over JMAP (Stalwart): Core/Mail/Submission, Sieve, Sharing, EventSource.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Map, Value};
use tokio::sync::Mutex;
use vietmail_core_types::{
    AccountCapabilities, AccountId, EmailAddress, EntityKind, ErrorCode, InputField, JmapEmailId, Keyword, LimitKind,
    MailboxRole, Protocol, RequiredCapability, ServerMailboxRef, ServerMessageRef,
};
use vietmail_model::with_include;
use vietmail_ports::{
    ChangeSet, ChangesOutcome, ChangesRequest, Clock, ConcurrencyGuard, MailBackend, OpOutcome, Page, PushSignal,
    RemoteIdentity, RemoteMailbox, RemoteMessage, RemoteOp, RemoteSharedAccount, SearchPage, ServerSearch, SieveScriptText, SubmitError,
    SubmitOutcome, SubmitPhase, SubmitRequest, SyncCursor, SyncScope,
};
use vietmail_proto_jmap::mail::{self, SetItem, SubmissionArgs};
use vietmail_proto_jmap::push::{EventSourceParser, PushEvent};
use vietmail_proto_jmap::sieve;
use vietmail_proto_jmap::{AccountCursor, GuardStep, GuardedUpdate, Request, Response, Session, request_problem, result_ref};

use crate::auth::Credentials;
use crate::http::{Auth, HttpClient, MAX_BODY};

const P: Protocol = Protocol::Jmap;
/// Emails per sync page.
const PAGE: usize = 500;
/// Largest Sieve script downloaded.
const MAX_SCRIPT: usize = 1024 * 1024;

/// Everything a JMAP account needs.
#[derive(Clone)]
pub struct JmapConfig {
    pub account: AccountId,
    /// `https://host/.well-known/jmap` (or the session URL the server advertises).
    pub session_url: String,
    pub credentials: Credentials,
    pub http: HttpClient,
    pub clock: Arc<dyn Clock>,
    /// The JMAP account to work on; `None`: the primary mail account. A shared account mounted
    /// as its own VietMail account names it here.
    pub jmap_account: Option<String>,
}

/// One JMAP account.
pub struct JmapBackend {
    cfg: JmapConfig,
    session: Mutex<Option<Arc<Session>>>,
}

fn rejected() -> ErrorCode {
    ErrorCode::ServerRejected { protocol: P }
}

fn jmap_mailbox(r: &ServerMailboxRef) -> Result<&str, ErrorCode> {
    match r {
        ServerMailboxRef::Jmap { id } => Ok(id),
        ServerMailboxRef::Imap { .. } => Err(ErrorCode::InvalidInput { field: InputField::Mailbox }),
    }
}

fn jmap_email(r: &ServerMessageRef) -> Result<&str, ErrorCode> {
    match r {
        ServerMessageRef::Jmap { id } => Ok(&id.0),
        _ => Err(ErrorCode::InvalidInput { field: InputField::MessageBytes }),
    }
}

fn op_outcome(item: SetItem) -> Result<OpOutcome, ErrorCode> {
    match item {
        SetItem::Done => Ok(OpOutcome::Applied { created: None }),
        SetItem::NotFound => Ok(OpOutcome::TargetGone),
        SetItem::Refused(kind) => Err(refusal(&kind)),
    }
}

fn refusal(kind: &str) -> ErrorCode {
    match kind {
        "overQuota" | "tooLarge" => ErrorCode::LimitExceeded { limit: LimitKind::MessageSize },
        "notFound" => ErrorCode::NotFound { entity: EntityKind::Message },
        _ => rejected(),
    }
}

impl JmapBackend {
    #[must_use]
    pub fn new(cfg: JmapConfig) -> Self {
        Self { cfg, session: Mutex::new(None) }
    }

    async fn auth_header(&self) -> Result<AuthOwned, ErrorCode> {
        Ok(match &self.cfg.credentials {
            Credentials::Password { user, password } => AuthOwned::Basic(user.clone(), password.clone()),
            Credentials::OAuth { tokens, .. } => AuthOwned::Bearer(tokens.access_token().await?),
        })
    }

    fn check_status(&self, status: u16, body: &[u8]) -> Result<(), ErrorCode> {
        match status {
            200..=299 => Ok(()),
            401 | 403 => Err(ErrorCode::AuthRequired { account: self.cfg.account }),
            _ => Err(request_problem(status, body)),
        }
    }

    async fn session(&self) -> Result<Arc<Session>, ErrorCode> {
        let mut guard = self.session.lock().await;
        if let Some(s) = guard.as_ref() {
            return Ok(s.clone());
        }
        let auth = self.auth_header().await?;
        let resp = self.cfg.http.get(&self.cfg.session_url, &auth.as_auth(), MAX_BODY).await?;
        self.check_status(resp.status, &resp.body)?;
        let s = Arc::new(Session::parse(&resp.body)?);
        *guard = Some(s.clone());
        Ok(s)
    }

    async fn account_id(&self) -> Result<(Arc<Session>, String), ErrorCode> {
        let s = self.session().await?;
        let id = match &self.cfg.jmap_account {
            Some(a) if s.accounts.contains_key(a) => a.clone(),
            Some(_) => return Err(ErrorCode::NotFound { entity: EntityKind::Account }),
            None => s.primary_mail_account().ok_or(ErrorCode::NotFound { entity: EntityKind::Account })?.to_owned(),
        };
        Ok((s, id))
    }

    async fn call(&self, req: &Request) -> Result<Response, ErrorCode> {
        let session = self.session().await?;
        let auth = self.auth_header().await?;
        let resp = self.cfg.http.post(&session.api_url, &auth.as_auth(), "application/json", req.to_bytes()).await?;
        self.check_status(resp.status, &resp.body)?;
        let parsed = Response::parse(&resp.body)?;
        // The session changed (new shared account, new capabilities): refetch it next time.
        if parsed.session_state.as_deref().is_some_and(|st| st != session.state) {
            *self.session.lock().await = None;
        }
        Ok(parsed)
    }

    async fn upload(&self, account: &str, bytes: Vec<u8>, media_type: &'static str) -> Result<String, ErrorCode> {
        let session = self.session().await?;
        let auth = self.auth_header().await?;
        let resp = self.cfg.http.post(&session.upload_url(account), &auth.as_auth(), media_type, bytes).await?;
        self.check_status(resp.status, &resp.body)?;
        let v: Value = serde_json::from_slice(&resp.body).map_err(|_| ErrorCode::ProtocolViolation { protocol: P })?;
        v.get("blobId")
            .and_then(Value::as_str)
            .filter(|b| vietmail_proto_jmap::is_valid_id(b))
            .map(str::to_owned)
            .ok_or(ErrorCode::ProtocolViolation { protocol: P })
    }

    async fn download(&self, account: &str, blob_id: &str, max: usize) -> Result<Vec<u8>, ErrorCode> {
        let session = self.session().await?;
        let auth = self.auth_header().await?;
        let url = session.download_url(account, blob_id, "blob", "application/octet-stream");
        let resp = self.cfg.http.get(&url, &auth.as_auth(), max).await?;
        if resp.status == 404 {
            return Err(ErrorCode::NotFound { entity: EntityKind::Blob });
        }
        self.check_status(resp.status, &resp.body)?;
        Ok(resp.body)
    }

    async fn mailboxes(&self, account: &str) -> Result<Vec<RemoteMailbox>, ErrorCode> {
        let mut req = Request::new(false, false);
        let c = req.call("Mailbox/get", mail::mailbox_get(account));
        let resp = self.call(&req).await?;
        mail::parse_mailboxes(resp.expect(&c, "Mailbox/get")?)
    }

    fn role_id(boxes: &[RemoteMailbox], role: MailboxRole) -> Option<String> {
        boxes.iter().find(|m| m.role == Some(role)).and_then(|m| jmap_mailbox(&m.server).ok()).map(str::to_owned)
    }

    /// One page of the initial sync, newest first, after `anchor`.
    async fn full_page(&self, account: &str, window: &ChangesRequest, resume: Option<(String, String)>) -> Result<ChangesOutcome, ErrorCode> {
        let filter = mail::search_filter(&[], None, window.window_start);
        let mut req = Request::new(false, false);
        let q = match &resume {
            Some((_, anchor)) => req.call("Email/query", mail::email_query_after(account, filter, anchor, PAGE)),
            None => req.call("Email/query", mail::email_query(account, filter, 0, PAGE)),
        };
        let g = req.call("Email/get", mail::email_get(account, result_ref(&q, "Email/query", "/ids")));
        let resp = self.call(&req).await?;
        match resp.get(&q, "Email/query")? {
            Err(e) if e.kind == "anchorNotFound" => return Ok(ChangesOutcome::ResyncRequired),
            Err(e) => return Err(e.to_error_code()),
            Ok(_) => {}
        }
        let get = resp.expect(&g, "Email/get")?;
        let (entries, _) = mail::parse_emails(get)?;
        // The state to resume from is the one seen on the first page: whatever changes during
        // the paging is caught up afterwards through `Email/changes`.
        let state = match resume {
            Some((state, _)) => state,
            None => get.get("state").and_then(Value::as_str).ok_or(ErrorCode::ProtocolViolation { protocol: P })?.to_owned(),
        };
        let has_more = entries.len() >= PAGE;
        let cursor = match (has_more, entries.last()) {
            (true, Some(last)) => AccountCursor::Full { state, anchor: jmap_email(&last.message.server)?.to_owned() },
            _ => AccountCursor::Changes { state },
        };
        Ok(ChangesOutcome::Changes {
            changes: ChangeSet {
                upserted: entries.into_iter().map(|e| e.message).collect(),
                destroyed: Vec::new(),
                cursor: SyncCursor::Jmap { state: cursor.encode() },
                has_more,
                present: None,
            },
        })
    }

    async fn changes_since(&self, account: &str, state: &str) -> Result<ChangesOutcome, ErrorCode> {
        let mut req = Request::new(false, false);
        let c = req.call("Email/changes", mail::email_changes(account, state, PAGE));
        let created = req.call("Email/get", mail::email_get(account, result_ref(&c, "Email/changes", "/created")));
        let updated = req.call("Email/get", mail::email_get(account, result_ref(&c, "Email/changes", "/updated")));
        let resp = self.call(&req).await?;
        let changes = match resp.get(&c, "Email/changes")? {
            Err(e) if e.kind == "cannotCalculateChanges" => return Ok(ChangesOutcome::ResyncRequired),
            Err(e) => return Err(e.to_error_code()),
            Ok(args) => mail::parse_changes(args)?,
        };
        let mut upserted: Vec<RemoteMessage> = Vec::new();
        let mut destroyed: Vec<ServerMessageRef> =
            changes.destroyed.iter().map(|id| ServerMessageRef::Jmap { id: JmapEmailId(id.clone()) }).collect();
        for call in [&created, &updated] {
            let (entries, not_found) = mail::parse_emails(resp.expect(call, "Email/get")?)?;
            upserted.extend(entries.into_iter().map(|e| e.message));
            // Created then destroyed before we looked.
            destroyed.extend(not_found.into_iter().map(|id| ServerMessageRef::Jmap { id: JmapEmailId(id) }));
        }
        Ok(ChangesOutcome::Changes {
            changes: ChangeSet {
                upserted,
                destroyed,
                cursor: SyncCursor::Jmap { state: changes.new_state },
                has_more: changes.has_more,
                present: None,
            },
        })
    }

    async fn simple_set(&self, method: &str, args: Value, id: &str, destroy: bool) -> Result<SetItem, ErrorCode> {
        let mut req = Request::new(false, false);
        let c = req.call(method, args);
        let resp = self.call(&req).await?;
        mail::parse_set_item(resp.expect(&c, method)?, id, destroy)
    }

    async fn guarded(&self, account: &str, target: &str, patch: Map<String, Value>, state: &str) -> Result<OpOutcome, ErrorCode> {
        let (mut flow, mut step) = GuardedUpdate::start(account, target, patch, state)?;
        loop {
            step = match step {
                GuardStep::Send(req) => {
                    let resp = self.call(&req).await?;
                    flow.on_response(&resp)
                }
                GuardStep::Done { .. } => return Ok(OpOutcome::Applied { created: None }),
                GuardStep::Conflict => return Ok(OpOutcome::Conflict),
                GuardStep::Gone => return Ok(OpOutcome::TargetGone),
                GuardStep::Failed(e) => return Err(e),
            };
        }
    }

    async fn import(&self, account: &str, raw: Vec<u8>, mailbox: &str, keywords: &[Keyword]) -> Result<String, ErrorCode> {
        let blob = self.upload(account, raw, "message/rfc822").await?;
        let mut req = Request::new(false, false);
        let c = req.call("Email/import", mail::email_import(account, &blob, &[mailbox], keywords));
        let resp = self.call(&req).await?;
        match mail::parse_created(resp.expect(&c, "Email/import")?, "imp")? {
            Ok(obj) => obj.get("id").and_then(Value::as_str).map(str::to_owned).ok_or(ErrorCode::ProtocolViolation { protocol: P }),
            Err(kind) => Err(refusal(&kind)),
        }
    }

    async fn apply(&self, op: &RemoteOp) -> Result<OpOutcome, ErrorCode> {
        let (_, account) = self.account_id().await?;
        let update = |id: &str, patch| mail::email_update(&account, id, patch, None);
        match op {
            RemoteOp::SetKeyword { target, keyword } | RemoteOp::UnsetKeyword { target, keyword } => {
                let id = jmap_email(target)?;
                let patch = if matches!(op, RemoteOp::SetKeyword { .. }) {
                    mail::keyword_patch(std::slice::from_ref(keyword), &[])
                } else {
                    mail::keyword_patch(&[], std::slice::from_ref(keyword))
                };
                op_outcome(self.simple_set("Email/set", update(id, patch)?, id, false).await?)
            }
            RemoteOp::PatchKeywords { target, set, unset, guard } => {
                let id = jmap_email(target)?;
                let patch = mail::keyword_patch(set, unset);
                match guard {
                    // The caller may hand over its account sync cursor as is.
                    Some(ConcurrencyGuard::JmapState { state }) => {
                        let state = match AccountCursor::decode(state) {
                            AccountCursor::Full { state, .. } | AccountCursor::Changes { state } => state,
                        };
                        self.guarded(&account, id, patch, &state).await
                    }
                    Some(ConcurrencyGuard::ImapModseq { .. }) => Err(ErrorCode::InvalidInput { field: InputField::PendingOp }),
                    None => op_outcome(self.simple_set("Email/set", update(id, patch)?, id, false).await?),
                }
            }
            RemoteOp::PatchMailboxes { target, add, remove } => {
                let id = jmap_email(target)?;
                let add: Vec<&str> = add.iter().map(jmap_mailbox).collect::<Result<_, _>>()?;
                let remove: Vec<&str> = remove.iter().map(jmap_mailbox).collect::<Result<_, _>>()?;
                let patch = mail::mailbox_patch(&add, &remove)?;
                op_outcome(self.simple_set("Email/set", update(id, patch)?, id, false).await?)
            }
            RemoteOp::Delete { target } => {
                let id = jmap_email(target)?;
                op_outcome(self.simple_set("Email/set", mail::email_destroy(&account, id)?, id, true).await?)
            }
            RemoteOp::UpsertDraft { replaces, mailbox, raw } => {
                let keywords = [Keyword::new(Keyword::DRAFT)?, Keyword::new(Keyword::SEEN)?];
                let id = self.import(&account, raw.clone(), jmap_mailbox(mailbox)?, &keywords).await?;
                if let Some(old) = replaces {
                    let old = jmap_email(old)?;
                    // An already-deleted predecessor is fine: the new draft replaces it anyway.
                    if let SetItem::Refused(kind) = self.simple_set("Email/set", mail::email_destroy(&account, old)?, old, true).await? {
                        return Err(refusal(&kind));
                    }
                }
                Ok(OpOutcome::Applied { created: Some(ServerMessageRef::Jmap { id: JmapEmailId(id) }) })
            }
        }
    }

    async fn do_submit(&self, request: &SubmitRequest) -> Result<SubmitOutcome, SubmitError> {
        let before = |code| SubmitError { code, phase: SubmitPhase::BeforeCommit };
        let (session, account) = self.account_id().await.map_err(before)?;
        let caps = session.account_capabilities(&account);
        if let Some(at) = request.send_at {
            let delay = at.as_unix_seconds().saturating_sub(self.cfg.clock.now_utc().as_unix_seconds());
            match caps.delayed_send {
                Some(d) if u64::try_from(delay).unwrap_or(0) <= d.max_seconds => {}
                _ => return Err(before(ErrorCode::CapabilityMissing { capability: RequiredCapability::DelayedSend })),
            }
        }
        if request.recipients.is_empty() {
            return Err(before(ErrorCode::InvalidInput { field: InputField::Address }));
        }
        let boxes = self.mailboxes(&account).await.map_err(before)?;
        let drafts = Self::role_id(&boxes, MailboxRole::Drafts)
            .ok_or(before(ErrorCode::NotFound { entity: EntityKind::Mailbox }))?;
        let sent = Self::role_id(&boxes, MailboxRole::Sent);
        let identity = self.pick_identity(&account, request).await.map_err(before)?;
        let seen = Keyword::new(Keyword::SEEN).map_err(before)?;
        let draft_kw = Keyword::new(Keyword::DRAFT).map_err(before)?;
        let email_id = self.import(&account, request.raw.clone(), &drafts, &[seen, draft_kw.clone()]).await.map_err(before)?;

        let mut on_success = mail::keyword_patch(&[], std::slice::from_ref(&draft_kw));
        if let Some(sent) = &sent {
            on_success.extend(mail::mailbox_patch(&[sent.as_str()], &[drafts.as_str()]).map_err(before)?);
        }
        let rcpt: Vec<String> = request.recipients.iter().map(|r| r.addr.clone()).collect();
        let args = mail::submission_create(&SubmissionArgs {
            account: &account,
            email_id: &email_id,
            identity_id: &identity,
            mail_from: &request.envelope_from.addr,
            rcpt_to: &rcpt,
            send_at: request.send_at,
            on_success_update: Some(on_success),
        })
        .map_err(before)?;
        let mut req = Request::new(true, false);
        let c = req.call("EmailSubmission/set", args);
        // From here on the server may have accepted the message even if we never hear back.
        let resp = match self.call(&req).await {
            Ok(r) => r,
            Err(code @ (ErrorCode::NetworkUnavailable | ErrorCode::ProtocolViolation { .. })) => {
                return Err(SubmitError { code, phase: SubmitPhase::AfterTransmissionStarted });
            }
            Err(code) => return Err(before(code)),
        };
        let set = resp.expect(&c, "EmailSubmission/set").map_err(before)?;
        match mail::parse_created(set, "sub").map_err(before)? {
            Ok(obj) => Ok(SubmitOutcome {
                scheduled_on_server: request.send_at.is_some(),
                submission_id: obj.get("id").and_then(Value::as_str).map(str::to_owned),
            }),
            Err(kind) => {
                // Not sent: drop the staging copy so Drafts does not fill with duplicates.
                let _ = self.simple_set("Email/set", mail::email_destroy(&account, &email_id).map_err(before)?, &email_id, true).await;
                Err(before(refusal(&kind)))
            }
        }
    }

    async fn pick_identity(&self, account: &str, request: &SubmitRequest) -> Result<String, ErrorCode> {
        if let Some(id) = &request.identity_id {
            return Ok(id.clone());
        }
        let ids = self.identities_of(account).await?;
        ids.iter()
            .find(|i| i.email.eq_ignore_ascii_case(&request.envelope_from.addr))
            .or_else(|| ids.first())
            .map(|i| i.id.clone())
            .ok_or(ErrorCode::CapabilityMissing { capability: RequiredCapability::Identities })
    }

    async fn identities_of(&self, account: &str) -> Result<Vec<mail::Identity>, ErrorCode> {
        let mut req = Request::new(true, false);
        let c = req.call("Identity/get", mail::identity_get(account));
        let resp = self.call(&req).await?;
        mail::parse_identities(resp.expect(&c, "Identity/get")?)
    }

    /// The account's Sieve scripts (`capability_missing { sieve }` without JMAP Sieve).
    async fn scripts(&self) -> Result<(String, Vec<sieve::SieveScript>), ErrorCode> {
        let (session, account) = self.account_id().await?;
        if !session.account_capabilities(&account).sieve {
            return Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::Sieve });
        }
        let mut req = Request::new(false, true);
        let c = req.call("SieveScript/get", sieve::script_get(&account));
        let resp = self.call(&req).await?;
        let scripts = sieve::parse_scripts(resp.expect(&c, "SieveScript/get")?)?;
        Ok((account, scripts))
    }

    async fn script_text(&self, account: &str, script: &sieve::SieveScript) -> Result<String, ErrorCode> {
        let bytes = self.download(account, &script.blob_id, MAX_SCRIPT).await?;
        String::from_utf8(bytes).map_err(|_| ErrorCode::ProtocolViolation { protocol: P })
    }

    async fn sieve_set(&self, args: Value) -> Result<Map<String, Value>, ErrorCode> {
        let mut req = Request::new(false, true);
        let c = req.call("SieveScript/set", args);
        let resp = self.call(&req).await?;
        let set = resp.expect(&c, "SieveScript/set")?;
        for key in ["notCreated", "notUpdated"] {
            if set.get(key).and_then(Value::as_object).is_some_and(|m| !m.is_empty()) {
                return Err(rejected());
            }
        }
        Ok(set.clone())
    }
}

/// An owned `Authorization` source (the borrowed [`Auth`] is built per request).
enum AuthOwned {
    Basic(String, zeroize::Zeroizing<String>),
    Bearer(zeroize::Zeroizing<String>),
}

impl AuthOwned {
    fn as_auth(&self) -> Auth<'_> {
        match self {
            Self::Basic(u, p) => Auth::Basic { user: u, password: p },
            Self::Bearer(t) => Auth::Bearer(t),
        }
    }
}

#[async_trait]
impl MailBackend for JmapBackend {
    async fn capabilities(&self) -> Result<AccountCapabilities, ErrorCode> {
        let (s, account) = self.account_id().await?;
        Ok(s.account_capabilities(&account))
    }

    async fn list_mailboxes(&self) -> Result<Vec<RemoteMailbox>, ErrorCode> {
        let (_, account) = self.account_id().await?;
        self.mailboxes(&account).await
    }

    async fn fetch_changes(&self, request: &ChangesRequest) -> Result<ChangesOutcome, ErrorCode> {
        if request.scope != SyncScope::Account {
            return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
        }
        let (_, account) = self.account_id().await?;
        match &request.since {
            None => self.full_page(&account, request, None).await,
            Some(SyncCursor::Jmap { state }) => match AccountCursor::decode(state) {
                AccountCursor::Full { state, anchor } => self.full_page(&account, request, Some((state, anchor))).await,
                AccountCursor::Changes { state } => self.changes_since(&account, &state).await,
            },
            Some(SyncCursor::Imap { .. }) => Ok(ChangesOutcome::ResyncRequired),
        }
    }

    async fn fetch_raw(&self, message: &ServerMessageRef) -> Result<Vec<u8>, ErrorCode> {
        let (_, account) = self.account_id().await?;
        let id = jmap_email(message)?;
        let mut req = Request::new(false, false);
        let c = req.call("Email/get", mail::email_get_blob(&account, id));
        let resp = self.call(&req).await?;
        let get = resp.expect(&c, "Email/get")?;
        let blob = get
            .get("list")
            .and_then(Value::as_array)
            .and_then(|l| l.iter().find(|e| e.get("id").and_then(Value::as_str) == Some(id)))
            .and_then(|e| e.get("blobId"))
            .and_then(Value::as_str)
            .filter(|b| vietmail_proto_jmap::is_valid_id(b))
            .ok_or(ErrorCode::NotFound { entity: EntityKind::Message })?
            .to_owned();
        self.download(&account, &blob, MAX_BODY).await
    }

    async fn apply_op(&self, op: &RemoteOp) -> Result<OpOutcome, ErrorCode> {
        self.apply(op).await
    }

    async fn submit(&self, request: &SubmitRequest) -> Result<SubmitOutcome, SubmitError> {
        self.do_submit(request).await
    }

    async fn cancel_submission(&self, submission_id: &str) -> Result<(), ErrorCode> {
        let (_, account) = self.account_id().await?;
        let mut req = Request::new(true, false);
        let c = req.call("EmailSubmission/set", mail::submission_cancel(&account, submission_id)?);
        let resp = self.call(&req).await?;
        match mail::parse_set_item(resp.expect(&c, "EmailSubmission/set")?, submission_id, false)? {
            SetItem::Done => Ok(()),
            SetItem::NotFound => Err(ErrorCode::NotFound { entity: EntityKind::OutboxItem }),
            // `cannotUnsend`: already on its way.
            SetItem::Refused(_) => Err(rejected()),
        }
    }

    async fn search(&self, query: &ServerSearch, page: Page) -> Result<SearchPage, ErrorCode> {
        let (_, account) = self.account_id().await?;
        let in_mailbox = query.mailbox.as_ref().map(jmap_mailbox).transpose()?;
        let filter = mail::search_filter(&query.criteria, in_mailbox, None);
        let mut req = Request::new(false, false);
        let q = req.call("Email/query", mail::email_query(&account, filter, page.offset, page.limit.min(PAGE)));
        let g = req.call("Email/get", mail::email_get(&account, result_ref(&q, "Email/query", "/ids")));
        let resp = self.call(&req).await?;
        let (_, total, _) = mail::parse_query(resp.expect(&q, "Email/query")?)?;
        let (entries, _) = mail::parse_emails(resp.expect(&g, "Email/get")?)?;
        Ok(SearchPage { hits: entries.into_iter().map(|e| e.message).collect(), total })
    }

    async fn create_mailbox(&self, name: &str, parent: Option<&ServerMailboxRef>) -> Result<ServerMailboxRef, ErrorCode> {
        let (_, account) = self.account_id().await?;
        let parent = parent.map(jmap_mailbox).transpose()?;
        let mut req = Request::new(false, false);
        let c = req.call("Mailbox/set", mail::mailbox_create(&account, name, parent)?);
        let resp = self.call(&req).await?;
        match mail::parse_created(resp.expect(&c, "Mailbox/set")?, "mb")? {
            Ok(obj) => obj
                .get("id")
                .and_then(Value::as_str)
                .map(|id| ServerMailboxRef::Jmap { id: id.to_owned() })
                .ok_or(ErrorCode::ProtocolViolation { protocol: P }),
            Err(_) => Err(rejected()),
        }
    }

    async fn rename_mailbox(
        &self,
        target: &ServerMailboxRef,
        new_name: &str,
        new_parent: Option<Option<&ServerMailboxRef>>,
    ) -> Result<ServerMailboxRef, ErrorCode> {
        let (_, account) = self.account_id().await?;
        let id = jmap_mailbox(target)?;
        let parent = new_parent.map(|p| p.map(jmap_mailbox).transpose()).transpose()?;
        match self.simple_set("Mailbox/set", mail::mailbox_update(&account, id, new_name, parent)?, id, false).await? {
            SetItem::Done => Ok(target.clone()),
            SetItem::NotFound => Err(ErrorCode::NotFound { entity: EntityKind::Mailbox }),
            SetItem::Refused(_) => Err(rejected()),
        }
    }

    async fn delete_mailbox(&self, target: &ServerMailboxRef) -> Result<(), ErrorCode> {
        let (_, account) = self.account_id().await?;
        let id = jmap_mailbox(target)?;
        match self.simple_set("Mailbox/set", mail::mailbox_destroy(&account, id)?, id, true).await? {
            SetItem::Done | SetItem::NotFound => Ok(()),
            // `mailboxHasEmail`, `mailboxHasChild`, `forbidden`.
            SetItem::Refused(_) => Err(rejected()),
        }
    }

    async fn identities(&self) -> Result<Vec<RemoteIdentity>, ErrorCode> {
        let (_, account) = self.account_id().await?;
        Ok(self
            .identities_of(&account)
            .await?
            .into_iter()
            .map(|i| RemoteIdentity {
                email: EmailAddress { name: (!i.name.is_empty()).then(|| i.name.clone()), addr: i.email },
                id: i.id,
                name: i.name,
                text_signature: i.text_signature,
                html_signature: i.html_signature,
            })
            .collect())
    }

    async fn set_signature(&self, identity_id: &str, text: &str, html: &str) -> Result<(), ErrorCode> {
        let (_, account) = self.account_id().await?;
        let mut req = Request::new(true, false);
        let c = req.call("Identity/set", mail::identity_set_signature(&account, identity_id, text, html)?);
        let resp = self.call(&req).await?;
        match mail::parse_set_item(resp.expect(&c, "Identity/set")?, identity_id, false)? {
            SetItem::Done => Ok(()),
            SetItem::NotFound => Err(ErrorCode::NotFound { entity: EntityKind::Account }),
            SetItem::Refused(_) => Err(rejected()),
        }
    }

    async fn install_rules(&self, script: &str) -> Result<(), ErrorCode> {
        self.install_included(sieve::RULES_SCRIPT, script).await
    }

    async fn install_included(&self, name: &str, script: &str) -> Result<(), ErrorCode> {
        let (account, scripts) = self.scripts().await?;
        let plan = sieve::plan_install(&scripts, name);
        let blob = self.upload(&account, script.as_bytes().to_vec(), "application/sieve").await?;
        self.sieve_set(sieve::set_named_script(&account, plan.rules_script.as_deref(), name, &blob)).await?;
        match plan.active_script {
            Some(active) => {
                let current = self.script_text(&account, &active).await?;
                let patched = with_include(Some(&current), name);
                if patched != current {
                    // Same script, still active (vacation keeps working): only the include is added.
                    let blob = self.upload(&account, patched.into_bytes(), "application/sieve").await?;
                    self.sieve_set(sieve::update_script_content(&account, &active.id, &blob)).await?;
                }
            }
            None => {
                let blob = self.upload(&account, with_include(None, name).into_bytes(), "application/sieve").await?;
                self.sieve_set(sieve::create_main_script(&account, &blob)).await?;
            }
        }
        Ok(())
    }

    async fn sieve_scripts(&self) -> Result<Vec<SieveScriptText>, ErrorCode> {
        let (account, scripts) = self.scripts().await?;
        let mut out = Vec::with_capacity(scripts.len());
        for s in &scripts {
            out.push(SieveScriptText { name: s.name.clone(), active: s.is_active, content: self.script_text(&account, s).await? });
        }
        Ok(out)
    }

    async fn put_sieve_script(&self, name: &str, content: &str) -> Result<(), ErrorCode> {
        let (account, scripts) = self.scripts().await?;
        let script = scripts.iter().find(|s| s.name == name).ok_or(ErrorCode::NotFound { entity: EntityKind::SieveScript })?;
        let blob = self.upload(&account, content.as_bytes().to_vec(), "application/sieve").await?;
        self.sieve_set(sieve::update_script_content(&account, &script.id, &blob)).await?;
        Ok(())
    }

    async fn shared_accounts(&self) -> Result<Vec<RemoteSharedAccount>, ErrorCode> {
        let s = self.session().await?;
        Ok(s.shared_accounts()
            .into_iter()
            .map(|a| RemoteSharedAccount { account_id: a.account_id, name: a.name, read_only: a.read_only })
            .collect())
    }

    fn open_shared(&self, shared: &RemoteSharedAccount) -> Result<Arc<dyn MailBackend>, ErrorCode> {
        if !vietmail_proto_jmap::is_valid_id(&shared.account_id) {
            return Err(ErrorCode::InvalidInput { field: InputField::Account });
        }
        let cfg = JmapConfig { jmap_account: Some(shared.account_id.clone()), ..self.cfg.clone() };
        Ok(Arc::new(Self::new(cfg)))
    }

    async fn wait_for_change(&self, timeout: Duration) -> Result<PushSignal, ErrorCode> {
        let (session, account) = self.account_id().await?;
        let Some(url) = session.event_source_url() else {
            tokio::time::sleep(timeout).await;
            return Ok(PushSignal::Idle);
        };
        let auth = self.auth_header().await?;
        let deadline = tokio::time::Instant::now() + timeout;
        let mut stream = match tokio::time::timeout_at(deadline, self.cfg.http.open_stream(&url, &auth.as_auth())).await {
            Ok(r) => r?,
            Err(_) => return Ok(PushSignal::Idle),
        };
        let mut parser = EventSourceParser::new();
        loop {
            let chunk = match tokio::time::timeout_at(deadline, stream.chunk()).await {
                Err(_) => return Ok(PushSignal::Idle),
                Ok(Err(e)) => return Err(crate::http::map_error(&e)),
                Ok(Ok(None)) => return Err(ErrorCode::NetworkUnavailable),
                Ok(Ok(Some(c))) => c,
            };
            for ev in parser.push(&chunk)? {
                if let PushEvent::State(change) = ev
                    && change.touches_mail(&account)
                {
                    return Ok(PushSignal::Changed);
                }
            }
        }
    }
}
