//! IMAP responses (RFC 3501 / 9051 with CONDSTORE, QRESYNC, UIDPLUS, ACL, SPECIAL-USE and the
//! Gmail extensions), parsed from frames produced by [`super::FrameReader`].

use vietmail_core_types::{ErrorCode, MailboxRole, Protocol, UtcTimestamp};

use super::dates::parse_internal_date;
use super::token::{Cursor, Value};
use super::uid_set::UidSet;
use super::utf7;

const P: Protocol = Protocol::Imap;
const ERR: ErrorCode = ErrorCode::ProtocolViolation { protocol: P };

/// `OK`, `NO`, `BAD`, `PREAUTH`, `BYE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    No,
    Bad,
    Preauth,
    Bye,
}

/// A response code (`[...]` after a status).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Code {
    UidValidity(u32),
    UidNext(u32),
    HighestModseq(u64),
    NoModseq,
    /// CONDSTORE `UNCHANGEDSINCE` refused for these UIDs (RFC 7162 §3.1.3).
    Modified(UidSet),
    AppendUid { uidvalidity: u32, uid: u32 },
    CopyUid { uidvalidity: u32, source: UidSet, destination: UidSet },
    Capability(Vec<String>),
    ReadOnly,
    ReadWrite,
    TryCreate,
    Nonexistent,
    Unavailable,
    AuthenticationFailed,
    AlreadyExists,
    Other(String),
}

/// One mailbox of a `LIST` reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListEntry {
    pub attributes: Vec<String>,
    pub delimiter: Option<char>,
    /// Decoded from modified UTF-7.
    pub name: String,
}

impl ListEntry {
    /// RFC 6154 SPECIAL-USE role (`\Inbox` is implied by the name `INBOX`).
    #[must_use]
    pub fn role(&self) -> Option<MailboxRole> {
        if self.name.eq_ignore_ascii_case("INBOX") {
            return Some(MailboxRole::Inbox);
        }
        self.attributes.iter().find_map(|a| match a.to_ascii_lowercase().as_str() {
            "\\sent" => Some(MailboxRole::Sent),
            "\\drafts" => Some(MailboxRole::Drafts),
            "\\trash" => Some(MailboxRole::Trash),
            "\\junk" => Some(MailboxRole::Junk),
            "\\archive" | "\\all" => Some(MailboxRole::Archive),
            _ => None,
        })
    }

    /// `\Noselect` / `\NonExistent`: a hierarchy node that holds no messages.
    #[must_use]
    pub fn selectable(&self) -> bool {
        !self.attributes.iter().any(|a| a.eq_ignore_ascii_case("\\noselect") || a.eq_ignore_ascii_case("\\nonexistent"))
    }
}

/// Which body section a `FETCH` carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Full,
    Header,
}

/// The attributes of one `FETCH` response.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fetch {
    pub seq: u32,
    pub uid: Option<u32>,
    pub flags: Option<Vec<String>>,
    pub modseq: Option<u64>,
    pub size: Option<u64>,
    pub internal_date: Option<UtcTimestamp>,
    pub gm_msgid: Option<u64>,
    pub gm_thrid: Option<u64>,
    /// Decoded from modified UTF-7; system labels keep their backslash (`\Inbox`).
    pub gm_labels: Option<Vec<String>>,
    pub body: Option<(Section, Vec<u8>)>,
}

/// An untagged response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Untagged {
    Status { status: Status, code: Option<Code>, text: String },
    Capability(Vec<String>),
    Enabled(Vec<String>),
    List(ListEntry),
    Flags(Vec<String>),
    Exists(u32),
    Recent(u32),
    Expunge(u32),
    Vanished { earlier: bool, uids: UidSet },
    Fetch(Fetch),
    Search { ids: Vec<u32>, modseq: Option<u64> },
    MyRights { mailbox: String, rights: String },
    Namespace(Namespaces),
    Other(String),
}

/// One namespace: its mailbox name prefix and hierarchy delimiter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamespacePrefix {
    pub prefix: String,
    pub delimiter: Option<char>,
}

/// The `NAMESPACE` response (RFC 2342): the user's own mailboxes, other users' mailboxes
/// shared with the user, and mailboxes shared with everyone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Namespaces {
    pub personal: Vec<NamespacePrefix>,
    pub other_users: Vec<NamespacePrefix>,
    pub shared: Vec<NamespacePrefix>,
}

impl Namespaces {
    fn foreign(&self) -> impl Iterator<Item = &NamespacePrefix> {
        self.other_users.iter().chain(&self.shared).filter(|n| !n.prefix.is_empty())
    }

    /// Whether `name` lies in another user's or a shared namespace (its container included).
    #[must_use]
    pub fn is_foreign(&self, name: &str) -> bool {
        self.foreign().any(|n| {
            name.starts_with(&n.prefix) || n.delimiter.is_some_and(|d| n.prefix.strip_suffix(d) == Some(name))
        })
    }

    /// The shared tree `name` belongs to: the namespace prefix plus its first level, e.g.
    /// `Other Users/support` for `Other Users/support/Sent`. `None` for the user's own
    /// mailboxes and for a namespace container itself.
    #[must_use]
    pub fn shared_root(&self, name: &str) -> Option<String> {
        self.foreign().find_map(|n| {
            let rest = name.strip_prefix(&n.prefix).filter(|r| !r.is_empty())?;
            let first = n.delimiter.and_then(|d| rest.split(d).next()).unwrap_or(rest);
            Some(format!("{}{first}", n.prefix))
        })
    }
}

fn namespace_list(v: &Value) -> Result<Vec<NamespacePrefix>, ErrorCode> {
    match v {
        Value::Nil => Ok(Vec::new()),
        Value::List(items) => items
            .iter()
            .map(|item| {
                let parts = item.list().ok_or(ERR)?;
                let prefix = mailbox_name(parts.first().ok_or(ERR)?)?;
                let delimiter = match parts.get(1).ok_or(ERR)? {
                    Value::Nil => None,
                    d => d.text().and_then(|t| t.chars().next()),
                };
                Ok(NamespacePrefix { prefix, delimiter })
            })
            .collect(),
        _ => Err(ERR),
    }
}

/// One response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Response {
    Tagged { tag: String, status: Status, code: Option<Code>, text: String },
    Untagged(Untagged),
    /// `+ ...`: the server waits for more client data.
    Continuation(String),
}

impl Response {
    /// Parses one frame.
    ///
    /// # Errors
    /// `protocol_violation { imap }` when the frame is malformed.
    pub fn parse(frame: &[u8]) -> Result<Self, ErrorCode> {
        let mut c = Cursor::new(frame, P);
        if c.eat(b'+') {
            return Ok(Self::Continuation(c.rest_text()));
        }
        if c.eat(b'*') {
            return parse_untagged(&mut c).map(Self::Untagged);
        }
        let tag = c.value()?.text().ok_or(ERR)?.to_owned();
        let status = status_word(&c.value()?).ok_or(ERR)?;
        let (code, text) = resp_text(&mut c)?;
        Ok(Self::Tagged { tag, status, code, text })
    }
}

fn status_word(v: &Value) -> Option<Status> {
    let w = v.text()?.to_ascii_uppercase();
    Some(match w.as_str() {
        "OK" => Status::Ok,
        "NO" => Status::No,
        "BAD" => Status::Bad,
        "PREAUTH" => Status::Preauth,
        "BYE" => Status::Bye,
        _ => return None,
    })
}

/// `[code] text`.
fn resp_text(c: &mut Cursor<'_>) -> Result<(Option<Code>, String), ErrorCode> {
    let code = if c.peek_after_spaces() == Some(b'[') {
        c.eat(b'[');
        let inner = c.until_close_bracket()?;
        Some(parse_code(inner)?)
    } else {
        None
    };
    Ok((code, c.rest_text()))
}

fn parse_code(inner: &[u8]) -> Result<Code, ErrorCode> {
    let text = String::from_utf8_lossy(inner);
    let mut words = text.split_ascii_whitespace();
    let name = words.next().unwrap_or_default().to_ascii_uppercase();
    let num = |w: Option<&str>| -> Result<u32, ErrorCode> { w.and_then(|s| s.parse().ok()).ok_or(ERR) };
    Ok(match name.as_str() {
        "UIDVALIDITY" => Code::UidValidity(num(words.next())?),
        "UIDNEXT" => Code::UidNext(num(words.next())?),
        "HIGHESTMODSEQ" => Code::HighestModseq(words.next().and_then(|s| s.parse().ok()).ok_or(ERR)?),
        "NOMODSEQ" => Code::NoModseq,
        "MODIFIED" => Code::Modified(UidSet::parse(words.next().ok_or(ERR)?, P)?),
        "APPENDUID" => Code::AppendUid { uidvalidity: num(words.next())?, uid: num(words.next())? },
        "COPYUID" => Code::CopyUid {
            uidvalidity: num(words.next())?,
            source: UidSet::parse(words.next().ok_or(ERR)?, P)?,
            destination: UidSet::parse(words.next().ok_or(ERR)?, P)?,
        },
        "CAPABILITY" => Code::Capability(words.map(str::to_ascii_uppercase).collect()),
        "READ-ONLY" => Code::ReadOnly,
        "READ-WRITE" => Code::ReadWrite,
        "TRYCREATE" => Code::TryCreate,
        "NONEXISTENT" => Code::Nonexistent,
        "UNAVAILABLE" => Code::Unavailable,
        "AUTHENTICATIONFAILED" => Code::AuthenticationFailed,
        "ALREADYEXISTS" => Code::AlreadyExists,
        _ => Code::Other(name),
    })
}

fn atoms_upper(c: &mut Cursor<'_>) -> Result<Vec<String>, ErrorCode> {
    let mut out = Vec::new();
    while !c.at_end() {
        out.push(c.value()?.text().ok_or(ERR)?.to_ascii_uppercase());
        c.skip_spaces();
    }
    Ok(out)
}

fn flag_list(v: &Value) -> Result<Vec<String>, ErrorCode> {
    v.list().ok_or(ERR)?.iter().map(|f| f.text().map(str::to_owned).ok_or(ERR)).collect()
}

/// A mailbox name: modified UTF-7 decoded when valid, else taken as UTF-8 (`UTF8=ACCEPT`).
fn mailbox_name(v: &Value) -> Result<String, ErrorCode> {
    let raw = v.text().ok_or(ERR)?;
    Ok(utf7::decode(raw).unwrap_or_else(|| raw.to_owned()))
}

fn parse_untagged(c: &mut Cursor<'_>) -> Result<Untagged, ErrorCode> {
    let first = c.value()?;
    if let Some(n) = first.as_u32() {
        let kind = c.value()?.text().ok_or(ERR)?.to_ascii_uppercase();
        return Ok(match kind.as_str() {
            "EXISTS" => Untagged::Exists(n),
            "RECENT" => Untagged::Recent(n),
            "EXPUNGE" => Untagged::Expunge(n),
            "FETCH" => Untagged::Fetch(parse_fetch(n, &c.value()?)?),
            other => Untagged::Other(other.to_owned()),
        });
    }
    if let Some(status) = status_word(&first) {
        let (code, text) = resp_text(c)?;
        return Ok(Untagged::Status { status, code, text });
    }
    let name = first.text().ok_or(ERR)?.to_ascii_uppercase();
    Ok(match name.as_str() {
        "CAPABILITY" => Untagged::Capability(atoms_upper(c)?),
        "ENABLED" => Untagged::Enabled(atoms_upper(c)?),
        "FLAGS" => Untagged::Flags(flag_list(&c.value()?)?),
        "LIST" | "LSUB" => {
            let attributes = flag_list(&c.value()?)?;
            let delimiter = match c.value()? {
                Value::Nil => None,
                v => v.text().and_then(|s| s.chars().next()),
            };
            let name = mailbox_name(&c.value()?)?;
            Untagged::List(ListEntry { attributes, delimiter, name })
        }
        "SEARCH" => {
            let mut ids = Vec::new();
            let mut modseq = None;
            while !c.at_end() {
                match c.value()? {
                    Value::List(items) => {
                        if items.first().is_some_and(|v| v.is_atom("MODSEQ")) {
                            modseq = items.get(1).and_then(Value::as_u64);
                        }
                    }
                    v => ids.push(v.as_u32().ok_or(ERR)?),
                }
                c.skip_spaces();
            }
            Untagged::Search { ids, modseq }
        }
        "VANISHED" => {
            let mut earlier = false;
            let mut v = c.value()?;
            if let Value::List(items) = &v {
                earlier = items.iter().any(|i| i.is_atom("EARLIER"));
                v = c.value()?;
            }
            Untagged::Vanished { earlier, uids: UidSet::parse(v.text().ok_or(ERR)?, P)? }
        }
        "NAMESPACE" => Untagged::Namespace(Namespaces {
            personal: namespace_list(&c.value()?)?,
            other_users: namespace_list(&c.value()?)?,
            shared: namespace_list(&c.value()?)?,
        }),
        "MYRIGHTS" => {
            let mailbox = mailbox_name(&c.value()?)?;
            let rights = c.value()?.text().ok_or(ERR)?.to_owned();
            Untagged::MyRights { mailbox, rights }
        }
        other => Untagged::Other(other.to_owned()),
    })
}

fn parse_fetch(seq: u32, v: &Value) -> Result<Fetch, ErrorCode> {
    let items = v.list().ok_or(ERR)?;
    let mut f = Fetch { seq, ..Fetch::default() };
    let mut it = items.iter();
    while let Some(name) = it.next() {
        let name = name.text().ok_or(ERR)?.to_ascii_uppercase();
        let value = it.next().ok_or(ERR)?;
        match name.as_str() {
            "UID" => f.uid = Some(value.as_u32().ok_or(ERR)?),
            "FLAGS" => f.flags = Some(flag_list(value)?),
            "MODSEQ" => f.modseq = Some(value.list().and_then(|l| l.first()).and_then(Value::as_u64).ok_or(ERR)?),
            "RFC822.SIZE" => f.size = Some(value.as_u64().ok_or(ERR)?),
            "INTERNALDATE" => f.internal_date = Some(value.text().and_then(parse_internal_date).ok_or(ERR)?),
            "X-GM-MSGID" => f.gm_msgid = Some(value.as_u64().ok_or(ERR)?),
            "X-GM-THRID" => f.gm_thrid = Some(value.as_u64().ok_or(ERR)?),
            "X-GM-LABELS" => {
                let labels = value.list().ok_or(ERR)?;
                f.gm_labels = Some(labels.iter().map(mailbox_name).collect::<Result<_, _>>()?);
            }
            n if n.starts_with("BODY[") => {
                let section = n.strip_prefix("BODY[").and_then(|s| s.split(']').next()).unwrap_or_default();
                let section = match section {
                    "" => Some(Section::Full),
                    "HEADER" => Some(Section::Header),
                    _ => None,
                };
                if let (Some(section), Some(bytes)) = (section, value.bytes()) {
                    f.body = Some((section, bytes.to_vec()));
                }
            }
            _ => {} // unrequested attributes (BODYSTRUCTURE, ENVELOPE...) are ignored
        }
    }
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &[u8]) -> Response {
        Response::parse(s).unwrap()
    }

    #[test]
    fn tagged_status_with_codes() {
        assert_eq!(
            parse(b"A3 OK [APPENDUID 38505 3955] APPEND completed\r\n"),
            Response::Tagged {
                tag: "A3".into(),
                status: Status::Ok,
                code: Some(Code::AppendUid { uidvalidity: 38505, uid: 3955 }),
                text: "APPEND completed".into()
            }
        );
        let Response::Tagged { status, code, .. } = parse(b"A4 OK [MODIFIED 7,9] Conditional STORE failed\r\n") else {
            panic!()
        };
        assert_eq!(status, Status::Ok);
        assert_eq!(code, Some(Code::Modified(UidSet::from_uids(&[7, 9]))));
        assert!(matches!(parse(b"+ idling\r\n"), Response::Continuation(t) if t == "idling"));
    }

    #[test]
    fn select_untagged_codes() {
        assert_eq!(
            parse(b"* OK [UIDVALIDITY 3857529045] UIDs valid\r\n"),
            Response::Untagged(Untagged::Status {
                status: Status::Ok,
                code: Some(Code::UidValidity(3_857_529_045)),
                text: "UIDs valid".into()
            })
        );
        assert!(matches!(
            parse(b"* OK [HIGHESTMODSEQ 715194045007] Highest\r\n"),
            Response::Untagged(Untagged::Status { code: Some(Code::HighestModseq(715_194_045_007)), .. })
        ));
        assert_eq!(parse(b"* 172 EXISTS\r\n"), Response::Untagged(Untagged::Exists(172)));
    }

    #[test]
    fn list_with_special_use_and_utf7_name() {
        let frame = format!("* LIST (\\HasNoChildren \\Sent) \"/\" \"{}\"\r\n", utf7::encode("Thư đã gửi"));
        let Response::Untagged(Untagged::List(e)) = parse(frame.as_bytes()) else { panic!() };
        assert_eq!(e.name, "Thư đã gửi");
        assert_eq!(e.delimiter, Some('/'));
        assert_eq!(e.role(), Some(MailboxRole::Sent));
        let Response::Untagged(Untagged::List(inbox)) = parse(b"* LIST () NIL INBOX\r\n") else { panic!() };
        assert_eq!(inbox.role(), Some(MailboxRole::Inbox));
        assert_eq!(inbox.delimiter, None);
    }

    #[test]
    fn gmail_fetch_with_body_literal() {
        let frame = b"* 12 FETCH (X-GM-THRID 1278455344230334865 X-GM-MSGID 1278455344230334866 \
X-GM-LABELS (\\Inbox \"Quan tr&Hs0-ng\") UID 4827 MODSEQ (12121231000) FLAGS (\\Seen) \
INTERNALDATE \"17-Jul-1996 02:44:25 -0700\" RFC822.SIZE 4286 BODY[HEADER] {9}\r\nSubject:x)\r\n";
        let Response::Untagged(Untagged::Fetch(f)) = parse(frame) else { panic!() };
        assert_eq!(f.seq, 12);
        assert_eq!(f.uid, Some(4827));
        assert_eq!(f.gm_msgid, Some(1_278_455_344_230_334_866));
        assert_eq!(f.gm_thrid, Some(1_278_455_344_230_334_865));
        assert_eq!(f.gm_labels, Some(vec!["\\Inbox".to_owned(), "Quan trọng".to_owned()]));
        assert_eq!(f.modseq, Some(12_121_231_000));
        assert_eq!(f.flags, Some(vec!["\\Seen".to_owned()]));
        assert_eq!(f.size, Some(4286));
        assert_eq!(f.body, Some((Section::Header, b"Subject:x".to_vec())));
    }

    #[test]
    fn qresync_vanished_search_and_myrights() {
        assert_eq!(
            parse(b"* VANISHED (EARLIER) 41,43:116\r\n"),
            Response::Untagged(Untagged::Vanished { earlier: true, uids: UidSet::parse("41,43:116", P).unwrap() })
        );
        assert_eq!(
            parse(b"* SEARCH 2 5 6 (MODSEQ 917162500)\r\n"),
            Response::Untagged(Untagged::Search { ids: vec![2, 5, 6], modseq: Some(917_162_500) })
        );
        assert_eq!(
            parse(b"* MYRIGHTS \"Shared/support\" lrs\r\n"),
            Response::Untagged(Untagged::MyRights { mailbox: "Shared/support".into(), rights: "lrs".into() })
        );
    }

    #[test]
    fn namespaces_of_dovecot_and_cyrus() {
        let ns = |prefix: &str, d: char| NamespacePrefix { prefix: prefix.into(), delimiter: Some(d) };
        assert_eq!(
            parse(b"* NAMESPACE ((\"\" \"/\")) ((\"Other Users/\" \"/\")) ((\"Shared/\" \"/\" \"X-PARAM\" (\"FLAG\")))\r\n"),
            Response::Untagged(Untagged::Namespace(Namespaces {
                personal: vec![ns("", '/')],
                other_users: vec![ns("Other Users/", '/')],
                shared: vec![ns("Shared/", '/')],
            }))
        );
        assert_eq!(
            parse(b"* NAMESPACE ((\"INBOX.\" \".\")) NIL NIL\r\n"),
            Response::Untagged(Untagged::Namespace(Namespaces { personal: vec![ns("INBOX.", '.')], ..Namespaces::default() }))
        );
        assert!(Response::parse(b"* NAMESPACE (\"x\") NIL NIL\r\n").is_err());

        let dovecot = Namespaces { personal: vec![ns("", '/')], other_users: vec![ns("Other Users/", '/')], shared: vec![ns("Shared/", '/')] };
        assert_eq!(dovecot.shared_root("Other Users/support/Sent").as_deref(), Some("Other Users/support"));
        assert_eq!(dovecot.shared_root("Other Users/support").as_deref(), Some("Other Users/support"));
        assert_eq!(dovecot.shared_root("Shared/helpdesk").as_deref(), Some("Shared/helpdesk"));
        assert_eq!(dovecot.shared_root("Other Users"), None);
        assert_eq!(dovecot.shared_root("INBOX/Other Users"), None);
        assert!(dovecot.is_foreign("Other Users") && dovecot.is_foreign("Shared/helpdesk/x") && !dovecot.is_foreign("Sent"));
    }

    #[test]
    fn malformed_frames_are_errors_not_panics() {
        for bad in [&b"\r\n"[..], b"A1\r\n", b"A1 MAYBE\r\n", b"* 3 FETCH (UID)\r\n", b"* 3 FETCH (UID x)\r\n", b"* OK [UIDVALIDITY] x\r\n", b"* OK [UIDNEXT 5\r\n"] {
            assert!(Response::parse(bad).is_err(), "{}", String::from_utf8_lossy(bad));
        }
    }
}
