//! Compose assistance supplied from outside the Core: spelling and grammar checking
//! (`vs-proof-vi`) and large-attachment upload to organisation storage.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use vietmail_core_types::{AccountId, ErrorCode, UtcTimestamp};

/// The locale of Vietnamese checking.
pub const LOCALE_VI_VN: &str = "vi-VN";

/// A byte range `[start, end)` of the checked text, on UTF-8 character boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSpan {
    pub start: usize,
    pub end: usize,
}

/// The three tiers of `vs-proof-vi`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpellTier {
    /// Misspelt or mistyped syllable (`ngừoi` → `người`).
    Typo,
    /// Wrong or misplaced tone mark / diacritic (`hoà` / `hòa`, `quyêt` → `quyết`).
    ToneDiacritic,
    /// Grammar or style: a more polite or clearer wording.
    GrammarStyle,
}

/// One finding of the checker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpellDiagnostic {
    pub span: TextSpan,
    pub tier: SpellTier,
    /// Replacements for the span, best first (may be empty).
    pub suggestions: Vec<String>,
}

/// A spelling and grammar checker (the `vs-proof-vi` engine of VietSoft).
pub trait SpellChecker: Send + Sync {
    /// Checks plain `text` in `locale` (BCP 47, e.g. [`LOCALE_VI_VN`]).
    ///
    /// Spans must lie inside `text` on character boundaries; the engine drops any that do not.
    ///
    /// # Errors
    /// `capability_missing { spell_checker }` when the module is not installed or not running.
    fn check(&self, text: &str, locale: &str) -> Result<Vec<SpellDiagnostic>, ErrorCode>;
}

/// A file to upload in place of attaching it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudFile {
    pub filename: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

/// Where an uploaded file can be downloaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedLink {
    /// An `https://` URL.
    pub url: String,
    pub expires_at: UtcTimestamp,
}

/// Upload of large attachments to the organisation's (VietSoft) storage.
///
/// Contract for implementations: HTTPS only, authenticated as `account`, returning a share
/// link with an expiry; the file is never sent anywhere else.
#[async_trait]
pub trait CloudAttachmentUploader: Send + Sync {
    /// # Errors
    /// Transport and authentication errors; `capability_missing { cloud_upload }` when the
    /// account has no storage.
    async fn upload(&self, account: AccountId, file: CloudFile) -> Result<SharedLink, ErrorCode>;
}
