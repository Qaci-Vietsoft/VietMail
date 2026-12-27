// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Ported to VietMail from MailCraft crates/ui-egui/src/reading/tests.rs and view.rs (its tip tests); changes for VietMail noted inline.
//! The reading pane's [`show`] driven frame by frame without a window: what it keeps, the pictures
//! on the web it notes as wanted, the links it hands back, and several bodies one under another.

use eframe::egui;

use super::images::{Parts, Pictures};
use super::layout::ItemKind;
use super::view::{self, Body, Shown, show};

/// A context with the interface's fonts and theme, a window 1000 × 800 points.
fn context() -> egui::Context {
    let ctx = egui::Context::default();
    crate::theme::install(&ctx, false);
    ctx.run_ui(input(Vec::new()), |_| {}).textures_delta.clear();
    ctx
}

fn input(events: Vec<egui::Event>) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 800.0))),
        max_texture_side: Some(8192),
        events,
        ..Default::default()
    }
}

/// One frame showing `bodies` of message `key`; what it came to, and where the body's top left was.
fn frame(ctx: &egui::Context, key: u64, bodies: &[Body], parts: &Parts, remote: bool, events: Vec<egui::Event>) -> (Shown, egui::Pos2) {
    let mut out = None;
    ctx.run_ui(input(events), |ui| {
        let at = ui.cursor().min;
        out = Some((show(ui, key, bodies, parts, remote), at));
    })
    .textures_delta
    .clear();
    out.unwrap()
}

const PICTURES: &str = "<p>Before the pictures.</p>\
    <img src=\"https://img.example.org/one.png\" width=\"200\" height=\"100\" alt=\"One\">\
    <img src=\"https://img.example.org/two.png\" width=\"200\" height=\"100\" alt=\"Two\">\
    <img src=\"https://img.example.org/pixel.gif\" width=\"1\" height=\"1\">\
    <p>After the pictures.</p>";

#[test]
fn pictures_on_the_web_are_placeholders_and_wanted_only_when_allowed() {
    let ctx = context();
    let bodies = [Body::html(PICTURES, None)];
    let parts = Parts::default();
    // Not allowed: placeholders, and nothing is wanted, frame after frame.
    for _ in 0..3 {
        let (shown, _) = frame(&ctx, 1, &bodies, &parts, false, Vec::new());
        assert!(shown.done);
        assert_eq!((shown.placeholders_remote, shown.remote_pictures), (2, 2), "{shown:?}");
        assert!(Pictures::of(&ctx).lock().unwrap().wanted_remote().is_empty());
    }
    // Allowed: the two on screen are wanted (the counting pixel is not), once each.
    for _ in 0..3 {
        frame(&ctx, 1, &bodies, &parts, true, Vec::new());
    }
    let wanted: Vec<String> = Pictures::of(&ctx).lock().unwrap().wanted_remote().iter().map(|u| u.to_string()).collect();
    assert_eq!(wanted, ["https://img.example.org/one.png", "https://img.example.org/two.png"]);
    // What came is shown in their place once laid out again; what failed stays a placeholder.
    {
        let pictures = Pictures::of(&ctx);
        let mut pictures = pictures.lock().unwrap();
        let wanted = pictures.take_wanted_remote();
        let now = super::images::frame(&ctx);
        pictures.remote_arrived(&wanted[0], super::test_pictures::png(200, 100), now);
        pictures.remote_failed(&wanted[1], "máy chủ không trả lời", now);
    }
    let mut shown = frame(&ctx, 1, &bodies, &parts, true, Vec::new()).0;
    for _ in 0..5 {
        if shown.done && shown.stats.pictures == 1 {
            break;
        }
        shown = frame(&ctx, 1, &bodies, &parts, true, Vec::new()).0;
    }
    assert_eq!((shown.stats.pictures, shown.placeholders_remote), (1, 1), "{shown:?}");
    // The one that failed is not wanted again.
    assert!(Pictures::of(&ctx).lock().unwrap().wanted_remote().is_empty());
}

#[test]
fn a_body_is_parsed_once_and_again_when_it_changes() {
    let ctx = context();
    let parts = Parts::default();
    let first = [Body::html("<p>First version</p>", None)];
    for _ in 0..4 {
        frame(&ctx, 7, &first, &parts, false, Vec::new());
    }
    assert_eq!(view::docs_made(&ctx), 1);
    // The same text in another allocation is the same body.
    frame(&ctx, 7, &[Body::html(String::from("<p>First version</p>"), None)], &parts, false, Vec::new());
    assert_eq!(view::docs_made(&ctx), 1);
    // A changed body is parsed again, and what was kept of the old one is dropped.
    frame(&ctx, 7, &[Body::html("<p>Changed</p>", None)], &parts, false, Vec::new());
    assert_eq!((view::docs_made(&ctx), view::kept_count(&ctx)), (2, 1));
    // Only the last few messages read are kept.
    for key in 100..140 {
        frame(&ctx, key, &first, &parts, false, Vec::new());
    }
    assert!(view::kept_count(&ctx) <= 4);
}

#[test]
fn a_long_conversation_is_parsed_once_and_let_go_of_afterwards() {
    let ctx = context();
    let parts = Parts::default();
    let bodies = [Body::html("<p>A message of the conversation</p>", None)];
    for _ in 0..4 {
        ctx.run_ui(input(Vec::new()), |ui| {
            for key in 0..12 {
                show(ui, key, &bodies, &parts, false);
            }
        })
        .textures_delta
        .clear();
    }
    assert_eq!((view::docs_made(&ctx), view::kept_count(&ctx)), (12, 12));
    // Another conversation: what is no longer on screen makes room.
    for key in 100..103 {
        frame(&ctx, key, &bodies, &parts, false, Vec::new());
    }
    assert!(view::kept_count(&ctx) <= 4, "{}", view::kept_count(&ctx));
}

/// The links of `html` whose shown text names another site: address and the domain named.
fn disguised(html: &str) -> Vec<(String, String)> {
    let doc = view::Doc::of(&Body::html(html, None), &Parts::default());
    doc.disguised_links.iter().map(|(url, names)| (url.to_string(), names.clone())).collect()
}

#[test]
fn a_link_is_judged_by_the_text_that_is_shown() {
    let evil = [("https://evil.example/".to_string(), "paypal.com".to_string())];
    // Hidden text beside the address does not excuse it, nor does an address in several styles
    // or inside a table.
    for html in [
        "<a href='https://evil.example/'><span style='display:none'>x </span>https://paypal.com</a>",
        "<a href='https://evil.example/'>https://<b>pay</b><i>pal</i>.com</a>",
        "<table><tr><td><table><tr><td><a href='https://evil.example/'>paypal.com/login</a></td></tr></table></td></tr></table>",
    ] {
        assert_eq!(disguised(html), evil, "{html}");
    }
    // Ordinary words, an address of the same site, and a logo's description are no disguise.
    for html in [
        "<a href='https://evil.example/'>Xem hoá đơn</a> https://paypal.com",
        "<a href='https://www.paypal.com/vn'>paypal.com</a>",
        "<a href='https://a.example/'>Trang A</a><a href='https://b.example/'>b.example</a>",
        "<a href='https://track.example/'><img src='https://shop.example/logo.png' width='200' height='40' alt='shop.example'></a>",
    ] {
        assert_eq!(disguised(html), [], "{html}");
    }
}

#[test]
fn a_click_on_a_disguised_link_says_what_its_text_names() {
    let ctx = context();
    let parts = Parts::default();
    let bodies = [Body::html("<p><a href='https://evil.example/'><span style='display:none'>x </span>https://paypal.com</a></p>", None)];
    let (_, origin) = frame(&ctx, 12, &bodies, &parts, false, Vec::new());
    let at = origin + egui::vec2(12.0, 8.0);
    let press = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    frame(&ctx, 12, &bodies, &parts, false, vec![egui::Event::PointerMoved(at)]);
    let (down, _) = frame(&ctx, 12, &bodies, &parts, false, vec![press(true)]);
    let (up, _) = frame(&ctx, 12, &bodies, &parts, false, vec![press(false)]);
    let clicked = if down.clicked_link.is_some() { down } else { up };
    assert_eq!(clicked.clicked_link.as_deref(), Some("https://evil.example/"));
    assert_eq!(clicked.clicked_link_names.as_deref(), Some("paypal.com"));
}

#[test]
fn several_bodies_are_laid_out_one_under_another_each_parsed_alone() {
    let ctx = context();
    let parts = Parts::default();
    // An unclosed table in the first body does not swallow the second.
    let bodies = [Body::html("<table><tr><td>First part", None), Body::plain("Second part, as text.")];
    let (shown, _) = frame(&ctx, 3, &bodies, &parts, false, Vec::new());
    assert!(shown.done && shown.stats.texts >= 2, "{shown:?}");
    assert_eq!(view::kept_count(&ctx), 2);
    let texts = |index: usize| {
        view::with_laid(&ctx, 3, index, |laid| {
            laid.items
                .iter()
                .filter_map(|i| match &i.kind {
                    ItemKind::Text(t) => Some(t.job.text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
        .unwrap()
    };
    assert_eq!(texts(0), ["First part"]);
    assert_eq!(texts(1), ["Second part, as text."]);
    // One body fewer: the other is let go of.
    frame(&ctx, 3, &bodies[..1], &parts, false, Vec::new());
    assert_eq!(view::kept_count(&ctx), 1);
}

#[test]
fn a_clicked_link_is_handed_back_and_not_opened() {
    let ctx = context();
    let parts = Parts::default();
    let bodies = [Body::html("<p><a href=\"https://example.org/there\">Follow this link to the page</a></p>", None)];
    let (shown, origin) = frame(&ctx, 9, &bodies, &parts, false, Vec::new());
    assert!(shown.done && shown.clicked_link.is_none());
    let rect = view::with_laid(&ctx, 9, 0, |laid| {
        laid.items.iter().find(|i| matches!(i.kind, ItemKind::Text(_))).map(|i| i.rect).unwrap()
    })
    .unwrap();
    let at = origin + rect.min.to_vec2() + egui::vec2(12.0, rect.height() / 2.0);
    let press = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    let (hover, _) = frame(&ctx, 9, &bodies, &parts, false, vec![egui::Event::PointerMoved(at)]);
    assert_eq!(hover.hovered_link.as_deref(), Some("https://example.org/there"));
    let (down, _) = frame(&ctx, 9, &bodies, &parts, false, vec![press(true)]);
    let (up, _) = frame(&ctx, 9, &bodies, &parts, false, vec![press(false)]);
    let clicked = down.clicked_link.or(up.clicked_link);
    assert_eq!(clicked.as_deref(), Some("https://example.org/there"));
    // Nothing was asked of the platform: the caller opens the link after its own checks.
    let opened = ctx.output(|o| o.commands.iter().any(|c| matches!(c, egui::OutputCommand::OpenUrl(_))));
    assert!(!opened);
    // A link that is not safe to follow is never handed back.
    let bad = [Body::html("<p><a href=\"javascript:alert(1)\">Follow this link to the page</a></p>", None)];
    frame(&ctx, 10, &bad, &parts, false, Vec::new());
    frame(&ctx, 10, &bad, &parts, false, vec![egui::Event::PointerMoved(at)]);
    let (down, _) = frame(&ctx, 10, &bad, &parts, false, vec![press(true)]);
    let (up, _) = frame(&ctx, 10, &bad, &parts, false, vec![press(false)]);
    assert!(down.clicked_link.is_none() && up.clicked_link.is_none());
}

#[test]
fn an_empty_body_says_so_and_lays_nothing_out() {
    let ctx = context();
    let (shown, _) = frame(&ctx, 11, &[Body::plain("   ")], &Parts::default(), false, Vec::new());
    assert!(shown.done && shown.stats.texts == 0);
}

#[test]
fn a_link_tip_names_the_host_it_really_goes_to() {
    let tip = |href: &str| view::link_tip(href);
    assert_eq!(tip("https://Example.org/a?b"), "Đi tới example.org\nhttps://Example.org/a?b");
    assert!(tip("https://bank.example@evil.example/login").starts_with("Đi tới evil.example\n"));
    assert!(tip("http://evil.example:8080/x").starts_with("Đi tới evil.example\n"));
    assert_eq!(tip("mailto:ada@example.org"), "mailto:ada@example.org");
    // A long address is cut.
    let long = format!("https://example.org/{}", "a".repeat(500));
    let shown = tip(&long);
    assert!(shown.chars().count() < 250 && shown.ends_with('…'), "{shown}");
}
