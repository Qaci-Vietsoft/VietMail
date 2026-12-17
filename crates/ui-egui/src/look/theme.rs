// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Ported to VietMail from MailCraft crates/ui-egui/src/theme.rs; changes for VietMail noted inline.
//! The few items of MailCraft's `crate::theme` that its reading pane (`colors`, `backdrop`,
//! `layout`, `view`) uses, made from VietMail's own theme ([`crate::theme::Palette`]).
//!
//! VietMail change: MailCraft's `Tokens` has some fifty colours and accents; this shim has only
//! the ones the reading pane reads. How each maps onto VietMail's palette:
//!
//! | MailCraft `Tokens` | VietMail `Palette` | why |
//! |---|---|---|
//! | `surface` | `card` | the message card the body is drawn on |
//! | `panel` | `muted` | a subtle shade (header cell, placeholder) |
//! | `border_strong` | `border` | rules, quote bars, cell borders on the window's own surface |
//! | `text` | `fg` | body text |
//! | `text_dim` | `muted_fg` | quoted text |
//! | `accent_text` | `link` | links that name no colour |
//! | `orange` | `wait_fg` | the mark of a link that goes elsewhere than its text says (readable as text) |
//! | `high_contrast` | always `false` | VietMail has no high-contrast setting yet |
//! | `sender_dark` | `false` | set by the layout while a message with its own dark design is laid out |

use eframe::egui::{self, Color32, FontFamily, FontId};

use crate::theme::Palette;

/// The colours the reading pane draws a message with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tokens {
    pub dark: bool,
    /// High contrast is on: the colours of a message are raised to 7:1 against its paper.
    /// (VietMail: never set by the app yet; the tests set it.)
    pub high_contrast: bool,
    /// Set only while a message is laid out: the message brings its own design for dark windows
    /// (`@media (prefers-color-scheme: dark)`), so its backgrounds are painted as it asks.
    pub sender_dark: bool,
    /// A subtle shade: a header cell, a placeholder.
    pub panel: Color32,
    /// What the message is drawn on.
    pub surface: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    /// Links.
    pub accent_text: Color32,
    /// Warnings drawn over the message (a link whose text names another address).
    pub orange: Color32,
}

impl Tokens {
    /// The tokens of one VietMail palette.
    #[must_use]
    pub fn of(p: &Palette) -> Tokens {
        Tokens {
            dark: p.dark,
            high_contrast: false,
            sender_dark: false,
            panel: p.muted,
            surface: p.card,
            border_strong: p.border,
            text: p.fg,
            text_dim: p.muted_fg,
            accent_text: p.link,
            orange: p.wait_fg,
        }
    }

    #[must_use]
    pub fn light() -> Tokens {
        Tokens::of(&Palette::LIGHT)
    }

    #[must_use]
    pub fn dark() -> Tokens {
        Tokens::of(&Palette::DARK)
    }

    /// The tokens of the theme the window is drawn in now. (VietMail: from egui's dark mode, as
    /// [`Palette::get`] does; MailCraft also reads the owner's accent and palette here.)
    #[must_use]
    pub fn get(ctx: &egui::Context) -> Tokens {
        if ctx.global_style().visuals.dark_mode { Tokens::dark() } else { Tokens::light() }
    }

    /// VietMail addition, for tests: a theme with high contrast on or off (MailCraft's
    /// `Tokens::build(dark, accent, high_contrast)` without the accent).
    #[must_use]
    pub fn build(dark: bool, high_contrast: bool) -> Tokens {
        let base = if dark { Tokens::dark() } else { Tokens::light() };
        // Quoted text is as strong as the rest with high contrast on (7:1 on the window's surface).
        let text_dim = if high_contrast { base.text } else { base.text_dim };
        Tokens { high_contrast, text_dim, ..base }
    }
}

/// Regular text: VietMail's proportional family (Be Vietnam Pro 400).
#[must_use]
pub fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}

/// Bold text in a message. VietMail change: MailCraft draws it in its 600 face; VietMail bundles
/// 500 and 700, and a message's `<b>` is drawn as browsers draw it, in the 700 face.
#[must_use]
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, crate::theme::bold_family())
}

/// Monospaced text: VietMail's monospace family (Consolas, then Be Vietnam Pro).
#[must_use]
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// Paint `text` in one line at `pos` (its left edge, centred on `pos.y`), cut with `…` to `width`;
/// the width painted.
pub fn paint_clipped(
    painter: &egui::Painter,
    pos: egui::Pos2,
    width: f32,
    text: &str,
    font: FontId,
    color: Color32,
) -> f32 {
    paint_clipped_from(painter, pos, width, text, font, color, false)
}

/// [`paint_clipped`], with `pos` the text's right edge when `from_right` (right-to-left text).
pub fn paint_clipped_from(
    painter: &egui::Painter,
    pos: egui::Pos2,
    width: f32,
    text: &str,
    font: FontId,
    color: Color32,
    from_right: bool,
) -> f32 {
    if width <= 4.0 || text.is_empty() {
        return 0.0;
    }
    let mut job = egui::text::LayoutJob::single_section(
        text.to_string(),
        egui::text::TextFormat { font_id: font, color, ..Default::default() },
    );
    job.wrap =
        egui::text::TextWrapping {
            max_width: width, max_rows: 1, break_anywhere: true, overflow_character: Some('…')
        };
    let galley = painter.layout_job(job);
    let size = galley.size();
    painter.galley(egui::pos2(if from_right { pos.x - size.x } else { pos.x }, pos.y - size.y / 2.0), galley, color);
    size.x
}
