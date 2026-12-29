//! Selecting a message's text with the pointer or the keyboard, and copying it.
//!
//! A selection runs between two places in reading order: the number of a text
//! ([`super::layout::Item::seg`]) and a character in it. Both stay the same in a new layout (another
//! width, pictures that came), so the selection does too. There is one selection in the window:
//! selecting in another message replaces it.

use std::ops::Range;

use eframe::egui::text::CharIndex;
use eframe::egui::{self, Event, EventFilter, Id, Key, Modifiers, PointerButton, Pos2, Rect, Response, Ui, Vec2, pos2, vec2};

use super::layout::{ItemKind, Laid, TextItem};

/// How far past the edge of the pane text is scrolled to in a frame while it is being selected.
const SCROLL_STEP: f32 = 12.0;

/// A place between two characters: the text's number, and how many of its characters are before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    seg: u32,
    at: usize,
}

const START: Place = Place { seg: 0, at: 0 };
const END: Place = Place { seg: u32::MAX, at: usize::MAX };

/// What is selected: in which body, from where the pointer went down to where it is now.
#[derive(Clone, Copy, Debug)]
struct Selection {
    body: Id,
    from: Place,
    to: Place,
}

fn key() -> Id {
    Id::unique("vietmail-look-selection")
}

/// What is selected in `body`, in reading order; `None` when nothing is.
pub fn of(ctx: &egui::Context, body: Id) -> Option<(Place, Place)> {
    let kept = ctx.data(|d| d.get_temp::<Selection>(key()))?;
    (kept.body == body && kept.from != kept.to).then(|| (kept.from.min(kept.to), kept.from.max(kept.to)))
}

fn set(ctx: &egui::Context, body: Id, from: Place, to: Place) {
    // The window's labels have a selection of their own, copied by the same keys.
    ctx.with_plugin(|labels: &mut egui::text_selection::LabelSelectionState| labels.clear_selection());
    ctx.data_mut(|d| d.insert_temp(key(), Selection { body, from, to }));
}

/// Select all the text of `body`.
pub fn all(ctx: &egui::Context, body: Id) {
    set(ctx, body, START, END);
}

/// Follow the pointer and the keys over a body whose layout is painted at `origin`: dragging
/// selects, two clicks select a word and three a paragraph, one click lets go; with the body in
/// focus, Ctrl+A selects everything and Ctrl+C copies.
pub fn follow(ui: &Ui, laid: &Laid, origin: Vec2, response: &Response) {
    let ctx = ui.ctx();
    let body = response.id;
    if response.is_pointer_button_down_on() && ctx.input(|i| i.pointer.primary_pressed()) {
        response.request_focus();
    }
    let hit = |pos: Pos2| hit(ctx, laid, origin, pos);
    if response.triple_clicked() || response.double_clicked() {
        if let Some(hit) = response.interact_pointer_pos().and_then(hit) {
            let range = if response.triple_clicked() { 0..chars(hit.text) } else { word(&hit.text.job.text, hit.on.unwrap_or(hit.near)) };
            set(ctx, body, Place { seg: hit.seg, at: range.start }, Place { seg: hit.seg, at: range.end });
        }
    } else if response.clicked_by(PointerButton::Primary) {
        ctx.data_mut(|d| d.remove::<Selection>(key()));
    }
    let place = |pos: Pos2| hit(pos).map(|h| Place { seg: h.seg, at: h.near });
    if response.drag_started_by(PointerButton::Primary)
        && let Some(from) = ctx.input(|i| i.pointer.press_origin()).and_then(place)
    {
        set(ctx, body, from, from);
    }
    if response.dragged_by(PointerButton::Primary)
        && let Some(pos) = response.interact_pointer_pos()
        && let Some(kept) = ctx.data(|d| d.get_temp::<Selection>(key())).filter(|s| s.body == body)
    {
        if let Some(to) = place(pos) {
            set(ctx, body, kept.from, to);
        }
        let clip = ui.clip_rect();
        if !clip.contains(pos) {
            let next = clip.expand(SCROLL_STEP).clamp(pos);
            ui.scroll_to_rect_animation(Rect::from_min_max(next, next), None, egui::style::ScrollAnimation::none());
            ctx.request_repaint();
        }
    }
    if response.has_focus() {
        // The arrows are not to take the focus away between selecting and copying.
        let filter = EventFilter { horizontal_arrows: true, vertical_arrows: true, ..EventFilter::default() };
        ctx.memory_mut(|m| m.set_focus_lock_filter(body, filter));
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::A)) {
            all(ctx, body);
        }
        if ctx.input(|i| i.events.contains(&Event::Copy)) {
            copy(ctx, laid, body);
        }
    }
}

/// Put what is selected in `body` on the clipboard, as plain text.
pub fn copy(ctx: &egui::Context, laid: &Laid, body: Id) {
    if let Some(selected) = of(ctx, body) {
        let text = text(laid, selected, usize::MAX);
        if !text.is_empty() {
            ctx.copy_text(text);
        }
    }
}

/// All the text of a layout, as it is copied, up to about `most` bytes.
pub fn whole(laid: &Laid, most: usize) -> String {
    text(laid, (START, END), most)
}

/// The text between two places as it is copied: line breaks between blocks, tabs between the cells
/// of a row, a list's numbers, and the description of a picture that is not shown.
fn text(laid: &Laid, selected: (Place, Place), most: usize) -> String {
    let mut out = String::new();
    for seg in 0..laid.segs.len() {
        let Some(item) = laid.segment(seg) else { continue };
        if out.len() >= most {
            break;
        }
        match &item.kind {
            ItemKind::Text(text) => {
                let Some(range) = within(selected, item.seg, chars(text)).filter(|r| !r.is_empty()) else { continue };
                if !out.is_empty() {
                    text.join.write(&mut out);
                }
                if range.start == 0 {
                    out.push_str(&text.lead);
                }
                out.extend(text.job.text.chars().skip(range.start).take(range.len()));
            }
            ItemKind::Placeholder(picture) if picture.described && within(selected, item.seg, 1) == Some(0..1) => {
                if !out.is_empty() {
                    picture.join.write(&mut out);
                }
                out.push_str(&picture.label);
            }
            _ => {}
        }
    }
    out
}

fn chars(text: &TextItem) -> usize {
    usize::try_from(text.chars).unwrap_or(usize::MAX)
}

/// The characters selected of the text `seg`, which has `len`.
pub fn within((from, to): (Place, Place), seg: u32, len: usize) -> Option<Range<usize>> {
    if seg < from.seg || seg > to.seg {
        return None;
    }
    let start = if seg == from.seg { from.at.min(len) } else { 0 };
    let end = if seg == to.seg { to.at.min(len) } else { len };
    (start <= end).then_some(start..end)
}

/// Where the characters `range` of a laid-out text are, a rectangle a line, from its origin.
pub fn lines(galley: &egui::Galley, range: Range<usize>) -> impl Iterator<Item = Rect> + '_ {
    let mut next = 0usize;
    galley.rows.iter().filter_map(move |row| {
        let first = next;
        let end = first + row.glyphs.len();
        next = end + usize::from(row.ends_with_newline);
        let (from, to) = (range.start.max(first), range.end.min(end));
        (from < to).then(|| {
            let x = |at: usize| row.pos.x + row.x_offset(CharIndex(at - first));
            Rect::from_min_max(pos2(x(from), row.min_y()), pos2(x(to), row.max_y()))
        })
    })
}

/// The text nearest a point.
struct Hit<'a> {
    seg: u32,
    text: &'a TextItem,
    /// The gap between two characters nearest the point, and the character it is on.
    near: usize,
    on: Option<usize>,
}

fn hit<'a>(ctx: &egui::Context, laid: &'a Laid, origin: Vec2, pos: Pos2) -> Option<Hit<'a>> {
    let pos = pos - origin;
    // Texts on the same line as the point come before those above and below it.
    let away = |rect: Rect| {
        let off = |at: f32, min: f32, max: f32| (min - at).max(at - max).max(0.0);
        (off(pos.y, rect.min.y, rect.max.y), off(pos.x, rect.min.x, rect.max.x))
    };
    let (item, text) = laid
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Text(text) => Some((item, text)),
            _ => None,
        })
        .min_by(|(a, _), (b, _)| {
            let ((ay, ax), (by, bx)) = (away(a.rect), away(b.rect));
            ay.total_cmp(&by).then(ax.total_cmp(&bx))
        })?;
    let galley = ctx.fonts_mut(|f| f.layout_job((*text.job).clone()));
    let point = pos - (item.rect.min + vec2(text.anchor, 0.0));
    Some(Hit { seg: item.seg, text, near: galley.cursor_from_pos(point).index.0, on: super::view::char_at(&galley, point) })
}

/// The word of `text` around the character `at`: letters and digits, or white space, or one sign.
fn word(text: &str, at: usize) -> Range<usize> {
    #[derive(PartialEq)]
    enum Kind {
        Word,
        Space,
        Sign,
    }
    let kind = |c: &char| match c {
        // (The accents of letters written in two parts belong to their letter.)
        c if c.is_alphanumeric() || *c == '_' || ('\u{300}'..='\u{36f}').contains(c) => Kind::Word,
        c if c.is_whitespace() => Kind::Space,
        _ => Kind::Sign,
    };
    let chars: Vec<char> = text.chars().collect();
    let at = at.min(chars.len().saturating_sub(1));
    let Some(here) = chars.get(at).map(kind) else { return 0..0 };
    if here == Kind::Sign {
        return at..at + 1;
    }
    let before = chars.iter().take(at).rev().take_while(|c| kind(c) == here).count();
    let after = chars.iter().skip(at).take_while(|c| kind(c) == here).count();
    at - before..at + after
}
