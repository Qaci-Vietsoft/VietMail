//! Selecting, copying and following links in the reading pane, driven frame by frame.

use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, Rect, vec2};

use super::images::{Parts, Pictures};
use super::layout::ItemKind;
use super::view::{self, Body, Shown, show};

const KEY: u64 = 5;

/// A window 600 × 400 points with a message in a pane that scrolls.
struct Pane {
    ctx: egui::Context,
    bodies: Vec<Body>,
    remote: bool,
    origin: Pos2,
    time: f64,
}

impl Pane {
    fn new(html: &str) -> Pane {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx, false);
        let mut pane = Pane { ctx, bodies: vec![Body::html(html, None)], remote: false, origin: Pos2::ZERO, time: 0.0 };
        pane.frame(Vec::new());
        pane.frame(Vec::new());
        pane
    }

    /// One frame; what was shown and what was put on the clipboard.
    fn frame(&mut self, events: Vec<Event>) -> (Shown, Option<String>) {
        self.time += 0.02;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 400.0))),
            max_texture_side: Some(8192),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let mut shown = None;
        let (bodies, remote) = (&self.bodies, self.remote);
        let mut origin = Pos2::ZERO;
        let mut out = self.ctx.run_ui(input, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                origin = ui.cursor().min;
                shown = Some(show(ui, KEY, bodies, &Parts::default(), remote));
            });
        });
        self.origin = origin;
        out.textures_delta.clear();
        let copied = out.platform_output.commands.iter().find_map(|c| match c {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        });
        (shown.unwrap(), copied)
    }

    /// Where the character `at` of the text holding `words` is painted, counted from `words`.
    fn at(&self, words: &str, at: usize) -> Pos2 {
        let (item, text) = view::with_laid(&self.ctx, KEY, 0, |laid| {
            laid.items
                .iter()
                .find_map(|i| match &i.kind {
                    ItemKind::Text(t) if t.job.text.contains(words) => Some((i.rect.min, t.clone())),
                    _ => None,
                })
                .unwrap()
        })
        .unwrap();
        let before = text.job.text.split(words).next().unwrap().chars().count() + at;
        let galley = self.ctx.fonts_mut(|f| f.layout_job((*text.job).clone()));
        let place = super::select::lines(&galley, before..before + 1).next().unwrap();
        self.origin + item.to_vec2() + vec2(text.anchor + place.min.x + 1.0, place.center().y)
    }

    fn button(pos: Pos2, button: PointerButton, pressed: bool) -> Event {
        Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE }
    }

    /// Click `times` times at `pos`; what was shown in each frame a button came up.
    fn click(&mut self, pos: Pos2, times: usize) -> Vec<Shown> {
        self.time += 2.0;
        self.frame(vec![Event::PointerMoved(pos)]);
        (0..times)
            .map(|_| {
                self.frame(vec![Self::button(pos, PointerButton::Primary, true)]);
                self.frame(vec![Self::button(pos, PointerButton::Primary, false)]).0
            })
            .collect()
    }

    /// Drag from `from` to `to`, and let go there.
    fn drag(&mut self, from: Pos2, to: Pos2) -> Shown {
        self.time += 2.0;
        self.frame(vec![Event::PointerMoved(from)]);
        self.frame(vec![Self::button(from, PointerButton::Primary, true)]);
        self.frame(vec![Event::PointerMoved(from + (to - from) * 0.5)]);
        self.frame(vec![Event::PointerMoved(to)]);
        self.frame(vec![Self::button(to, PointerButton::Primary, false)]).0
    }

    fn copy(&mut self) -> Option<String> {
        self.frame(vec![Event::Copy]).1
    }

    fn press(&mut self, key: Key, modifiers: Modifiers) -> Shown {
        self.frame(vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]).0
    }
}

#[test]
fn text_that_is_dragged_over_is_copied() {
    let mut pane = Pane::new("<p>Mã OTP của bạn là 482913 nhé</p><p>Số tài khoản 0123456789</p>");
    assert_eq!(pane.copy(), None, "nothing is selected yet");
    pane.drag(pane.at("482913", 0), pane.at("482913", 6));
    assert_eq!(pane.copy().as_deref(), Some("482913"));
    // Upwards, and over more than one paragraph.
    pane.drag(pane.at("tài khoản", 3), pane.at("482913", 0));
    assert_eq!(pane.copy().as_deref(), Some("482913 nhé\n\nSố tài"));
    // A click lets go of it.
    pane.click(pane.at("482913", 2), 1);
    assert_eq!(pane.copy(), None);
}

#[test]
fn two_clicks_take_a_word_three_a_paragraph_and_ctrl_a_everything() {
    let mut pane = Pane::new("<p>Mã là 482913, hết hạn sau 5 phút.</p><ol><li>Một</li><li>Hai</li></ol><table border=1><tr><td>A</td><td>B</td></tr></table>");
    pane.click(pane.at("482913", 3), 2);
    assert_eq!(pane.copy().as_deref(), Some("482913"));
    pane.click(pane.at("482913", 3), 3);
    assert_eq!(pane.copy().as_deref(), Some("Mã là 482913, hết hạn sau 5 phút."));
    pane.press(Key::A, Modifiers::COMMAND);
    let all = pane.copy().unwrap();
    assert!(all.starts_with("Mã là 482913, hết hạn sau 5 phút.\n"), "{all:?}");
    assert!(all.contains("1.\tMột\n2.\tHai") && all.ends_with("A\tB"), "{all:?}");
}

#[test]
fn what_is_selected_stays_selected_in_a_new_layout() {
    let mut pane = Pane::new("<p>Mã OTP của bạn là 482913 nhé</p>");
    pane.drag(pane.at("482913", 0), pane.at("482913", 6));
    crate::theme::install(&pane.ctx, true);
    pane.ctx.set_pixels_per_point(1.5);
    for _ in 0..3 {
        pane.frame(Vec::new());
    }
    assert_eq!(pane.copy().as_deref(), Some("482913"));
}

#[test]
fn copying_is_left_to_a_field_that_has_the_focus() {
    let mut pane = Pane::new("<p>Mã OTP của bạn là 482913 nhé</p>");
    pane.click(pane.at("482913", 3), 2);
    pane.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("a field")));
    assert_eq!(pane.copy(), None);
}

#[test]
fn dragging_past_the_edge_scrolls_the_message() {
    let html: String = (0..60).map(|n| format!("<p>Đoạn số {n}.</p>")).collect();
    let mut pane = Pane::new(&html);
    let (top, from) = (pane.origin.y, pane.at("Đoạn số 1.", 0));
    pane.frame(vec![Event::PointerMoved(from)]);
    pane.frame(vec![Pane::button(from, PointerButton::Primary, true)]);
    for _ in 0..30 {
        pane.frame(vec![Event::PointerMoved(Pos2::new(200.0, 450.0))]);
    }
    assert!(pane.origin.y < top - 100.0, "{} → {}", top, pane.origin.y);
    let copied = pane.copy().unwrap();
    assert!(copied.starts_with("Đoạn số 1.\n") && copied.contains("Đoạn số 15."), "{copied}");
}

#[test]
fn dragging_over_a_link_selects_it_and_two_clicks_follow_it_once() {
    let mut pane = Pane::new("<p><a href='https://example.org/there'>Theo liên kết này</a></p>");
    let shown = pane.drag(pane.at("Theo", 0), pane.at("này", 2));
    assert_eq!(shown.clicked_link, None);
    assert_eq!(pane.copy().as_deref(), Some("Theo liên kết nà"));
    let followed = pane.click(pane.at("liên", 1), 2);
    let links: Vec<_> = followed.iter().map(|s| s.clicked_link.as_deref()).collect();
    assert_eq!(links, [Some("https://example.org/there"), None]);
}

#[test]
fn links_take_the_focus_in_turn_and_enter_follows_them() {
    let gap = "<p>Chữ.</p>".repeat(60);
    let mut pane = Pane::new(&format!(
        "<p><a href='https://a.example/'>Thư <b>thứ</b> nhất</a> <a href='javascript:alert(1)'>xấu</a></p>{gap}\
         <p><a href='https://evil.example/'>paypal.com</a></p>"
    ));
    pane.press(Key::Tab, Modifiers::NONE);
    pane.frame(Vec::new());
    // The body comes first: Ctrl+A and Ctrl+C work from the keyboard alone.
    pane.press(Key::A, Modifiers::COMMAND);
    assert!(pane.copy().unwrap().starts_with("Thư thứ nhất"));
    pane.press(Key::Tab, Modifiers::NONE);
    pane.frame(Vec::new());
    let shown = pane.press(Key::Enter, Modifiers::NONE);
    assert_eq!(shown.clicked_link.as_deref(), Some("https://a.example/"));
    // The next is far below: it is scrolled to. The one that can't be followed is passed over.
    let top = pane.origin.y;
    pane.press(Key::Tab, Modifiers::NONE);
    pane.time += 5.0;
    for _ in 0..40 {
        pane.frame(Vec::new());
    }
    assert!(pane.origin.y < top - 400.0, "{} → {}", top, pane.origin.y);
    let shown = pane.press(Key::Enter, Modifiers::NONE);
    assert_eq!(shown.clicked_link.as_deref(), Some("https://evil.example/"));
    assert_eq!(shown.clicked_link_names.as_deref(), Some("paypal.com"), "still checked as a clicked one is");
}

#[test]
fn a_screen_reader_is_given_the_text_and_the_links() {
    use egui::accesskit::Role;
    let mut pane = Pane::new("<p>Xin chào, <a href='https://a.example/'>xem <b>hoá đơn</b></a>.</p>");
    pane.ctx.enable_accesskit();
    let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 400.0))), ..Default::default() };
    let bodies = pane.bodies.clone();
    let mut out = pane.ctx.run_ui(input, |ui| {
        show(ui, KEY, &bodies, &Parts::default(), false);
    });
    out.textures_delta.clear();
    let nodes = out.platform_output.accesskit_update.unwrap().nodes;
    assert!(nodes.iter().any(|(_, n)| n.role() == Role::Label && n.value() == Some("Xin chào, xem hoá đơn.")));
    let links: Vec<_> = nodes.iter().filter(|(_, n)| n.role() == Role::Link).map(|(_, n)| n.label()).collect();
    assert_eq!(links, [Some("xem hoá đơn")]);
    pane.frame(Vec::new());
}

const PICTURE: &str = "https://img.example.org/one.png";

/// A message whose one picture on the web could not be had.
fn with_a_failed_picture() -> Pane {
    let mut pane = Pane::new(&format!("<p>Ảnh:</p><img src='{PICTURE}' width='200' height='100' alt='Một'>"));
    pane.remote = true;
    pane.frame(Vec::new());
    assert_eq!(wanted(&pane), 1);
    let frame = super::images::frame(&pane.ctx);
    Pictures::of(&pane.ctx).lock().unwrap().remote_failed(PICTURE, "mất mạng", frame);
    for _ in 0..3 {
        pane.frame(Vec::new());
        assert_eq!(wanted(&pane), 0, "not asked for again while it is on screen");
    }
    pane
}

/// How many pictures the reader asks for; they are taken to be got.
fn wanted(pane: &Pane) -> usize {
    Pictures::of(&pane.ctx).lock().unwrap().take_wanted_remote().len()
}

#[test]
fn a_picture_that_failed_is_asked_for_again_when_it_is_clicked() {
    let mut pane = with_a_failed_picture();
    let rect = view::with_laid(&pane.ctx, KEY, 0, |laid| {
        laid.items.iter().find(|i| matches!(i.kind, ItemKind::Placeholder(_))).map(|i| i.rect).unwrap()
    })
    .unwrap();
    pane.click(pane.origin + rect.center().to_vec2(), 1);
    pane.frame(Vec::new());
    assert_eq!(wanted(&pane), 1);
}

#[test]
fn a_picture_that_failed_is_asked_for_again_when_the_message_is_opened_again() {
    let mut pane = with_a_failed_picture();
    // Another screen for two frames.
    for _ in 0..2 {
        pane.ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
    }
    pane.frame(Vec::new());
    assert_eq!(wanted(&pane), 1);
}
