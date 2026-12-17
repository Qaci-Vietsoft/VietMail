// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Ported to VietMail from MailCraft crates/ui-egui/src/fonts.rs; changes for VietMail noted inline.
//! Which of the window's fonts a message's text is drawn in (#600): from its `font-family`, and
//! nothing is ever fetched for it.
//!
//! VietMail change: MailCraft looks every name up in the fonts installed on the computer (an index
//! of the fonts folders, made on a thread of its own, read with `skrifa`) and registers the faces
//! it needs with egui. VietMail has no such crate, and bundles one interface family (Be Vietnam
//! Pro, every Vietnamese letter); so, as MailCraft's phone does, a span's fonts come to the first
//! that is generic or well known ([`mailcraft_html::fonts::stand_in`]): a fixed-width family
//! (`monospace`, Consolas, Courier New…) is the window's monospaced font, and every other family
//! (serif ones too, for now) the window's own font. The [`Chooser`] / [`Pick`] API the layout
//! uses is MailCraft's, so a fuller lookup can come later without touching the layout.

use std::collections::HashMap;

use eframe::egui::{self, FontFamily};
use mailcraft_html::fonts::{Generic, stand_in};

/// How many lists of fonts a layout remembers the answer for.
const REMEMBERED: usize = 256;

/// What a span's fonts come to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    /// The window's own font (regular, or its bold for bold text).
    Own,
    /// The window's monospaced font.
    Mono,
    /// An installed face, registered under this family. (VietMail: not picked yet.)
    Family(FontFamily),
}

/// Picks the fonts of a layout's spans.
pub struct Chooser {
    /// The picks of lists already seen, for regular and for bold text.
    remembered: [HashMap<String, Pick>; 2],
}

impl Chooser {
    /// The fonts as egui has them now. (VietMail: the window's fonts are fixed, so `ctx` is not
    /// read; kept for MailCraft's layout.)
    pub fn new(_ctx: &egui::Context) -> Chooser {
        Chooser::none()
    }

    /// No fonts but the window's: for a layout made without a window.
    pub fn none() -> Chooser {
        Chooser { remembered: [HashMap::new(), HashMap::new()] }
    }

    /// What text in the fonts `list` (a span's, lower case and joined by commas) is drawn in.
    pub fn pick(&mut self, list: &str, bold: bool) -> Pick {
        let [regular, heavy] = &self.remembered;
        if let Some(pick) = if bold { heavy } else { regular }.get(list) {
            return pick.clone();
        }
        let pick = choose(list);
        let [regular, heavy] = &mut self.remembered;
        let remembered = if bold { heavy } else { regular };
        if remembered.len() < REMEMBERED {
            remembered.insert(list.to_string(), pick.clone());
        }
        pick
    }

    /// Hand what was wanted to the window's fonts. (VietMail: nothing is ever wanted.)
    pub fn finish(self, _ctx: &egui::Context) {}
}

/// The pick for a list of families: VietMail's whole lookup.
fn choose(list: &str) -> Pick {
    match stand_in(list).0 {
        Generic::Mono => Pick::Mono,
        Generic::Own | Generic::Serif | Generic::Condensed => Pick::Own,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_width_families_are_monospaced_and_the_rest_the_windows_own() {
        let mut fonts = Chooser::none();
        for list in ["monospace", "consolas,monospace", "courier new", "unknown face,courier new,serif", "ui-monospace"]
        {
            assert_eq!(fonts.pick(list, false), Pick::Mono, "{list}");
            assert_eq!(fonts.pick(list, true), Pick::Mono, "{list}");
        }
        for list in
            ["arial,sans-serif", "times new roman", "serif", "georgia,monospace", "", "calibri", "segoe ui light"]
        {
            assert_eq!(fonts.pick(list, false), Pick::Own, "{list}");
        }
        // Answers are remembered, and stay the same.
        assert_eq!(fonts.pick("consolas,monospace", false), Pick::Mono);
    }
}
