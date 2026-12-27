//! A message's links for the keyboard and for screen readers: each takes the focus in turn (Tab),
//! says what it is, and is followed with Enter. The pointer follows links in [`super::view`].

use std::ops::Range;
use std::sync::Arc;

use eframe::egui::{self, Id, Key, Rect, Sense, Stroke, Ui, Vec2, accesskit, vec2};

use super::layout::{ItemKind, Laid, NO_SEG, TextItem, TextLink};
use super::{select, view};

/// Links far from the pane take the focus too, up to this many of a body; past them, only those a
/// screen away: each costs a little in every frame.
const MAX_FAR: usize = 300;

/// Offer the links of a body painted at `origin` to the keyboard; the one followed in this frame.
pub fn offer(ui: &Ui, laid: &Laid, origin: Vec2, body: Id) -> Option<Arc<str>> {
    let clip = ui.clip_rect();
    let near = clip.expand2(vec2(0.0, clip.height()));
    let mut offered = 0usize;
    let mut followed = None;
    for item in laid.items.iter().filter(|item| item.seg != NO_SEG) {
        let rect = item.rect.translate(origin);
        let mut one = |n: usize, url: &Arc<str>, name: &dyn Fn() -> String, places: &dyn Fn() -> Vec<Rect>| {
            if !view::may_follow(url) || (offered >= MAX_FAR && !near.intersects(rect)) {
                return;
            }
            offered += 1;
            if link(ui, body.with((item.seg, n)), rect, name, places) {
                followed = Some(Arc::clone(url));
            }
        };
        match &item.kind {
            ItemKind::Text(text) => {
                let at = rect.min.to_vec2() + vec2(text.anchor, 0.0);
                for (n, (range, url)) in joined(&text.links).into_iter().enumerate() {
                    let name = || text.job.text.chars().skip(range.start).take(range.len()).collect();
                    one(n, url, &name, &|| places(ui, text, at, range.clone()));
                }
            }
            ItemKind::Picture(picture) => {
                if let Some(url) = &picture.link {
                    one(0, url, &|| named(&picture.alt, url), &|| vec![rect]);
                }
            }
            ItemKind::Placeholder(picture) => {
                if let Some(url) = &picture.link {
                    one(0, url, &|| named(&picture.label, url), &|| vec![rect]);
                }
            }
            _ => {}
        }
    }
    followed
}

/// One link, in the item at `rect`; whether it was followed.
fn link(ui: &Ui, id: Id, rect: Rect, name: &dyn Fn() -> String, places: &dyn Fn() -> Vec<Rect>) -> bool {
    let ctx = ui.ctx();
    let around = |places: &[Rect]| places.iter().copied().reduce(|a, b| a.union(b)).unwrap_or(rect);
    let at = if ui.clip_rect().intersects(rect) { around(&places()) } else { rect };
    // Only the focus: the pointer goes to the body, which selects text and follows links.
    let response = ui.interact(at, id, Sense::focusable_noninteractive());
    ctx.accesskit_node_builder(id, |node| {
        node.set_role(accesskit::Role::Link);
        node.set_label(name());
        node.add_action(accesskit::Action::Click);
    });
    if response.has_focus() {
        let places = places();
        if response.gained_focus() {
            ui.scroll_to_rect(around(&places).expand(8.0), None);
        }
        let ring = ui.visuals().selection.stroke.color;
        for place in &places {
            ui.painter().rect_stroke(place.expand(2.0), 3.0, Stroke::new(2.0, ring), egui::StrokeKind::Outside);
        }
        if ctx.input(|i| i.key_pressed(Key::Enter)) {
            return true;
        }
    }
    ctx.input(|i| i.has_accesskit_action_request(id, accesskit::Action::Click))
}

/// The links of a text, those written in several styles put together again.
fn joined(links: &[TextLink]) -> Vec<(Range<usize>, &Arc<str>)> {
    let mut out: Vec<(Range<usize>, &Arc<str>)> = Vec::new();
    for link in links {
        match out.last_mut() {
            Some((range, url)) if range.end == link.range.start && **url == link.url => range.end = link.range.end,
            _ => out.push((link.range.clone(), &link.url)),
        }
    }
    out
}

/// Where the characters `range` of a text whose origin is at `at` are.
fn places(ui: &Ui, text: &TextItem, at: Vec2, range: Range<usize>) -> Vec<Rect> {
    let galley = ui.ctx().fonts_mut(|f| f.layout_job((*text.job).clone()));
    select::lines(&galley, range).map(|line| line.translate(at)).collect()
}

/// What a linked picture is called: its description, or where it leads.
fn named(description: &str, url: &str) -> String {
    if description.trim().is_empty() { view::link_tip(url) } else { description.trim().to_string() }
}
