//! How a message's HTML looks in the reading pane: the supporting modules of MailCraft's reading
//! pane renderer (`mailcraft/crates/ui-egui/src/reading/`), ported so that its layout and painting
//! (`layout.rs`, `view.rs`) can lay out and paint `mailcraft_html::Block`s here.
//!
//! - [`colors`]: a message's colours on the window's colours (readable in light and dark).
//! - [`backdrop`]: pictures behind a box (`background` / `background-image`).
//! - [`images`]: pictures inside a message, decoded and kept as textures ([`images::Pictures`]);
//!   attached ones by `cid:` ([`images::Parts`]), and pictures on the web only as bytes handed in
//!   from outside (nothing here fetches anything).
//! - [`fonts`]: which of the window's fonts a span's `font-family` is drawn in.
//! - [`theme`]: the few MailCraft theme items those use, made from VietMail's [`crate::theme`].
//!
//! MailCraft is MIT OR Apache-2.0 (see NOTICE); each ported file keeps its SPDX lines.
// Most items are only used by the layout and painting still to be ported (job B removes this).
#![allow(dead_code)]

pub mod backdrop;
pub mod colors;
pub mod fonts;
pub mod images;
pub mod theme;

#[cfg(test)]
mod backdrop_tests;
#[cfg(test)]
mod colors_strong_tests;
#[cfg(test)]
mod images_tests;
#[cfg(test)]
mod picture_rgba_tests;
#[cfg(test)]
pub(crate) mod test_pictures;

/// The widest a message's body (and so a picture in it) is laid out, in points (MailCraft's
/// `reading::MAX_BODY_WIDTH`).
pub const MAX_BODY_WIDTH: f32 = 860.0;
