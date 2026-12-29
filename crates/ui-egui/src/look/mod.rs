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
//! - [`layout`]: display blocks to positioned things to paint ([`layout::Laid`]).
//! - [`select`], [`links`]: selecting and copying text, and links by the keyboard (VietMail's own).
//! - [`view`]: a message's bodies parsed, laid out a part per frame, kept, and painted
//!   ([`view::show`], the entry point for the reading pane).
//!
//! MailCraft is MIT OR Apache-2.0 (see NOTICE); each ported file keeps its SPDX lines.
//!
//! TODO (left out of the port, MailCraft has them): copying with the message's look and copying
//! pictures (`copy_html.rs`; [`select`] copies plain text), find in the message, zoom (Ctrl + wheel, `view.zoom`),
//! the light page in the dark theme, the frames round links whose text names another address
//! (`warnings.rs`; VietMail checks a clicked link with `link_risk` instead), Save Picture As,
//! the remote-pictures bar and SVG drawings.

pub mod backdrop;
pub mod colors;
pub mod fonts;
pub mod images;
pub mod layout;
pub mod links;
pub mod select;
pub mod theme;
pub mod view;

#[cfg(test)]
mod backdrop_tests;
#[cfg(test)]
mod colors_strong_tests;
#[cfg(test)]
mod images_tests;
#[cfg(test)]
mod layout_tests;
#[cfg(test)]
mod picture_rgba_tests;
#[cfg(test)]
mod select_tests;
#[cfg(test)]
pub(crate) mod test_pictures;
#[cfg(test)]
mod view_tests;

/// The widest a message's body (and so a picture in it) is laid out, in points (MailCraft's
/// `reading::MAX_BODY_WIDTH`).
pub const MAX_BODY_WIDTH: f32 = 860.0;

/// The widest a message's body is laid out, in points (MailCraft's `reading::MAX_TEXT_WIDTH`).
pub const MAX_TEXT_WIDTH: f32 = 4_000.0;
