// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Ported to VietMail from MailCraft crates/ui-egui/src/reading/tests.rs; changes for VietMail noted inline.
//! Pictures drawn in code, for the tests of [`super::images`] (VietMail: only these helpers of
//! MailCraft's reading-pane tests).

/// Something that looks like a screenshot: a window with a title bar, fields and a button.
fn drawing(w: u32, h: u32) -> image::RgbaImage {
    image::RgbaImage::from_fn(w, h, |x, y| {
        let (fx, fy) = (x as f32 / w.max(1) as f32, y as f32 / h.max(1) as f32);
        let edge = x < 2 || y < 2 || x + 2 >= w || y + 2 >= h;
        let rgb = if edge {
            [0x8a, 0x94, 0xa3]
        } else if fy < 0.12 {
            [0x1f, 0x5f, 0x8b]
        } else if (0.25..0.33).contains(&fy) && (0.08..0.6).contains(&fx)
            || (0.42..0.5).contains(&fy) && (0.08..0.8).contains(&fx)
        {
            [0xff, 0xff, 0xff]
        } else if (0.72..0.86).contains(&fy) && (0.68..0.92).contains(&fx) {
            [0x2e, 0x8b, 0x57]
        } else {
            [0xee, 0xf1, 0xf5]
        };
        image::Rgba([rgb[0], rgb[1], rgb[2], 0xff])
    })
}

/// A round mark on nothing: a picture with transparency.
fn mark(w: u32, h: u32, rgb: [u8; 3]) -> image::RgbaImage {
    image::RgbaImage::from_fn(w, h, |x, y| {
        let (dx, dy) = (x as f32 - w as f32 / 2.0, y as f32 - h as f32 / 2.0);
        let r = w.min(h) as f32 / 2.0 - 1.0;
        let inside = dx * dx + dy * dy <= r * r;
        let bar = dy.abs() < r * 0.14 && dx.abs() < r * 0.6;
        match (inside, bar) {
            (true, true) => image::Rgba([0xff, 0xff, 0xff, 0xff]),
            (true, false) => image::Rgba([rgb[0], rgb[1], rgb[2], 0xff]),
            _ => image::Rgba([0, 0, 0, 0]),
        }
    })
}

fn encode(image: image::DynamicImage, format: image::ImageFormat) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, format).unwrap();
    out.into_inner()
}

pub fn png(w: u32, h: u32) -> Vec<u8> {
    encode(image::DynamicImage::ImageRgba8(drawing(w, h)), image::ImageFormat::Png)
}

pub fn jpeg(w: u32, h: u32) -> Vec<u8> {
    encode(
        image::DynamicImage::ImageRgb8(image::DynamicImage::ImageRgba8(drawing(w, h)).into_rgb8()),
        image::ImageFormat::Jpeg,
    )
}

pub fn gif(w: u32, h: u32) -> Vec<u8> {
    encode(image::DynamicImage::ImageRgba8(mark(w, h, [0x2e, 0x8b, 0x57])), image::ImageFormat::Gif)
}

pub fn webp(w: u32, h: u32) -> Vec<u8> {
    encode(image::DynamicImage::ImageRgba8(drawing(w, h)), image::ImageFormat::WebP)
}
