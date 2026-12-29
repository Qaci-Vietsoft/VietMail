//! The VietSoft design system for the desktop window: colour tokens (light and dark), radii,
//! spacing, type sizes and the bundled Be Vietnam Pro font, applied to egui's visuals.
//!
//! Token names follow `VietSoft/tokens.json` (`vs-bg`, `vs-card`, …) plus the VietMail brand tint
//! taken from the app logo. Two contrast caveats of the web tokens are fixed here: in dark mode
//! links use `secondary` and selected text uses `heading`, and text fields are filled with `bg`
//! (set apart from the card) with a 2px focus ring.

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, RichText, Stroke, TextStyle};

/// Small radius: buttons, inputs, list rows.
pub const R_SM: f32 = 8.0;
/// Default radius: attachment cards, the compose button, quick reply.
pub const R: f32 = 12.0;
/// Large radius: message card, windows.
pub const R_LG: f32 = 20.0;
/// Fully rounded: pills and badges.
pub const R_PILL: f32 = 999.0;

/// Body text inside a message card.
pub const SIZE_READING: f32 = 15.0;
/// List rows, controls and labels.
pub const SIZE_BODY: f32 = 14.0;
/// Badges, timestamps, counts.
pub const SIZE_SMALL: f32 = 12.5;
/// The subject of the open message.
pub const SIZE_SUBJECT: f32 = 24.0;

/// One theme's colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub dark: bool,
    /// Canvas, reading pane, text field fill.
    pub bg: Color32,
    /// Header, sidebar, list, message card, windows.
    pub card: Color32,
    pub heading: Color32,
    pub fg: Color32,
    pub muted: Color32,
    pub muted_fg: Color32,
    pub border: Color32,
    pub primary_strong: Color32,
    pub primary: Color32,
    pub secondary: Color32,
    pub cta_hover: Color32,
    pub on_primary: Color32,
    pub danger: Color32,
    pub danger_fg: Color32,
    pub ok_bg: Color32,
    pub ok_fg: Color32,
    pub wait_bg: Color32,
    pub wait_fg: Color32,
    /// The amber accent line of a waiting / warning message.
    pub warn_line: Color32,
    pub bad_bg: Color32,
    pub bad_fg: Color32,
    pub info_bg: Color32,
    pub info_fg: Color32,
    /// VietMail's own colour (logo, selected row bar, compose button).
    pub brand: Color32,
    pub brand_hover: Color32,
    pub brand_tint_bg: Color32,
    pub brand_tint_fg: Color32,
    pub brand_accent: Color32,
    /// Fill of the compose button: white bold text on it stays ≥ 4.5:1 in both themes.
    pub cta: Color32,
    pub cta_pressed: Color32,
    /// Links (`primary_strong` in light, `secondary` in dark: 3.36:1 was too weak there).
    pub link: Color32,
    /// Text of a selected item and the keyboard focus ring.
    pub ring: Color32,
}

const fn hex(rgb: u32) -> Color32 {
    let [_, r, g, b] = rgb.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

impl Palette {
    pub const LIGHT: Self = Self {
        dark: false,
        bg: hex(0xF5F5F7),
        card: hex(0xFFFFFF),
        heading: hex(0x1D1D1F),
        fg: hex(0x3A3A3C),
        muted: hex(0xEFEFF2),
        muted_fg: hex(0x626267),
        border: hex(0xE0E0E5),
        primary_strong: hex(0x4338CA),
        primary: hex(0x5B5BD6),
        secondary: hex(0x6366F1),
        cta_hover: hex(0x3730A3),
        on_primary: hex(0xFFFFFF),
        danger: hex(0xDC2626),
        danger_fg: hex(0xB91C1C),
        ok_bg: hex(0xE8F5EC),
        ok_fg: hex(0x166534),
        wait_bg: hex(0xFDF3DC),
        wait_fg: hex(0x8A4B08),
        warn_line: hex(0xF59E0B),
        bad_bg: hex(0xFDECEC),
        bad_fg: hex(0x991B1B),
        info_bg: hex(0xECECFB),
        info_fg: hex(0x3730A3),
        brand: hex(0x007B98),
        brand_hover: hex(0x006680),
        brand_tint_bg: hex(0xE6F2F5),
        brand_tint_fg: hex(0x005F76),
        brand_accent: hex(0xA4F5F4),
        cta: hex(0x007B98),
        cta_pressed: hex(0x006680),
        link: hex(0x4338CA),
        ring: hex(0x4338CA),
    };

    pub const DARK: Self = Self {
        dark: true,
        bg: hex(0x000000),
        card: hex(0x1C1C1E),
        heading: hex(0xF5F5F7),
        fg: hex(0xD1D1D6),
        muted: hex(0x2C2C2E),
        muted_fg: hex(0xA1A1A6),
        border: hex(0x38383A),
        primary_strong: hex(0x5E5CE6),
        primary: hex(0x8E8CF5),
        secondary: hex(0xA5A4F7),
        cta_hover: hex(0x4B49D1),
        on_primary: hex(0xFFFFFF),
        danger: hex(0xDC2626),
        danger_fg: hex(0xFCA5A5),
        ok_bg: hex(0x163A24),
        ok_fg: hex(0xBBF7D0),
        wait_bg: hex(0x3D2A06),
        wait_fg: hex(0xFDE68A),
        warn_line: hex(0xF59E0B),
        bad_bg: hex(0x3F1010),
        bad_fg: hex(0xFECACA),
        info_bg: hex(0x25244A),
        info_fg: hex(0xD6D5FB),
        brand: hex(0x008CAD),
        brand_hover: hex(0x00A3C7),
        brand_tint_bg: hex(0x0B2D36),
        brand_tint_fg: hex(0x7CE0F0),
        brand_accent: hex(0xA4F5F4),
        // `brand` (#008CAD) under white text is 3.9:1: the button keeps the light fill.
        cta: hex(0x007B98),
        cta_pressed: hex(0x006680),
        link: hex(0xA5A4F7),
        ring: hex(0xF5F5F7),
    };

    #[must_use]
    pub const fn of(dark: bool) -> Self {
        if dark { Self::DARK } else { Self::LIGHT }
    }

    /// The palette of the theme `ui` is drawn with.
    #[must_use]
    pub fn get(ui: &egui::Ui) -> Self {
        Self::of(ui.visuals().dark_mode)
    }

    /// Background and text of a semantic tone.
    #[must_use]
    pub const fn tone(&self, tone: Tone) -> (Color32, Color32) {
        match tone {
            Tone::Ok => (self.ok_bg, self.ok_fg),
            Tone::Wait => (self.wait_bg, self.wait_fg),
            Tone::Bad => (self.bad_bg, self.bad_fg),
            Tone::Info => (self.info_bg, self.info_fg),
            Tone::Brand => (self.brand_tint_bg, self.brand_tint_fg),
        }
    }

    /// The accent line of a tone's banner.
    #[must_use]
    pub const fn tone_line(&self, tone: Tone) -> Color32 {
        match tone {
            Tone::Ok => self.ok_fg,
            Tone::Wait => self.warn_line,
            Tone::Bad => self.danger,
            Tone::Info => self.primary,
            Tone::Brand => self.brand,
        }
    }
}

/// The VietSoft status pairs (`vs-ok`, `vs-wait`, `vs-bad`, `vs-info`) and the brand tint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Wait,
    Bad,
    Info,
    Brand,
}

/// WCAG relative luminance of an sRGB colour.
#[must_use]
pub fn luminance(c: Color32) -> f32 {
    let channel = |v: u8| {
        let s = f32::from(v) / 255.0;
        if s <= 0.039_28 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
}

/// WCAG contrast ratio between two colours (1 to 21).
#[must_use]
pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Rounded corners from a token radius (egui stores whole points up to 255).
#[must_use]
pub fn radius(r: f32) -> CornerRadius {
    CornerRadius::same(r.clamp(0.0, 255.0).round() as u8)
}

// ---- fonts --------------------------------------------------------------------------------

const REGULAR: &[u8] = include_bytes!("../assets/fonts/BeVietnamPro-Regular.ttf");
const MEDIUM: &[u8] = include_bytes!("../assets/fonts/BeVietnamPro-Medium.ttf");
const BOLD: &[u8] = include_bytes!("../assets/fonts/BeVietnamPro-Bold.ttf");

/// The Be Vietnam Pro 500 family.
#[must_use]
pub fn medium_family() -> FontFamily {
    FontFamily::Name("vs-medium".into())
}

/// The Be Vietnam Pro 700 family.
#[must_use]
pub fn bold_family() -> FontFamily {
    FontFamily::Name("vs-bold".into())
}

/// Bold text (a real 700 face, not only a stronger colour).
#[must_use]
pub fn bold(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).family(bold_family()).size(size)
}

/// Be Vietnam Pro (SIL OFL 1.1, bundled: every Vietnamese letter at 400 / 500 / 700) for the
/// interface; Consolas (Menlo on macOS, DejaVu Sans Mono on Linux) for code. Segoe UI, Segoe UI Symbol and Segoe UI Emoji, when Windows has
/// them (Apple Symbols and Arial Unicode on macOS, DejaVu Sans on Linux), only fill in characters the bundled faces lack (symbols, emoji typed in a message).
fn fonts() -> egui::FontDefinitions {
    use egui::epaint::text::FontData;
    let mut defs = egui::FontDefinitions::empty();
    let mut add = |name: &str, data: FontData| {
        defs.font_data.insert(name.to_owned(), std::sync::Arc::new(data));
    };
    add("bvp-regular", FontData::from_static(REGULAR));
    add("bvp-medium", FontData::from_static(MEDIUM));
    add("bvp-bold", FontData::from_static(BOLD));
    let mut fallbacks = Vec::new();
    let mut mono = Vec::new();
    if let Some(windir) = std::env::var_os("WINDIR") {
        let dir = std::path::Path::new(&windir).join("Fonts");
        for (name, file) in [("segoeui", "segoeui.ttf"), ("seguisym", "seguisym.ttf"), ("seguiemj", "seguiemj.ttf")] {
            if let Ok(bytes) = std::fs::read(dir.join(file)) {
                add(name, FontData::from_owned(bytes));
                fallbacks.push(name.to_owned());
            }
        }
        if let Ok(bytes) = std::fs::read(dir.join("consola.ttf")) {
            add("consola", FontData::from_owned(bytes));
            mono.push("consola".to_owned());
        }
    }
    if cfg!(target_os = "macos") {
        let dir = std::path::Path::new("/System/Library/Fonts");
        for (name, file) in [("applesymbols", "Apple Symbols.ttf"), ("arialunicode", "Supplemental/Arial Unicode.ttf")] {
            if let Ok(bytes) = std::fs::read(dir.join(file)) {
                add(name, FontData::from_owned(bytes));
                fallbacks.push(name.to_owned());
            }
        }
        if let Ok(bytes) = std::fs::read(dir.join("Menlo.ttc")) {
            add("menlo", FontData::from_owned(bytes));
            mono.push("menlo".to_owned());
        }
    }
    if cfg!(target_os = "linux") {
        let dir = std::path::Path::new("/usr/share/fonts");
        // Debian and Ubuntu, Fedora, Arch.
        let read = |file: &str| {
            ["truetype/dejavu", "dejavu-sans-fonts", "dejavu-sans-mono-fonts", "TTF"]
                .iter()
                .find_map(|folder| std::fs::read(dir.join(folder).join(file)).ok())
        };
        if let Some(bytes) = read("DejaVuSans.ttf") {
            add("dejavu", FontData::from_owned(bytes));
            fallbacks.push("dejavu".to_owned());
        }
        if let Some(bytes) = read("DejaVuSansMono.ttf") {
            add("dejavumono", FontData::from_owned(bytes));
            mono.push("dejavumono".to_owned());
        }
    }
    let chain = |first: &str| std::iter::once(first.to_owned()).chain(fallbacks.iter().cloned()).collect::<Vec<_>>();
    defs.families.insert(FontFamily::Proportional, chain("bvp-regular"));
    defs.families.insert(medium_family(), chain("bvp-medium"));
    defs.families.insert(bold_family(), chain("bvp-bold"));
    mono.extend(chain("bvp-regular"));
    defs.families.insert(FontFamily::Monospace, mono);
    defs
}

// ---- egui style ---------------------------------------------------------------------------

/// egui visuals for one palette.
#[must_use]
pub fn visuals(p: &Palette) -> egui::Visuals {
    let mut v = if p.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    let r_sm = radius(R_SM);
    v.override_text_color = None;
    v.weak_text_color = Some(p.muted_fg);
    v.hyperlink_color = p.link;
    v.faint_bg_color = p.muted;
    v.extreme_bg_color = p.bg;
    v.text_edit_bg_color = Some(p.bg);
    v.warn_fg_color = p.wait_fg;
    v.error_fg_color = p.bad_fg;
    v.panel_fill = p.bg;
    v.window_fill = p.card;
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_corner_radius = radius(R_LG);
    v.menu_corner_radius = radius(R);
    v.window_highlight_topmost = false;
    // Light: one soft shadow (`vs-shadow`). Dark: none, the 1px border carries the edge.
    v.window_shadow = if p.dark {
        egui::Shadow::NONE
    } else {
        egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(18) }
    };
    v.popup_shadow = if p.dark {
        egui::Shadow::NONE
    } else {
        egui::Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha(22) }
    };
    v.selection.bg_fill = p.info_bg;
    v.selection.stroke = Stroke::new(2.0, p.ring);
    v.indent_has_left_vline = false;

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.card;
    w.noninteractive.weak_bg_fill = p.card;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.fg);
    w.noninteractive.corner_radius = r_sm;

    // Secondary buttons: `muted` fill, no outline; text fields get theirs from `bg_stroke`.
    w.inactive.bg_fill = p.muted;
    w.inactive.weak_bg_fill = p.muted;
    w.inactive.bg_stroke = Stroke::new(1.0, p.border);
    w.inactive.fg_stroke = Stroke::new(1.0, p.heading);
    w.inactive.corner_radius = r_sm;
    w.inactive.expansion = 0.0;

    let hover_fill = if p.dark { hex(0x3A3A3C) } else { hex(0xE4E4E9) };
    w.hovered.bg_fill = hover_fill;
    w.hovered.weak_bg_fill = hover_fill;
    w.hovered.bg_stroke = Stroke::new(1.0, p.muted_fg);
    w.hovered.fg_stroke = Stroke::new(1.0, p.heading);
    w.hovered.corner_radius = r_sm;
    w.hovered.expansion = 0.0;

    w.active.bg_fill = p.border;
    w.active.weak_bg_fill = p.border;
    w.active.bg_stroke = Stroke::new(1.0, p.ring);
    w.active.fg_stroke = Stroke::new(1.0, p.heading);
    w.active.corner_radius = r_sm;
    w.active.expansion = 0.0;

    w.open.bg_fill = p.muted;
    w.open.weak_bg_fill = p.muted;
    w.open.bg_stroke = Stroke::new(1.0, p.border);
    w.open.fg_stroke = Stroke::new(1.0, p.heading);
    w.open.corner_radius = r_sm;
    v
}

fn style_for(style: &mut egui::Style, p: &Palette) {
    style.visuals = visuals(p);
    style.text_styles = [
        (TextStyle::Small, FontId::new(SIZE_SMALL, FontFamily::Proportional)),
        (TextStyle::Body, FontId::new(SIZE_BODY, FontFamily::Proportional)),
        (TextStyle::Button, FontId::new(SIZE_BODY, medium_family())),
        (TextStyle::Heading, FontId::new(20.0, bold_family())),
        (TextStyle::Monospace, FontId::new(13.5, FontFamily::Monospace)),
    ]
    .into();
    let s = &mut style.spacing;
    s.item_spacing = egui::vec2(8.0, 6.0);
    s.button_padding = egui::vec2(12.0, 5.0);
    s.interact_size.y = 28.0;
    s.window_margin = egui::Margin::same(16);
    s.menu_margin = egui::Margin::same(6);
    s.icon_spacing = 6.0;
}

/// Installs the fonts and both themes; `dark` picks the one shown first.
pub fn install(ctx: &egui::Context, dark: bool) {
    ctx.set_fonts(fonts());
    ctx.style_mut_of(egui::Theme::Light, |s| style_for(s, &Palette::LIGHT));
    ctx.style_mut_of(egui::Theme::Dark, |s| style_for(s, &Palette::DARK));
    set_dark(ctx, dark);
}

/// Switches between the light and dark theme.
pub fn set_dark(ctx: &egui::Context, dark: bool) {
    ctx.set_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light });
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOTH: [Palette; 2] = [Palette::LIGHT, Palette::DARK];

    #[test]
    fn tokens_match_the_design_system() {
        assert_eq!(Palette::LIGHT.bg, Color32::from_rgb(0xF5, 0xF5, 0xF7));
        assert_eq!(Palette::LIGHT.brand, Color32::from_rgb(0x00, 0x7B, 0x98));
        assert_eq!(Palette::LIGHT.brand_tint_bg, Color32::from_rgb(0xE6, 0xF2, 0xF5));
        assert_eq!(Palette::DARK.bg, Color32::BLACK);
        assert_eq!(Palette::DARK.card, Color32::from_rgb(0x1C, 0x1C, 0x1E));
        assert_eq!(Palette::DARK.brand_tint_bg, Color32::from_rgb(0x0B, 0x2D, 0x36));
        assert!(!Palette::of(false).dark && Palette::of(true).dark);
    }

    #[test]
    fn contrast_is_computed_like_wcag() {
        assert!((contrast(Color32::BLACK, Color32::WHITE) - 21.0).abs() < 0.01);
        assert!((contrast(Color32::WHITE, Color32::WHITE) - 1.0).abs() < 0.001);
        assert!(
            (contrast(Color32::BLACK, Color32::WHITE) - contrast(Color32::WHITE, Color32::BLACK)).abs() < f32::EPSILON
        );
    }

    #[test]
    fn text_is_readable_on_every_surface_in_both_themes() {
        for p in BOTH {
            for surface in [p.bg, p.card] {
                for text in [p.heading, p.fg, p.muted_fg] {
                    assert!(contrast(text, surface) >= 4.5, "{text:?} on {surface:?} in dark={}", p.dark);
                }
                assert!(contrast(p.link, surface) >= 4.5, "link, dark={}", p.dark);
            }
            assert!(contrast(p.on_primary, p.cta) >= 4.5, "compose button, dark={}", p.dark);
            assert!(contrast(p.heading, p.brand_tint_bg) >= 4.5, "selected row, dark={}", p.dark);
            assert!(contrast(p.brand_tint_fg, p.card) >= 4.5, "unread count, dark={}", p.dark);
            assert!(contrast(p.ring, p.card) >= 3.0, "focus ring, dark={}", p.dark);
            assert!(contrast(p.brand, p.card) >= 3.0, "selected row bar, dark={}", p.dark);
        }
    }

    #[test]
    fn status_pairs_reach_six_to_one() {
        for p in BOTH {
            for tone in [Tone::Ok, Tone::Wait, Tone::Bad, Tone::Info, Tone::Brand] {
                let (bg, fg) = p.tone(tone);
                assert!(contrast(fg, bg) >= 6.0, "{tone:?} in dark={}: {}", p.dark, contrast(fg, bg));
            }
        }
    }

    #[test]
    fn the_text_field_fill_stands_apart_from_the_card() {
        for p in BOTH {
            assert_ne!(p.bg, p.card);
            let v = visuals(&p);
            assert_eq!(v.text_edit_bg_color, Some(p.bg));
            assert!(v.selection.stroke.width >= 2.0, "visible focus ring");
            assert_eq!(v.hyperlink_color, p.link);
        }
        assert_eq!(Palette::DARK.link, Palette::DARK.secondary, "dark links use secondary");
        assert_eq!(Palette::DARK.ring, Palette::DARK.heading, "dark selected text uses heading");
    }

    #[test]
    fn the_bundled_fonts_are_true_type_files() {
        for face in [REGULAR, MEDIUM, BOLD] {
            assert_eq!(face.get(..4), Some(&[0, 1, 0, 0][..]), "TrueType outlines");
        }
        let defs = fonts();
        for family in [FontFamily::Proportional, FontFamily::Monospace, medium_family(), bold_family()] {
            assert!(defs.families.get(&family).is_some_and(|f| !f.is_empty()), "{family:?}");
        }
    }
}
