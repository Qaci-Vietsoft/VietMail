// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Ported to VietMail from MailCraft crates/ui-egui/src/reading/view.rs; changes for VietMail noted inline.
//! The body of a message being read: parsed and laid out once, painted every frame.
//!
//! A frame costs what is in view: the layout of the last few messages read is kept (with the
//! body it was made from, where it is shown, the width, the theme and the display scale), and
//! painting walks it and paints the pieces inside the clip rectangle. Laying out is spread over
//! frames ([`FRAME_BUDGET`]), so opening a very long message does not stall the window.
//!
//! The look of a message depends on the pane it is read in when its style sheet has `@media`: the
//! blocks are made for the width the body is laid out at and the theme ([`Env`]), kept with the
//! message by what its own `@media` lists say of them ([`Look`]), and made again only when the
//! pane changes in a way one of them notices, never per frame; the last few looks seen stay at
//! hand, so a pane dragged back and forth across a break costs nothing the second time.
//!
//! VietMail changes: no `MailApp`. A message is a plain `u64` key and its bodies ([`Body`], one
//! per part, each parsed alone and laid out under the one before); `cid:` pictures come from
//! [`Parts`]. Nothing here opens a link or fetches a picture: [`show`] returns the link clicked
//! (the caller checks it before opening it) and, when the owner allowed pictures, notes the ones
//! on screen as wanted ([`Pictures::want_remote`]); the caller gets them. Text is
//! selected and copied by [`select`] and links take the keyboard by [`links`], not by MailCraft's
//! modules; find in the message, zoom, the light page and the link-mismatch frames are left out
//! (see the module notes of `look`).

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Color32, Rect, Sense, Stroke, Ui, pos2, vec2};
use mailcraft_html::{Block, BlockKind, Env, Marker};
use vietmail_core_types::PhishingWarning;

use super::colors::Paper;
use super::images::{self, Parts, Picture, Pictures, Remote};
use super::layout::{Glue, ItemKind, Laid, PIECE_CHARS, PlaceholderItem, Stats, TextItem, TextLink, cut};
use super::theme::{Tokens, paint_clipped, regular};
use super::{links, select};

/// About how many characters of text are laid out in one frame.
pub const FRAME_BUDGET: usize = 60_000;

/// How many messages' layouts are kept for the reading pane. VietMail: a conversation shows all
/// its messages at once, so those on screen are kept however many they are.
const KEPT: usize = 4;

/// How many other looks of a message's blocks are kept besides the one in use.
const KEPT_CLASSES: usize = 3;

/// The width a message is laid out at is a multiple of this many points.
const WIDTH_STEP: f32 = 4.0;

/// The most pictures on the web a message may ask for (MailCraft's `remote::MAX_PER_MESSAGE`).
pub const MAX_REMOTE_PER_MESSAGE: usize = 60;

/// Where a message's body is shown. (VietMail: only the reading pane for now; MailCraft also has
/// windows of their own, the quote under a reply and previews.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    Pane,
}

/// One body of a message to show: its HTML (`html`) or its plain text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Body {
    pub html: bool,
    pub text: Arc<str>,
    /// VietMail: for an HTML body, the message's text part (when it has one). An HTML body that
    /// comes to nothing here (only scripts, only pictures that can't be shown) shows this instead,
    /// as MailCraft falls back to a message's text part.
    pub fallback: Option<Arc<str>>,
    /// VietMail: the pictures written into the HTML (`data:`) are placeholders too, those behind
    /// boxes left out: for a message in Junk.
    pub hide_pictures: bool,
}

impl Body {
    /// An HTML body, with the message's text part to fall back to.
    pub fn html(html: impl Into<Arc<str>>, fallback: Option<Arc<str>>) -> Body {
        Body { html: true, text: html.into(), fallback, hide_pictures: false }
    }

    /// A plain-text body.
    pub fn plain(text: impl Into<Arc<str>>) -> Body {
        Body { html: false, text: text.into(), fallback: None, hide_pictures: false }
    }

    fn same(&self, other: &Body) -> bool {
        let same_text = |a: &Arc<str>, b: &Arc<str>| Arc::ptr_eq(a, b) || a == b;
        self.html == other.html
            && self.hide_pictures == other.hide_pictures
            && same_text(&self.text, &other.text)
            && match (&self.fallback, &other.fallback) {
                (None, None) => true,
                (Some(a), Some(b)) => same_text(a, b),
                _ => false,
            }
    }
}

/// What [`show`] came to in a frame, for the bar above the message and for the caller to act on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shown {
    /// A link the owner clicked in this frame: a web or mail address that is safe to hand on. Not
    /// opened here: the caller checks it first.
    pub clicked_link: Option<Arc<str>>,
    /// The domain the clicked link's own text names, when the link goes to another site.
    pub clicked_link_names: Option<String>,
    /// The link the pointer is over, if any.
    pub hovered_link: Option<Arc<str>>,
    /// Placeholders laid out so far for pictures that are not part of the message.
    pub placeholders_remote: usize,
    /// The distinct pictures on the web the bodies may ask for, and how many more they have.
    pub remote_pictures: usize,
    pub remote_left_out: usize,
    /// What the layouts came to so far, all bodies together.
    pub stats: Stats,
    /// Every body is laid out to its end.
    pub done: bool,
}

/// A message's body as display blocks.
#[derive(Debug, Default)]
pub struct Doc {
    pub blocks: Vec<Block>,
    /// Pictures that are not part of the message: they are placeholders unless the owner asks
    /// for them (and then only those in `remote`).
    pub remote_pictures: usize,
    /// The addresses of the pictures on the web that may be asked for: each once, in reading
    /// order, as the message wrote them, [`MAX_REMOTE_PER_MESSAGE`] at most.
    pub remote: Vec<Arc<str>>,
    /// How many more such addresses the message has than may be asked for.
    pub remote_left_out: usize,
    /// Per block: `Some` when it goes on in the paragraph of the block before, which was cut for
    /// its length, with what was dropped at the cut. Empty when nothing was cut.
    pub cuts: Arc<[Option<Glue>]>,
    /// The message's media lists (`@media` and `<style media>`): what its look can change with.
    pub lists: Arc<[String]>,
    /// It has some, so another pane width or the other theme can make another look of it; else
    /// the blocks are the same in all of them.
    pub responsive: bool,
    /// The window is dark and the message brings its own design for dark windows.
    pub sender_dark: bool,
    /// What is shown is the message's text: it has no HTML, or its HTML came to nothing here.
    pub from_text: bool,
    /// VietMail: the links whose text, as it is shown here, names another site than the one they
    /// go to: the address, and the domain the text names.
    pub disguised_links: Vec<(Arc<str>, String)>,
}

impl Doc {
    /// The body's display blocks, in a wide pane in the light theme.
    pub fn of(body: &Body, parts: &Parts) -> Doc {
        Doc::of_in(body, parts, Env::default())
    }

    /// The same for a body of a width and a theme (`env`): the message's `@media` is tested
    /// against it. (VietMail: pictures on the web can always be asked for here, MailCraft's
    /// `can_download`, so a message that is nothing but such pictures is shown as what it is.)
    pub fn of_in(body: &Body, parts: &Parts, env: Env) -> Doc {
        if !body.html {
            return Doc { from_text: true, ..Doc::from_blocks(mailcraft_html::text_blocks(&body.text)) };
        }
        let lists: Arc<[String]> = mailcraft_html::media_lists(&body.text).into();
        let responsive = !lists.is_empty();
        let mut read = mailcraft_html::parse_in(&body.text, &env);
        if body.hide_pictures {
            drop_written_in_pictures(&mut read.blocks);
        }
        let fallback = body.fallback.as_deref().unwrap_or("");
        // HTML that came to nothing falls back to the text: decided as for everyone who reads the
        // message (`mailcraft_html::shows_html`).
        let (blocks, sender_dark, from_text) =
            if mailcraft_html::shows_html(&read.blocks, fallback, true, |src| parts.find(src).is_some()) {
                (read.blocks, read.dark_design, false)
            } else {
                (mailcraft_html::text_blocks(fallback), false, true)
            };
        Doc { lists, responsive, sender_dark, from_text, ..Doc::from_blocks(blocks) }
    }

    /// The blocks as a body, with what is known of their pictures on the web.
    pub(super) fn from_blocks(blocks: Vec<Block>) -> Doc {
        let mut doc = Doc::default();
        let mut seen = HashSet::new();
        for picture in mailcraft_html::images(&blocks) {
            let BlockKind::Image { src, width, height, .. } = &picture.kind else { continue };
            if mailcraft_html::is_embedded(src) {
                continue;
            }
            doc.remote_pictures += 1;
            // A picture that says it is two pixels or less is there to be counted, not seen (the
            // parser drops those; this is the second look). Nor is anything asked for that is
            // not on the web.
            let src = src.trim();
            if !mailcraft_html::is_offered(src, *width, *height) || !seen.insert(src) {
                continue;
            }
            if doc.remote.len() < MAX_REMOTE_PER_MESSAGE {
                doc.remote.push(Arc::from(src));
            } else {
                doc.remote_left_out += 1;
            }
        }
        find_disguised_links(&blocks, &mut doc.disguised_links);
        let (blocks, cuts) = in_pieces(blocks);
        doc.blocks = blocks;
        doc.cuts = cuts.into();
        doc
    }
}

/// The links in `blocks` whose shown text names another site than the one they go to. Judged by what is shown here, not by the engine's own reading of the message,
/// which keeps text this reader hides. Spans that follow one another with one address are one link.
fn find_disguised_links(blocks: &[Block], found: &mut Vec<(Arc<str>, String)>) {
    let mut check = |text: &str, url: &Arc<str>| {
        if let Some(PhishingWarning::LinkDomainMismatch { shown_domain, .. }) = vietmail_model::check_link(text, url)
            && !found.iter().any(|(u, _)| u == url)
        {
            found.push((Arc::clone(url), shown_domain));
        }
    };
    let mut tables = Vec::new();
    for block in blocks {
        match &block.kind {
            BlockKind::Table(table) => tables.push(table),
            // Its spans are a description, not text that is read as a link.
            BlockKind::Image { .. } => {}
            _ => {
                for link in block.spans.chunk_by(|a, b| a.link == b.link) {
                    if let Some(url) = link.first().and_then(|s| s.link.as_ref()) {
                        check(&link.iter().map(|s| s.text.as_str()).collect::<String>(), url);
                    }
                }
            }
        }
    }
    for cell in tables.iter().flat_map(|t| &t.rows).flat_map(|r| &r.cells) {
        find_disguised_links(&cell.blocks, found);
    }
}

/// Take the bytes of the pictures written into the message (`data:`) out of `blocks`: they are
/// laid out as placeholders then, and nothing is painted behind boxes.
fn drop_written_in_pictures(blocks: &mut [Block]) {
    for block in blocks {
        match &mut block.kind {
            BlockKind::Image { data, .. } => *data = None,
            BlockKind::Table(table) => {
                table.bg_picture = None;
                for cell in table.rows.iter_mut().flat_map(|r| &mut r.cells) {
                    cell.bg_picture = None;
                    drop_written_in_pictures(&mut cell.blocks);
                }
            }
            _ => {}
        }
    }
}

/// A very long paragraph of the message as several blocks, so that it is laid out a part per
/// frame like everything else. (Paragraphs inside tables are cut up when they are laid out.)
/// With them, for each block that goes on where the one before was cut, what was dropped there:
/// nothing at all when no paragraph was that long.
fn in_pieces(blocks: Vec<Block>) -> (Vec<Block>, Vec<Option<Glue>>) {
    if !blocks.iter().any(|b| b.spans.iter().map(|s| s.text.len()).sum::<usize>() > PIECE_CHARS) {
        return (blocks, Vec::new());
    }
    let mut out = Vec::with_capacity(blocks.len());
    let mut cuts = Vec::with_capacity(blocks.len());
    for block in blocks {
        if block.spans.iter().map(|s| s.text.len()).sum::<usize>() <= PIECE_CHARS {
            out.push(block);
            cuts.push(None);
            continue;
        }
        for (n, (spans, glue)) in cut(&block.spans).into_iter().enumerate() {
            let kind = match &block.kind {
                BlockKind::ListItem { depth, .. } if n > 0 => BlockKind::ListItem { marker: Marker::None, depth: *depth },
                kind => kind.clone(),
            };
            out.push(Block {
                kind,
                spans,
                quote: block.quote,
                align: block.align,
                rtl: block.rtl,
                space: if n == 0 { block.space } else { 0 },
                beside: n == 0 && block.beside,
                in_item: block.in_item,
                gap: if n == 0 { block.gap } else { 0 },
                line_height: block.line_height,
                inset: block.inset,
                image_padding: block.image_padding,
                line: block.line,
            });
            cuts.push((n > 0).then_some(glue));
        }
    }
    (out, cuts)
}

/// What a message's look is kept by: what each of its media lists says for the body's width and
/// the theme. Two widths with the same verdicts give the same blocks, so a pane dragged about
/// makes a new look only where one of the message's own conditions turns.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Look {
    verdicts: Vec<bool>,
    dark: bool,
}

impl Look {
    fn of(lists: &[String], env: Env) -> Look {
        Look { verdicts: mailcraft_html::media_verdicts(lists, &env), dark: env.dark() }
    }
}

/// What a layout was made for: when any of it changes, it is made again. (VietMail: no light
/// page, zoom, Japanese shapes or message fonts, which MailCraft also keys by.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    /// In whole points.
    width: u32,
    dark: bool,
    /// High contrast, which the colours of the text are worked out for and which leaves out the
    /// pictures behind boxes ([`super::backdrop::tint`]).
    high_contrast: bool,
    /// The display scale and the height of a line of text, as bits: the fonts changed.
    scale: u32,
    line: u32,
    /// How many of the message's pictures from the web had come when it was made; `None` while
    /// they are not shown at all.
    remote: Option<usize>,
    /// How many pictures had been read ([`Pictures::reads`]).
    drawings: u64,
}

/// One body of one message, where it is shown.
struct Entry {
    /// The message (the caller's key), where it is shown, and which of its bodies.
    message: u64,
    place: Place,
    index: usize,
    /// What the blocks were made from: the body, and the message's pictures by content id.
    body: Body,
    parts: u64,
    doc: Arc<Doc>,
    /// The body width and theme last looked at, and the look `doc` has for them (a look that
    /// comes out the same in two widths keeps the one `doc` for both).
    env: Env,
    look: Look,
    /// The blocks made for other looks, most recent first: at most [`KEPT_CLASSES`].
    others: Vec<(Look, Arc<Doc>)>,
    key: Option<Key>,
    laid: Laid,
    /// A layout in the making that takes the place of `laid` once it is done: pictures came, and
    /// what is on screen stays there (and stays scrolled where it is) meanwhile.
    next: Option<(Key, Laid)>,
    used: u64,
}

/// The bodies of the messages read lately.
#[derive(Default)]
pub struct Store {
    entries: Vec<Entry>,
    /// How many times a body's blocks were made, for tests.
    #[cfg(test)]
    made: usize,
}

impl Store {
    fn of(ctx: &egui::Context) -> Arc<Mutex<Store>> {
        ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Store>>>(egui::Id::unique("vietmail-look-bodies")).clone())
    }

    /// Let go of every body laid out: each is laid out again when it is next shown.
    pub fn let_go(ctx: &egui::Context) {
        Store::of(ctx).lock().unwrap_or_else(|e| e.into_inner()).entries.clear();
    }

    /// The entry for body `index` of `message` shown at `place`, parsing it when it is not known
    /// yet or changed.
    #[allow(clippy::too_many_arguments)]
    fn entry(
        &mut self,
        message: u64,
        place: Place,
        index: usize,
        body: &Body,
        parts: &Parts,
        frame: u64,
        env: Env,
    ) -> Option<&mut Entry> {
        let fingerprint = parts.fingerprint();
        let found = self.entries.iter().position(|e| e.message == message && e.place == place && e.index == index);
        let index_of = match found {
            Some(at) if self.entries.get(at).is_some_and(|e| e.parts == fingerprint && e.body.same(body)) => at,
            _ => {
                // What was kept of this body before it changed is of no use any more.
                if let Some(at) = found {
                    self.entries.swap_remove(at);
                }
                // A message not kept yet: those least lately shown make room for it. (VietMail: never
                // one shown in this frame or the last: a long conversation would lay out every
                // message again in every frame.)
                let mut messages: Vec<(u64, u64)> = Vec::new();
                for e in &self.entries {
                    match messages.iter_mut().find(|(m, _)| *m == e.message) {
                        Some((_, used)) => *used = (*used).max(e.used),
                        None => messages.push((e.message, e.used)),
                    }
                }
                if !messages.iter().any(|(m, _)| *m == message) {
                    messages.sort_unstable_by_key(|(_, used)| *used);
                    let over = (messages.len() + 1).saturating_sub(KEPT);
                    for (oldest, _) in messages.iter().take(over).filter(|(_, used)| used.saturating_add(1) < frame) {
                        self.entries.retain(|e| e.message != *oldest);
                    }
                }
                #[cfg(test)]
                {
                    self.made += 1;
                }
                let doc = Arc::new(Doc::of_in(body, parts, env));
                let look = Look::of(&doc.lists, env);
                self.entries.push(Entry {
                    message,
                    place,
                    index,
                    body: body.clone(),
                    parts: fingerprint,
                    doc,
                    env,
                    look,
                    others: Vec::new(),
                    key: None,
                    laid: Laid::default(),
                    next: None,
                    used: frame,
                });
                self.entries.len().checked_sub(1)?
            }
        };
        let entry = self.entries.get_mut(index_of)?;
        entry.used = frame;
        Some(entry)
    }
}

impl Entry {
    /// Make the blocks fit the body width and theme `env`: another look of the message when one
    /// of its media lists says something else for it. Another look is taken from those kept, or
    /// made (and the look in use is kept); one that has the same blocks as the one in use leaves
    /// them, and the layout, as they are. How many times blocks were made.
    fn fit(&mut self, parts: &Parts, env: Env) -> usize {
        if !self.doc.responsive || self.env == env {
            self.env = env;
            return 0;
        }
        self.env = env;
        let look = Look::of(&self.doc.lists, env);
        if look == self.look {
            return 0;
        }
        let mut made = 0;
        let found = self.others.iter().position(|(l, _)| *l == look).map(|at| self.others.remove(at).1);
        let next = match found {
            Some(doc) => doc,
            None => {
                made = 1;
                let fresh = Arc::new(Doc::of_in(&self.body, parts, env));
                // A look that has the blocks of the one in use keeps them, and what is laid out.
                if fresh.blocks == self.doc.blocks && fresh.sender_dark == self.doc.sender_dark { self.doc.clone() } else { fresh }
            }
        };
        // The layout was made from the blocks that are gone.
        if !Arc::ptr_eq(&next, &self.doc) {
            self.key = None;
            self.next = None;
        }
        let old_look = std::mem::replace(&mut self.look, look);
        let old = std::mem::replace(&mut self.doc, next);
        self.others.insert(0, (old_look, old));
        self.others.truncate(KEPT_CLASSES);
        made
    }
}

/// How many times a body's blocks were made so far, for tests.
#[cfg(test)]
pub fn docs_made(ctx: &egui::Context) -> usize {
    Store::of(ctx).lock().unwrap_or_else(|e| e.into_inner()).made
}

/// How many bodies are kept, for tests.
#[cfg(test)]
pub fn kept_count(ctx: &egui::Context) -> usize {
    Store::of(ctx).lock().unwrap_or_else(|e| e.into_inner()).entries.len()
}

/// Look at what is laid out of body `index` of a message, for tests.
#[cfg(test)]
pub fn with_laid<R>(ctx: &egui::Context, message: u64, index: usize, read: impl FnOnce(&Laid) -> R) -> Option<R> {
    let store = Store::of(ctx);
    let store = store.lock().unwrap_or_else(|e| e.into_inner());
    store.entries.iter().find(|e| e.message == message && e.index == index).map(|e| read(&e.laid))
}

/// The room between two bodies of a message, with a thin line in the middle.
const BODY_GAP: f32 = 12.0;

/// Paint the bodies of the message `key` in the width there is, one under the other. Nothing in
/// a message is interactive but its links, and nothing in it runs: a link clicked is returned
/// ([`Shown::clicked_link`]), never opened here. Pictures from the web are shown, as far as they
/// have come, when `remote_allowed`; those on screen that have not come are then noted as wanted
/// ([`Pictures::want_remote`]) for the caller to get. Else they are placeholders.
pub fn show(ui: &mut Ui, key: u64, bodies: &[Body], parts: &Parts, remote_allowed: bool) -> Shown {
    let ctx = ui.ctx().clone();
    let t = Tokens::get(&ctx);
    // In steps of a few points, so that dragging the pane's edge does not lay a long message out
    // again for every pixel.
    let width = ((ui.available_width().min(super::MAX_TEXT_WIDTH) / WIDTH_STEP).floor() * WIDTH_STEP).max(1.0);
    // The width the body is laid out at, to the pixel, tests the message's `@media`.
    let env = Env::for_pane(width, t.dark);
    let frame = images::frame(&ctx);
    let store = Store::of(&ctx);
    let mut store = store.lock().unwrap_or_else(|e| e.into_inner());
    // It was not on screen in the last frame.
    let opened = !store.entries.iter().any(|e| e.message == key && e.used.saturating_add(1) >= frame);
    // A body the message no longer has is let go of.
    store.entries.retain(|e| e.message != key || e.index < bodies.len());
    let mut shown = Shown { done: true, ..Shown::default() };
    for (index, body) in bodies.iter().enumerate() {
        if index > 0 {
            ui.add_space(BODY_GAP / 2.0);
            ui.separator();
            ui.add_space(BODY_GAP / 2.0);
        }
        let Some(entry) = store.entry(key, Place::Pane, index, body, parts, frame, env) else { continue };
        let made = entry.fit(parts, env);
        #[cfg(not(test))]
        let _ = made;
        #[cfg(test)]
        let made_here = made;
        let out = show_entry(ui, entry, parts, &t, width, remote_allowed, opened, (key, index), bodies.len() == 1);
        #[cfg(test)]
        {
            store.made += made_here;
        }
        shown.clicked_link = shown.clicked_link.or(out.clicked_link);
        shown.clicked_link_names = shown.clicked_link_names.or(out.clicked_link_names);
        shown.hovered_link = shown.hovered_link.or(out.hovered_link);
        shown.placeholders_remote += out.stats.remote;
        shown.remote_pictures += out.remote_pictures;
        shown.remote_left_out += out.remote_left_out;
        shown.done &= out.done;
        let (a, b) = (&mut shown.stats, out.stats);
        a.texts += b.texts;
        a.pictures += b.pictures;
        a.placeholders += b.placeholders;
        a.remote += b.remote;
        a.tables += b.tables;
        a.stacked += b.stacked;
        a.behind += b.behind;
    }
    shown
}

/// Lay out more of one body when it is not whole, and paint it.
#[allow(clippy::too_many_arguments)]
fn show_entry(
    ui: &mut Ui,
    entry: &mut Entry,
    parts: &Parts,
    t: &Tokens,
    width: f32,
    remote_allowed: bool,
    opened: bool,
    id: (u64, usize),
    alone: bool,
) -> Shown {
    let ctx = ui.ctx().clone();
    let mut out = Shown {
        remote_pictures: entry.doc.remote.len(),
        remote_left_out: entry.doc.remote_left_out,
        done: true,
        ..Shown::default()
    };
    if entry.doc.blocks.is_empty() {
        // VietMail: "This message has no text." (only for a message of one body).
        if alone {
            ui.label(egui::RichText::new("Thư này không có nội dung.").color(t.text_dim));
        }
        return out;
    }
    let pictures = Pictures::of(&ctx);
    let mut pictures = pictures.lock().unwrap_or_else(|e| e.into_inner());
    let showing = remote_allowed && !entry.doc.remote.is_empty();
    let frame = images::frame(&ctx);
    // What could not be had is asked for once more each time the message is opened, or its
    // pictures are: the network may have been down.
    if showing && (opened || entry.key.is_some_and(|key| key.remote.is_none())) {
        for url in &entry.doc.remote {
            pictures.forget_failure(url);
        }
    }
    let key = Key {
        width: width as u32,
        dark: t.dark,
        high_contrast: t.high_contrast,
        scale: ctx.pixels_per_point().to_bits(),
        line: ctx.fonts_mut(|f| f.row_height(&regular(super::layout::BASE_SIZE))).to_bits(),
        // (Asked about, not peeked at: those of a message on screen are not let go of for others.)
        remote: showing.then(|| entry.doc.remote.iter().filter(|url| matches!(pictures.remote(url, frame), Some(Remote::Ready(_)))).count()),
        drawings: pictures.reads(),
    };
    let fresh = || Laid::new(width).showing_remote(showing).sender_dark(entry.doc.sender_dark).cut(entry.doc.cuts.clone());
    if entry.key == Some(key) {
        entry.next = None;
    } else if entry.laid.done && entry.key.is_some_and(|old| Key { remote: key.remote, drawings: key.drawings, ..old } == key) {
        // Only the pictures changed: what is shown stays until the new layout is whole.
        if entry.next.as_ref().is_none_or(|(next, _)| *next != key) {
            entry.next = Some((key, fresh()));
        }
    } else {
        entry.key = Some(key);
        entry.laid = fresh();
        entry.next = None;
    }
    let making = match &mut entry.next {
        Some((_, next)) => next,
        None => &mut entry.laid,
    };
    if !making.done {
        making.advance(&ctx, &entry.doc.blocks, Some(parts), &mut pictures, FRAME_BUDGET);
        if !making.done {
            // The rest follows in the next frames.
            ctx.request_repaint();
        }
    }
    if let Some((key, next)) = entry.next.take_if(|(_, next)| next.done) {
        (entry.key, entry.laid) = (Some(key), next);
    }
    drop(pictures);
    let painted = paint(ui, &entry.laid, t, remote_allowed, &entry.doc.remote, egui::Id::unique(("vietmail-look-body", id)));
    out.clicked_link_names = painted
        .clicked
        .as_ref()
        .and_then(|url| entry.doc.disguised_links.iter().find(|(u, _)| u == url).map(|(_, names)| names.clone()));
    out.clicked_link = painted.clicked;
    out.hovered_link = painted.hovered;
    out.stats = entry.laid.stats;
    out.done = entry.laid.done && entry.next.is_none();
    out
}

/// What the pointer is over that leads somewhere, or that has something to say.
struct Hover {
    /// Where a click leads.
    link: Option<Arc<str>>,
    /// What to say besides: where a picture that is not shown would have come from.
    note: Option<String>,
}

/// What [`paint`] saw of the pointer.
#[derive(Debug, Default)]
pub struct Painted {
    /// Where the layout's top left is.
    pub origin: egui::Pos2,
    /// The link clicked in this frame, or followed with the keyboard.
    pub clicked: Option<Arc<str>>,
    /// The link the pointer is over.
    pub hovered: Option<Arc<str>>,
}

/// Paint what is in view of a layout and follow the pointer over its links. `remote_allowed`:
/// the owner allowed the pictures on the web of this message, so the placeholders on screen of
/// those it may ask for (`offered`) are noted as wanted. (VietMail: MailCraft's
/// link-mismatch frames are left out, a click is returned rather than followed, and a picture
/// that could not be had is asked for again when it is clicked.)
pub fn paint(ui: &mut Ui, laid: &Laid, t: &Tokens, remote_allowed: bool, offered: &[Arc<str>], id: egui::Id) -> Painted {
    let (area, _) = ui.allocate_exact_size(vec2(laid.size.x.max(1.0), laid.size.y.max(1.0)), Sense::hover());
    let origin = area.min.to_vec2();
    let clip = ui.clip_rect();
    let ctx = ui.ctx().clone();
    // VietMail: the pointer is sensed over the part of the body that is in view (MailCraft senses
    // the whole clip rectangle); bodies one under the other each have theirs. A finger scrolls the
    // pane, so on a touch screen only taps are taken.
    let sense = if ui.input(|i| i.has_touch_screen()) { Sense::click() } else { Sense::click_and_drag() };
    let response = ui.interact(area.intersect(clip), id, sense);
    select::follow(ui, laid, origin, &response);
    let selected = select::of(&ctx, id);
    let followed = links::offer(ui, laid, origin, id);
    ctx.accesskit_node_builder(id, |node| {
        node.set_role(egui::accesskit::Role::Label);
        node.set_value(select::whole(laid, MAX_SPOKEN));
    });
    let painter = ui.painter().clone();
    // The second click of two selects a word: only the first follows a link.
    let single = response.clicked_by(egui::PointerButton::Primary) && !response.double_clicked() && !response.triple_clicked();
    let click = single.then(|| response.interact_pointer_pos()).flatten();
    let pointer = click.or(response.hover_pos());
    let mut hover = None;
    let mut over_text = false;
    let mut pictures = None;
    // What is left of the copies of pictures behind boxes this frame may paint.
    let mut copies_left = super::backdrop::MAX_FRAME_TILES;
    for item in &laid.items {
        let rect = item.rect.translate(origin);
        if !clip.intersects(rect) {
            continue;
        }
        let over = pointer.filter(|p| rect.contains(*p));
        match &item.kind {
            ItemKind::Fill { color, radius } => {
                painter.rect_filled(rect, *radius, *color);
            }
            ItemKind::Outline { color, width, radius } => {
                painter.rect_stroke(rect, *radius, Stroke::new(*width, *color), egui::StrokeKind::Inside);
            }
            ItemKind::Dashes { color, dotted } => dashes(&painter, rect, *color, *dotted),
            ItemKind::Bullet { depth, color } => bullet(&painter, rect, *depth, *color),
            ItemKind::Text(text) => {
                let galley = ctx.fonts_mut(|f| f.layout_job((*text.job).clone()));
                let at = pos2(rect.min.x + text.anchor, rect.min.y);
                over_text |= over.is_some();
                if let Some(link) = over.and_then(|p| link_under(text, &galley, p - at)) {
                    hover = Some(Hover { link: Some(link), note: None });
                }
                if let Some(halo) = text.halo {
                    // A thin edge round each letter over a picture (`TextItem::halo`).
                    for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0), (-0.7, -0.7), (0.7, -0.7), (-0.7, 0.7), (0.7, 0.7)] {
                        painter.galley_with_override_text_color(at + vec2(dx, dy), Arc::clone(&galley), halo);
                    }
                }
                painter.galley(at, Arc::clone(&galley), t.text);
                paint_link_underlines(&painter, at, &galley, &text.links);
                // Over the letters and thin, not under them: a message's text has colours of its own.
                let chars = usize::try_from(text.chars).unwrap_or(usize::MAX);
                if let Some(range) = selected.and_then(|s| select::within(s, item.seg, chars)) {
                    let tint = ui.visuals().selection.stroke.color.gamma_multiply(0.35);
                    for line in select::lines(&galley, range) {
                        painter.rect_filled(line.translate(at.to_vec2()), 0.0, tint);
                    }
                }
            }
            ItemKind::Picture(picture) => {
                let store = pictures.get_or_insert_with(|| Pictures::of(&ctx));
                let state = store.lock().unwrap_or_else(|e| e.into_inner()).texture(&ctx, &picture.data, rect.size());
                match state {
                    Picture::Ready(texture) => {
                        painter.image(texture.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                    }
                    Picture::Pending => {
                        painter.rect_stroke(rect, 2.0, Stroke::new(1.0, picture.paper.line(t)), egui::StrokeKind::Inside);
                    }
                    Picture::Failed => stand_in(&painter, rect, mailcraft_html::stand_in_label(&picture.alt).unwrap_or(""), picture.paper, t, false),
                }
                if over.is_some() && (picture.link.is_some() || !picture.alt.is_empty()) {
                    hover = Some(Hover { link: picture.link.clone(), note: (!picture.alt.is_empty()).then(|| picture.alt.clone()) });
                }
            }
            ItemKind::Backdrop(behind) => {
                let store = pictures.get_or_insert_with(|| Pictures::of(&ctx));
                let state = store.lock().unwrap_or_else(|e| e.into_inner()).texture(&ctx, &behind.data, behind.tile);
                match state {
                    Picture::Ready(texture) => {
                        let painted = super::backdrop::paint(&painter, rect, clip, behind, texture.id(), copies_left.max(16));
                        copies_left = copies_left.saturating_sub(painted);
                    }
                    Picture::Pending | Picture::Failed => {}
                }
            }
            ItemKind::Placeholder(placeholder) => {
                // What became of it, when it is one that was asked for: a picture that could not
                // be had is marked as such where it would have been, and says why when pointed at.
                let came = (remote_allowed && placeholder.remote).then(|| {
                    let store = pictures.get_or_insert_with(|| Pictures::of(&ctx));
                    let mut store = store.lock().unwrap_or_else(|e| e.into_inner());
                    let src = placeholder.src.trim();
                    let came = store.remote_peek(src).cloned();
                    // VietMail: one on screen that has not come is noted as wanted (the caller
                    // gets it); `want_remote` notes each address once, and never one that failed.
                    if came.is_none() && offered.iter().any(|o| o.as_ref() == src) {
                        store.want_remote(src);
                    }
                    came
                });
                let came = came.flatten();
                stand_in(&painter, rect, &placeholder.label, placeholder.paper, t, matches!(came, Some(Remote::Failed(_))));
                if over.is_some() && matches!(came, Some(Remote::Failed(_))) && placeholder.link.is_none() {
                    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                    if click.is_some() {
                        Pictures::of(&ctx).lock().unwrap_or_else(|e| e.into_inner()).forget_failure(placeholder.src.trim());
                    }
                }
                if over.is_some() {
                    hover = Some(Hover { link: placeholder.link.clone(), note: Some(placeholder_note(placeholder, remote_allowed, came.as_ref())) });
                }
            }
        }
    }
    let link = hover.as_ref().and_then(|hover| hover.link.clone()).filter(|url| may_follow(url));
    if response.dragged() || (over_text && link.is_none()) {
        ctx.set_cursor_icon(egui::CursorIcon::Text);
    } else if link.is_some() && response.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    menu(&response, laid, link.as_ref(), if remote_allowed { offered } else { &[] });
    if let Some(hover) = hover.filter(|_| !egui::Popup::is_any_open(&ctx) && !response.dragged()) {
        egui::Tooltip::always_open(ctx.clone(), ui.layer_id(), response.id.with("link"), egui::PopupAnchor::Pointer).gap(12.0).show(|ui| {
            ui.set_max_width(520.0);
            if let Some(note) = &hover.note {
                ui.label(clipped(note, TIP_NOTE).as_ref());
            }
            // A link is shown with where it really leads: the host it goes to, then the start of
            // its address, not a tracking address of a thousand characters over the message.
            if let Some(url) = &link {
                ui.label(link_tip(url));
            }
        });
    }
    let clicked = link.clone().filter(|_| click.is_some()).or(followed);
    Painted { origin: area.min, clicked, hovered: link }
}

/// Whether a link of a message leads somewhere the owner may be taken.
pub(super) fn may_follow(url: &str) -> bool {
    mailcraft_html::is_safe_url(url) && !mailcraft_html::is_embedded(url)
}

/// The right-click menu of a body: copying, and getting again those of its pictures on the web
/// (`offered`) that could not be had. `link` is the one under the pointer now.
fn menu(response: &egui::Response, laid: &Laid, link: Option<&Arc<str>>, offered: &[Arc<str>]) {
    let ctx = &response.ctx;
    let pointed = response.id.with("menu-link");
    if response.secondary_clicked() {
        ctx.data_mut(|d| d.insert_temp(pointed, link.cloned()));
    }
    response.context_menu(|ui| {
        if ui.add_enabled(select::of(ctx, response.id).is_some(), egui::Button::new("Sao chép")).clicked() {
            select::copy(ctx, laid, response.id);
        }
        if ui.button("Chọn tất cả").clicked() {
            select::all(ctx, response.id);
            response.request_focus();
        }
        if let Some(link) = ctx.data(|d| d.get_temp::<Option<Arc<str>>>(pointed)).flatten()
            && ui.button("Sao chép địa chỉ liên kết").clicked()
        {
            ctx.copy_text(link.to_string());
        }
        let pictures = Pictures::of(ctx);
        let mut pictures = pictures.lock().unwrap_or_else(|e| e.into_inner());
        if offered.iter().any(|url| matches!(pictures.remote_peek(url), Some(Remote::Failed(_))))
            && ui.button("Tải lại ảnh bị lỗi").clicked()
        {
            for url in offered {
                pictures.forget_failure(url);
            }
        }
    });
}

/// About how much of a body's text a screen reader is given, in bytes: it is put together again in
/// every frame while there is one.
const MAX_SPOKEN: usize = 50_000;

/// The most characters of a link's address, and of a picture's description, that a tip shows.
const TIP_ADDRESS: usize = 100;
const TIP_NOTE: usize = 200;

/// `text` cut to `max` characters, with an ellipsis when something was left out.
fn clipped(text: &str, max: usize) -> std::borrow::Cow<'_, str> {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", text.get(..at).unwrap_or_default()).into(),
        None => text.into(),
    }
}

/// What a link's tip says of where it leads. For a web address, first the host it goes to (the
/// host after an `@`, not the name before it: `https://bank.example@evil.example/` goes to
/// evil.example); then the address. Anything else (`mailto:`, `tel:`) is the address as it is.
/// Each line at most [`TIP_ADDRESS`] characters.
///
/// VietMail change: MailCraft reads the address with its `mailcraft-link` crate and writes an
/// international host in its `xn--` form; that crate is not vendored, so the host is read here
/// plainly and written as the message has it.
pub(super) fn link_tip(href: &str) -> String {
    let href = href.trim();
    let as_is = || clipped(href, TIP_ADDRESS).into_owned();
    let Some(host) = web_host(href) else { return as_is() };
    format!("Đi tới {}\n{}", clipped(&host, TIP_ADDRESS), as_is())
}

/// The host of an `http(s)` address, in lower case; `None` for anything else.
fn web_host(href: &str) -> Option<String> {
    let lower = href.to_ascii_lowercase();
    let rest = ["https://", "http://"].iter().find_map(|scheme| lower.strip_prefix(scheme))?;
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let host = if host.starts_with('[') {
        host.split_inclusive(']').next().unwrap_or_default()
    } else {
        host.split(':').next().unwrap_or_default()
    };
    (!host.is_empty()).then(|| host.to_string())
}

/// What is said of a picture that is not shown, and where it would come from. (VietMail: in
/// Vietnamese; the picture's address is always one the owner can allow.)
fn placeholder_note(placeholder: &PlaceholderItem, remote_allowed: bool, came: Option<&Remote>) -> String {
    let why = if !placeholder.remote || !images::is_remote(&placeholder.src) {
        "Ảnh này không có trong thư, hoặc không hiển thị được.".to_string()
    } else {
        match (remote_allowed, came) {
            (false, _) => "Ảnh này nằm trên web. Ảnh chỉ được tải khi bạn cho phép.".to_string(),
            (true, Some(Remote::Failed(why))) => format!("Không tải được ảnh này: {why}. {}", if placeholder.link.is_none() { "Bấm để tải lại." } else { "Bấm chuột phải để tải lại." }),
            (true, Some(Remote::Ready(_))) => "Đã tải ảnh này nhưng không hiển thị được.".to_string(),
            (true, None) => "Ảnh đang được tải, hoặc đã bị bỏ qua: mỗi thư chỉ tải một số ảnh nhất định.".to_string(),
        }
    };
    let src: String = placeholder.src.chars().take(200).collect();
    format!("{why}\n{src}")
}

/// The character of a laid-out text under a point (from the text's origin), when there is one:
/// not the nearest one, as for a cursor, but the one the point is on.
pub(crate) fn char_at(galley: &egui::Galley, point: egui::Vec2) -> Option<usize> {
    let mut index = 0usize;
    for row in &galley.rows {
        let rect = row.rect();
        if point.y >= rect.min.y && point.y < rect.max.y {
            let x = point.x - rect.min.x;
            return row.row.glyphs.iter().position(|g| x >= g.pos.x && x < g.pos.x + g.advance_width).map(|i| index + i);
        }
        index += row.row.glyphs.len() + usize::from(row.ends_with_newline);
    }
    None
}

/// Draw each link just below its glyphs' baseline. egui's underline follows the bottom of
/// the line box, which includes the extra spacing of a message's line height.
pub(super) fn paint_link_underlines(painter: &egui::Painter, at: egui::Pos2, galley: &egui::Galley, links: &[TextLink]) {
    let mut links = links.iter().peekable();
    let mut row_start = 0;
    for row in &galley.rows {
        if links.peek().is_none() {
            break;
        }
        let row_end = row_start + row.glyphs.len();
        let origin = at + row.pos.to_vec2();
        let visible = painter.clip_rect().intersects(row.rect().translate(at.to_vec2()));
        while let Some(link) = links.peek().filter(|link| link.range.start < row_end) {
            let from = link.range.start.saturating_sub(row_start);
            let to = link.range.end.min(row_end).saturating_sub(row_start);
            if visible
                && link.underlined
                && let Some(glyphs) = row.glyphs.get(from..to)
                && let (Some(first), Some(last)) = (glyphs.first(), glyphs.last())
            {
                let y = glyphs.iter().map(|g| g.pos.y + (g.font_face_height * 0.10).max(1.0)).fold(0.0, f32::max);
                painter.line_segment([origin + vec2(first.pos.x, y), origin + vec2(last.max_x(), y)], Stroke::new(1.0, link.ink));
            }
            if link.range.end > row_end {
                break;
            }
            links.next();
        }
        row_start = row_end + usize::from(row.ends_with_newline);
    }
}

/// The link of a laid-out text that a point (from the text's origin) is on.
pub fn link_under(text: &TextItem, galley: &egui::Galley, point: egui::Vec2) -> Option<Arc<str>> {
    let index = char_at(galley, point)?;
    text.links.iter().find(|link| link.range.contains(&index)).map(|link| Arc::clone(&link.url))
}

/// A list bullet: a disc, a ring or a square by the depth of the list, as in a browser.
fn bullet(painter: &egui::Painter, rect: Rect, depth: u8, color: Color32) {
    let r = rect.width() / 2.0;
    match depth % 3 {
        0 => {
            painter.circle_filled(rect.center(), r, color);
        }
        1 => {
            painter.circle_stroke(rect.center(), r - 0.5, Stroke::new(1.0, color));
        }
        _ => {
            painter.rect_filled(rect.shrink(0.5), 0.0, color);
        }
    }
}

/// Whether a stand-in at `rect` writes its words: wrapped, when it is taller than a chip; else
/// beside its mark, when there is room for them.
pub(super) fn says_words(rect: Rect) -> bool {
    rect.height() > super::layout::CHIP_HEIGHT + 0.5 || (rect.width() > 40.0 && rect.height() >= 20.0)
}

/// What stands where a picture is not shown: a quiet frame with a small picture mark and the
/// picture's description, when it has one. For one that was asked for and could not be had
/// (`failed`) the mark is struck through, in the colour of a warning.
fn stand_in(painter: &egui::Painter, rect: Rect, label: &str, paper: Paper, t: &Tokens, failed: bool) {
    let ink = Paper { fill: paper.shade(t), own: paper.own, asked: None, picture: false }.text(t, true);
    let line = paper.line(t);
    painter.rect(rect, 4.0, paper.shade(t), Stroke::new(1.0, line), egui::StrokeKind::Inside);
    // The mark: a frame, a hill and a sun, drawn here (no artwork is taken from anywhere).
    let mark = Rect::from_center_size(pos2(rect.min.x + 12.0, rect.min.y + 12.0), vec2(12.0, 10.0));
    if rect.width() >= 20.0 && rect.height() >= 20.0 {
        painter.rect_stroke(mark, 1.5, Stroke::new(1.0, ink), egui::StrokeKind::Inside);
        painter.circle_filled(pos2(mark.max.x - 3.5, mark.min.y + 3.5), 1.2, ink);
        let hill = vec![pos2(mark.min.x + 1.5, mark.max.y - 1.5), pos2(mark.min.x + 4.5, mark.min.y + 4.5), pos2(mark.min.x + 8.0, mark.max.y - 1.5)];
        painter.add(egui::Shape::line(hill, Stroke::new(1.0, ink)));
        if failed {
            // Corner to corner and a little past, over a gap in the paper's own colour so that
            // the stroke is told from the frame it crosses.
            let (from, to) = (pos2(mark.min.x - 1.5, mark.max.y + 1.5), pos2(mark.max.x + 1.5, mark.min.y - 1.5));
            painter.line_segment([from, to], Stroke::new(3.5, paper.shade(t)));
            painter.line_segment([from, to], Stroke::new(1.6, t.orange));
        }
    }
    if label.is_empty() || !says_words(rect) {
        return;
    }
    if rect.height() > super::layout::CHIP_HEIGHT + 0.5 {
        // Wrapped, as it was laid out (`picture_tile`).
        let (left, top, wrap) = super::layout::stand_in_words(rect.width());
        let galley = painter.layout(label.to_string(), regular(super::layout::CHIP_FONT), ink, wrap);
        painter.with_clip_rect(rect).galley(pos2(rect.min.x + left, rect.min.y + top), galley, ink);
    } else {
        paint_clipped(painter, pos2(rect.min.x + 23.0, rect.min.y + 12.0), rect.width() - 28.0, label, regular(11.5), ink);
    }
}

/// A dashed or dotted line along the long side of a thin `rect`, centred in it.
fn dashes(painter: &egui::Painter, rect: Rect, color: Color32, dotted: bool) {
    let horizontal = rect.width() >= rect.height();
    let width = if horizontal { rect.height() } else { rect.width() }.max(1.0);
    let (from, to) = if horizontal {
        (pos2(rect.min.x, rect.center().y), pos2(rect.max.x, rect.center().y))
    } else {
        (pos2(rect.center().x, rect.min.y), pos2(rect.center().x, rect.max.y))
    };
    let (dash, gap) = if dotted { (width, width * 1.5) } else { (width * 3.0, width * 2.0) };
    painter.add(egui::Shape::dashed_line(&[from, to], Stroke::new(width, color), dash, gap));
}
