//! ImageIO album-art thumbnails: decode once at the display size instead of decoding the full
//! source and resizing afterwards.
//!
//! Glance draws artwork at `<= 176 px` ([`ARTWORK_MAX_DIM`]). A 1200 px cover decoded through
//! `image` allocates its full RGBA frame (5.5 MB) plus a resize scratch for pixels that are then
//! thrown away. `CGImageSourceCreateThumbnailAtIndex` makes ImageIO downsample while decoding, so
//! only the `<= 176 px` result is ever materialised. The bounded [`RGBA`](DecodedArtwork::rgba)
//! buffer and the OKLCH accent are produced by the same pure
//! [`bound_rgba_and_extract_accent`] the rest of Glance uses.
//!
//! Any ImageIO failure (unreadable data, no thumbnail, an unexpected size) falls back to the pure
//! decoder, so behaviour and the bomb limits stay unchanged for odd formats.

use std::ffi::c_void;

use glance_core::media::{
    ARTWORK_MAX_DIM, ARTWORK_MAX_ENCODED_BYTES, ArtworkError, DecodedArtwork,
    bound_rgba_and_extract_accent,
};
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFNumber, CFString, CFType, CGPoint, CGRect, CGSize,
};

/// `kCGImageAlphaPremultipliedLast`: RGBA bytes in memory, alpha last, premultiplied.
const PREMULTIPLIED_LAST: u32 = 1;
/// `kCGInterpolationHigh`.
const INTERPOLATION_HIGH: i32 = 3;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageSourceCreateWithData(
        data: *const c_void,
        options: *const c_void,
    ) -> *mut c_void;
    fn CGImageSourceCreateThumbnailAtIndex(
        source: *mut c_void,
        index: usize,
        options: *const c_void,
    ) -> *mut c_void;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGImageGetWidth(image: *mut c_void) -> usize;
    fn CGImageGetHeight(image: *mut c_void) -> usize;
    fn CGImageRelease(image: *mut c_void);
    fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    fn CGColorSpaceRelease(space: *mut c_void);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: *mut c_void,
        bitmap_info: u32,
    ) -> *mut c_void;
    fn CGContextSetInterpolationQuality(context: *mut c_void, quality: i32);
    fn CGContextDrawImage(context: *mut c_void, rect: CGRect, image: *mut c_void);
    fn CGContextRelease(context: *mut c_void);
}

/// Decodes PNG/JPEG artwork straight to a `<= 176 px` ImageIO thumbnail, then bounds and
/// extracts the accent through the pure path. Falls back to [`glance_core::media`]'s decoder when
/// ImageIO cannot make a thumbnail.
pub fn decode_and_bound_artwork(encoded: &[u8]) -> Result<DecodedArtwork, ArtworkError> {
    if encoded.is_empty() {
        return Err(ArtworkError::Empty);
    }
    if encoded.len() > ARTWORK_MAX_ENCODED_BYTES {
        return Err(ArtworkError::TooLarge);
    }
    if let Some(artwork) = thumbnail(encoded) {
        return Ok(artwork);
    }
    glance_core::media::decode_and_bound_artwork(encoded)
}

fn thumbnail(encoded: &[u8]) -> Option<DecodedArtwork> {
    let data = CFData::from_bytes(encoded);
    // SAFETY: `data` is a live CFData for the whole call; ImageIO retains it internally and a
    // null options dictionary means the documented defaults.
    let source = unsafe {
        CGImageSourceCreateWithData(&*data as *const CFData as *const c_void, std::ptr::null())
    };
    if source.is_null() {
        return None;
    }
    let key_always = CFString::from_static_str("kCGImageSourceCreateThumbnailFromImageAlways");
    let key_max = CFString::from_static_str("kCGImageSourceThumbnailMaxPixelSize");
    let key_transform = CFString::from_static_str("kCGImageSourceCreateThumbnailWithTransform");
    let max = CFNumber::new_i64(i64::from(ARTWORK_MAX_DIM));
    let yes: &CFType = CFBoolean::new(true);
    let max: &CFType = &max;
    let keys: [&CFString; 3] = [&key_always, &key_max, &key_transform];
    let values: [&CFType; 3] = [yes, max, yes];
    let options = CFDictionary::from_slices(&keys, &values);
    // SAFETY: `source` is live and `options` a live CFDictionary for the call; ImageIO returns
    // a +1 CGImage or null.
    let image = unsafe {
        CGImageSourceCreateThumbnailAtIndex(
            source,
            0,
            &*options as *const CFDictionary<CFString, CFType> as *const c_void,
        )
    };
    // SAFETY: `source` was returned +1 by ImageIO and is no longer used.
    unsafe { CFRelease(source as *const c_void) };
    if image.is_null() {
        return None;
    }
    // SAFETY: `image` is a live CGImage for the whole function.
    let (width, height) = unsafe { (CGImageGetWidth(image), CGImageGetHeight(image)) };
    if width == 0
        || height == 0
        || width > ARTWORK_MAX_DIM as usize
        || height > ARTWORK_MAX_DIM as usize
    {
        // SAFETY: `image` was returned +1 by ImageIO and is no longer used.
        unsafe { CGImageRelease(image) };
        return None;
    }
    let mut rgba = vec![0u8; width * height * 4];
    let artwork = draw_into(image, &mut rgba, width, height)
        .then(|| bound_rgba_and_extract_accent(&rgba, width as u32, height as u32).ok())
        .flatten();
    // SAFETY: `image` was returned +1 by ImageIO and is no longer used.
    unsafe { CGImageRelease(image) };
    artwork
}

/// Draws `image` into `rgba` (RGBA8, `width`×`height`) and unpremultiplies it in place.
fn draw_into(image: *mut c_void, rgba: &mut [u8], width: usize, height: usize) -> bool {
    // SAFETY: `CGColorSpaceCreateDeviceRGB` returns a +1 CGColorSpace, released below.
    let space = unsafe { CGColorSpaceCreateDeviceRGB() };
    if space.is_null() {
        return false;
    }
    // SAFETY: `rgba` holds exactly `height` rows of `width * 4` bytes; the context borrows it for
    // the duration of the call and every CoreGraphics object is released below.
    let context = unsafe {
        CGBitmapContextCreate(
            rgba.as_mut_ptr().cast(),
            width,
            height,
            8,
            width * 4,
            space,
            PREMULTIPLIED_LAST,
        )
    };
    if context.is_null() {
        // SAFETY: `space` was returned +1 and is no longer used.
        unsafe { CGColorSpaceRelease(space) };
        return false;
    }
    // SAFETY: `context` and `image` are live; the rect is the whole bitmap.
    unsafe {
        CGContextSetInterpolationQuality(context, INTERPOLATION_HIGH);
        CGContextDrawImage(
            context,
            CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(width as f64, height as f64),
            ),
            image,
        );
        CGContextRelease(context);
        CGColorSpaceRelease(space);
    }
    // The pure bounding path wants straight alpha; a bitmap context only makes premultiplied
    // RGBA. Dividing by alpha is exact for the opaque covers Glance receives.
    for pixel in rgba.chunks_exact_mut(4) {
        let alpha = u32::from(pixel[3]);
        if alpha == 0 {
            pixel[..3].fill(0);
        } else if alpha < 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use glance_core::media::ARTWORK_MAX_DIM;

    /// 320×240 solid PNG (flat fill compresses to a few hundred bytes).
    const WIDE_PNG: &[u8] = include_bytes!("../tests/fixtures/artwork-320x240.png");

    #[test]
    fn decodes_at_the_display_size_not_the_source_size() {
        let artwork = decode_and_bound_artwork(WIDE_PNG).expect("thumbnail decode");
        assert_eq!(
            (artwork.width, artwork.height),
            (ARTWORK_MAX_DIM, 132),
            "320x240 keeps its aspect at 176 px on the long side"
        );
        assert!(artwork.rgba.len() <= 126 * 1024);
    }

    #[test]
    fn rejects_empty_and_oversized_inputs() {
        assert!(matches!(
            decode_and_bound_artwork(&[]),
            Err(ArtworkError::Empty)
        ));
        let oversized = vec![0u8; ARTWORK_MAX_ENCODED_BYTES + 1];
        assert!(matches!(
            decode_and_bound_artwork(&oversized),
            Err(ArtworkError::TooLarge)
        ));
    }

    #[test]
    fn falls_back_for_unreadable_bytes() {
        assert!(decode_and_bound_artwork(b"not an image").is_err());
    }
}
