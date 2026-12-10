//! `vietmail-html-blocks` (layer L1): hostile HTML → static [`DisplayBlock`] tree (task 2.1;
//! email-messaging › Safe HTML Rendering, spam-phishing-defense › Junk, email-encryption › EFAIL).
//!
//! Nothing here can run code or reach the network:
//! - `<script>`, `<style>`, `style=` attributes, `<iframe>`, `<object>`, `<svg>`… are dropped, so
//!   no script runs and no CSS `url(...)` is ever fetched.
//! - Remote images become [`ImageSource::Remote`] placeholders in [`ImageState::Blocked`] unless
//!   the user allowed them for the sender, and never in `Junk` or in a message with a decrypted
//!   part.
//! - `cid:` images are only marked [`ImageState::Decoded`] after their part passes the checks:
//!   PNG/JPEG/GIF/WebP magic bytes, ≤ 16 MiB, ≤ 4096×4096 px. SVG never passes.
//! - Input is capped at 2 MiB; the output tree is never deeper than 32 levels.
//! - Each MIME part is parsed on its own ([`render_message`]), so a tag left open in a clear part
//!   cannot swallow a decrypted part (EFAIL direct exfiltration).
//! - [`print_html`] writes a tree as a static, script-free print page (task 3.3).
#![forbid(unsafe_code)]

mod builder;
mod image;
mod print;

use vietmail_core_types::{DisplayBlock, ErrorCode, ImageSource, ImageState, Inline, LimitKind, TextStyle};

pub use image::{MAX_IMAGE_BYTES, MAX_IMAGE_SIDE, inline_image_state};
pub use print::{PrintLabels, print_html};

/// Largest HTML body accepted, in bytes.
pub const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;
/// Deepest nesting of the produced tree (lists, quotes, tables).
pub const MAX_DEPTH: usize = 32;

/// A MIME part referenced by `cid:`.
#[derive(Debug, Clone, Copy)]
pub struct InlineImage<'a> {
    /// The part's `Content-ID`, with or without angle brackets.
    pub content_id: &'a str,
    /// The transfer-decoded bytes.
    pub bytes: &'a [u8],
}

/// Where and how the message is shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RenderOptions {
    /// The user allowed remote images for this sender.
    pub allow_remote_images: bool,
    /// The message is in the `Junk` mailbox: no remote images, no inline images, no thumbnails.
    pub in_junk: bool,
    /// Some part of the message was decrypted (S/MIME or OpenPGP): no remote content at all.
    pub has_decrypted_part: bool,
}

impl RenderOptions {
    /// Whether remote images may be fetched for this message.
    #[must_use]
    pub const fn remote_images_allowed(&self) -> bool {
        self.allow_remote_images && !self.in_junk && !self.has_decrypted_part
    }

    /// Whether image attachments may show a thumbnail preview (never in `Junk`: name only).
    #[must_use]
    pub const fn attachment_thumbnails_allowed(&self) -> bool {
        !self.in_junk
    }
}

/// The content of one MIME body part.
#[derive(Debug, Clone, Copy)]
pub enum PartBody<'a> {
    Html(&'a str),
    Text(&'a str),
}

/// One displayable MIME part, in message order.
#[derive(Debug, Clone, Copy)]
pub struct MessagePart<'a> {
    pub body: PartBody<'a>,
    /// This part is plaintext recovered by decryption.
    pub decrypted: bool,
}

/// Converts one HTML body.
///
/// # Errors
/// [`ErrorCode::LimitExceeded`] with [`LimitKind::HtmlSize`] when `html` exceeds 2 MiB; the
/// caller falls back to the `text/plain` alternative.
pub fn html_to_blocks(
    html: &str,
    images: &[InlineImage<'_>],
    options: &RenderOptions,
) -> Result<Vec<DisplayBlock>, ErrorCode> {
    if html.len() > MAX_HTML_BYTES {
        return Err(ErrorCode::LimitExceeded { limit: LimitKind::HtmlSize });
    }
    Ok(builder::build(html, images, options))
}

/// Converts a `text/plain` body: blank lines separate paragraphs, line breaks are kept.
#[must_use]
pub fn text_to_blocks(text: &str) -> Vec<DisplayBlock> {
    let normalized = text.replace("\r\n", "\n");
    normalized
        .split("\n\n")
        .map(|para| para.trim_matches('\n'))
        .filter(|para| !para.trim().is_empty())
        .map(|para| {
            let mut inlines = Vec::new();
            for (i, line) in para.split('\n').enumerate() {
                if i > 0 {
                    inlines.push(Inline::LineBreak);
                }
                if !line.is_empty() {
                    inlines.push(Inline::Text { text: line.to_owned(), style: TextStyle::default() });
                }
            }
            DisplayBlock::Paragraph { inlines }
        })
        .collect()
}

/// Converts every displayable part of a message, each in isolation, preceded by a
/// [`DisplayBlock::PartBoundary`] when the message has several parts or a decrypted one.
/// One decrypted part disables remote content for the whole message (EFAIL).
///
/// # Errors
/// As [`html_to_blocks`], for the first HTML part over the size limit.
pub fn render_message(
    parts: &[MessagePart<'_>],
    images: &[InlineImage<'_>],
    options: &RenderOptions,
) -> Result<Vec<DisplayBlock>, ErrorCode> {
    let any_decrypted = parts.iter().any(|p| p.decrypted);
    let effective = RenderOptions { has_decrypted_part: options.has_decrypted_part || any_decrypted, ..*options };
    let boundaries = parts.len() > 1 || any_decrypted;
    let mut out = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        if boundaries {
            let part_index = u32::try_from(index).unwrap_or(u32::MAX);
            out.push(DisplayBlock::PartBoundary { part_index, decrypted: part.decrypted });
        }
        match part.body {
            PartBody::Html(html) => out.extend(html_to_blocks(html, images, &effective)?),
            PartBody::Text(text) => out.extend(text_to_blocks(text)),
        }
    }
    Ok(out)
}

/// The visible text of an HTML body, for the search index of HTML-only messages.
///
/// Uses the same safe conversion as [`html_to_blocks`] (no script, style or hidden markup
/// reaches the text). An input over [`MAX_HTML_BYTES`] is cut at that size instead of being
/// refused, so a large message stays searchable by its beginning. Blocks are separated by a
/// newline, link texts and image `alt` texts are kept, URLs are not.
#[must_use]
pub fn extract_plain_text(html: &str) -> String {
    let mut end = html.len().min(MAX_HTML_BYTES);
    while !html.is_char_boundary(end) {
        end -= 1;
    }
    let blocks = builder::build(&html[..end], &[], &RenderOptions::default());
    blocks_plain_text(&blocks)
}

/// Extracts visible text from an already-sanitized display tree.
#[must_use]
pub fn blocks_plain_text(blocks: &[DisplayBlock]) -> String {
    let mut out = String::new();
    push_blocks_text(blocks, &mut out);
    out.truncate(out.trim_end().len());
    out
}

fn push_blocks_text(blocks: &[DisplayBlock], out: &mut String) {
    for block in blocks {
        match block {
            DisplayBlock::Paragraph { inlines } | DisplayBlock::Heading { inlines, .. } => {
                for inline in inlines {
                    match inline {
                        Inline::Text { text, .. } | Inline::Link { text, .. } => out.push_str(text),
                        _ => out.push('\n'),
                    }
                }
            }
            DisplayBlock::Preformatted { text } => out.push_str(text),
            DisplayBlock::Quote { blocks } => push_blocks_text(blocks, out),
            DisplayBlock::List { items, .. } => items.iter().for_each(|i| push_blocks_text(&i.blocks, out)),
            DisplayBlock::Table { rows } => rows.iter().flatten().for_each(|cell| push_blocks_text(cell, out)),
            DisplayBlock::Image(img) => out.push_str(img.alt.as_deref().unwrap_or_default()),
            _ => {}
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
    }
}

/// Every image placeholder of a tree, depth-first (for callers that list or fetch them).
#[must_use]
pub fn images(blocks: &[DisplayBlock]) -> Vec<(&ImageSource, ImageState)> {
    let mut out = Vec::new();
    let mut stack: Vec<&DisplayBlock> = blocks.iter().rev().collect();
    while let Some(b) = stack.pop() {
        match b {
            DisplayBlock::Image(img) => out.push((&img.source, img.state)),
            DisplayBlock::Quote { blocks } => stack.extend(blocks.iter().rev()),
            DisplayBlock::List { items, .. } => stack.extend(items.iter().rev().flat_map(|i| i.blocks.iter().rev())),
            DisplayBlock::Table { rows } => {
                stack.extend(rows.iter().rev().flat_map(|row| row.iter().rev().flat_map(|cell| cell.iter().rev())));
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests;
