//! VietSoft components drawn with egui: initials avatars, status pills, `Message` banners, cards,
//! buttons (brand / primary / danger / ghost icon), folder rows, the search field and segmented
//! pills. Colours come from [`crate::theme::Palette`], so every piece follows the theme toggle.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, FontFamily, FontId, Galley, Rect, Response, RichText, Sense, Stroke, Ui, Vec2, vec2,
};

use crate::icons::{self, Icon};
use crate::theme::{self, Palette, Tone};

/// Avatar and label colours (white bold initials stay ≥ 4.5:1 on each).
pub const AVATAR_COLORS: [Color32; 6] = [
    Color32::from_rgb(0x23, 0x54, 0xCE),
    Color32::from_rgb(0x43, 0x38, 0xCA),
    Color32::from_rgb(0x08, 0x77, 0x4D),
    Color32::from_rgb(0x74, 0x40, 0xB5),
    Color32::from_rgb(0xAC, 0x25, 0x48),
    Color32::from_rgb(0x00, 0x7B, 0x98),
];

/// The name part of `Name <addr>` (or the address when there is no name).
fn display_name(who: &str) -> &str {
    match who.split_once('<') {
        Some((name, rest)) if name.trim().trim_matches('"').trim().is_empty() => rest.trim_end_matches('>').trim(),
        Some((name, _)) => name.trim().trim_matches('"').trim(),
        None => who.trim(),
    }
}

/// Initials for an avatar: the first letters of the last two words of a name ("Nguyễn Minh
/// Anh" → "MA", given name last as in Vietnamese), one letter for one word, and for a bare
/// address the first two parts of its local part ("an.nguyen@…" → "AN"). Accents are kept.
#[must_use]
pub fn initials(who: &str) -> String {
    let name = display_name(who);
    let words: Vec<&str> = if name.contains('@') {
        let local = name.split('@').next().unwrap_or_default();
        local.split(['.', '_', '-', '+']).filter(|w| !w.is_empty()).take(2).collect()
    } else {
        let all: Vec<&str> = name.split_whitespace().filter(|w| w.chars().any(char::is_alphanumeric)).collect();
        all.iter().skip(all.len().saturating_sub(2)).copied().collect()
    };
    let letters: String =
        words.iter().filter_map(|w| w.chars().find(|c| c.is_alphanumeric())).flat_map(char::to_uppercase).collect();
    if letters.is_empty() { "?".to_owned() } else { letters }
}

/// A stable colour for a name or label (same input, same colour, on every run).
#[must_use]
pub fn color_for(key: &str) -> Color32 {
    // FNV-1a: deterministic across runs and platforms, unlike the std hasher.
    let hash = key
        .trim()
        .to_lowercase()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    let index = usize::try_from(hash % AVATAR_COLORS.len() as u64).unwrap_or(0);
    AVATAR_COLORS.get(index).copied().unwrap_or(Color32::from_rgb(0x00, 0x7B, 0x98))
}

/// One line of text cut with "…" to `width`.
#[must_use]
pub fn one_line(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping {
        max_width: width.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.painter().layout_job(job)
}

/// A rounded square with white bold initials.
pub fn avatar(ui: &mut Ui, who: &str, size: f32, corner: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_avatar(ui, rect, who, corner);
    response
}

pub fn paint_avatar(ui: &Ui, rect: Rect, who: &str, corner: f32) {
    let painter = ui.painter();
    painter.rect_filled(rect, theme::radius(corner), color_for(display_name(who)));
    let font = FontId::new((rect.height() * 0.38).max(10.0), theme::bold_family());
    let galley = ui.painter().layout_no_wrap(initials(who), font, Color32::WHITE);
    painter.galley(rect.center() - galley.size() / 2.0, galley, Color32::WHITE);
}

/// A status pill: icon and bold small text on the tone's colours, sized to its content (also
/// inside right-to-left rows).
pub fn pill(ui: &mut Ui, icon: Option<Icon>, text: &str, tone: Tone) -> Response {
    let p = Palette::get(ui);
    let (bg, fg) = p.tone(tone);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), FontId::new(theme::SIZE_SMALL, theme::bold_family()), fg);
    let icon_w = if icon.is_some() { 14.0 + 6.0 } else { 0.0 };
    let size = vec2(10.0 + icon_w + galley.size().x + 10.0, galley.size().y.max(14.0) + 6.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, theme::radius(theme::R_PILL), bg);
        let mut x = rect.left() + 10.0;
        if let Some(icon) = icon {
            icons::paint(
                painter,
                Rect::from_min_size(egui::pos2(x, rect.center().y - 7.0), Vec2::splat(14.0)),
                icon,
                fg,
            );
            x += icon_w;
        }
        painter.galley(egui::pos2(x, rect.center().y - galley.size().y / 2.0), galley, fg);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    response
}

/// The VietSoft `Message`: a tinted block with a left accent line; text inside takes the tone's
/// colour. Returns what `add` returned.
pub fn banner<R>(ui: &mut Ui, tone: Tone, icon: Option<Icon>, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = Palette::get(ui);
    let (bg, fg) = p.tone(tone);
    let line = p.tone_line(tone);
    let inner = egui::Frame::new()
        .fill(bg)
        .corner_radius(theme::radius(theme::R_SM))
        .inner_margin(egui::Margin { left: 16, right: 12, top: 10, bottom: 10 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.visuals_mut().override_text_color = Some(fg);
            ui.horizontal_top(|ui| {
                if let Some(icon) = icon {
                    icons::show(ui, icon, 18.0, fg);
                }
                ui.vertical(|ui| add(ui)).inner
            })
            .inner
        });
    let r = inner.response.rect;
    let bar = Rect::from_min_size(r.min, vec2(5.0, r.height()));
    ui.painter().rect_filled(bar, egui::CornerRadius { nw: 8, sw: 8, ne: 0, se: 0 }, line);
    inner.inner
}

/// A white card: 1px border, large radius, comfortable padding.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = Palette::get(ui);
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(theme::radius(theme::R_LG))
        .inner_margin(egui::Margin::symmetric(24, 20))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Button variants of the design system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// VietMail's own action (compose): brand fill, white bold text.
    Brand,
    /// The main action of a window: `primary_strong` fill.
    Primary,
    /// `muted` fill.
    Secondary,
    /// `danger` fill, white text.
    Danger,
}

/// A design-system button, `height` points tall (the text keeps the theme's button size).
pub fn button(ui: &mut Ui, kind: Kind, icon: Option<Icon>, text: &str, height: f32) -> Response {
    let p = Palette::get(ui);
    let (fill, hover, fg) = match kind {
        Kind::Brand => (p.cta, p.cta_pressed, Color32::WHITE),
        Kind::Primary => (p.primary_strong, p.cta_hover, p.on_primary),
        Kind::Secondary => (p.muted, p.border, p.heading),
        Kind::Danger => (p.danger, p.danger_fg, Color32::WHITE),
    };
    let font = FontId::new(theme::SIZE_BODY, theme::bold_family());
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, fg);
    let icon_room = if icon.is_some() { 18.0 + 8.0 } else { 0.0 };
    let want = vec2(galley.size().x + icon_room + 32.0, height);
    let (rect, response) = ui.allocate_exact_size(want, Sense::click());
    paint_button(ui, rect, &response, (fill, hover, fg), icon, galley);
    named(response, ui, text, None)
}

/// A button as wide as the space it is given (the sidebar's "Soạn thư").
pub fn wide_button(ui: &mut Ui, kind: Kind, icon: Option<Icon>, text: &str, height: f32, width: f32) -> Response {
    let p = Palette::get(ui);
    let (fill, hover, fg) = match kind {
        Kind::Brand => (p.cta, p.cta_pressed, Color32::WHITE),
        Kind::Primary => (p.primary_strong, p.cta_hover, p.on_primary),
        Kind::Secondary => (p.muted, p.border, p.heading),
        Kind::Danger => (p.danger, p.danger_fg, Color32::WHITE),
    };
    let galley = ui.painter().layout_no_wrap(text.to_owned(), FontId::new(15.0, theme::bold_family()), fg);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    paint_button(ui, rect, &response, (fill, hover, fg), icon, galley);
    named(response, ui, text, None)
}

fn paint_button(
    ui: &Ui,
    rect: Rect,
    response: &Response,
    (fill, hover, fg): (Color32, Color32, Color32),
    icon: Option<Icon>,
    galley: Arc<Galley>,
) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let corner = if rect.height() >= 40.0 { theme::R } else { theme::R_SM };
    let painter = ui.painter();
    let fill = if response.hovered() || response.is_pointer_button_down_on() { hover } else { fill };
    let fill = if ui.is_enabled() { fill } else { fill.gamma_multiply(0.5) };
    painter.rect_filled(rect, theme::radius(corner), fill);
    let icon_w = if icon.is_some() { 26.0 } else { 0.0 };
    let total = galley.size().x + icon_w;
    let mut x = rect.center().x - total / 2.0;
    if let Some(icon) = icon {
        icons::paint(
            painter,
            Rect::from_center_size(egui::pos2(x + 9.0, rect.center().y), Vec2::splat(18.0)),
            icon,
            fg,
        );
        x += icon_w;
    }
    painter.galley(egui::pos2(x, rect.center().y - galley.size().y / 2.0), galley, fg);
    if response.has_focus() {
        let p = Palette::get(ui);
        painter.rect_stroke(
            rect.expand(3.0),
            theme::radius(corner + 3.0),
            Stroke::new(2.0, p.ring),
            egui::StrokeKind::Outside,
        );
    }
}

/// Names a custom-painted control for screen readers (and its selected state).
fn named(response: Response, ui: &Ui, label: &str, selected: Option<bool>) -> Response {
    let enabled = ui.is_enabled();
    response.widget_info(|| match selected {
        Some(on) => egui::WidgetInfo::selected(egui::Role::Button, enabled, on, label),
        None => egui::WidgetInfo::labeled(egui::Role::Button, enabled, label),
    });
    response
}

/// A ghost icon button (`size`×`size`) with a tooltip, which also names it for screen readers.
pub fn icon_button(ui: &mut Ui, icon: Icon, tooltip: &str, size: f32) -> Response {
    let p = Palette::get(ui);
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if response.hovered() || response.is_pointer_button_down_on() {
            painter.rect_filled(rect, theme::radius(theme::R_SM), p.muted);
        }
        let color = if ui.is_enabled() { p.heading } else { p.muted_fg.gamma_multiply(0.6) };
        icons::paint(
            painter,
            Rect::from_center_size(rect.center(), Vec2::splat((size * 0.5).clamp(14.0, 20.0))),
            icon,
            color,
        );
        if response.has_focus() {
            painter.rect_stroke(
                rect.expand(2.0),
                theme::radius(theme::R_SM + 2.0),
                Stroke::new(2.0, p.ring),
                egui::StrokeKind::Outside,
            );
        }
    }
    named(response, ui, tooltip, None).on_hover_text(tooltip)
}

/// A compact header control: icon, optional text, optional count pill.
pub fn header_button(ui: &mut Ui, icon: Icon, text: Option<&str>, count: Option<usize>, tooltip: &str) -> Response {
    let p = Palette::get(ui);
    let font = FontId::new(13.0, theme::medium_family());
    let galley = text.map(|t| ui.painter().layout_no_wrap(t.to_owned(), font, p.heading));
    let badge = count
        .filter(|c| *c > 0)
        .map(|c| ui.painter().layout_no_wrap(c.to_string(), FontId::new(11.5, theme::bold_family()), p.brand_tint_fg));
    let text_w = galley.as_ref().map_or(0.0, |g| g.size().x + 6.0);
    let badge_w = badge.as_ref().map_or(0.0, |g| g.size().x + 12.0 + 6.0);
    let (rect, response) = ui.allocate_exact_size(vec2(10.0 + 16.0 + text_w + badge_w + 10.0, 30.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if response.hovered() || response.is_pointer_button_down_on() {
            painter.rect_filled(rect, theme::radius(theme::R_SM), p.muted);
        }
        let mut x = rect.left() + 10.0;
        let cy = rect.center().y;
        icons::paint(painter, Rect::from_center_size(egui::pos2(x + 8.0, cy), Vec2::splat(16.0)), icon, p.heading);
        x += 16.0;
        if let Some(g) = galley {
            x += 6.0;
            let w = g.size().x;
            painter.galley(egui::pos2(x, cy - g.size().y / 2.0), g, p.heading);
            x += w;
        }
        if let Some(g) = badge {
            x += 6.0;
            let r = Rect::from_min_size(egui::pos2(x, cy - 9.0), vec2(g.size().x + 12.0, 18.0));
            painter.rect_filled(r, theme::radius(theme::R_PILL), p.brand_tint_bg);
            painter.galley(r.center() - g.size() / 2.0, g, p.brand_tint_fg);
        }
        if response.has_focus() {
            painter.rect_stroke(
                rect.expand(2.0),
                theme::radius(theme::R_SM + 2.0),
                Stroke::new(2.0, p.ring),
                egui::StrokeKind::Outside,
            );
        }
    }
    let label = text.unwrap_or(tooltip);
    named(response, ui, label, None).on_hover_text(tooltip)
}

/// A folder row of the sidebar: icon, name, right-aligned unread count; the active one is
/// tinted with the brand and bold.
pub fn nav_row(ui: &mut Ui, icon: Icon, name: &str, count: u64, selected: bool) -> Response {
    let p = Palette::get(ui);
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, 38.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let fill = if selected {
            p.brand_tint_bg
        } else if response.hovered() {
            p.muted
        } else {
            Color32::TRANSPARENT
        };
        painter.rect_filled(rect, theme::radius(theme::R_SM), fill);
        let cy = rect.center().y;
        let color = if selected { p.heading } else { p.fg };
        icons::paint(
            painter,
            Rect::from_center_size(egui::pos2(rect.left() + 12.0 + 9.0, cy), Vec2::splat(18.0)),
            icon,
            color,
        );
        let count_g = (count > 0).then(|| {
            ui.painter().layout_no_wrap(
                count.to_string(),
                FontId::new(theme::SIZE_SMALL, theme::bold_family()),
                p.brand_tint_fg,
            )
        });
        let count_w = count_g.as_ref().map_or(0.0, |g| g.size().x + 8.0);
        let family = if selected { theme::bold_family() } else { theme::medium_family() };
        let text_left = rect.left() + 12.0 + 18.0 + 12.0;
        let name_g =
            one_line(ui, name, FontId::new(theme::SIZE_BODY, family), color, rect.right() - 12.0 - count_w - text_left);
        painter.galley(egui::pos2(text_left, cy - name_g.size().y / 2.0), name_g, color);
        if let Some(g) = count_g {
            painter.galley(egui::pos2(rect.right() - 12.0 - g.size().x, cy - g.size().y / 2.0), g, p.brand_tint_fg);
        }
        if response.has_focus() {
            painter.rect_stroke(rect, theme::radius(theme::R_SM), Stroke::new(2.0, p.ring), egui::StrokeKind::Inside);
        }
    }
    named(response, ui, name, Some(selected))
}

/// The small uppercase heading of a sidebar section ("NHÃN").
pub fn section_label(ui: &mut Ui, text: &str) {
    let p = Palette::get(ui);
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.label(theme::bold(text.to_uppercase(), 12.0).color(p.muted_fg));
    });
    ui.add_space(2.0);
}

/// A label row of the sidebar: a 10×10 colour chip and the name.
pub fn label_row(ui: &mut Ui, name: &str, selected: bool) -> Response {
    let p = Palette::get(ui);
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let fill = if selected {
            p.brand_tint_bg
        } else if response.hovered() {
            p.muted
        } else {
            Color32::TRANSPARENT
        };
        painter.rect_filled(rect, theme::radius(theme::R_SM), fill);
        let cy = rect.center().y;
        let chip = Rect::from_center_size(egui::pos2(rect.left() + 12.0 + 9.0, cy), Vec2::splat(10.0));
        painter.rect_filled(chip, theme::radius(3.0), color_for(name));
        let left = rect.left() + 12.0 + 18.0 + 12.0;
        let family = if selected { theme::bold_family() } else { theme::medium_family() };
        let color = if selected { p.heading } else { p.fg };
        let g = one_line(ui, name, FontId::new(theme::SIZE_BODY, family), color, rect.right() - 12.0 - left);
        painter.galley(egui::pos2(left, cy - g.size().y / 2.0), g, color);
    }
    named(response, ui, name, Some(selected))
}

/// The search field of the conversation list: 40 points tall, `bg` fill, a search icon at the
/// left and a clear button while it has text. Returns the field's response and whether the
/// clear button was pressed.
pub fn search_field(ui: &mut Ui, text: &mut String, hint: &str) -> (Response, bool) {
    let p = Palette::get(ui);
    let width = ui.available_width();
    let mut cleared = false;
    let frame = egui::Frame::new()
        .fill(p.bg)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(theme::radius(theme::R_SM))
        .inner_margin(egui::Margin { left: 10, right: 6, top: 0, bottom: 0 });
    let inner = frame.show(ui, |ui| {
        ui.set_width(width - 18.0);
        ui.set_height(38.0);
        ui.horizontal_centered(|ui| {
            icons::show(ui, Icon::Search, 18.0, p.muted_fg);
            let clear_room = if text.is_empty() { 0.0 } else { 30.0 };
            let field = egui::TextEdit::singleline(text)
                .hint_text(RichText::new(hint).color(p.muted_fg))
                .frame(egui::Frame::NONE)
                .background_color(Color32::TRANSPARENT)
                .desired_width(ui.available_width() - clear_room)
                .font(FontId::new(theme::SIZE_BODY, FontFamily::Proportional));
            let response = ui.add(field);
            if !text.is_empty() && icon_button(ui, Icon::Close, "Xóa nội dung tìm", 26.0).clicked() {
                cleared = true;
            }
            response
        })
        .inner
    });
    let response = inner.inner;
    let rect = inner.response.rect;
    if response.has_focus() {
        ui.painter().rect_stroke(rect, theme::radius(theme::R_SM), Stroke::new(2.0, p.ring), egui::StrokeKind::Inside);
    } else if response.hovered() {
        ui.painter().rect_stroke(
            rect,
            theme::radius(theme::R_SM),
            Stroke::new(1.0, p.muted_fg),
            egui::StrokeKind::Inside,
        );
    }
    (response, cleared)
}

/// Segmented pills; returns `true` when the value changed.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) -> bool {
    let p = Palette::get(ui);
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (option, label) in options {
            let on = *value == *option;
            let font = FontId::new(13.0, if on { theme::bold_family() } else { theme::medium_family() });
            let color = if on { p.brand_tint_fg } else { p.fg };
            let g = ui.painter().layout_no_wrap((*label).to_owned(), font, color);
            let (rect, response) = ui.allocate_exact_size(vec2(g.size().x + 24.0, 28.0), Sense::click());
            let fill = if on {
                p.brand_tint_bg
            } else if response.hovered() {
                p.muted
            } else {
                Color32::TRANSPARENT
            };
            let painter = ui.painter();
            painter.rect_filled(rect, theme::radius(theme::R_PILL), fill);
            if !on {
                painter.rect_stroke(
                    rect,
                    theme::radius(theme::R_PILL),
                    Stroke::new(1.0, p.border),
                    egui::StrokeKind::Inside,
                );
            }
            painter.galley(rect.center() - g.size() / 2.0, g, color);
            let response = named(response, ui, label, Some(on));
            if response.clicked() && !on {
                *value = *option;
                changed = true;
            }
        }
    });
    changed
}

/// A square brand button holding only an icon (the template chevron next to "Soạn thư").
pub fn brand_icon_button(ui: &mut Ui, icon: Icon, tooltip: &str, size: f32) -> Response {
    let p = Palette::get(ui);
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if response.hovered() || response.is_pointer_button_down_on() { p.cta_pressed } else { p.cta };
        let fill = if ui.is_enabled() { fill } else { fill.gamma_multiply(0.5) };
        ui.painter().rect_filled(rect, theme::radius(theme::R), fill);
        icons::paint(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat(18.0)), icon, Color32::WHITE);
        if response.has_focus() {
            ui.painter().rect_stroke(
                rect.expand(3.0),
                theme::radius(theme::R + 3.0),
                Stroke::new(2.0, p.ring),
                egui::StrokeKind::Outside,
            );
        }
    }
    named(response, ui, tooltip, None).on_hover_text(tooltip)
}

/// An account of the sidebar: a small avatar, the address and, when it is not syncing
/// normally, its state.
pub fn account_row(ui: &mut Ui, address: &str, status: Option<(&str, Tone)>, selected: bool) -> Response {
    let p = Palette::get(ui);
    let height = if status.is_some() { 46.0 } else { 36.0 };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if response.hovered() {
            painter.rect_filled(rect, theme::radius(theme::R_SM), p.muted);
        }
        let av = Rect::from_min_size(egui::pos2(rect.left() + 8.0, rect.center().y - 13.0), Vec2::splat(26.0));
        paint_avatar(ui, av, address, 7.0);
        let left = av.right() + 10.0;
        let width = rect.right() - 8.0 - left;
        let family = if selected { theme::bold_family() } else { theme::medium_family() };
        let addr = one_line(ui, address, FontId::new(13.0, family), p.heading, width);
        let status_g = status.map(|(text, tone)| {
            let (bg, fg) = p.tone(tone);
            (ui.painter().layout_no_wrap(text.to_owned(), FontId::new(11.5, theme::bold_family()), fg), bg, fg)
        });
        let top = match &status_g {
            Some((g, ..)) => rect.center().y - (addr.size().y + g.size().y + 6.0) / 2.0,
            None => rect.center().y - addr.size().y / 2.0,
        };
        let addr_h = addr.size().y;
        painter.galley(egui::pos2(left, top), addr, p.heading);
        if let Some((g, bg, fg)) = status_g {
            let r =
                Rect::from_min_size(egui::pos2(left, top + addr_h + 3.0), vec2(g.size().x + 12.0, g.size().y + 2.0));
            painter.rect_filled(r, theme::radius(theme::R_PILL), bg);
            painter.galley(r.center() - g.size() / 2.0, g, fg);
        }
        if response.has_focus() {
            painter.rect_stroke(rect, theme::radius(theme::R_SM), Stroke::new(2.0, p.ring), egui::StrokeKind::Inside);
        }
    }
    let label = status.map_or_else(|| address.to_owned(), |(s, _)| format!("{address} ({s})"));
    named(response, ui, &label, Some(selected)).on_hover_text(address)
}

/// One row of the conversation list (Artboard 7): initials avatar, sender and time, subject,
/// and in the comfortable density a one-line snippet. The open row is tinted with a 3px brand
/// bar at its left.
pub struct MailRow<'a> {
    /// Who the row is from (participants of a conversation).
    pub who: &'a str,
    /// The name the avatar is made from.
    pub avatar: &'a str,
    pub subject: &'a str,
    pub snippet: &'a str,
    pub date: &'a str,
    pub unread: bool,
    pub pinned: bool,
    pub flagged: bool,
    pub important: bool,
    pub junk: bool,
    /// Messages in the conversation.
    pub count: usize,
    pub selected: bool,
    pub compact: bool,
}

impl MailRow<'_> {
    pub fn show(&self, ui: &mut Ui) -> Response {
        let p = Palette::get(ui);
        let (pad_y, pad_x, av): (f32, f32, f32) = if self.compact { (8.0, 12.0, 30.0) } else { (12.0, 16.0, 36.0) };
        let line: f32 = 20.0;
        let lines: f32 = if self.compact || self.snippet.is_empty() { 2.0 } else { 3.0 };
        let height = (pad_y * 2.0 + line * lines + 2.0 * (lines - 1.0)).max(av + pad_y * 2.0);
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
        if !ui.is_rect_visible(rect) {
            return response;
        }
        let painter = ui.painter();
        let fill = if self.selected {
            p.brand_tint_bg
        } else if response.hovered() {
            p.bg
        } else {
            p.card
        };
        painter.rect_filled(rect, 0.0, fill);
        painter.rect_filled(Rect::from_min_size(rect.min, vec2(rect.width(), 1.0)), 0.0, p.muted);
        if self.selected {
            painter.rect_filled(Rect::from_min_size(rect.min, vec2(3.0, rect.height())), 0.0, p.brand);
        }
        let av_rect = Rect::from_min_size(egui::pos2(rect.left() + pad_x, rect.top() + pad_y), Vec2::splat(av));
        paint_avatar(ui, av_rect, self.avatar, if self.compact { 8.0 } else { 10.0 });

        let left = av_rect.right() + 12.0;
        let right = rect.right() - pad_x;
        let weight = if self.unread { theme::bold_family() } else { theme::medium_family() };
        let mut y = rect.top() + pad_y;

        // Row 1: sender … indicators, time.
        let date = painter.layout_no_wrap(
            self.date.to_owned(),
            FontId::new(theme::SIZE_SMALL, FontFamily::Proportional),
            p.muted_fg,
        );
        let mut x = right - date.size().x;
        painter.galley(egui::pos2(x, y + (line - date.size().y) / 2.0), date, p.muted_fg);
        let mut marks: Vec<(Icon, Color32)> = Vec::new();
        if self.junk {
            marks.push((Icon::Junk, p.danger));
        }
        if self.important {
            marks.push((Icon::Tag, p.wait_fg));
        }
        if self.flagged {
            marks.push((Icon::Flag, p.danger));
        }
        if self.pinned {
            marks.push((Icon::Pin, p.muted_fg));
        }
        for (icon, color) in marks {
            if x < left + 20.0 {
                break;
            }
            x -= 20.0;
            icons::paint(painter, Rect::from_min_size(egui::pos2(x, y + 3.0), Vec2::splat(14.0)), icon, color);
        }
        if self.count > 1 {
            let g = painter.layout_no_wrap(self.count.to_string(), FontId::new(11.5, theme::bold_family()), p.muted_fg);
            let w = g.size().x + 10.0;
            x -= w + 6.0;
            let r = Rect::from_min_size(egui::pos2(x, y + 2.0), vec2(w, 16.0));
            painter.rect_filled(r, theme::radius(theme::R_PILL), p.muted);
            painter.galley(r.center() - g.size() / 2.0, g, p.muted_fg);
        }
        let who = one_line(ui, self.who, FontId::new(theme::SIZE_BODY, weight.clone()), p.heading, x - 8.0 - left);
        painter.galley(egui::pos2(left, y + (line - who.size().y) / 2.0), who, p.heading);
        y += line + 2.0;

        // Row 2: subject.
        let subject = one_line(ui, self.subject, FontId::new(theme::SIZE_BODY, weight), p.heading, right - left);
        painter.galley(egui::pos2(left, y + (line - subject.size().y) / 2.0), subject, p.heading);
        y += line + 2.0;

        // Row 3: snippet.
        if !self.compact && !self.snippet.is_empty() {
            let snippet =
                one_line(ui, self.snippet, FontId::new(13.0, FontFamily::Proportional), p.muted_fg, right - left);
            painter.galley(egui::pos2(left, y + (line - snippet.size().y) / 2.0), snippet, p.muted_fg);
        }
        if response.has_focus() {
            painter.rect_stroke(rect, 0.0, Stroke::new(2.0, p.ring), egui::StrokeKind::Inside);
        }
        let states = [
            (self.unread, "Chưa đọc"),
            (self.junk, "Thư rác"),
            (self.important, "Quan trọng"),
            (self.flagged, "Đã gắn cờ"),
            (self.pinned, "Đã ghim"),
        ];
        let state = states.iter().filter_map(|(on, name)| on.then_some(*name)).collect::<Vec<_>>().join(" · ");
        let mut label = format!("{} — {} ({})", self.who, self.subject, self.date);
        let response = if state.is_empty() {
            response
        } else {
            label.push_str(". ");
            label.push_str(&state);
            response.on_hover_text(state)
        };
        named(response, ui, &label, Some(self.selected))
    }
}

/// A menu entry with a leading icon.
pub fn menu_item(ui: &mut Ui, icon: Icon, text: &str) -> Response {
    ui.add(egui::Button::new((icons::atom(icon, 16.0), text)).frame_when_inactive(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_follow_vietnamese_names() {
        assert_eq!(initials("Minh Anh"), "MA");
        assert_eq!(initials("Nguyễn Minh Anh"), "MA", "given name last: the last two words");
        assert_eq!(initials("Trần Thị Bình <binh.tran@vietsoft.vn>"), "TB");
        assert_eq!(initials("Đặng Ánh"), "ĐÁ", "Vietnamese capitals keep their marks");
        assert_eq!(initials("ứng dụng"), "ỨD");
        assert_eq!(initials("V-Eco"), "V");
        assert_eq!(initials("\"Lê Minh\" <minh@y.vn>"), "LM");
    }

    #[test]
    fn initials_from_addresses_and_odd_input() {
        assert_eq!(initials("an.nguyen@vietsoft.vn"), "AN");
        assert_eq!(initials("<support@vietsoft.vn>"), "S");
        assert_eq!(initials("hotro_khach-hang@x.vn"), "HK");
        assert_eq!(initials(""), "?");
        assert_eq!(initials("   "), "?");
        assert_eq!(initials("— ·"), "?");
    }

    #[test]
    fn colours_are_stable_and_from_the_palette() {
        let a = color_for("Minh Anh");
        assert_eq!(a, color_for("Minh Anh"));
        assert_eq!(a, color_for("  minh anh "), "case and spaces do not change it");
        assert!(AVATAR_COLORS.contains(&a));
        let distinct: std::collections::HashSet<_> =
            ["Công việc", "Hoá đơn", "Gia đình", "Học tập", "Dự án", "Khách hàng", "Cá nhân", "Khác"]
                .iter()
                .map(|n| color_for(n).to_array())
                .collect();
        assert!(distinct.len() >= 3, "labels spread over the palette");
    }

    #[test]
    fn white_initials_are_readable_on_every_avatar() {
        for c in AVATAR_COLORS {
            assert!(theme::contrast(Color32::WHITE, c) >= 4.5, "{c:?}");
        }
    }
}
