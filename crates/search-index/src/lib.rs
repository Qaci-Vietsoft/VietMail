//! `vietmail-search-index` (layer L1): offline Vietnamese accent-insensitive search (task 2.4,
//! email-search spec).
//!
//! - [`normalize`] / [`tokenize`]: one tokenizer for documents and queries (lowercase, NFD with
//!   combining marks removed, `đ`/`Đ` → `d`), so `"don hang da duyet"` finds
//!   `"Đơn hàng tháng 12 đã duyệt"`.
//! - [`SearchIndex`]: an in-memory inverted word index per field with prefix matching.
//! - [`parse_query`] / [`parse_query_at`]: free text, `"quoted phrases"`, `-` to leave out,
//!   `from:` `to:` `cc:` `subject:` `body:` `filename:` `has:attachment` `is:unread` `is:read`
//!   `is:starred` `after:` `before:` (dates or days in words) `newer_than:` `older_than:`.
//!
//! Encrypted messages: only their outer headers are indexed. Decrypted body text and the names
//! of attachments inside the encryption are never accepted (design §2, EFAIL & at-rest hygiene).
#![forbid(unsafe_code)]

mod index;
mod query;
mod tokenizer;

pub use index::{IndexDocument, SearchIndex};
pub use query::{MAX_QUERY_CHARS, MAX_TERMS, Query, Term, parse_query, parse_query_at};
pub use tokenizer::{normalize, tokenize};

/// A searchable field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    Subject,
    From,
    To,
    Cc,
    Body,
    /// Attachment file names.
    Attachment,
    /// The text inside attachments (TXT, PDF, DOCX, XLSX).
    AttachmentText,
}

impl Field {
    /// The bit of this field in a posting's field mask.
    const fn bit(self) -> u8 {
        match self {
            Self::Subject => 1,
            Self::From => 1 << 1,
            Self::To => 1 << 2,
            Self::Cc => 1 << 3,
            Self::Body => 1 << 4,
            Self::Attachment => 1 << 5,
            Self::AttachmentText => 1 << 6,
        }
    }
}
