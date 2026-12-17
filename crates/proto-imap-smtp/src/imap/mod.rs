//! IMAP4rev1 (RFC 3501 / 9051) with CONDSTORE/QRESYNC (RFC 7162), MOVE (RFC 6851), UIDPLUS,
//! SPECIAL-USE (RFC 6154), ACL (RFC 4314), IDLE (RFC 2177) and the Gmail extensions.

pub mod acl;
pub mod command;
pub mod dates;
pub mod framing;
pub mod response;
pub mod sync;
pub mod token;
pub mod uid_set;
pub mod utf7;

pub use acl::rights_from_acl;
pub use command::{Encoded, Encoder, StoreOp, flag_to_keyword, gmail_raw, keyword_to_flag};
pub use framing::FrameReader;
pub use response::{Code, Fetch, ListEntry, NamespacePrefix, Namespaces, Response, Section, Status, Untagged};
pub use sync::{Capabilities, MailboxSyncPlan, SelectInfo, plan_mailbox_sync};
pub use uid_set::UidSet;
