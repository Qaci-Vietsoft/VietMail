// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Ported to VietMail from MailCraft crates/ui-egui/src/reading/tests.rs; changes for VietMail noted inline.
//! The reading pane's layout on the corpus of `mailcraft-html`: every message laid out in both
//! themes and at every width, what is shown of pictures and what is not, tables, quotes, links.
//!
//! VietMail: laid out without MailCraft's `MailApp` (a message is its HTML and the [`Parts`] its
//! `cid:` pictures are found in); the tests that need the app (windows, menus, selection, the
//! light page, zoom) are not ported. Positions that depend on the fonts' widths are checked more
//! loosely than MailCraft does: VietMail draws with its own fonts.

use std::collections::BTreeMap;
use std::sync::Arc;

use eframe::egui::{self, Color32};
use mailcraft_html::Span;
use mailcraft_html::corpus::{self, PictureKind};

use super::colors::{MIN_CONTRAST, contrast};
use super::images::{Parts, Pictures};
use super::layout::{Item, ItemKind, Laid, PIECE_CHARS, pieces};
use super::test_pictures::{gif, jpeg, png};
use super::theme::Tokens;
use super::view::{Body, Doc, FRAME_BUDGET};

// ---- the corpus ----

/// The bytes of a picture the corpus refers to.
fn picture(kind: PictureKind, w: u32, h: u32) -> Vec<u8> {
    match kind {
        PictureKind::Png => png(w, h),
        PictureKind::Jpeg => jpeg(w, h),
        PictureKind::Gif => gif(w, h),
        PictureKind::Damaged => b"\x89PNG\r\n\x1a\nthis was a picture once, before the capture tool had its way with it".to_vec(),
    }
}

/// The parts a message has: the corpus pictures its HTML refers to (VietMail: by content id, as
/// `MessageView::inline_images` has them).
fn parts_of(html: &str) -> Parts {
    let mut map: BTreeMap<String, Arc<[u8]>> = BTreeMap::new();
    for (id, kind, w, h) in corpus::PICTURES {
        if html.contains(&format!("cid:{id}")) {
            map.insert(id.to_string(), Arc::from(picture(kind, w, h)));
        }
    }
    Parts::new(&map)
}

/// Every message of the corpus as (name, body, parts): the ordinary ones, the plain-text thread,
/// the hostile ones and the newsletters a mailing builder writes.
fn corpus_messages() -> Vec<(String, Body, Parts)> {
    let mut out: Vec<(String, Body, Parts)> = corpus::messages()
        .into_iter()
        .map(|(name, html)| (name.to_string(), Body::html(html, Some(Arc::from(mailcraft_html::to_text(html)))), parts_of(html)))
        .collect();
    out.push(("plain thread".to_string(), Body::plain(corpus::PLAIN_THREAD), Parts::default()));
    for (name, html) in corpus::hostile().into_iter().chain(corpus::realistic_newsletters()) {
        let parts = parts_of(&html);
        out.push((name.to_string(), Body::html(html, None), parts));
    }
    out
}

fn corpus_message(name: &str) -> (Body, Parts) {
    corpus_messages()
        .into_iter()
        .find(|(n, _, _)| n == name)
        .map(|(_, body, parts)| (body, parts))
        .unwrap_or_else(|| panic!("no {name} in the corpus"))
}

/// Every HTML file of the corpus folder, by file name. (VietMail: read from
/// `crates/mailcraft-html/corpus/`, the files the constants above are made of, and any others.)
fn corpus_files() -> Vec<(String, Body)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../mailcraft-html/corpus");
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let body = if name.ends_with(".html") { Body::html(text, None) } else { Body::plain(text) };
        out.push((name, body));
    }
    assert!(out.len() >= 20, "{} files in {}", out.len(), dir.display());
    out
}

// ---- laying out without a window ----

/// Run `f` inside a frame of a context that has the interface's fonts and theme.
pub(super) fn in_frame<R>(dark: bool, f: impl FnOnce(&egui::Context) -> R) -> R {
    let ctx = egui::Context::default();
    crate::theme::install(&ctx, dark);
    ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
    let mut out = None;
    let mut f = Some(f);
    ctx.run_ui(egui::RawInput::default(), |ui| {
        if let Some(f) = f.take() {
            out = Some(f(ui.ctx()));
        }
    })
    .textures_delta
    .clear();
    out.unwrap()
}

/// A body laid out to the end at `width`.
fn lay_out(ctx: &egui::Context, body: &Body, parts: &Parts, width: f32) -> Laid {
    let doc = Doc::of(body, parts);
    let pictures = Pictures::of(ctx);
    let mut pictures = pictures.lock().unwrap();
    let mut laid = Laid::new(width).cut(doc.cuts.clone());
    laid.advance(ctx, &doc.blocks, Some(parts), &mut pictures, usize::MAX);
    assert!(laid.done);
    laid
}

fn html(text: &str) -> Body {
    Body::html(text, None)
}

fn lay_out_html(ctx: &egui::Context, text: &str, width: f32) -> Laid {
    lay_out(ctx, &html(text), &parts_of(text), width)
}

/// The text of a laid-out piece.
fn text_of(item: &Item) -> &str {
    match &item.kind {
        ItemKind::Text(text) => &text.job.text,
        _ => "",
    }
}

fn find<'a>(laid: &'a Laid, start: &str) -> &'a Item {
    laid.items.iter().find(|i| text_of(i).starts_with(start)).unwrap_or_else(|| panic!("no text starts with {start:?}"))
}

fn find_exact<'a>(laid: &'a Laid, text: &str) -> &'a Item {
    laid.items.iter().find(|i| text_of(i) == text).unwrap_or_else(|| panic!("no text is {text:?}"))
}

fn shown_pictures(laid: &Laid) -> Vec<&Item> {
    laid.items.iter().filter(|i| matches!(i.kind, ItemKind::Picture(_))).collect()
}

fn stand_ins(laid: &Laid) -> Vec<(&str, bool)> {
    laid.items
        .iter()
        .filter_map(|i| match &i.kind {
            ItemKind::Placeholder(p) => Some((p.label.as_str(), p.remote)),
            _ => None,
        })
        .collect()
}

/// How many quote bars run past the middle of an item.
fn bars_beside(laid: &Laid, item: &Item) -> usize {
    let y = item.rect.center().y;
    laid.items
        .iter()
        .filter(|i| {
            matches!(i.kind, ItemKind::Fill { .. })
                && (i.rect.width() - 2.0).abs() < 0.01
                && i.rect.min.y <= y
                && y <= i.rect.max.y
                && i.rect.max.x <= item.rect.min.x
        })
        .count()
}

/// What every layout must be: finished, finite, inside its own size, with every text readable.
fn check(laid: &Laid, t: &Tokens, what: &str) {
    assert!(laid.done, "{what}");
    assert!(laid.size.x.is_finite() && laid.size.y.is_finite() && laid.size.x >= laid.width() && laid.size.y >= 0.0, "{what}: {:?}", laid.size);
    for item in &laid.items {
        let r = item.rect;
        assert!(r.min.x.is_finite() && r.min.y.is_finite() && r.max.x.is_finite() && r.max.y.is_finite(), "{what}: {item:?}");
        assert!(r.width() >= 0.0 && r.height() >= 0.0, "{what}: an item inside out: {item:?}");
        assert!(
            r.min.y >= -0.5 && r.max.y <= laid.size.y + 0.5 && r.max.x <= laid.size.x + 0.5,
            "{what}: an item outside the message ({:?}): {item:?}",
            laid.size
        );
        if let ItemKind::Text(text) = &item.kind {
            assert!(!text.job.text.is_empty(), "{what}: empty text");
            for section in &text.job.sections {
                let paper = if section.format.background == Color32::TRANSPARENT { text.paper } else { section.format.background };
                let ratio = contrast(section.format.color, paper);
                let shown = text.job.text.get(section.byte_range.start.0..section.byte_range.end.0).unwrap_or("");
                assert!(
                    ratio >= MIN_CONTRAST - 0.01,
                    "{what}: {:?} on {paper:?} ({ratio:.2}) in the {} theme: {shown:?}",
                    section.format.color,
                    if t.dark { "dark" } else { "light" }
                );
                assert!(
                    (9.0..=f32::from(mailcraft_html::MAX_FONT_PX)).contains(&section.format.font_id.size),
                    "{what}: text of size {}",
                    section.format.font_id.size
                );
            }
        }
    }
}

#[test]
fn the_whole_corpus_lays_out_in_both_themes_at_every_width() {
    let messages = corpus_messages();
    for dark in [false, true] {
        in_frame(dark, |ctx| {
            let t = Tokens::get(ctx);
            assert_eq!(t.dark, dark);
            for (name, body, parts) in &messages {
                // VietMail: 400 and 900 too, a narrow and a wide reading pane.
                for width in [900.0, 400.0, 180.0, 1.0] {
                    let laid = lay_out(ctx, body, parts, width);
                    check(&laid, &t, &format!("{name} at {width}"));
                    assert!(!laid.items.is_empty() && laid.size.y > 10.0, "{name} at {width}: nothing was laid out");
                }
            }
        });
    }
}

/// VietMail: the files of the corpus folder as they are (no pictures attached), at a narrow and a
/// wide pane: none panics and each comes to something.
#[test]
fn every_corpus_file_lays_out_at_400_and_900() {
    in_frame(false, |ctx| {
        let t = Tokens::get(ctx);
        for (name, body) in corpus_files() {
            for width in [400.0, 900.0] {
                let laid = lay_out(ctx, &body, &Parts::default(), width);
                check(&laid, &t, &format!("{name} at {width}"));
                assert!(!laid.items.is_empty(), "{name} at {width}: nothing was laid out");
            }
        }
    });
}

#[test]
fn remote_pictures_are_stand_ins_and_nothing_is_looked_at_for_them() {
    for dark in [false, true] {
        in_frame(dark, |ctx| {
            for name in ["newsletter", "built newsletter", "remote", "many pictures", "calendar notice", "receipt"] {
                let (body, parts) = corpus_message(name);
                assert!(parts.is_empty(), "{name}");
                let laid = lay_out(ctx, &body, &parts, 820.0);
                // (The hostile one has a picture written into it, which is shown.)
                let written = usize::from(name == "remote");
                assert_eq!(laid.stats.pictures, written, "{name}");
                assert_eq!(shown_pictures(&laid).len(), written, "{name}");
            }
            let (body, parts) = corpus_message("newsletter");
            let newsletter = lay_out(ctx, &body, &parts, 820.0);
            assert_eq!((newsletter.stats.placeholders, newsletter.stats.remote), (8, 8));
            assert!(stand_ins(&newsletter).contains(&("Two walkers on a ridge at first light", true)));
            let (body, parts) = corpus_message("built newsletter");
            let built = lay_out(ctx, &body, &parts, 820.0);
            assert_eq!((built.stats.placeholders, built.stats.remote), (9, 9));
            assert!(built.stats.texts >= 8, "{:?}", built.stats);
            // Eight pictures survive the parser; one of them is `cid:` with nothing attached.
            let (body, parts) = corpus_message("remote");
            let remote = lay_out(ctx, &body, &parts, 820.0);
            assert_eq!((remote.stats.placeholders, remote.stats.remote), (8, 7));
            assert!(stand_ins(&remote).contains(&("missing part", false)));
            // No picture on the web was asked for: nothing here asks for one.
            assert!(Pictures::of(ctx).lock().unwrap().wanted_remote().is_empty());
        });
    }
}

#[test]
fn pictures_of_the_message_are_shown_where_they_belong() {
    in_frame(false, |ctx| {
        let (body, parts) = corpus_message("screenshots");
        assert!(!parts.is_empty());
        let laid = lay_out(ctx, &body, &parts, 820.0);
        // The two screenshots and the small marks are shown; the damaged one and the one never
        // attached are stand-ins that are not on the web.
        assert!(laid.stats.pictures >= 2, "{:?}", laid.stats);
        assert_eq!(laid.stats.remote, 0, "{:?}", laid.stats);
        assert!(stand_ins(&laid).iter().all(|(_, remote)| !remote));
        // No picture is wider than the room.
        assert!(shown_pictures(&laid).iter().all(|p| p.rect.max.x <= 820.5));
    });
}

/// VietMail: a table that only lays things out (no `border`) draws no lines; a data table with
/// `border="1"` does.
#[test]
fn a_layout_table_draws_no_lines_and_a_bordered_table_does() {
    let lines = |laid: &Laid| {
        laid.items
            .iter()
            .filter(|i| match i.kind {
                ItemKind::Outline { .. } | ItemKind::Dashes { .. } => true,
                ItemKind::Fill { .. } => i.rect.width() <= 2.5 || i.rect.height() <= 2.5,
                _ => false,
            })
            .count()
    };
    in_frame(false, |ctx| {
        let layout = lay_out_html(
            ctx,
            "<table><tr><td>Left words in a column</td><td>Right words in a column</td></tr>\
             <tr><td>More on the left</td><td>More on the right</td></tr></table>",
            700.0,
        );
        assert_eq!(lines(&layout), 0, "{:#?}", layout.items);
        let (left, right) = (find(&layout, "Left words"), find(&layout, "Right words"));
        assert!((left.rect.min.y - right.rect.min.y).abs() < 0.5 && left.rect.max.x <= right.rect.min.x);
        let data =
            lay_out_html(ctx, "<table border=\"1\"><tr><td>A1</td><td>B1</td></tr><tr><td>A2</td><td>B2</td></tr></table>", 700.0);
        assert!(lines(&data) > 0, "{:#?}", data.items);
        assert_eq!(data.stats.tables, 1);
    });
}

/// VietMail: a newsletter's 600-pixel column is in the middle of a wider pane, whether the table
/// centres itself (`align="center"`) or a box does (`margin: 0 auto`).
#[test]
fn a_centred_column_is_in_the_middle_of_a_wider_pane() {
    let beige = Color32::from_rgb(0xf5, 0xf0, 0xe1);
    let column = |laid: &Laid| {
        laid.items
            .iter()
            .find(|i| matches!(i.kind, ItemKind::Fill { color, .. } if color == beige) && (i.rect.width() - 600.0).abs() < 1.0)
            .map(|i| i.rect)
    };
    in_frame(false, |ctx| {
        for source in [
            "<table width=\"600\" align=\"center\" bgcolor=\"#f5f0e1\"><tr><td>In the column</td></tr></table>",
            "<center><table width=\"600\" bgcolor=\"#f5f0e1\"><tr><td>In the column</td></tr></table></center>",
            "<table width=\"600\" style=\"margin:0 auto;background:#f5f0e1\"><tr><td>In the column</td></tr></table>",
            "<div style=\"max-width:600px;margin:0 auto;background:#f5f0e1\"><p>In the column</p></div>",
        ] {
            for width in [900.0, 1200.0] {
                let laid = lay_out_html(ctx, source, width);
                let rect = column(&laid).unwrap_or_else(|| panic!("no 600 column at {width} in {source}: {:#?}", laid.items));
                assert!((rect.center().x - width / 2.0).abs() < 1.0, "{source} at {width}: {rect:?}");
                assert!(rect.contains(find(&laid, "In the column").rect.center()));
            }
        }
    });
}

#[test]
fn a_data_table_keeps_its_columns_and_a_layout_table_gives_way() {
    in_frame(false, |ctx| {
        let (receipt, parts) = corpus_message("receipt");
        let wide = lay_out(ctx, &receipt, &parts, 820.0);
        // The amounts stand in one column, right-aligned, a row each.
        let amounts: Vec<&Item> = ["29.00", "83.20", "4.95", "79.83"].iter().map(|a| find_exact(&wide, a)).collect();
        assert!(amounts.windows(2).all(|w| (w[0].rect.max.x - w[1].rect.max.x).abs() < 0.5 && w[0].rect.max.y <= w[1].rect.min.y));
        // The header row reads across.
        let (item, qty, total) = (find_exact(&wide, "Item"), find_exact(&wide, "Qty"), find_exact(&wide, "Total"));
        assert!(item.rect.min.y == qty.rect.min.y && qty.rect.min.y == total.rect.min.y && item.rect.max.x <= qty.rect.min.x);
        assert_eq!((wide.stats.stacked, wide.size.x), (0, 820.0));
        // Far too little room: it keeps its columns, and the message is wider than the pane (which scrolls).
        let narrow = lay_out(ctx, &receipt, &parts, 150.0);
        let (qty, price) = (find_exact(&narrow, "Qty"), find_exact(&narrow, "Price"));
        assert!(qty.rect.min.y == price.rect.min.y && qty.rect.max.x <= price.rect.min.x);
        assert!(narrow.size.x > 160.0 && narrow.stats.stacked == 0, "{:?}", narrow.size);

        let (news, parts) = corpus_message("newsletter");
        let wide = lay_out(ctx, &news, &parts, 820.0);
        // The white column is 600 wide and in the middle of the page colour.
        let column = wide
            .items
            .iter()
            .find(|i| matches!(i.kind, ItemKind::Fill { color, .. } if color == Color32::WHITE) && (i.rect.width() - 600.0).abs() < 0.5);
        assert!(column.is_some_and(|c| (c.rect.center().x - 410.0).abs() < 1.0), "{column:?}");
        // The two products stand side by side there...
        let (a, b) = (find(&wide, "Merino crew"), find(&wide, "Ridge boot"));
        assert!((a.rect.min.y - b.rect.min.y).abs() < 0.5 && a.rect.max.x <= b.rect.min.x);
        assert_eq!((wide.stats.stacked, wide.size.x), (0, 820.0));
        // ...and one under the other where there is no room for two columns; nothing sticks out.
        let narrow = lay_out(ctx, &news, &parts, 200.0);
        let (a, b) = (find(&narrow, "Merino crew"), find(&narrow, "Ridge boot"));
        assert!(a.rect.max.y <= b.rect.min.y && narrow.stats.stacked >= 1);
        assert_eq!(narrow.size.x, 200.0);
        // The button is as wide as its words, and in the middle.
        let button = find(&wide, "See the members' weekend");
        assert!(button.rect.width() < 260.0 && (button.rect.center().x - 410.0).abs() < 1.0, "{:?}", button.rect);
    });
}

#[test]
fn quoted_text_has_a_bar_for_every_level() {
    in_frame(false, |ctx| {
        let (gmail, parts) = corpus_message("gmail reply");
        let gmail = lay_out(ctx, &gmail, &parts, 700.0);
        for (start, level) in [("Hi Priya", 0), ("Morning Kofi", 1), ("Priya, here are my notes", 2), ("How did the call go?", 3)] {
            let item = find(&gmail, start);
            assert_eq!(bars_beside(&gmail, item), level, "{start}");
            assert!(item.rect.min.x >= level as f32 * 14.0, "{start}");
        }
        let (plain, parts) = corpus_message("plain thread");
        let plain = lay_out(ctx, &plain, &parts, 700.0);
        for (start, level) in [("Hi all", 0), ("Thanks Jorge", 1), ("rc2 is up", 2), ("On Fri, 9 Oct", 3), ("Agreed.", 0)] {
            assert_eq!(bars_beside(&plain, find(&plain, start)), level, "{start}");
        }
        // Quoting past what gets a bar still lays out, and stays inside the pane.
        let (deep, parts) = corpus_message("deep quotes");
        let deep = lay_out(ctx, &deep, &parts, 300.0);
        assert!(deep.size.x <= 300.5);
    });
}

#[test]
fn a_long_message_is_laid_out_a_part_per_frame() {
    in_frame(false, |ctx| {
        let text: String = (0..2_000)
            .map(|i| format!("Paragraph {i} of a very long message, with enough words in it to fill a line or two of the pane.\n\n"))
            .collect();
        let body = Body::plain(text);
        let parts = Parts::default();
        let doc = Doc::of(&body, &parts);
        let pictures = Pictures::of(ctx);
        let mut pictures = pictures.lock().unwrap();
        let mut laid = Laid::new(700.0);
        let mut heights = Vec::new();
        while !laid.done {
            laid.advance(ctx, &doc.blocks, Some(&parts), &mut pictures, FRAME_BUDGET);
            heights.push(laid.size.y);
            assert!(heights.len() < 1_000);
        }
        // Several frames, each adding to the bottom; the top is there after the first.
        assert!(heights.len() >= 3 && heights.windows(2).all(|w| w[0] < w[1]), "{heights:?}");
        assert!(heights[0] > 2_000.0);
        drop(pictures);
        // It comes to the same as laying it out in one go.
        let whole = lay_out(ctx, &body, &parts, 700.0);
        assert_eq!((laid.items.len(), laid.size, laid.stats), (whole.items.len(), whole.size, whole.stats));
        assert!(laid.items.iter().zip(&whole.items).all(|(a, b)| a.rect == b.rect));

        // One paragraph that is a whole message: cut into pieces, a few of them per frame.
        let huge = Body::plain("word ".repeat(120_000));
        let doc = Doc::of(&huge, &parts);
        assert!(doc.blocks.len() > 100 && doc.blocks.iter().all(|b| b.text().len() <= PIECE_CHARS * 2 + 8), "{} blocks", doc.blocks.len());
        assert_eq!(doc.blocks.iter().map(|b| b.text().split_whitespace().count()).sum::<usize>(), 120_000);
        let pictures = Pictures::of(ctx);
        let mut pictures = pictures.lock().unwrap();
        let mut laid = Laid::new(700.0);
        laid.advance(ctx, &doc.blocks, Some(&parts), &mut pictures, FRAME_BUDGET);
        assert!(!laid.done && laid.size.y > 1_000.0);
        for item in &laid.items {
            assert!(text_of(item).len() <= PIECE_CHARS * 2 + 8);
        }
    });
}

#[test]
fn long_text_is_cut_into_pieces_at_white_space() {
    assert_eq!(pieces(&[Span::plain("short")]), [vec![Span::plain("short")]]);
    let cut = pieces(&[Span::plain("word ".repeat(3_000).trim_end())]);
    assert!(cut.len() >= 3);
    for piece in &cut {
        let text: String = piece.iter().map(|s| s.text.as_str()).collect();
        assert!(text.chars().count() <= PIECE_CHARS + 8 && !text.starts_with(' ') && !text.ends_with(' '), "{:?}", text.get(..40));
    }
    // Nothing but the white space at the cuts is lost.
    let words: usize = cut.iter().flatten().map(|s| s.text.split_whitespace().count()).sum();
    assert_eq!(words, 3_000);
    // Text with no white space is cut anyway, and none of it is lost.
    let cut = pieces(&[Span::plain("W".repeat(30_000))]);
    assert!(cut.len() >= 3 && cut.iter().flatten().map(|s| s.text.len()).sum::<usize>() == 30_000);
    // Formatting goes with the text, across cuts and across spans.
    let bold = Span { bold: true, ..Span::plain("b ".repeat(5_000)) };
    let cut = pieces(&[Span::plain("a "), bold, Span::linked("end", "https://example.org")]);
    assert!(cut.iter().flatten().filter(|s| s.bold).count() >= 2);
    assert!(cut.last().and_then(|p| p.last()).is_some_and(|s| s.link.is_some() && s.text == "end"));
    // Characters of every width (VietMail: and Vietnamese with its marks).
    let cut = pieces(&[Span::plain("é ".repeat(10_000)), Span::plain("\u{1f980}".repeat(10_000)), Span::plain("Tiếng Việt ".repeat(2_000))]);
    assert_eq!(cut.iter().flatten().map(|s| s.text.chars().filter(|c| !c.is_whitespace()).count()).sum::<usize>(), 20_000 + 2_000 * 9);
    assert!(pieces(&[]).iter().all(|p| p.is_empty()));
}

#[test]
fn a_link_is_under_the_pointer_only_where_its_text_is() {
    in_frame(false, |ctx| {
        let laid = lay_out_html(
            ctx,
            "<p>Some words and then <a href=\"https://example.org/there\">a link to follow</a> and more.</p>\
             <p align=center><a href=\"mailto:ada@example.org\">centred</a></p><p align=right>no link <b>here</b></p>",
            600.0,
        );
        for start in ["Some words", "centred", "no link"] {
            let item = find(&laid, start);
            let ItemKind::Text(text) = &item.kind else { panic!() };
            let galley = ctx.fonts_mut(|f| f.layout_job((*text.job).clone()));
            let mut index = 0;
            for row in &galley.rows {
                for (i, glyph) in row.row.glyphs.iter().enumerate() {
                    let point = egui::vec2(row.pos.x + glyph.pos.x + glyph.advance_width / 2.0, row.pos.y + row.row.size.y / 2.0);
                    let wanted = text.links.iter().find(|link| link.range.contains(&(index + i))).map(|link| link.url.clone());
                    assert_eq!(super::view::link_under(text, &galley, point), wanted, "{start}: character {}", index + i);
                }
                index += row.row.glyphs.len() + usize::from(row.ends_with_newline);
                // Beside the line and under the text there is nothing, however near a link is.
                let beside = egui::vec2(row.rect().max.x + 30.0, row.pos.y + row.row.size.y / 2.0);
                assert_eq!(super::view::link_under(text, &galley, beside), None, "{start}");
            }
            assert_eq!(super::view::link_under(text, &galley, egui::vec2(galley.rect.center().x, galley.rect.max.y + 40.0)), None);
        }
        let ItemKind::Text(text) = &find(&laid, "Some words").kind else { panic!() };
        assert_eq!(text.links.iter().map(|link| (link.range.clone(), &*link.url)).collect::<Vec<_>>(), [(20..36, "https://example.org/there")]);
    });
}

/// Tall HTML line spacing leaves each wrapped link underline next to its own glyphs.
#[test]
fn link_underlines_follow_the_baseline_of_each_wrapped_row() {
    in_frame(false, |ctx| {
        let laid = lay_out_html(
            ctx,
            "<p style='line-height:2.5' align='center'>Préface <a href='https://example.org'>a link that wraps across several lines</a> fin</p>",
            140.0,
        );
        let ItemKind::Text(text) = &find(&laid, "Préface").kind else { panic!() };
        let link = text.links.first().unwrap();
        let galley = ctx.fonts_mut(|f| f.layout_job((*text.job).clone()));
        assert!(text.job.sections.iter().all(|section| section.format.underline.is_empty()));
        let layer = egui::LayerId::new(egui::Order::Middle, egui::Id::unique("link underlines"));
        let at = egui::pos2(200.0, 50.0);
        super::view::paint_link_underlines(&ctx.layer_painter(layer), at, &galley, &text.links);
        ctx.graphics(|graphics| {
            let mut lines = graphics.get(layer).unwrap().all_entries();
            assert!(lines.len() > 1, "the link should wrap");
            let mut index = 0;
            for row in &galley.rows {
                let glyphs: Vec<_> = row.glyphs.iter().enumerate().filter(|(i, _)| link.range.contains(&(index + i))).map(|(_, g)| g).collect();
                if let (Some(first), Some(last)) = (glyphs.first(), glyphs.last()) {
                    let egui::Shape::LineSegment { points: [from, to], stroke } = &lines.next().unwrap().shape else { panic!() };
                    let baseline = at.y + row.pos.y + first.pos.y;
                    assert!((baseline + 1.0..=baseline + 2.5).contains(&from.y));
                    assert_eq!((from.x, to.x), (at.x + row.pos.x + first.pos.x, at.x + row.pos.x + last.max_x()));
                    assert_eq!(from.y, to.y);
                    assert_eq!(stroke.color, link.ink);
                }
                index += row.glyphs.len() + usize::from(row.ends_with_newline);
            }
            assert_eq!(lines.len(), 0);
        });
    });
}

#[test]
fn html_that_shows_nothing_falls_back_to_the_text() {
    let text = |doc: &Doc| doc.blocks.iter().map(|b| b.text()).collect::<Vec<_>>().join("|");
    let parts = Parts::default();
    let with_text = |html: &str| Body::html(html, Some(Arc::from("The text part.")));
    // Only a picture on the web and a script: the message is its pictures (VietMail: they can
    // always be asked for), shown as stand-ins.
    let doc = Doc::of(&with_text("<img src=\"https://example.org/a.png\"><script>alert(1)</script>"), &parts);
    assert_eq!((text(&doc).as_str(), doc.remote_pictures, doc.remote.len()), ("", 1, 1));
    // Not for the sake of a pixel, of what is hidden, or of what is no address on the web.
    for html in [
        "<img src=\"https://example.org/o.gif\" width=1 height=1>",
        "<div style=\"display:none\"><img src=\"https://example.org/a.png\"></div>",
        "<img src=\"cid:never-attached\"><img src=\"/a.png\"><script>alert(1)</script>",
    ] {
        let doc = Doc::of(&with_text(html), &parts);
        assert_eq!(text(&doc), "The text part.", "{html}");
        assert!(doc.from_text, "{html}");
    }
    // A picture of the message's own is worth showing.
    let mut map: BTreeMap<String, Arc<[u8]>> = BTreeMap::new();
    map.insert("a@x".into(), Arc::from(png(8, 8)));
    let own = Doc::of(&with_text("<img src=\"cid:a@x\">"), &Parts::new(&map));
    assert!(matches!(own.blocks.first().map(|b| &b.kind), Some(mailcraft_html::BlockKind::Image { .. })));
    // With no text part, the HTML is all there is.
    let bare = Doc::of(&html("<img src=\"https://example.org/a.png\" alt=\"A\">"), &parts);
    assert_eq!(bare.remote_pictures, 1);
    // No HTML: the text, with its quotes.
    let doc = Doc::of(&Body::plain("See https://example.org\n\n> quoted"), &parts);
    assert_eq!((doc.blocks.len(), doc.blocks.last().map(|b| b.quote)), (2, Some(1)));
    assert!(Doc::of(&Body::plain(""), &parts).blocks.is_empty());
}

/// VietMail: a manual look at a real message's HTML, named by `VIETMAIL_LOOK_HTML` (a file of
/// HTML, never one kept in the repository): what it comes to at 400 and 900 points.
/// `cargo test -p vietmail-ui-egui --lib look::layout_tests::a_file -- --ignored --nocapture`
#[test]
#[ignore = "manual: needs VIETMAIL_LOOK_HTML"]
fn a_file_named_by_vietmail_look_html_lays_out() {
    let Ok(path) = std::env::var("VIETMAIL_LOOK_HTML") else { return };
    let source = std::fs::read_to_string(&path).unwrap();
    in_frame(false, |ctx| {
        let t = Tokens::get(ctx);
        for width in [400.0, 900.0] {
            let laid = lay_out_html(ctx, &source, width);
            check(&laid, &t, &format!("{path} at {width}"));
            println!("at {width}: size {:?}, {:?}", laid.size, laid.stats);
            for item in &laid.items {
                let what = match &item.kind {
                    ItemKind::Text(text) => format!("text {:?}", text.job.text.chars().take(60).collect::<String>()),
                    ItemKind::Placeholder(p) => format!("placeholder {:?} remote={}", p.label, p.remote),
                    ItemKind::Picture(_) => "picture".to_string(),
                    ItemKind::Fill { color, .. } => format!("fill {color:?}"),
                    ItemKind::Backdrop(_) => "backdrop".to_string(),
                    other => format!("{other:?}").chars().take(40).collect(),
                };
                println!("  {:>6.0} {:>6.0} {:>6.0}x{:<6.0} {what}", item.rect.min.x, item.rect.min.y, item.rect.width(), item.rect.height());
            }
        }
    });
}
