//! Bounded, in-memory image cache for the visible messages in this egui context.
use std::collections::{BTreeMap, HashMap};
use std::io::Cursor;
use std::sync::{Arc, Mutex, OnceLock};

use eframe::egui::{self, ColorImage, Id, TextureHandle, Ui};
use image::{ImageFormat, ImageReader, Limits};
use tokio::runtime::Runtime;
use tokio::sync::Semaphore;
use vietmail_core_types::{ImageBlock, ImageSource, ImageState, MessageId};
use vietmail_engine::MessageView;

use crate::look::images::Parts;

/// The pictures attached to a message on screen, as the reader takes them.
struct Attached {
    message: MessageId,
    /// What they were made from.
    from: BTreeMap<String, Arc<[u8]>>,
    parts: Arc<Parts>,
    /// The frame they were last asked for in.
    used: u64,
}

/// The pictures attached to `message` (`from`, by content id), copied into the form the reader
/// takes once, when the message is opened, and kept while it is on screen.
pub(super) fn parts(ctx: &egui::Context, message: MessageId, from: &BTreeMap<String, Arc<[u8]>>) -> Arc<Parts> {
    if from.is_empty() {
        return Arc::default();
    }
    let frame = crate::look::images::frame(ctx);
    let kept = ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Vec<Attached>>>>(Id::unique("reading-attached")).clone());
    let mut kept = kept.lock().unwrap_or_else(|e| e.into_inner());
    kept.retain(|k| k.used.saturating_add(1) >= frame);
    let same = |k: &Attached| k.from.len() == from.len() && k.from.iter().zip(from).all(|(a, b)| a.0 == b.0 && Arc::ptr_eq(a.1, b.1));
    if let Some(k) = kept.iter_mut().find(|k| k.message == message && same(k)) {
        k.used = frame;
        return k.parts.clone();
    }
    kept.retain(|k| k.message != message);
    let parts = Arc::new(Parts::new(from));
    kept.push(Attached { message, from: from.clone(), parts: parts.clone(), used: frame });
    parts
}

pub(super) struct Images<'a> {
    pub message: MessageId,
    pub view: &'a MessageView,
    pub junk: bool,
}

enum Source {
    Remote(String),
    Inline(Arc<[u8]>),
}

struct Texture {
    handle: TextureHandle,
    _budget: tokio::sync::SemaphorePermit<'static>,
}

type ResultSlot = OnceLock<Option<Texture>>;

#[derive(Clone, Default)]
struct Cache {
    entries: HashMap<Id, (u64, Arc<ResultSlot>)>,
    frame: u64,
}

impl Cache {
    fn lookup(&mut self, id: Id, frame: u64) -> Option<(Arc<ResultSlot>, bool)> {
        if frame != self.frame {
            self.entries.retain(|_, (seen, _)| frame.saturating_sub(*seen) <= 2);
            self.frame = frame;
        }
        if let Some((seen, slot)) = self.entries.get_mut(&id) {
            *seen = frame;
            return Some((slot.clone(), false));
        }
        if self.entries.len() >= 96 {
            return None;
        }
        let slot = Arc::new(OnceLock::new());
        self.entries.insert(id, (frame, slot.clone()));
        Some((slot, true))
    }
}

fn decode(bytes: &[u8], max_side: usize) -> Option<ColorImage> {
    let format = image::guess_format(bytes).ok()?;
    if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP) {
        return None;
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    let side = u32::try_from(max_side.min(4096)).ok()?;
    limits.max_image_width = Some(side);
    limits.max_image_height = Some(side);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let rgba = reader.decode().ok()?.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, &rgba))
}

fn background(job: impl Future<Output = ()> + Send + 'static) {
    static POOL: OnceLock<Option<Runtime>> = OnceLock::new();
    if let Some(pool) =
        POOL.get_or_init(|| tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().ok())
    {
        pool.spawn(job);
    }
}

/// Get the web pictures the new reading view noted as wanted (only ever on the owner's say-so:
/// the view notes nothing while remote pictures are hidden), through the same filtered download
/// as before (HTTPS, public addresses only, no redirects, size cap), and hand them in.
pub(super) fn fetch_wanted(ctx: &egui::Context) {
    let pictures = crate::look::images::Pictures::of(ctx);
    let wanted = pictures.lock().map(|mut p| p.take_wanted_remote()).unwrap_or_default();
    for url in wanted {
        let ctx = ctx.clone();
        let pictures = pictures.clone();
        background(async move {
            static LIMIT: Semaphore = Semaphore::const_new(4);
            let Ok(_permit) = LIMIT.acquire().await else { return };
            let got = vietmail_net::http::remote_image(&url).await;
            let frame = crate::look::images::frame(&ctx);
            if let Ok(mut p) = pictures.lock() {
                match got {
                    Some(bytes) => p.remote_arrived(&url, bytes, frame),
                    None => p.remote_failed(&url, "máy chủ không trả về ảnh hợp lệ", frame),
                }
            }
            ctx.request_repaint();
        });
    }
}

impl Images<'_> {
    pub(super) fn draw(&self, ui: &mut Ui, img: &ImageBlock) -> bool {
        let frame = ui.ctx().cumulative_frame_nr();
        let cache_id = Id::unique("reading-images");
        let (id, allowed) = match &img.source {
            ImageSource::Remote { url } => (
                Id::unique((self.message, "remote", url)),
                // Held back by the setting or the sender list: loads only once the user shows them.
                matches!(img.state, ImageState::RemoteAllowed | ImageState::Blocked)
                    && !self.view.decrypted
                    && super::reading_remote::loads_now(ui.ctx(), self.message, self.view),
            ),
            ImageSource::InlineCid { content_id } => (
                Id::unique((self.message, "cid", content_id)),
                img.state == ImageState::Decoded && self.view.inline_images.contains_key(content_id),
            ),
        };
        if self.junk || !allowed {
            // Invalidate queued work as well as cached pixels when a message becomes Junk.
            ui.ctx().data_mut(|d| d.get_temp_mut_or_default::<Cache>(cache_id).entries.remove(&id));
            return false;
        }
        let Some((slot, start)) = ui.ctx().data_mut(|d| d.get_temp_mut_or_default::<Cache>(cache_id).lookup(id, frame))
        else {
            return false;
        };
        if start {
            let source = match &img.source {
                ImageSource::Remote { url } => Source::Remote(url.clone()),
                ImageSource::InlineCid { content_id } => {
                    let Some(bytes) = self.view.inline_images.get(content_id) else { return false };
                    Source::Inline(bytes.clone())
                }
            };
            let ctx = ui.ctx().clone();
            let side = ctx.input(|i| i.max_texture_side);
            let dest = Arc::downgrade(&slot);
            background(async move {
                static LIMIT: Semaphore = Semaphore::const_new(4);
                let Ok(_permit) = LIMIT.acquire().await else { return };
                if dest.strong_count() == 0 {
                    return;
                }
                let bytes = match source {
                    Source::Remote(url) => vietmail_net::http::remote_image(&url).await.map(Arc::from),
                    Source::Inline(bytes) => Some(bytes),
                };
                let Some(dest) = dest.upgrade() else { return };
                let image = bytes.and_then(|data| decode(&data, side));
                let texture = image.and_then(|pixels| {
                    // RGBA8. Release the reservation with the last cached handle.
                    static PIXELS: Semaphore = Semaphore::const_new(32 * 1024 * 1024);
                    let budget = PIXELS.try_acquire_many(u32::try_from(pixels.pixels().len()).ok()?).ok()?;
                    Some(Texture {
                        handle: ctx.load_texture("mail-image", pixels, egui::TextureOptions::LINEAR),
                        _budget: budget,
                    })
                });
                let _ = dest.set(texture);
                ctx.request_repaint();
            });
        }
        let Some(Some(texture)) = slot.get() else { return false };
        let size = texture.handle.resolution_vec2();
        let scale = (ui.available_width() / size.x).clamp(0.0, 1.0);
        ui.add(egui::Image::new(&texture.handle).fit_to_exact_size(size * scale));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetch_jobs_run_off_the_calling_thread() {
        let (tx, rx) = std::sync::mpsc::channel();
        background(async move { tx.send(std::thread::current().id()).unwrap() });
        assert_ne!(rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(), std::thread::current().id());
    }

    #[test]
    fn supported_rasters_respect_the_texture_limit() {
        let raster = image::DynamicImage::new_rgb8(4, 2);
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
            let mut encoded = Cursor::new(Vec::new());
            raster.write_to(&mut encoded, format).unwrap();
            let pixels = decode(encoded.get_ref(), 4096).unwrap();
            assert_eq!(pixels.resolution(), [4, 2]);
            assert!(decode(encoded.get_ref(), 3).is_none());
        }
    }

    #[test]
    fn first_frame_only_and_no_svg() {
        use base64::Engine as _;
        let gif = base64::engine::general_purpose::STANDARD
            .decode("R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==")
            .unwrap();
        let frame = decode(&gif, 4096).unwrap();
        assert_eq!((frame.width(), frame.height()), (1, 1));
        assert!(decode(&gif, 0).is_none());
        assert!(decode(b"<svg/>", 4096).is_none());
    }

    #[test]
    fn cache_deduplicates_pending_and_failed_requests() {
        let mut cache = Cache::default();
        let id = Id::unique("photo");
        let (slot, start) = cache.lookup(id, 1).unwrap();
        assert!(start);
        assert!(!cache.lookup(id, 2).unwrap().1);
        assert!(slot.set(None).is_ok());
        assert!(!cache.lookup(id, 3).unwrap().1);
        assert!(cache.lookup(id, 6).unwrap().1);
    }
}
