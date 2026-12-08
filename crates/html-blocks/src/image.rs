//! Inline (`cid:`) image validation.

use imagesize::ImageType;
use vietmail_core_types::ImageState;

/// Largest inline image part accepted, in decoded bytes.
pub const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// Largest width or height accepted, in pixels.
pub const MAX_IMAGE_SIDE: usize = 4096;

/// [`ImageState::Decoded`] when `bytes` is a PNG, JPEG, GIF or WebP image (by magic bytes,
/// whatever the declared type) within the byte and pixel limits; [`ImageState::Rejected`]
/// otherwise (SVG, unknown or corrupt headers, oversize).
#[must_use]
pub fn inline_image_state(bytes: &[u8]) -> ImageState {
    if bytes.len() > MAX_IMAGE_BYTES {
        return ImageState::Rejected;
    }
    let allowed =
        matches!(imagesize::image_type(bytes), Ok(ImageType::Png | ImageType::Jpeg | ImageType::Gif | ImageType::Webp));
    if !allowed {
        return ImageState::Rejected;
    }
    match imagesize::blob_size(bytes) {
        Ok(size) if (1..=MAX_IMAGE_SIDE).contains(&size.width) && (1..=MAX_IMAGE_SIDE).contains(&size.height) => {
            ImageState::Decoded
        }
        _ => ImageState::Rejected,
    }
}
