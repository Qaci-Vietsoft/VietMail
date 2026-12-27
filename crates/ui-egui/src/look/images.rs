// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Ported to VietMail from MailCraft crates/ui-egui/src/reading/images.rs; changes for VietMail noted inline.
//! Pictures inside a message: the ones attached to it (`cid:`) and, when the owner asked for
//! them, the ones it refers to on the web; decoded and kept as textures.
//!
//! Nothing here goes and gets anything: a picture is the bytes of an attachment of the message
//! being read, or bytes handed in from outside because the owner asked ([`Pictures::remote_arrived`])
//! and that are kept here by their address for as long as the program runs, or it is a placeholder.
//! Either way the bytes are hostile, so everything is capped: how large a file is looked at, how
//! large a picture is decoded, how much memory decoding may take, how large a texture is made,
//! how many are kept. A picture that is too large, damaged or of a kind that isn't decoded (PNG,
//! JPEG, GIF and WebP are; one that moves shows its first frame) is a placeholder, not an error.
//!
//! VietMail changes:
//! - **No SVG.** MailCraft draws SVG drawings with `resvg` on a thread of their own; VietMail has
//!   no such crate, so a drawing is a picture of a kind that isn't shown (a placeholder). The
//!   reading-thread machinery is gone; [`Pictures::is_reading`] is always `false` and
//!   [`Pictures::reads`] always 0, kept so the layout reads as MailCraft's.
//! - **Attachments by `cid:`** are found in [`Parts`], made from VietMail's
//!   `MessageView::inline_images` (content id → bytes), not in a `mailcraft_model::Message`.
//! - **Pictures on the web are never fetched here, nor by the host on this module's behalf.**
//!   MailCraft's host downloads them when the owner allows; here the app may note what it wants
//!   ([`Pictures::want_remote`], read back by [`Pictures::take_wanted_remote`]) and hand in what
//!   came ([`Pictures::remote_arrived`], [`Pictures::remote_failed`]). Nothing is noted unless
//!   the app calls `want_remote`, which it does only on the owner's say-so.
//! - Words shown to the owner are Vietnamese (VietMail's interface language), with no `tl!`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, mpsc};

use eframe::egui;

/// Largest attached picture that is looked at, in bytes (MailCraft's
/// `mailcraft_model::shown::MAX_PICTURE_BYTES`).
pub const MAX_PICTURE_BYTES: usize = 24 * 1024 * 1024;

/// Longest side of a picture that is decoded, in pixels.
pub const MAX_PICTURE_SIDE: u32 = 16_384;

/// Most pixels of a picture that is decoded.
pub const MAX_PICTURE_PIXELS: u64 = 48_000_000;

/// Most memory decoding one picture may take, in bytes.
const MAX_DECODE_BYTES: u64 = 320 * 1024 * 1024;

/// Most pixels of a picture that is decoded while the window waits. VietMail change: a larger one
/// (a photo) takes long enough to be felt, and is decoded on a thread of its own.
const AT_ONCE_PIXELS: u64 = 500_000;

/// Longest side of a texture, in pixels (less where the graphics card allows less).
pub const MAX_TEXTURE_SIDE: u32 = 8_192;

/// Most pixels of a texture; a larger picture is scaled down to this.
pub const MAX_TEXTURE_PIXELS: u64 = 8_000_000;

/// Longest side of a picture copied to the clipboard, in pixels (MailCraft's
/// `crate::MAX_PICTURE_SIDE`).
pub const MAX_CLIPBOARD_SIDE: usize = 4096;

/// Most pictures kept, and the most memory their textures may take, in bytes. The least recently
/// shown go first; what is on screen is never let go of for another, and a picture past these
/// once that is done is a stand-in. So the count stays at what one screen of a newsletter may show
/// at once (rows of small pictures), and the bytes hold two of the largest textures
/// ([`MAX_TEXTURE_PIXELS`], 32 MB each) with a screen of others beside them.
pub const CACHE_PICTURES: usize = 64;
pub const CACHE_BYTES: usize = 96 * 1024 * 1024;

/// Seconds without a picture being shown after which the textures are let go.
const IDLE_SECONDS: f64 = 5.0;

/// Textures are made in steps of this many pixels of width.
const WIDTH_STEP: u32 = 64;

/// Most different pictures of one message that are shown; the rest are placeholders.
pub const MAX_PICTURES_PER_MESSAGE: usize = mailcraft_html::MAX_PICTURES;

/// Most pictures from the web that are kept, and the most their bytes (as they came) may take.
/// The least recently shown go first. Nothing of them is written to disk from here.
/// (Those of a message on screen are kept whatever these say: each is asked for at every frame.)
pub const REMOTE_PICTURES: usize = 150;
pub const REMOTE_BYTES: usize = 48 * 1024 * 1024;

/// Longest content id looked up, in bytes (RFC 5322's longest line).
const MAX_ID_BYTES: usize = 998;

/// The frame the window is at: the main window's count, whichever window is being laid out, so
/// that what was shown last can be told in all of them alike.
pub fn frame(ctx: &egui::Context) -> u64 {
    ctx.cumulative_pass_nr_for(egui::ViewportId::ROOT)
}

/// Whether a picture's address is one on the web (`http://` or `https://`): the only kind that
/// is ever asked for.
pub fn is_remote(src: &str) -> bool {
    let src = src.trim_start();
    ["http://", "https://"]
        .iter()
        .any(|scheme| src.get(..scheme.len()).is_some_and(|start| start.eq_ignore_ascii_case(scheme)))
}

// ---- attachments by content id (VietMail: in place of `mailcraft_model::shown::PartIndex`) ----

/// One picture attached to the message, by its content id.
#[derive(Clone, Debug)]
pub struct Part {
    /// Its content id, as the message gives it (without the angle brackets).
    pub content_id: String,
    /// Its bytes. (An `Arc<Vec<u8>>`, as the pictures written into a message are, so that both
    /// are kept in [`Pictures`] alike.)
    pub data: Arc<Vec<u8>>,
}

/// The pictures attached to a message, found by the `cid:` addresses that refer to them.
///
/// VietMail change: made from `MessageView::inline_images` (content id → bytes). The bytes are
/// copied once into the form [`Pictures`] keeps; keep one `Parts` for as long as the message is
/// shown (a picture whose bytes nothing else holds is forgotten, [`Pictures`]). A part larger than
/// [`MAX_PICTURE_BYTES`] is left out: it would not be shown.
#[derive(Clone, Debug, Default)]
pub struct Parts {
    parts: Vec<Part>,
    /// The first part of each content id, as written.
    exact: HashMap<String, usize>,
    /// The first part of each content id in lower case.
    folded: HashMap<String, usize>,
}

impl Parts {
    /// The parts of a message's `inline_images`.
    pub fn new(inline_images: &BTreeMap<String, Arc<[u8]>>) -> Parts {
        let mut out = Parts::default();
        for (id, bytes) in inline_images {
            let id = id.trim().trim_start_matches('<').trim_end_matches('>');
            if id.is_empty() || bytes.len() > MAX_PICTURE_BYTES {
                continue;
            }
            let at = out.parts.len();
            out.exact.entry(id.to_string()).or_insert(at);
            out.folded.entry(id.to_ascii_lowercase()).or_insert(at);
            out.parts.push(Part { content_id: id.to_string(), data: Arc::new(bytes.to_vec()) });
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    /// VietMail: what the parts are, in a number: their content ids and sizes. Two `Parts` made
    /// from the same attachments have the same one, so a layout kept for a message is made again
    /// only when its pictures changed (`look::view`).
    pub fn fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for part in &self.parts {
            part.content_id.hash(&mut hasher);
            part.data.len().hash(&mut hasher);
        }
        hasher.finish()
    }

    /// The part `src` names (`cid:…`, in any letter case, with or without angle brackets,
    /// percent-escaped or not), with its index. Anything that isn't `cid:` is nothing of this
    /// message's.
    pub fn find(&self, src: &str) -> Option<(usize, &Part)> {
        if self.exact.is_empty() {
            return None;
        }
        let id = content_id(src.as_bytes())?;
        let decoded = percent_decode(&id);
        let at = self.exact.get(id.as_str()).or_else(|| self.exact.get(decoded.as_str())).copied().or_else(|| {
            let either = [self.folded.get(&id.to_ascii_lowercase()), self.folded.get(&decoded.to_ascii_lowercase())];
            either.into_iter().flatten().min().copied()
        })?;
        self.parts.get(at).map(|p| (at, p))
    }
}

/// The content id of a `cid:` address (MailCraft's `mailcraft_model::shown::content_id`).
fn content_id(src: &[u8]) -> Option<String> {
    let src = src.trim_ascii();
    let scheme = src.get(..4)?;
    if !scheme.eq_ignore_ascii_case(b"cid:") {
        return None;
    }
    let id = src.get(4..)?.trim_ascii();
    // The angle brackets as written, or as an attribute escapes them (a quote carries `&lt;…&gt;`).
    let id = id.strip_prefix(b"<").or_else(|| strip_prefix_ignore_case(id, b"&lt;")).unwrap_or(id);
    let id = id.strip_suffix(b">").or_else(|| strip_suffix_ignore_case(id, b"&gt;")).unwrap_or(id);
    if id.is_empty() || id.len() > MAX_ID_BYTES {
        return None;
    }
    std::str::from_utf8(id).ok().map(str::to_string)
}

fn strip_prefix_ignore_case<'a>(bytes: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    let (head, rest) = bytes.split_at_checked(prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then_some(rest)
}

fn strip_suffix_ignore_case<'a>(bytes: &'a [u8], suffix: &[u8]) -> Option<&'a [u8]> {
    let (rest, tail) = bytes.split_at_checked(bytes.len().checked_sub(suffix.len())?)?;
    tail.eq_ignore_ascii_case(suffix).then_some(rest)
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        let escape = (b == b'%')
            .then(|| text.get(i.saturating_add(1)..i.saturating_add(3)))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escape {
            Some(byte) => {
                out.push(byte);
                i = i.saturating_add(3);
            }
            None => {
                out.push(b);
                i = i.saturating_add(1);
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

// ---- decoding ----

/// The kinds of picture shown, by what their bytes are.
pub(crate) const KINDS: &[image::ImageFormat] =
    &[image::ImageFormat::Png, image::ImageFormat::Jpeg, image::ImageFormat::Gif, image::ImageFormat::WebP];

/// The reader of a picture's bytes, when they are one of `kinds` and within the caps.
fn reader<'a>(data: &'a [u8], kinds: &[image::ImageFormat]) -> Option<image::ImageReader<std::io::Cursor<&'a [u8]>>> {
    if data.len() > MAX_PICTURE_BYTES {
        return None;
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format().ok()?;
    // By what the bytes are, never by what their name or their server says they are.
    if !kinds.contains(&reader.format()?) {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_PICTURE_SIDE);
    limits.max_image_height = Some(MAX_PICTURE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    Some(reader)
}

/// A picture's size in pixels, from its header alone. `None` for bytes that are not a picture
/// that is decoded here (VietMail: an SVG drawing among them), and for one over the caps.
pub fn probe(data: &[u8]) -> Option<[u32; 2]> {
    probe_as(data, KINDS)
}

/// [`probe`] for raster pictures only. (VietMail: the same as [`probe`]; kept for the callers.)
pub fn probe_raster(data: &[u8]) -> Option<[u32; 2]> {
    probe_as(data, KINDS)
}

/// Whether bytes that came from the web may be a picture shown here.
pub fn seems_a_picture(data: &[u8]) -> bool {
    probe_as(data, KINDS).is_some()
}

fn probe_as(data: &[u8], kinds: &[image::ImageFormat]) -> Option<[u32; 2]> {
    // A decoder is somebody else's code reading hostile bytes: should it panic, that is a damaged picture.
    let size =
        std::panic::catch_unwind(|| reader(data, kinds).and_then(|r| r.into_dimensions().ok())).ok().flatten()?;
    let (w, h) = size;
    let within = w >= 1
        && h >= 1
        && w <= MAX_PICTURE_SIDE
        && h <= MAX_PICTURE_SIDE
        && u64::from(w) * u64::from(h) <= MAX_PICTURE_PIXELS;
    within.then_some([w, h])
}

/// The size a picture of `size` pixels is kept at, when no side may pass `max_side` and it is
/// shown at most `max_width` pixels wide.
pub(super) fn kept_size(size: [u32; 2], max_side: u32, max_width: u32) -> [u32; 2] {
    let [w, h] = size.map(|v| f64::from(v.max(1)));
    let max_side = f64::from(max_side.clamp(1, MAX_TEXTURE_SIDE));
    let scale = (f64::from(max_width.max(1)) / w)
        .min(max_side / w)
        .min(max_side / h)
        .min((MAX_TEXTURE_PIXELS as f64 / (w * h)).sqrt())
        .min(1.0);
    [(w * scale).round().max(1.0) as u32, (h * scale).round().max(1.0) as u32]
}

/// Decode a picture, scaled down to fit a texture. `None` when it cannot be decoded.
pub fn decode(data: &[u8], max_side: u32, max_width: u32) -> Option<egui::ColorImage> {
    decode_as(data, max_side, max_width, KINDS)
}

/// [`decode`] for raster pictures only. (VietMail: the same as [`decode`].)
pub fn decode_raster(data: &[u8], max_side: u32, max_width: u32) -> Option<egui::ColorImage> {
    decode_as(data, max_side, max_width, KINDS)
}

fn decode_as(data: &[u8], max_side: u32, max_width: u32, kinds: &[image::ImageFormat]) -> Option<egui::ColorImage> {
    let size = probe_as(data, kinds)?;
    let decoded = std::panic::catch_unwind(|| reader(data, kinds).and_then(|r| r.decode().ok())).ok().flatten()?;
    let rgba = decoded.into_rgba8();
    let [w, h] = kept_size(size, max_side, max_width);
    let rgba = if [w, h] == [rgba.width(), rgba.height()] { rgba } else { image::imageops::thumbnail(&rgba, w, h) };
    let size = [usize::try_from(rgba.width()).ok()?, usize::try_from(rgba.height()).ok()?];
    (rgba.as_raw().len() == size[0].checked_mul(size[1])?.checked_mul(4)?)
        .then(|| egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

/// A picture's pixels for the clipboard: width, height and RGBA bytes. `None` for bytes that
/// are not a picture the pane shows, one with a side over [`MAX_CLIPBOARD_SIDE`] (by its header
/// and by the frame decoded), and one whose decoder fails or panics. The only way a picture is
/// decoded for the clipboard.
pub fn picture_rgba(data: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let side = MAX_CLIPBOARD_SIDE;
    let fits = |w: u32, h: u32| {
        w >= 1 && h >= 1 && usize::try_from(w).is_ok_and(|w| w <= side) && usize::try_from(h).is_ok_and(|h| h <= side)
    };
    let [w, h] = probe_raster(data)?;
    if !fits(w, h) {
        return None;
    }
    // A decoder is somebody else's code reading hostile bytes: should it panic, that is a damaged picture.
    let decoded = std::panic::catch_unwind(|| reader(data, KINDS).and_then(|r| r.decode().ok())).ok().flatten()?;
    let rgba = decoded.into_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    let (width, height) = (usize::try_from(w).ok()?, usize::try_from(h).ok()?);
    (fits(w, h) && rgba.as_raw().len() == width.checked_mul(height)?.checked_mul(4)?)
        .then(|| (width, height, rgba.into_raw()))
}

// ---- the cache ----

/// What is known of one attachment as a picture.
struct Entry {
    /// The bytes. Kept so that the address they are at stays theirs while the entry lives.
    data: Arc<Vec<u8>>,
    /// Its size in pixels; `None` when it is not a picture that can be shown.
    size: Option<[u32; 2]>,
    texture: Option<egui::TextureHandle>,
    /// It was tried and could not be decoded.
    failed: bool,
    /// The frame it was last asked for.
    used: u64,
}

impl Entry {
    fn bytes(&self) -> usize {
        self.texture.as_ref().map_or(0, |t| t.resolution().iter().product::<usize>().saturating_mul(4))
    }
}

/// A picture, as far as it has come.
pub enum Picture {
    Ready(egui::TextureHandle),
    /// Not decoded yet: at most one picture is decoded in a frame, so that a message full of them
    /// opens at once and fills in. The window is painted again when it is time to ask again.
    Pending,
    /// It cannot be shown.
    Failed,
}

/// What became of a picture from the web that was asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Remote {
    /// Its bytes, as they were handed in.
    Ready(Arc<Vec<u8>>),
    /// It could not be had, or what came was not a picture: why, in words that read on after
    /// "không tải được:" ([`reason`] makes them fit to show). It is not asked for again unless
    /// the owner says so ([`Pictures::forget_failure`]).
    Failed(Arc<str>),
}

/// VietMail: a large picture being decoded on a thread of its own.
struct Decoding {
    data: Arc<Vec<u8>>,
    done: mpsc::Receiver<Option<egui::ColorImage>>,
}

impl Decoding {
    fn start(ctx: &egui::Context, data: &Arc<Vec<u8>>, max_side: u32, max_width: u32) -> Decoding {
        /// Paints the window again when the thread ends, however it does.
        struct Wake(egui::Context);
        impl Drop for Wake {
            fn drop(&mut self) {
                self.0.request_repaint();
            }
        }
        let (send, done) = mpsc::channel();
        let (bytes, wake) = (Arc::clone(data), Wake(ctx.clone()));
        // A thread that can't be started drops `send`, which reads as a picture that failed.
        let _ = std::thread::Builder::new().name("mail-picture".into()).spawn(move || {
            let _wake = wake;
            let send = send;
            let _ = send.send(decode(&bytes, max_side, max_width));
        });
        Decoding { data: Arc::clone(data), done }
    }
}

struct RemoteEntry {
    state: Remote,
    /// The frame it was last asked about by a message on screen.
    used: u64,
}

impl RemoteEntry {
    fn bytes(&self) -> usize {
        match &self.state {
            Remote::Ready(data) => data.len(),
            Remote::Failed(why) => why.len(),
        }
    }
}

/// Longest reason kept for a picture that failed, in characters.
pub(super) const MAX_REASON: usize = 160;

/// A reason for a failure as it is kept and shown: one line, no control characters, not long.
/// The words may be a server's, so they are as hostile as anything else that comes from outside.
pub fn reason(text: &str) -> Arc<str> {
    let words: Vec<&str> =
        text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect();
    let line = words.join(" ");
    let line = line.trim_end_matches(['.', ':', ' ']);
    if line.is_empty() {
        return Arc::from("tải xuống không thành công");
    }
    if line.chars().count() <= MAX_REASON {
        Arc::from(line)
    } else {
        line.chars().take(MAX_REASON).chain(['…']).collect::<String>().into()
    }
}

/// Why bytes that came are not shown as a picture: what they look like instead. For the owner,
/// who asked for a picture and sees a stand-in. (VietMail: in Vietnamese; an SVG drawing is a
/// kind that isn't shown here.)
pub fn not_a_picture(data: &[u8]) -> &'static str {
    let starts = |magic: &[u8]| data.starts_with(magic);
    let text = || {
        let head = String::from_utf8_lossy(data.get(..data.len().min(600)).unwrap_or(&[])).to_ascii_lowercase();
        (head.trim_start().starts_with('<') || head.contains("<html"), head.contains("<svg"))
    };
    if data.is_empty() {
        "máy chủ không gửi gì"
    } else if data.len() > MAX_PICTURE_BYTES {
        "ảnh quá lớn để hiển thị"
    } else if data.get(4..8) == Some(&b"ftyp"[..]) {
        "đây là loại ảnh chưa hiển thị được ở đây (AVIF hoặc HEIC)"
    } else if starts(b"\x89PNG")
        || starts(b"\xff\xd8\xff")
        || starts(b"GIF8")
        || (starts(b"RIFF") && data.get(8..12) == Some(&b"WEBP"[..]))
    {
        "ảnh bị hỏng hoặc quá lớn để hiển thị"
    } else if starts(b"BM") || starts(b"\0\0\x01\0") || starts(b"II*\0") || starts(b"MM\0*") {
        "đây là loại ảnh chưa hiển thị được ở đây"
    } else {
        match text() {
            (_, true) => "đây là hình vẽ SVG, chưa hiển thị được ở đây",
            (true, false) => "máy chủ gửi một trang web thay vì ảnh",
            _ => "thứ máy chủ gửi không phải là ảnh",
        }
    }
}

/// The pictures of the messages read lately, decoded.
#[derive(Default)]
pub struct Pictures {
    entries: Vec<Entry>,
    /// The frame in which a picture was last decoded.
    decoded_in: Option<u64>,
    /// The large picture being decoded: one at a time, for the memory it takes.
    decoding: Option<Decoding>,
    /// The time (egui's, in seconds) at which a texture was last asked for.
    asked_at: Option<f64>,
    /// How many pictures have been decoded.
    #[cfg(test)]
    decodes: usize,
    /// Pictures from the web, by their address as the message wrote it.
    remote: HashMap<Arc<str>, RemoteEntry>,
    /// VietMail: the pictures on the web the app was asked to get (on the owner's say-so), in the
    /// order asked, not yet handed in nor taken. At most [`REMOTE_PICTURES`].
    wanted: Vec<Arc<str>>,
    /// VietMail: the pictures taken to be got and not yet handed in: not noted as wanted again.
    on_the_way: HashSet<Arc<str>>,
}

impl Pictures {
    /// The window's pictures.
    pub fn of(ctx: &egui::Context) -> Arc<Mutex<Pictures>> {
        ctx.data_mut(|d| {
            d.get_temp_mut_or_default::<Arc<Mutex<Pictures>>>(egui::Id::unique("vietmail-inline-pictures")).clone()
        })
    }

    fn entry(&mut self, data: &Arc<Vec<u8>>, frame: u64) -> Option<&mut Entry> {
        let index = match self.entries.iter().position(|e| Arc::ptr_eq(&e.data, data)) {
            Some(index) => index,
            // The same picture as new bytes (a message read again is parsed again, and the
            // pictures written into it come anew): its entry is kept, and holds these from now on,
            // so that the next look finds it at once and the old bytes go.
            None => match self.entries.iter().position(|e| e.data.len() == data.len() && e.data == *data) {
                Some(index) => {
                    if let Some(entry) = self.entries.get_mut(index) {
                        entry.data = data.clone();
                    }
                    index
                }
                None => {
                    self.forget_unheld();
                    // (VietMail: an SVG drawing has no size here: it is not shown.)
                    let size = probe(data);
                    self.entries.push(Entry { data: data.clone(), size, texture: None, failed: false, used: frame });
                    self.entries.len().saturating_sub(1)
                }
            },
        };
        let entry = self.entries.get_mut(index)?;
        entry.used = frame;
        Some(entry)
    }

    /// The size in pixels of an attachment that is a picture; `None` when it cannot be shown.
    pub fn size(&mut self, data: &Arc<Vec<u8>>, frame: u64) -> Option<[u32; 2]> {
        let size = self.entry(data, frame).and_then(|e| e.size);
        self.trim(frame);
        size
    }

    /// Whether an attachment is an SVG drawing still being read. VietMail: drawings are not
    /// shown, so never.
    pub fn is_reading(&mut self, _data: &Arc<Vec<u8>>, _frame: u64) -> bool {
        false
    }

    /// How many drawings have been read. VietMail: none ever are.
    pub fn reads(&self) -> u64 {
        0
    }

    /// What became of the picture at `url`, when it was handed in; a message on screen is asking.
    pub fn remote(&mut self, url: &str, frame: u64) -> Option<Remote> {
        let entry = self.remote.get_mut(url)?;
        entry.used = frame;
        Some(entry.state.clone())
    }

    /// The same, for the curious: it does not count as being shown.
    pub fn remote_peek(&self, url: &str) -> Option<&Remote> {
        self.remote.get(url).map(|entry| &entry.state)
    }

    /// The pictures from the web that have come, by their address.
    pub fn remote_ready(&self) -> impl Iterator<Item = (&str, &Arc<Vec<u8>>)> {
        self.remote.iter().filter_map(|(url, entry)| match &entry.state {
            Remote::Ready(data) => Some((url.as_ref(), data)),
            Remote::Failed(_) => None,
        })
    }

    /// VietMail: note that the picture at `url` is wanted from the web. Call only on the owner's
    /// say-so (they allowed pictures for this message or sender): nothing here fetches it; the app
    /// reads the list ([`Pictures::wanted_remote`], [`Pictures::take_wanted_remote`]) and hands in
    /// what came. An address that is not `http(s)`, one already had, noted or on its way, and one
    /// past [`REMOTE_PICTURES`] noted, is not noted. Whether it was.
    pub fn want_remote(&mut self, url: &str) -> bool {
        let url = url.trim();
        if !is_remote(url)
            || self.remote.contains_key(url)
            || self.on_the_way.contains(url)
            || self.wanted.len() >= REMOTE_PICTURES
            || self.wanted.iter().any(|w| w.as_ref() == url)
        {
            return false;
        }
        self.wanted.push(Arc::from(url));
        true
    }

    /// VietMail: the pictures noted as wanted and not yet handed in, in the order noted.
    pub fn wanted_remote(&self) -> &[Arc<str>] {
        &self.wanted
    }

    /// VietMail: take the pictures noted as wanted. The app is going to get them, and hands in
    /// each ([`Pictures::remote_arrived`], [`Pictures::remote_failed`]): until then it is on its
    /// way and is not wanted again.
    pub fn take_wanted_remote(&mut self) -> Vec<Arc<str>> {
        let taken = std::mem::take(&mut self.wanted);
        self.on_the_way.extend(taken.iter().cloned());
        taken
    }

    /// VietMail: hand in the bytes that came for the picture at `url` (the app got them on the
    /// owner's say-so). Bytes that are not a picture shown here are kept as a failure that says
    /// what they look like ([`not_a_picture`]).
    pub fn remote_arrived(&mut self, url: &str, bytes: Vec<u8>, frame: u64) {
        let url = url.trim();
        self.wanted.retain(|w| w.as_ref() != url);
        self.on_the_way.remove(url);
        let state = if seems_a_picture(&bytes) {
            Remote::Ready(Arc::new(bytes))
        } else {
            Remote::Failed(Arc::from(not_a_picture(&bytes)))
        };
        self.set_remote(Arc::from(url), state, frame);
    }

    /// VietMail: the picture at `url` could not be had: `why`, in words that read on after
    /// "không tải được:" (made fit to show by [`reason`]).
    pub fn remote_failed(&mut self, url: &str, why: &str, frame: u64) {
        let url = url.trim();
        self.wanted.retain(|w| w.as_ref() != url);
        self.on_the_way.remove(url);
        self.set_remote(Arc::from(url), Remote::Failed(reason(why)), frame);
    }

    /// Forget what became of the picture at `url` when it failed, so that it is asked for
    /// again; whether there was such a failure to forget.
    pub fn forget_failure(&mut self, url: &str) -> bool {
        let failed = matches!(self.remote.get(url), Some(RemoteEntry { state: Remote::Failed(_), .. }));
        if failed {
            self.remote.remove(url);
        }
        failed
    }

    /// Forget every picture from the web that is kept: they are asked for again when wanted.
    pub fn forget_remote(&mut self) {
        self.remote.clear();
        self.wanted.clear();
    }

    /// Let go of every picture kept, its texture and what it was decoded from, and of the
    /// pictures from the web: each is made again, and asked for again, when it is next shown.
    pub fn let_go(&mut self) {
        self.entries.clear();
        self.remote.clear();
        self.wanted.clear();
        self.decoded_in = None;
        self.decoding = None;
        self.asked_at = None;
    }

    /// Keep what became of the picture at `url`.
    pub fn set_remote(&mut self, url: Arc<str>, state: Remote, frame: u64) {
        self.remote.insert(url, RemoteEntry { state, used: frame });
        // Forget the ones asked about longest ago while there are too many or they take too much.
        // (VietMail: a picture comes between two frames, when those on screen were last asked about
        // in the frame before.)
        loop {
            let bytes: usize = self.remote.values().map(RemoteEntry::bytes).fold(0, usize::saturating_add);
            if self.remote.len() <= REMOTE_PICTURES && bytes <= REMOTE_BYTES {
                return;
            }
            let oldest = self
                .remote
                .iter()
                .filter(|(_, e)| e.used.saturating_add(1) < frame)
                .min_by_key(|(_, e)| e.used)
                .map(|(url, _)| url.clone());
            match oldest {
                Some(url) => drop(self.remote.remove(&url)),
                // Everything left is on screen now.
                None => return,
            }
        }
    }

    /// The texture of a picture shown in a rectangle of `shown` points, decoding it when no other
    /// picture was decoded in this frame. The texture is made for that rectangle (in steps of
    /// [`WIDTH_STEP`] pixels), and again only when a larger one is asked for. One that would take
    /// the cache over [`CACHE_BYTES`] or [`CACHE_PICTURES`], once what is not on screen is let go,
    /// is not made: the picture is a stand-in.
    pub fn texture(&mut self, ctx: &egui::Context, data: &Arc<Vec<u8>>, shown: egui::Vec2) -> Picture {
        let frame = frame(ctx);
        self.asked_at = Some(ctx.input(|i| i.time));
        self.take_decoded(ctx);
        let busy = self.decoded_in == Some(frame);
        if self.entry(data, frame).is_none() {
            return Picture::Failed;
        }
        let Some(index) = self.entries.iter().position(|e| Arc::ptr_eq(&e.data, data)) else { return Picture::Failed };
        let (size, failed, have) = match self.entries.get(index) {
            Some(e) => (e.size, e.failed, e.texture.clone()),
            None => return Picture::Failed,
        };
        let ready = |have: Option<egui::TextureHandle>| have.map_or(Picture::Failed, Picture::Ready);
        let Some(size) = size.filter(|_| !failed) else { return ready(have) };
        let max_side = u32::try_from(ctx.input(|i| i.max_texture_side)).unwrap_or(MAX_TEXTURE_SIDE);
        // The width the rectangle needs, in physical pixels (a picture is stretched to its
        // rectangle, so a tall one in a narrow rectangle needs the width its height asks for),
        // never wider than the widest the reading pane shows a picture.
        let [w, h] = size.map(|v| v.max(1) as f32);
        let points = shown.x.max(shown.y * w / h);
        let points = if points.is_finite() { points.clamp(1.0, super::MAX_BODY_WIDTH) } else { 1.0 };
        let wanted = (points * ctx.pixels_per_point()).ceil().clamp(1.0, MAX_TEXTURE_SIDE as f32) as u32;
        let wanted = wanted.div_ceil(WIDTH_STEP).saturating_mul(WIDTH_STEP).min(MAX_TEXTURE_SIDE);
        let [kw, kh] = kept_size(size, max_side, wanted);
        if have.as_ref().is_some_and(|t| t.resolution()[0] >= usize::try_from(kw).unwrap_or(usize::MAX)) {
            return ready(have);
        }
        // What the others take, once what is not on screen is let go.
        self.trim(frame);
        let Some(index) = self.entries.iter().position(|e| Arc::ptr_eq(&e.data, data)) else { return Picture::Failed };
        let others = self.entries.iter().enumerate().filter(|(i, _)| *i != index);
        let bytes: usize = others.clone().map(|(_, e)| e.bytes()).fold(0, usize::saturating_add);
        let textures = others.filter(|(_, e)| e.texture.is_some()).count();
        let cost = usize::try_from(kw)
            .unwrap_or(usize::MAX)
            .saturating_mul(usize::try_from(kh).unwrap_or(usize::MAX))
            .saturating_mul(4);
        if bytes.saturating_add(cost) > CACHE_BYTES || (have.is_none() && textures >= CACHE_PICTURES) {
            return ready(have);
        }
        if u64::from(size[0]) * u64::from(size[1]) > AT_ONCE_PIXELS {
            if self.decoding.is_none() {
                self.decoding = Some(Decoding::start(ctx, data, max_side, wanted));
            }
            return have.map_or(Picture::Pending, Picture::Ready);
        }
        if busy {
            ctx.request_repaint();
            return have.map_or(Picture::Pending, Picture::Ready);
        }
        let Some(entry) = self.entries.get_mut(index) else { return Picture::Failed };
        let picture = match decode(&entry.data, max_side, wanted) {
            Some(image) => {
                let texture = ctx.load_texture("vietmail-inline-picture", image, egui::TextureOptions::LINEAR);
                entry.texture = Some(texture.clone());
                Picture::Ready(texture)
            }
            None => {
                entry.failed = true;
                entry.texture = None;
                Picture::Failed
            }
        };
        self.decoded_in = Some(frame);
        #[cfg(test)]
        {
            self.decodes += 1;
        }
        picture
    }

    /// Keep the large picture that was being decoded, once it is done.
    fn take_decoded(&mut self, ctx: &egui::Context) {
        let image = match self.decoding.as_ref().map(|d| d.done.try_recv()) {
            None | Some(Err(mpsc::TryRecvError::Empty)) => return,
            Some(Ok(image)) => image,
            Some(Err(mpsc::TryRecvError::Disconnected)) => None,
        };
        let Some(Decoding { data, .. }) = self.decoding.take() else { return };
        #[cfg(test)]
        {
            self.decodes += 1;
        }
        // (Its entry may be gone: scrolled away from, with others in its place.)
        if let Some(entry) = self.entries.iter_mut().find(|e| e.data == data) {
            entry.failed = image.is_none();
            entry.texture = image.map(|image| ctx.load_texture("vietmail-inline-picture", image, egui::TextureOptions::LINEAR));
        }
    }

    /// At the end of a frame: once no picture has been asked for for [`IDLE_SECONDS`] (no message
    /// with pictures is shown), let go of every texture; they are made again when wanted. Until
    /// then the cache is bounded by [`CACHE_BYTES`] and [`CACHE_PICTURES`] alone, so scrolling
    /// away from a picture and back does not decode it again. Nothing repaints an idle window, so
    /// one is asked for when the time is up.
    pub fn release_unseen(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if self.release_at(now) {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(IDLE_SECONDS + 1.0));
        }
    }

    /// [`Pictures::release_unseen`] at the time `now`; whether textures are still held.
    fn release_at(&mut self, now: f64) -> bool {
        self.forget_unheld();
        let idle = self.asked_at.is_none_or(|at| now - at > IDLE_SECONDS);
        if idle {
            self.decoding = None;
            for entry in &mut self.entries {
                entry.texture = None;
            }
        }
        !idle && self.entries.iter().any(|e| e.texture.is_some())
    }

    /// Forget the pictures whose bytes nothing but this holds: no message read has them any more
    /// (its pictures written into it were dropped with it, an attachment with its [`Parts`], a
    /// picture from the web with the pictures kept from the web), so nothing can ask for them
    /// again by these bytes.
    fn forget_unheld(&mut self) {
        self.entries.retain(|e| Arc::strong_count(&e.data) > 1);
    }

    /// Forget the pictures shown longest ago while there are too many or they take too much.
    fn trim(&mut self, frame: u64) {
        loop {
            let bytes: usize = self.entries.iter().map(Entry::bytes).fold(0, usize::saturating_add);
            if self.entries.len() <= CACHE_PICTURES && bytes <= CACHE_BYTES {
                return;
            }
            let oldest = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.used < frame)
                .min_by_key(|(_, e)| e.used)
                .map(|(i, _)| i);
            match oldest {
                Some(index) => drop(self.entries.swap_remove(index)),
                // Everything left is on screen now.
                None => return,
            }
        }
    }

    /// How many pictures are kept, and how many of them are decoded.
    #[cfg(test)]
    pub fn counts(&self) -> (usize, usize) {
        (self.entries.len(), self.entries.iter().filter(|e| e.texture.is_some()).count())
    }

    /// How many pictures have been decoded.
    #[cfg(test)]
    pub fn decodes(&self) -> usize {
        self.decodes
    }

    /// [`Pictures::release_unseen`] as of `seconds` after the last picture was asked for.
    #[cfg(test)]
    pub fn release_after(&mut self, seconds: f64) {
        let at = self.asked_at.unwrap_or(0.0);
        self.release_at(at + seconds);
    }

    /// The bytes the textures of the pictures take.
    #[cfg(test)]
    pub fn texture_bytes(&self) -> usize {
        self.entries.iter().map(Entry::bytes).sum()
    }

    /// How many pictures from the web are kept, and how many bytes of them.
    #[cfg(test)]
    pub fn remote_counts(&self) -> (usize, usize) {
        (self.remote.len(), self.remote.values().map(RemoteEntry::bytes).sum())
    }
}
