//! The static, UI-agnostic display tree that hostile HTML is converted into (task 2.1).
//!
//! No variant can express script, style sheets or an automatic network fetch: a remote image is
//! only ever a [`ImageSource::Remote`] in state [`ImageState::Blocked`] until the user asks.

use serde::{Deserialize, Serialize};

/// A block-level element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "block", rename_all = "snake_case")]
#[non_exhaustive]
pub enum DisplayBlock {
    Paragraph {
        inlines: Vec<Inline>,
    },
    Heading {
        level: u8,
        inlines: Vec<Inline>,
    },
    List {
        ordered: bool,
        items: Vec<ListItem>,
    },
    Quote {
        blocks: Vec<DisplayBlock>,
    },
    Preformatted {
        text: String,
    },
    Table {
        rows: Vec<Vec<Vec<DisplayBlock>>>,
    },
    Image(ImageBlock),
    Rule,
    /// Separates MIME parts rendered in isolation (EFAIL defence: decrypted and clear parts are
    /// never joined into one context).
    PartBoundary {
        part_index: u32,
        decrypted: bool,
    },
}

/// One list item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListItem {
    pub blocks: Vec<DisplayBlock>,
}

/// An inline run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "inline", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Inline {
    Text { text: String, style: TextStyle },
    Link { text: String, href: String },
    LineBreak,
}

/// Inline emphasis.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub monospace: bool,
}

/// An image placeholder or decoded image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageBlock {
    pub source: ImageSource,
    pub state: ImageState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
}

/// Where an image would come from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImageSource {
    /// A MIME part of the same message (`cid:`).
    InlineCid { content_id: String },
    /// A remote URL: never fetched automatically.
    Remote { url: String },
}

/// What happened to an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageState {
    /// Not loaded (remote by default, Junk, decrypted mail).
    Blocked,
    /// Remote, and the user allowed remote images for this sender: the engine may fetch it.
    /// Never produced for `Junk` or for a message with a decrypted part (EFAIL).
    RemoteAllowed,
    /// Decoded and safe to show.
    Decoded,
    /// Refused: SVG, wrong magic bytes, too large.
    Rejected,
}
