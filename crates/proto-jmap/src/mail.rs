//! JMAP Mail and Submission (RFC 8621): method arguments and result parsing.
//!
//! Every mutation is a *patch*: moving a message touches only `mailboxIds/<from>` and
//! `mailboxIds/<to>`, so labels/mailboxes another device added are never overwritten
//! (folders-labels-rules spec).

use serde_json::{Map, Value, json};
use vietmail_core_types::{
    ErrorCode, InputField, JmapEmailId, Keyword, LimitKind, MailboxRole, ServerMailboxRef, ServerMessageRef,
    UtcTimestamp,
};
use vietmail_ports::{MailboxRights, RemoteMailbox, RemoteMessage, SearchCriterion};

use crate::{ERR, is_valid_id};

/// Properties fetched for every message.
pub const EMAIL_PROPERTIES: [&str; 8] =
    ["id", "blobId", "threadId", "mailboxIds", "keywords", "size", "receivedAt", "headers"];
/// Largest reconstructed header block accepted.
const MAX_HEADER_BLOCK: usize = 1 << 20;

fn checked_id(id: &str, field: InputField) -> Result<&str, ErrorCode> {
    if is_valid_id(id) { Ok(id) } else { Err(ErrorCode::InvalidInput { field }) }
}

// ---- Mailbox ----------------------------------------------------------------------------

#[must_use]
pub fn mailbox_get(account: &str) -> Value {
    json!({ "accountId": account, "ids": null })
}

fn role(s: &str) -> Option<MailboxRole> {
    Some(match s {
        "inbox" => MailboxRole::Inbox,
        "sent" => MailboxRole::Sent,
        "drafts" => MailboxRole::Drafts,
        "trash" => MailboxRole::Trash,
        "junk" => MailboxRole::Junk,
        "archive" => MailboxRole::Archive,
        "templates" => MailboxRole::Templates,
        _ => return None,
    })
}

/// Parses `Mailbox/get`'s list, rights included (`myRights`, shared mailboxes).
///
/// # Errors
/// `protocol_violation` when an entry is malformed.
pub fn parse_mailboxes(args: &Map<String, Value>) -> Result<Vec<RemoteMailbox>, ErrorCode> {
    let list = args.get("list").and_then(Value::as_array).ok_or(ERR)?;
    list.iter()
        .map(|m| {
            let id = m.get("id").and_then(Value::as_str).filter(|i| is_valid_id(i)).ok_or(ERR)?;
            let name = m.get("name").and_then(Value::as_str).ok_or(ERR)?;
            let parent = match m.get("parentId") {
                Some(Value::String(p)) if is_valid_id(p) => Some(ServerMailboxRef::Jmap { id: p.clone() }),
                None | Some(Value::Null) => None,
                Some(_) => return Err(ERR),
            };
            let rights = m.get("myRights").map_or(MailboxRights::OWNER, |r| {
                let flag = |k: &str| r.get(k).and_then(Value::as_bool).unwrap_or(false);
                MailboxRights {
                    may_read_items: flag("mayReadItems"),
                    may_add_items: flag("mayAddItems"),
                    may_remove_items: flag("mayRemoveItems"),
                    may_set_keywords: flag("maySetKeywords"),
                    may_submit: flag("maySubmit"),
                }
            });
            Ok(RemoteMailbox {
                server: ServerMailboxRef::Jmap { id: id.to_owned() },
                name: name.to_owned(),
                parent,
                role: m.get("role").and_then(Value::as_str).and_then(role),
                rights,
            })
        })
        .collect()
}

/// `Mailbox/set` creating `name` (creation key `mb`).
///
/// # Errors
/// `invalid_input { mailbox }` for an empty name or a malformed parent id.
pub fn mailbox_create(account: &str, name: &str, parent: Option<&str>) -> Result<Value, ErrorCode> {
    if name.trim().is_empty() {
        return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
    }
    let parent = parent.map(|p| checked_id(p, InputField::Mailbox)).transpose()?;
    Ok(json!({ "accountId": account, "create": { "mb": { "name": name, "parentId": parent } } }))
}

/// `Mailbox/set` renaming (and optionally re-parenting) a mailbox.
///
/// # Errors
/// `invalid_input { mailbox }`.
pub fn mailbox_update(account: &str, id: &str, name: &str, parent: Option<Option<&str>>) -> Result<Value, ErrorCode> {
    let id = checked_id(id, InputField::Mailbox)?;
    if name.trim().is_empty() {
        return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
    }
    let mut patch = Map::new();
    patch.insert("name".into(), json!(name));
    if let Some(parent) = parent {
        let parent = parent.map(|p| checked_id(p, InputField::Mailbox)).transpose()?;
        patch.insert("parentId".into(), json!(parent));
    }
    Ok(json!({ "accountId": account, "update": { id: patch } }))
}

/// `Mailbox/set` destroying an (empty) mailbox; messages are never destroyed with it.
///
/// # Errors
/// `invalid_input { mailbox }`.
pub fn mailbox_destroy(account: &str, id: &str) -> Result<Value, ErrorCode> {
    let id = checked_id(id, InputField::Mailbox)?;
    Ok(json!({ "accountId": account, "destroy": [id], "onDestroyRemoveEmails": false }))
}

// ---- Email changes / query / get --------------------------------------------------------

#[must_use]
pub fn email_changes(account: &str, since_state: &str, max: usize) -> Value {
    json!({ "accountId": account, "sinceState": since_state, "maxChanges": max })
}

/// `*/changes` result.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    pub old_state: String,
    pub new_state: String,
    pub has_more: bool,
    pub created: Vec<String>,
    pub updated: Vec<String>,
    pub destroyed: Vec<String>,
}

impl Changes {
    /// Whether `id` was created, updated or destroyed.
    #[must_use]
    pub fn touches(&self, id: &str) -> bool {
        self.updated.iter().chain(&self.destroyed).chain(&self.created).any(|x| x == id)
    }
}

/// # Errors
/// `protocol_violation` when malformed.
pub fn parse_changes(args: &Map<String, Value>) -> Result<Changes, ErrorCode> {
    let ids = |k: &str| -> Result<Vec<String>, ErrorCode> {
        args.get(k)
            .and_then(Value::as_array)
            .ok_or(ERR)?
            .iter()
            .map(|v| v.as_str().filter(|s| is_valid_id(s)).map(str::to_owned).ok_or(ERR))
            .collect()
    };
    Ok(Changes {
        old_state: args.get("oldState").and_then(Value::as_str).ok_or(ERR)?.to_owned(),
        new_state: args.get("newState").and_then(Value::as_str).ok_or(ERR)?.to_owned(),
        has_more: args.get("hasMoreChanges").and_then(Value::as_bool).unwrap_or(false),
        created: ids("created")?,
        updated: ids("updated")?,
        destroyed: ids("destroyed")?,
    })
}

/// An `Email/query` filter: the criteria ANDed, within a mailbox and/or after a date.
#[must_use]
/// One `FilterCondition` (or a `NOT` operator around one).
fn filter_condition(c: &SearchCriterion) -> Value {
    match c {
        SearchCriterion::Text(s) => json!({ "text": s }),
        SearchCriterion::From(s) => json!({ "from": s }),
        SearchCriterion::To(s) => json!({ "to": s }),
        SearchCriterion::Subject(s) => json!({ "subject": s }),
        SearchCriterion::HasAttachment => json!({ "hasAttachment": true }),
        SearchCriterion::Unread => json!({ "notKeyword": "$seen" }),
        SearchCriterion::Flagged => json!({ "hasKeyword": "$flagged" }),
        SearchCriterion::After(t) => json!({ "after": t.to_rfc3339() }),
        SearchCriterion::Before(t) => json!({ "before": t.to_rfc3339() }),
        SearchCriterion::Not(inner) => json!({ "operator": "NOT", "conditions": [filter_condition(inner)] }),
    }
}

pub fn search_filter(criteria: &[SearchCriterion], in_mailbox: Option<&str>, after: Option<UtcTimestamp>) -> Value {
    let mut conds: Vec<Value> = criteria.iter().map(filter_condition).collect();
    if let Some(m) = in_mailbox.filter(|m| is_valid_id(m)) {
        conds.push(json!({ "inMailbox": m }));
    }
    if let Some(t) = after {
        conds.push(json!({ "after": t.to_rfc3339() }));
    }
    match conds.len() {
        0 => json!({}),
        1 => conds.pop().unwrap_or_else(|| json!({})),
        _ => json!({ "operator": "AND", "conditions": conds }),
    }
}

/// `Email/query`, newest first, one page.
#[must_use]
pub fn email_query(account: &str, filter: Value, position: usize, limit: usize) -> Value {
    json!({
        "accountId": account,
        "filter": filter,
        "sort": [{ "property": "receivedAt", "isAscending": false }],
        "position": position,
        "limit": limit,
        "calculateTotal": true
    })
}

/// `Email/query`, newest first, the page right after message `anchor` (stable while messages
/// arrive or vanish elsewhere in the list; `anchorNotFound` when `anchor` itself is gone).
#[must_use]
pub fn email_query_after(account: &str, filter: Value, anchor: &str, limit: usize) -> Value {
    json!({
        "accountId": account,
        "filter": filter,
        "sort": [{ "property": "receivedAt", "isAscending": false }],
        "anchor": anchor,
        "anchorOffset": 1,
        "limit": limit
    })
}

/// `Email/query` result: ids and the total when calculated.
///
/// # Errors
/// `protocol_violation` when malformed.
pub fn parse_query(args: &Map<String, Value>) -> Result<(Vec<String>, Option<u64>, String), ErrorCode> {
    let ids = args
        .get("ids")
        .and_then(Value::as_array)
        .ok_or(ERR)?
        .iter()
        .map(|v| v.as_str().filter(|s| is_valid_id(s)).map(str::to_owned).ok_or(ERR))
        .collect::<Result<_, _>>()?;
    let state = args.get("queryState").and_then(Value::as_str).unwrap_or_default().to_owned();
    Ok((ids, args.get("total").and_then(Value::as_u64), state))
}

/// `Email/get` of `ids`: an array, or a [`crate::result_ref`], sent as the `#ids`
/// back-reference argument (RFC 8620 §3.7).
#[must_use]
pub fn email_get(account: &str, ids: Value) -> Value {
    let key = if ids.get("resultOf").is_some() { "#ids" } else { "ids" };
    let mut args = json!({ "accountId": account, "properties": EMAIL_PROPERTIES });
    if let Some(obj) = args.as_object_mut() {
        obj.insert(key.to_owned(), ids);
    }
    args
}

/// An email's id and blob id (for downloading the raw message).
#[must_use]
pub fn email_get_blob(account: &str, id: &str) -> Value {
    json!({ "accountId": account, "ids": [id], "properties": ["id", "blobId"] })
}

/// One email as `Email/get` returned it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailEntry {
    pub blob_id: String,
    pub message: RemoteMessage,
}

/// Parses `Email/get`; also returns ids the server reported `notFound`.
///
/// # Errors
/// `protocol_violation` when malformed.
pub fn parse_emails(args: &Map<String, Value>) -> Result<(Vec<EmailEntry>, Vec<String>), ErrorCode> {
    let list = args.get("list").and_then(Value::as_array).ok_or(ERR)?;
    let mut out = Vec::with_capacity(list.len());
    for e in list {
        let id = e.get("id").and_then(Value::as_str).filter(|s| is_valid_id(s)).ok_or(ERR)?;
        let blob_id = e.get("blobId").and_then(Value::as_str).filter(|s| is_valid_id(s)).ok_or(ERR)?;
        let mailboxes = id_set(e.get("mailboxIds"))?.into_iter().map(|id| ServerMailboxRef::Jmap { id }).collect();
        let keywords = match e.get("keywords") {
            Some(Value::Object(k)) => k.iter().filter(|(_, v)| v.as_bool() == Some(true)).filter_map(|(k, _)| Keyword::new(k).ok()).collect(),
            _ => Vec::new(),
        };
        let received_at = e.get("receivedAt").and_then(Value::as_str).and_then(UtcTimestamp::parse_rfc3339);
        let headers = match e.get("headers") {
            Some(Value::Array(h)) => Some(header_block(h)?),
            _ => None,
        };
        out.push(EmailEntry {
            blob_id: blob_id.to_owned(),
            message: RemoteMessage {
                server: ServerMessageRef::Jmap { id: JmapEmailId(id.to_owned()) },
                mailboxes,
                keywords,
                server_thread_id: e.get("threadId").and_then(Value::as_str).map(str::to_owned),
                received_at: received_at.unwrap_or(UtcTimestamp::from_millis(0)),
                size: e.get("size").and_then(Value::as_u64).unwrap_or(0),
                headers,
            },
        });
    }
    let not_found = args
        .get("notFound")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    Ok((out, not_found))
}

/// `{"id": true, ...}` → ids.
fn id_set(v: Option<&Value>) -> Result<Vec<String>, ErrorCode> {
    match v {
        Some(Value::Object(m)) => m
            .iter()
            .filter(|(_, on)| on.as_bool() == Some(true))
            .map(|(k, _)| if is_valid_id(k) { Ok(k.clone()) } else { Err(ERR) })
            .collect(),
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(_) => Err(ERR),
    }
}

/// Rebuilds the raw header block from `headers: [{name, value}]` (values are raw, RFC 8621 §4.1.2).
fn header_block(list: &[Value]) -> Result<Vec<u8>, ErrorCode> {
    let mut out = Vec::new();
    for h in list {
        let name = h.get("name").and_then(Value::as_str).ok_or(ERR)?;
        let value = h.get("value").and_then(Value::as_str).ok_or(ERR)?;
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_graphic() && b != b':') {
            return Err(ERR);
        }
        out.extend_from_slice(name.as_bytes());
        out.push(b':');
        out.extend_from_slice(value.as_bytes());
        out.extend_from_slice(b"\r\n");
        if out.len() > MAX_HEADER_BLOCK {
            return Err(ErrorCode::LimitExceeded { limit: LimitKind::ServerResponse });
        }
    }
    Ok(out)
}

// ---- Email patches ----------------------------------------------------------------------

/// Patch adding `add` and removing `remove` from `mailboxIds`, touching nothing else.
///
/// # Errors
/// `invalid_input { mailbox }` for a malformed id.
pub fn mailbox_patch(add: &[&str], remove: &[&str]) -> Result<Map<String, Value>, ErrorCode> {
    let mut p = Map::new();
    for id in remove {
        p.insert(format!("mailboxIds/{}", checked_id(id, InputField::Mailbox)?), Value::Null);
    }
    for id in add {
        p.insert(format!("mailboxIds/{}", checked_id(id, InputField::Mailbox)?), Value::Bool(true));
    }
    Ok(p)
}

/// Patch setting and clearing keywords (`keywords/<k>: true | null`).
#[must_use]
pub fn keyword_patch(set: &[Keyword], unset: &[Keyword]) -> Map<String, Value> {
    let mut p = Map::new();
    for k in unset {
        p.insert(format!("keywords/{}", escape_pointer(k.as_str())), Value::Null);
    }
    for k in set {
        p.insert(format!("keywords/{}", escape_pointer(k.as_str())), Value::Bool(true));
    }
    p
}

/// JSON Pointer escaping (RFC 6901) for a keyword inside a patch path.
fn escape_pointer(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}

/// `Email/set` update of one email, optionally guarded by `ifInState`.
///
/// # Errors
/// `invalid_input { message_bytes }` for a malformed id.
pub fn email_update(account: &str, id: &str, patch: Map<String, Value>, if_in_state: Option<&str>) -> Result<Value, ErrorCode> {
    let id = checked_id(id, InputField::MessageBytes)?;
    let mut args = json!({ "accountId": account, "update": { id: patch } });
    if let (Some(state), Some(obj)) = (if_in_state, args.as_object_mut()) {
        obj.insert("ifInState".into(), json!(state));
    }
    Ok(args)
}

/// `Email/set` destroying one email.
///
/// # Errors
/// `invalid_input { message_bytes }` for a malformed id.
pub fn email_destroy(account: &str, id: &str) -> Result<Value, ErrorCode> {
    Ok(json!({ "accountId": account, "destroy": [checked_id(id, InputField::MessageBytes)?] }))
}

/// What became of one object in a `*/set` response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetItem {
    Done,
    /// The object does not exist (deleted on the server meanwhile).
    NotFound,
    /// Refused for another reason (`forbidden`, `overQuota`…).
    Refused(String),
}

/// The fate of `id` in an update or destroy.
///
/// # Errors
/// `protocol_violation` when the response mentions it nowhere.
pub fn parse_set_item(args: &Map<String, Value>, id: &str, destroy: bool) -> Result<SetItem, ErrorCode> {
    let (ok_key, err_key) = if destroy { ("destroyed", "notDestroyed") } else { ("updated", "notUpdated") };
    if let Some(e) = args.get(err_key).and_then(|m| m.get(id)) {
        let kind = e.get("type").and_then(Value::as_str).unwrap_or("unknown");
        return Ok(if kind == "notFound" { SetItem::NotFound } else { SetItem::Refused(kind.to_owned()) });
    }
    let done = match args.get(ok_key) {
        Some(Value::Object(m)) => m.contains_key(id),
        Some(Value::Array(a)) => a.iter().any(|v| v.as_str() == Some(id)),
        _ => false,
    };
    if done { Ok(SetItem::Done) } else { Err(ERR) }
}

/// The id the server gave to creation key `key`, or why it refused.
///
/// # Errors
/// `protocol_violation` when the response mentions it nowhere.
pub fn parse_created(args: &Map<String, Value>, key: &str) -> Result<Result<Map<String, Value>, String>, ErrorCode> {
    if let Some(e) = args.get("notCreated").and_then(|m| m.get(key)) {
        return Ok(Err(e.get("type").and_then(Value::as_str).unwrap_or("unknown").to_owned()));
    }
    let created = args.get("created").and_then(|m| m.get(key)).and_then(Value::as_object).ok_or(ERR)?;
    if !created.get("id").and_then(Value::as_str).is_some_and(is_valid_id) {
        return Err(ERR);
    }
    Ok(Ok(created.clone()))
}

/// `Email/import` of an uploaded blob (drafts, templates), creation key `imp`.
#[must_use]
pub fn email_import(account: &str, blob_id: &str, mailbox_ids: &[&str], keywords: &[Keyword]) -> Value {
    let mailboxes: Map<String, Value> = mailbox_ids.iter().map(|m| ((*m).to_owned(), Value::Bool(true))).collect();
    let kws: Map<String, Value> = keywords.iter().map(|k| (k.as_str().to_owned(), Value::Bool(true))).collect();
    json!({ "accountId": account, "emails": { "imp": { "blobId": blob_id, "mailboxIds": mailboxes, "keywords": kws } } })
}

// ---- Identity ---------------------------------------------------------------------------

/// A sending identity (`Identity`, RFC 8621 §6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub id: String,
    pub name: String,
    pub email: String,
    pub text_signature: String,
    pub html_signature: String,
}

#[must_use]
pub fn identity_get(account: &str) -> Value {
    json!({ "accountId": account, "ids": null })
}

/// # Errors
/// `protocol_violation` when malformed.
pub fn parse_identities(args: &Map<String, Value>) -> Result<Vec<Identity>, ErrorCode> {
    let list = args.get("list").and_then(Value::as_array).ok_or(ERR)?;
    list.iter()
        .map(|i| {
            let s = |k: &str| i.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
            let id = i.get("id").and_then(Value::as_str).filter(|x| is_valid_id(x)).ok_or(ERR)?;
            Ok(Identity {
                id: id.to_owned(),
                name: s("name"),
                email: i.get("email").and_then(Value::as_str).ok_or(ERR)?.to_owned(),
                text_signature: s("textSignature"),
                html_signature: s("htmlSignature"),
            })
        })
        .collect()
}

/// `Identity/set` pushing the default signature pair (compose-automation spec).
///
/// # Errors
/// `invalid_input { account }` for a malformed identity id.
pub fn identity_set_signature(account: &str, identity_id: &str, text: &str, html: &str) -> Result<Value, ErrorCode> {
    let id = checked_id(identity_id, InputField::Account)?;
    Ok(json!({ "accountId": account, "update": { id: { "textSignature": text, "htmlSignature": html } } }))
}

// ---- Submission -------------------------------------------------------------------------

/// What to submit.
#[derive(Debug, Clone)]
pub struct SubmissionArgs<'a> {
    pub account: &'a str,
    pub email_id: &'a str,
    pub identity_id: &'a str,
    pub mail_from: &'a str,
    pub rcpt_to: &'a [String],
    /// Server-held delivery (`HOLDUNTIL`, RFC 4865 via the FUTURERELEASE extension).
    pub send_at: Option<UtcTimestamp>,
    /// Patch applied to the email once submitted (e.g. Drafts → Sent).
    pub on_success_update: Option<Map<String, Value>>,
}

/// `EmailSubmission/set` creating submission `sub`.
///
/// # Errors
/// `invalid_input` for malformed ids or no recipient.
pub fn submission_create(a: &SubmissionArgs<'_>) -> Result<Value, ErrorCode> {
    checked_id(a.email_id, InputField::MessageBytes)?;
    checked_id(a.identity_id, InputField::Account)?;
    if a.rcpt_to.is_empty() {
        return Err(ErrorCode::InvalidInput { field: InputField::Address });
    }
    let mut mail_from = json!({ "email": a.mail_from });
    if let (Some(at), Some(obj)) = (a.send_at, mail_from.as_object_mut()) {
        obj.insert("parameters".into(), json!({ "HOLDUNTIL": at.to_rfc3339() }));
    }
    let rcpt: Vec<Value> = a.rcpt_to.iter().map(|r| json!({ "email": r })).collect();
    let mut args = json!({
        "accountId": a.account,
        "create": { "sub": {
            "emailId": a.email_id,
            "identityId": a.identity_id,
            "envelope": { "mailFrom": mail_from, "rcptTo": rcpt }
        } }
    });
    if let (Some(patch), Some(obj)) = (&a.on_success_update, args.as_object_mut()) {
        obj.insert("onSuccessUpdateEmail".into(), json!({ "#sub": patch }));
    }
    Ok(args)
}

/// Cancels a server-held submission (`undoStatus: canceled`).
///
/// # Errors
/// `invalid_input { outbox_item }` for a malformed id.
pub fn submission_cancel(account: &str, submission_id: &str) -> Result<Value, ErrorCode> {
    let id = checked_id(submission_id, InputField::OutboxItem)?;
    Ok(json!({ "accountId": account, "update": { id: { "undoStatus": "canceled" } } }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn back_references_use_the_hash_argument() {
        let by_ref = email_get("a1", crate::result_ref("c0", "Email/query", "/ids"));
        assert_eq!(by_ref["#ids"]["resultOf"], "c0");
        assert!(by_ref.get("ids").is_none());
        let direct = email_get("a1", json!(["M1"]));
        assert_eq!(direct["ids"], json!(["M1"]));
        assert!(direct.get("#ids").is_none());
    }

    /// folders-labels-rules › Di chuyển email giữa hai thư mục trên Stalwart JMAP.
    #[test]
    fn move_patch_touches_only_source_and_destination() {
        let patch = mailbox_patch(&["mbProjects"], &["mbInbox"]).unwrap();
        let args = email_update("a1", "M1", patch, None).unwrap();
        assert_eq!(
            args,
            json!({"accountId": "a1", "update": {"M1": {"mailboxIds/mbInbox": null, "mailboxIds/mbProjects": true}}})
        );
        // No `mailboxIds` replacement anywhere: a label added elsewhere survives.
        assert!(!args.to_string().contains("\"mailboxIds\":"));
        assert!(mailbox_patch(&["x/../y"], &[]).is_err());
    }

    /// folders-labels-rules › Gắn nhãn Unicode trên Stalwart: label = mailbox, never a keyword.
    #[test]
    fn unicode_label_is_a_mailbox_patch_not_a_keyword() {
        let patch = mailbox_patch(&["mbQuanTrong"], &[]).unwrap();
        let args = email_update("a1", "M1", patch, None).unwrap();
        assert_eq!(args, json!({"accountId": "a1", "update": {"M1": {"mailboxIds/mbQuanTrong": true}}}));
        assert!(!args.to_string().contains("keywords"));
    }

    #[test]
    fn keyword_patch_with_if_in_state() {
        let set = [Keyword::new("vm-assignee-bob").unwrap()];
        let unset = [Keyword::new("vm-assignee-alice").unwrap()];
        let args = email_update("s9", "E1", keyword_patch(&set, &unset), Some("S1")).unwrap();
        assert_eq!(
            args,
            json!({"accountId": "s9", "ifInState": "S1",
                   "update": {"E1": {"keywords/vm-assignee-alice": null, "keywords/vm-assignee-bob": true}}})
        );
    }

    /// folders-labels-rules › Tạo, đổi tên và xóa thư mục (JMAP calls).
    #[test]
    fn mailbox_crud_arguments() {
        assert_eq!(
            mailbox_create("a1", "Khách hàng", None).unwrap(),
            json!({"accountId": "a1", "create": {"mb": {"name": "Khách hàng", "parentId": null}}})
        );
        assert_eq!(
            mailbox_update("a1", "mbK", "Khách hàng 2026", None).unwrap(),
            json!({"accountId": "a1", "update": {"mbK": {"name": "Khách hàng 2026"}}})
        );
        assert_eq!(
            mailbox_destroy("a1", "mbK").unwrap(),
            json!({"accountId": "a1", "destroy": ["mbK"], "onDestroyRemoveEmails": false})
        );
        assert!(mailbox_create("a1", "  ", None).is_err());
    }

    #[test]
    fn parses_mailboxes_with_rights_and_roles() {
        let args = obj(json!({"list": [
            {"id": "mb1", "name": "Inbox", "role": "inbox", "parentId": null,
             "myRights": {"mayReadItems": true, "mayAddItems": false, "mayRemoveItems": false, "maySetKeywords": false, "maySubmit": false}},
            {"id": "mb2", "name": "Dự án", "parentId": "mb1"}
        ]}));
        let mbs = parse_mailboxes(&args).unwrap();
        assert_eq!(mbs[0].role, Some(MailboxRole::Inbox));
        assert!(mbs[0].rights.may_read_items && !mbs[0].rights.may_remove_items);
        assert_eq!(mbs[1].parent, Some(ServerMailboxRef::Jmap { id: "mb1".into() }));
        assert_eq!(mbs[1].rights, MailboxRights::OWNER);
        assert!(parse_mailboxes(&obj(json!({"list": [{"id": "a b", "name": "x"}]}))).is_err());
    }

    #[test]
    fn parses_emails_and_rebuilds_headers() {
        let args = obj(json!({"list": [{
            "id": "M1", "blobId": "B1", "threadId": "T1", "mailboxIds": {"mb1": true}, "keywords": {"$seen": true, "Bad Kw": true},
            "size": 1234, "receivedAt": "2026-12-08T03:00:00Z",
            "headers": [{"name": "Subject", "value": " Báo cáo"}, {"name": "From", "value": " a@x.example"}]
        }], "notFound": ["M9"]}));
        let (emails, not_found) = parse_emails(&args).unwrap();
        let m = &emails[0].message;
        assert_eq!(m.server, ServerMessageRef::Jmap { id: JmapEmailId("M1".into()) });
        assert_eq!(m.keywords, vec![Keyword::new("$seen").unwrap()]);
        assert_eq!(m.server_thread_id.as_deref(), Some("T1"));
        assert_eq!(m.received_at.to_rfc3339(), "2026-12-08T03:00:00Z");
        assert_eq!(m.headers.as_deref(), Some("Subject: Báo cáo\r\nFrom: a@x.example\r\n".as_bytes()));
        assert_eq!(not_found, vec!["M9".to_owned()]);
    }

    /// email-messaging › thao tác offline trên thư đã bị xóa ở server: `notFound` is told apart.
    #[test]
    fn set_results_distinguish_gone_targets() {
        let args = obj(json!({"updated": {"M1": null}, "notUpdated": {"M2": {"type": "notFound"}, "M3": {"type": "forbidden"}}}));
        assert_eq!(parse_set_item(&args, "M1", false), Ok(SetItem::Done));
        assert_eq!(parse_set_item(&args, "M2", false), Ok(SetItem::NotFound));
        assert_eq!(parse_set_item(&args, "M3", false), Ok(SetItem::Refused("forbidden".into())));
        assert!(parse_set_item(&args, "M4", false).is_err());
        let d = obj(json!({"destroyed": ["M5"]}));
        assert_eq!(parse_set_item(&d, "M5", true), Ok(SetItem::Done));
    }

    /// email-search › Server-Side Search Expansion (query part).
    #[test]
    fn server_search_filter_and_paging() {
        let after = UtcTimestamp::parse_rfc3339("2025-01-01T00:00:00Z").unwrap();
        let f = search_filter(&[SearchCriterion::From("ketoan".into()), SearchCriterion::Unread], None, Some(after));
        assert_eq!(
            f,
            json!({"operator": "AND", "conditions": [{"from": "ketoan"}, {"notKeyword": "$seen"}, {"after": "2025-01-01T00:00:00Z"}]})
        );
        assert_eq!(search_filter(&[SearchCriterion::HasAttachment], None, None), json!({"hasAttachment": true}));
        assert_eq!(
            search_filter(
                &[SearchCriterion::Not(Box::new(SearchCriterion::Text("quảng cáo".into()))), SearchCriterion::Flagged],
                None,
                None
            ),
            json!({"operator": "AND", "conditions": [
                {"operator": "NOT", "conditions": [{"text": "quảng cáo"}]},
                {"hasKeyword": "$flagged"}
            ]})
        );
        let q = email_query("a1", json!({}), 50, 25);
        assert_eq!(q["position"], 50);
        assert_eq!(q["limit"], 25);
        let (ids, total, _) = parse_query(&obj(json!({"ids": ["M1", "M2"], "total": 90, "queryState": "q"}))).unwrap();
        assert_eq!((ids.len(), total), (2, Some(90)));
    }

    /// compose-automation › Đồng bộ chữ ký mặc định lên Stalwart (`Identity/set`).
    #[test]
    fn identity_signature_update() {
        assert_eq!(
            identity_set_signature("a1", "I1", "-- \nAn", "<p>An</p>").unwrap(),
            json!({"accountId": "a1", "update": {"I1": {"textSignature": "-- \nAn", "htmlSignature": "<p>An</p>"}}})
        );
        let ids = parse_identities(&obj(json!({"list": [{"id": "I1", "name": "Support", "email": "support@company.example"}]})))
            .unwrap();
        assert_eq!(ids[0].email, "support@company.example");
    }

    /// compose-automation › Hẹn giờ gửi và hủy lịch gửi trên Stalwart (JMAP part).
    #[test]
    fn delayed_submission_and_cancel() {
        let at = UtcTimestamp::parse_rfc3339("2026-12-09T08:00:00+07:00").unwrap();
        let to = vec!["khach@partner.example".to_owned()];
        let args = submission_create(&SubmissionArgs {
            account: "a1",
            email_id: "M1",
            identity_id: "I1",
            mail_from: "work@company.example",
            rcpt_to: &to,
            send_at: Some(at),
            on_success_update: Some(mailbox_patch(&["mbSent"], &["mbDrafts"]).unwrap()),
        })
        .unwrap();
        assert_eq!(args["create"]["sub"]["envelope"]["mailFrom"]["parameters"]["HOLDUNTIL"], "2026-12-09T01:00:00Z");
        assert_eq!(args["onSuccessUpdateEmail"]["#sub"]["mailboxIds/mbSent"], true);
        assert_eq!(
            submission_cancel("a1", "S1").unwrap(),
            json!({"accountId": "a1", "update": {"S1": {"undoStatus": "canceled"}}})
        );
        let created = parse_created(&obj(json!({"created": {"sub": {"id": "S1", "undoStatus": "pending"}}})), "sub").unwrap();
        assert_eq!(created.unwrap()["undoStatus"], "pending");
    }
}
