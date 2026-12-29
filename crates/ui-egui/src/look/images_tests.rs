// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Ported to VietMail from MailCraft crates/ui-egui/src/reading/images.rs (its inline tests); changes for VietMail noted inline.
//! Pictures in a message: found by content id, decoded within caps, kept within a budget.

use std::collections::BTreeMap;
use std::sync::Arc;

use eframe::egui;

use super::images::*;
use super::test_pictures::{gif, jpeg, png, webp};

#[test]
fn pictures_are_found_by_their_content_id() {
    // VietMail: the parts come from `MessageView::inline_images` (content id → bytes).
    let mut map: BTreeMap<String, Arc<[u8]>> = BTreeMap::new();
    for id in ["logo@example.org", "Image 2@X", "<bracketed@example.org>"] {
        map.insert(id.to_string(), Arc::from(&[1u8][..]));
    }
    let parts = Parts::new(&map);
    let found = |src: &str| parts.find(src).map(|(_, p)| p.content_id.as_str());
    assert_eq!(found("cid:logo@example.org"), Some("logo@example.org"));
    assert_eq!(found(" CID:logo@example.org "), Some("logo@example.org"));
    assert_eq!(found("cid:logo%40example.org"), Some("logo@example.org"));
    assert_eq!(found("cid:<logo@example.org>"), Some("logo@example.org"));
    assert_eq!(found("cid:&lt;logo@example.org&gt;"), Some("logo@example.org"));
    assert_eq!(found("cid:Image%202@x"), Some("Image 2@X"));
    assert_eq!(found("cid:bracketed@example.org"), Some("bracketed@example.org"));
    // Anything that isn't `cid:` is nothing of this message's, whatever it looks like.
    for remote in [
        "https://example.org/logo@example.org",
        "logo@example.org",
        "cid:",
        "cid:other",
        "",
        "file:logo@example.org",
        "cid:%ZZ",
        "cid:%",
    ] {
        assert_eq!(found(remote), None, "{remote:?}");
    }
    assert_eq!(found("cid:a%2"), None);
    // The bytes are the part's own, kept as the pictures written into a message are.
    assert_eq!(parts.find("cid:logo@example.org").map(|(_, p)| p.data.as_slice().to_vec()), Some(vec![1]));
    // No parts: nothing is found.
    assert!(Parts::new(&BTreeMap::new()).find("cid:logo@example.org").is_none());
}

#[test]
fn png_jpeg_gif_and_webp_are_decoded() {
    for (name, bytes) in [("png", png(64, 40)), ("jpeg", jpeg(64, 40)), ("gif", gif(64, 40)), ("webp", webp(64, 40))] {
        assert_eq!(probe(&bytes), Some([64, 40]), "{name}");
        let image = decode(&bytes, 2048, 2048).unwrap_or_else(|| panic!("{name} was not decoded"));
        assert_eq!(image.resolution(), [64, 40], "{name}");
        // The colours are the picture's own (a point in the drawing's title bar), for the
        // kinds that keep every pixel as it was.
        if matches!(name, "png" | "webp") {
            assert_eq!(image.pixels().get(3 * 64 + 20).map(|c| c.to_array()), Some([0x1f, 0x5f, 0x8b, 0xff]), "{name}");
        }
    }
    // A picture is told by what its bytes are, whatever it was called on the way.
    assert!(webp(8, 8).starts_with(b"RIFF") && webp(8, 8).get(8..12) == Some(&b"WEBP"[..]));
}

#[test]
fn what_is_said_of_bytes_that_are_no_picture() {
    let said = |bytes: &[u8]| not_a_picture(bytes);
    assert_eq!(said(b""), "máy chủ không gửi gì");
    assert_eq!(said(b"<!DOCTYPE html><html><body>Not found</body></html>"), "máy chủ gửi một trang web thay vì ảnh");
    assert_eq!(said(b"\r\n  <HTML><head>"), "máy chủ gửi một trang web thay vì ảnh");
    assert_eq!(
        said(b"<?xml version='1.0'?><svg xmlns='http://www.w3.org/2000/svg'/>"),
        "đây là hình vẽ SVG, chưa hiển thị được ở đây"
    );
    assert_eq!(said(b"<svg viewBox='0 0 1 1'></svg>"), "đây là hình vẽ SVG, chưa hiển thị được ở đây");
    assert_eq!(
        said(b"\0\0\0\x1cftypavif\0\0\0\0avifmif1miaf"),
        "đây là loại ảnh chưa hiển thị được ở đây (AVIF hoặc HEIC)"
    );
    assert_eq!(said(b"BM\x46\0\0\0\0\0\0\0\x36\0\0\0"), "đây là loại ảnh chưa hiển thị được ở đây");
    assert_eq!(said(b"\0\0\x01\0\x01\0\x10\x10"), "đây là loại ảnh chưa hiển thị được ở đây");
    assert_eq!(said(b"\x89PNG\r\n\x1a\n"), "ảnh bị hỏng hoặc quá lớn để hiển thị");
    assert_eq!(said(b"RIFF\x04\0\0\0WEBP"), "ảnh bị hỏng hoặc quá lớn để hiển thị");
    assert_eq!(said(b"{\"error\":\"not found\"}"), "thứ máy chủ gửi không phải là ảnh");
    assert_eq!(said(&[0xff; 9]), "thứ máy chủ gửi không phải là ảnh");
    // A reason is kept as one line of no great length, whoever wrote it.
    assert_eq!(
        &*reason("the server answered 404 instead of a picture"),
        "the server answered 404 instead of a picture"
    );
    assert_eq!(&*reason("  it is\r\n no longer\tthere (404). \u{7}"), "it is no longer there (404)");
    assert_eq!(&*reason(" \n\u{0} "), "tải xuống không thành công");
    let long = reason(&"é ".repeat(500));
    assert_eq!(long.chars().count(), MAX_REASON + 1);
    assert!(long.ends_with('…') && !long.contains('\n'));
}

#[test]
fn large_pictures_are_scaled_to_fit_a_texture() {
    assert_eq!(kept_size([4000, 3000], 8192, 1720), [1720, 1290]);
    assert_eq!(kept_size([1200, 9000], 2048, 1720), [273, 2048]);
    assert_eq!(kept_size([100, 50], 2048, 1720), [100, 50]);
    assert_eq!(kept_size([16_000, 16_000], 8192, 8192), [2828, 2828]);
    assert_eq!(kept_size([1, 16_000], 0, 0), [1, 1]);
    assert_eq!(kept_size([0, 0], 2048, 2048), [1, 1]);
    let image = decode(&png(600, 300), 2048, 200).unwrap();
    assert_eq!(image.resolution(), [200, 100]);
    let image = decode(&jpeg(300, 900), 256, 4000).unwrap();
    assert_eq!(image.resolution(), [85, 256]);
}

#[test]
fn what_is_not_a_picture_is_not_decoded() {
    let png = png(16, 16);
    let truncated = png.get(..png.len() / 2).unwrap();
    for (what, bytes) in [
        ("nothing", &b""[..]),
        ("text", b"just some text, not a picture at all"),
        ("a signature and nothing else", b"\x89PNG\r\n\x1a\n"),
        // VietMail: an SVG drawing is never decoded (no SVG renderer here); it is a placeholder.
        ("svg of no drawing", b"<svg xmlns='http://www.w3.org/1999/xhtml'><script>alert(1)</script></svg>"),
        (
            "svg drawing",
            b"<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'><rect width='4' height='4'/></svg>",
        ),
        ("html", b"<html><img src=https://example.org/x.png></html>"),
        ("bmp", b"BM\x46\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0\x02\0\0\0\x02\0\0\0\x01\0\x18\0\0\0\0\0\x10\0\0\0"),
        ("avif", b"\0\0\0\x1cftypavif\0\0\0\0avifmif1miaf\0\0\0\xeameta"),
        ("ico", b"\0\0\x01\0\x01\0\x10\x10\0\0\x01\0\x20\0\x68\x04\0\0\x16\0\0\0"),
        ("a webp signature and nothing else", b"RIFF\x04\0\0\0WEBP"),
    ] {
        assert!(decode(bytes, 2048, 2048).is_none(), "{what} was decoded");
    }
    // The header of a cut-off picture still says how large it is; decoding it fails quietly.
    assert_eq!(probe(truncated), Some([16, 16]));
    assert!(decode(truncated, 2048, 2048).is_none());
}

/// A PNG header that claims a size, with nothing behind it.
fn png_claiming(width: u32, height: u32) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    out.extend(width.to_be_bytes());
    out.extend(height.to_be_bytes());
    out.extend([8, 6, 0, 0, 0]);
    // The CRC of the header chunk, then an empty data chunk.
    let crc = crc32(out.get(12..).unwrap());
    out.extend(crc.to_be_bytes());
    out.extend(b"\0\0\0\0IDAT\x35\xaf\x06\x1e\0\0\0\0IEND\xae\x42\x60\x82");
    out
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for b in bytes {
        crc ^= u32::from(*b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

#[test]
fn absurd_sizes_are_refused_before_anything_is_allocated() {
    assert_eq!(probe(&png_claiming(64, 64)), Some([64, 64]));
    for (w, h) in [
        (60_000, 60_000),
        (u32::MAX, u32::MAX),
        (MAX_PICTURE_SIDE + 1, 1),
        (1, MAX_PICTURE_SIDE + 1),
        (16_000, 16_000),
        (0, 10),
        (10, 0),
    ] {
        let bytes = png_claiming(w, h);
        assert_eq!(probe(&bytes), None, "{w}x{h}");
        assert!(decode(&bytes, 8192, 8192).is_none(), "{w}x{h}");
    }
    // A size within the caps with no pixels behind it: refused when decoded, not before.
    let empty = png_claiming(6000, 6000);
    assert_eq!(probe(&empty), Some([6000, 6000]));
    assert!(decode(&empty, 8192, 8192).is_none());
    // Too many bytes to look at.
    let mut huge = png(8, 8);
    huge.resize(MAX_PICTURE_BYTES + 1, 0);
    assert_eq!(probe(&huge), None);
}

/// A small generator of the same numbers every run (xorshift): enough to throw junk at a decoder.
struct Junk(u64);

impl Junk {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

#[test]
fn arbitrary_bytes_never_panic() {
    let mut junk = Junk(0x9e37_79b9_7f4a_7c15);
    for round in 0..400 {
        // Junk behind each kind's signature gets furthest into its decoder.
        let mut data = match round % 6 {
            0 => b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec(),
            1 => b"\xff\xd8\xff\xe0\0\x10JFIF\0".to_vec(),
            2 => b"GIF89a".to_vec(),
            3 => b"RIFF\xf0\x03\0\0WEBPVP8L".to_vec(),
            4 => b"RIFF\xf0\x03\0\0WEBPVP8 ".to_vec(),
            _ => Vec::new(),
        };
        let len = junk.below(600);
        data.extend((0..len).map(|_| junk.next() as u8));
        let _ = probe(&data);
        if let Some(image) = decode(&data, 512, 512) {
            assert!(image.resolution()[0] <= 512 && image.resolution()[1] <= 512);
        }
    }
}

#[test]
fn damaged_pictures_never_panic() {
    let mut junk = Junk(0x2545_f491_4f6c_dd1d);
    let originals = [png(24, 16), jpeg(24, 16), gif(24, 16), webp(24, 16)];
    for round in 0..800 {
        let mut data = originals[round % 4].clone();
        // A few bytes changed, and sometimes the end cut off.
        for _ in 0..1 + junk.below(4) {
            let at = junk.below(data.len());
            data[at] = junk.next() as u8;
        }
        if round % 2 == 0 {
            let keep = junk.below(data.len());
            data.truncate(keep);
        }
        let _ = probe(&data);
        if let Some(image) = decode(&data, 512, 512) {
            assert!(image.resolution()[0] <= 512 && image.resolution()[1] <= 512);
        }
    }
}

// ---- VietMail: the cache, driven without a window (MailCraft's `images_tests.rs` needs its MailApp) ----

/// A context with a frame begun, as the pane has when it asks for a texture.
fn context() -> egui::Context {
    let ctx = egui::Context::default();
    let input = egui::RawInput { max_texture_side: Some(8192), ..Default::default() };
    ctx.run_ui(input, |_| {}).textures_delta.clear();
    ctx
}

/// The next frame (the textures made are handed over, as a renderer would take them).
fn step(ctx: &egui::Context) {
    ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
}

#[test]
fn a_picture_is_given_a_texture_for_the_size_it_is_shown_at() {
    let ctx = context();
    let mut pictures = Pictures::default();
    let data = Arc::new(png(800, 600));
    assert_eq!(pictures.size(&data, frame(&ctx)), Some([800, 600]));
    let shown = pictures.texture(&ctx, &data, egui::vec2(400.0, 300.0));
    assert!(matches!(shown, Picture::Ready(_)));
    let (kept, decoded) = pictures.counts();
    assert_eq!((kept, decoded), (1, 1));
    // Not the picture's own 800 pixels across, and not much less than the 400 points asked for.
    let bytes = pictures.texture_bytes();
    assert!((300 * 225 * 4..=700 * 525 * 4).contains(&bytes), "{bytes}");
    // Asked again at that size: not decoded again.
    let _ = pictures.texture(&ctx, &data, egui::vec2(400.0, 300.0));
    assert_eq!(pictures.decodes(), 1);
    step(&ctx);
}

#[test]
fn one_picture_is_decoded_a_frame_and_what_cannot_be_is_a_stand_in() {
    let ctx = context();
    let mut pictures = Pictures::default();
    let (a, b) = (Arc::new(png(32, 32)), Arc::new(jpeg(32, 32)));
    assert!(matches!(pictures.texture(&ctx, &a, egui::vec2(32.0, 32.0)), Picture::Ready(_)));
    // The second waits for the next frame.
    assert!(matches!(pictures.texture(&ctx, &b, egui::vec2(32.0, 32.0)), Picture::Pending));
    step(&ctx);
    assert!(matches!(pictures.texture(&ctx, &b, egui::vec2(32.0, 32.0)), Picture::Ready(_)));
    // A drawing (no SVG here) and junk: no size, a stand-in.
    let svg = Arc::new(b"<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'/>".to_vec());
    assert_eq!(pictures.size(&svg, frame(&ctx)), None);
    assert!(!pictures.is_reading(&svg, frame(&ctx)));
    assert!(matches!(pictures.texture(&ctx, &svg, egui::vec2(4.0, 4.0)), Picture::Failed));
    let junk = Arc::new(b"not a picture".to_vec());
    assert!(matches!(pictures.texture(&ctx, &junk, egui::vec2(4.0, 4.0)), Picture::Failed));
    step(&ctx);
}

#[test]
fn textures_are_let_go_when_no_picture_has_been_shown_for_a_while_and_bytes_with_their_message() {
    let ctx = context();
    let mut pictures = Pictures::default();
    let data = Arc::new(gif(16, 16));
    assert!(matches!(pictures.texture(&ctx, &data, egui::vec2(16.0, 16.0)), Picture::Ready(_)));
    pictures.release_after(1.0);
    assert_eq!(pictures.counts(), (1, 1));
    pictures.release_after(6.0);
    assert_eq!(pictures.counts(), (1, 0));
    assert_eq!(pictures.texture_bytes(), 0);
    // The message is gone (nothing else holds its bytes): the picture is forgotten.
    drop(data);
    pictures.release_after(6.0);
    assert_eq!(pictures.counts(), (0, 0));
    step(&ctx);
}

#[test]
fn attached_pictures_are_kept_while_their_parts_are() {
    let ctx = context();
    let mut pictures = Pictures::default();
    let mut map: BTreeMap<String, Arc<[u8]>> = BTreeMap::new();
    map.insert("logo@example.org".into(), Arc::from(webp(20, 10)));
    let parts = Parts::new(&map);
    let (_, part) = parts.find("cid:logo@example.org").unwrap();
    assert_eq!(pictures.size(&part.data, frame(&ctx)), Some([20, 10]));
    assert!(matches!(pictures.texture(&ctx, &part.data, egui::vec2(20.0, 10.0)), Picture::Ready(_)));
    drop(parts);
    pictures.release_after(0.0);
    assert_eq!(pictures.counts(), (0, 0));
    step(&ctx);
}

#[test]
fn pictures_on_the_web_are_only_noted_and_handed_in() {
    let mut pictures = Pictures::default();
    let url = "https://example.org/banner.png";
    // Nothing is had or wanted until the app notes it.
    assert_eq!(pictures.remote(url, 1), None);
    assert!(pictures.wanted_remote().is_empty());
    assert!(pictures.want_remote(url));
    // Only http(s), and once.
    assert!(!pictures.want_remote(url));
    for not in ["cid:a@example.org", "data:image/png;base64,AA==", "file:///c:/x.png", "javascript:alert(1)", ""] {
        assert!(!pictures.want_remote(not), "{not:?}");
    }
    assert!(pictures.want_remote(" HTTP://example.org/other.gif "));
    assert_eq!(pictures.wanted_remote().len(), 2);
    // What comes is a picture, or a failure that says what it was.
    pictures.remote_arrived(url, png(8, 8), 1);
    assert!(matches!(pictures.remote(url, 2), Some(Remote::Ready(_))));
    assert_eq!(pictures.wanted_remote().len(), 1);
    pictures.remote_arrived("HTTP://example.org/other.gif", b"<html>moved</html>".to_vec(), 2);
    assert_eq!(
        pictures.remote_peek("HTTP://example.org/other.gif"),
        Some(&Remote::Failed(Arc::from("máy chủ gửi một trang web thay vì ảnh")))
    );
    assert!(pictures.wanted_remote().is_empty());
    pictures.remote_failed("https://example.org/gone.png", "  404\r\n not found. ", 2);
    assert_eq!(pictures.remote_peek("https://example.org/gone.png"), Some(&Remote::Failed(Arc::from("404 not found"))));
    // Had already: not wanted again; a failure forgotten may be.
    assert!(!pictures.want_remote(url));
    assert!(pictures.forget_failure("https://example.org/gone.png"));
    assert!(pictures.want_remote("https://example.org/gone.png"));
    assert_eq!(pictures.take_wanted_remote().len(), 1);
    assert!(pictures.wanted_remote().is_empty());
    assert_eq!(pictures.remote_ready().count(), 1);
    assert_eq!(pictures.remote_counts().0, 2);
}

#[test]
fn a_picture_on_its_way_is_not_wanted_again_until_it_is_handed_in() {
    let mut pictures = Pictures::default();
    let (came, failed) = ("https://example.org/came.png", "https://example.org/failed.png");
    assert!(pictures.want_remote(came) && pictures.want_remote(failed));
    assert_eq!(pictures.take_wanted_remote().len(), 2);
    // Every frame drawn while the two are downloading asks for them again.
    for _ in 0..3 {
        assert!(!pictures.want_remote(came) && !pictures.want_remote(failed));
        assert!(pictures.take_wanted_remote().is_empty());
    }
    pictures.remote_arrived(came, png(8, 8), 1);
    pictures.remote_failed(failed, "404", 1);
    assert!(!pictures.want_remote(came) && !pictures.want_remote(failed), "handed in");
    assert!(pictures.forget_failure(failed));
    assert!(pictures.want_remote(failed), "no longer on its way: it may be got again");
}

#[test]
fn what_is_wanted_from_the_web_is_capped() {
    let mut pictures = Pictures::default();
    for i in 0..REMOTE_PICTURES + 20 {
        let _ = pictures.want_remote(&format!("https://example.org/{i}.png"));
    }
    assert_eq!(pictures.wanted_remote().len(), REMOTE_PICTURES);
}

#[test]
fn a_large_picture_is_decoded_beside_the_window() {
    let ctx = context();
    let mut pictures = Pictures::default();
    let (photo, small) = (Arc::new(jpeg(1600, 1200)), Arc::new(png(32, 32)));
    let shown = egui::vec2(400.0, 300.0);
    assert!(matches!(pictures.texture(&ctx, &photo, shown), Picture::Pending));
    // What is small does not wait for it.
    assert!(matches!(pictures.texture(&ctx, &small, egui::vec2(32.0, 32.0)), Picture::Ready(_)));
    let started = std::time::Instant::now();
    while !matches!(pictures.texture(&ctx, &photo, shown), Picture::Ready(_)) {
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "it never came");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(pictures.decodes(), 2, "each once");
    // One that is cut short is a stand-in, not a wait without end.
    let mut cut = png(1600, 1200);
    cut.truncate(cut.len() / 2);
    let cut = Arc::new(cut);
    let started = std::time::Instant::now();
    while !matches!(pictures.texture(&ctx, &cut, shown), Picture::Failed) {
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "it never failed");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    step(&ctx);
}

#[test]
fn pictures_of_the_message_on_screen_are_not_let_go_of_for_one_that_comes() {
    let mut pictures = Pictures::default();
    let url = |i: usize| format!("https://example.org/{i}.png");
    // More than are kept, asked about in each frame as a message on screen does.
    let many = REMOTE_PICTURES + 5;
    for i in 0..many {
        let frame = 10 + i as u64;
        for shown in 0..i {
            assert!(pictures.remote(&url(shown), frame).is_some(), "{shown} was let go of when {i} came");
        }
        // It comes before the next frame, or in it.
        pictures.remote_arrived(&url(i), png(8, 8), frame + (i % 2) as u64);
    }
    // Once the message is closed they make room.
    pictures.remote_arrived("https://example.org/other.png", png(8, 8), 1000);
    assert_eq!(pictures.remote_counts().0, REMOTE_PICTURES);
}
