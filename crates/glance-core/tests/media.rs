use std::io::Cursor;
use std::time::{Duration, Instant};

use glance_core::media::{
    ARTWORK_MAX_BYTES, ARTWORK_MAX_DIM, ARTWORK_MAX_ENCODED_BYTES, ArtworkError, PlaybackState,
    RepeatMode, decode_and_bound_artwork, estimate_elapsed_secs, extract_oklch_accent_rgba,
    format_media_time, progress_fraction,
};
use image::{ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};

fn encode_solid_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let img = RgbaImage::from_pixel(width, height, Rgba(rgba));
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png)
        .expect("encode synthetic PNG");
    out.into_inner()
}

fn encode_solid_jpeg(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    let img = RgbImage::from_pixel(width, height, Rgb(rgb));
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Jpeg)
        .expect("encode synthetic JPEG");
    out.into_inner()
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Rewrites the IHDR dimensions of a valid PNG and repairs its CRC, producing a
/// tiny-bytes/large-header decompression-bomb shape.
fn with_png_dimensions(mut png: Vec<u8>, width: u32, height: u32) -> Vec<u8> {
    png[16..20].copy_from_slice(&width.to_be_bytes());
    png[20..24].copy_from_slice(&height.to_be_bytes());
    // IHDR chunk type + 13-byte payload starts at byte 12.
    let crc = crc32(&png[12..29]);
    png[29..33].copy_from_slice(&crc.to_be_bytes());
    png
}

#[test]
fn large_square_png_downscales_strictly_within_180px_and_126kb_cap() {
    let png = encode_solid_png(1024, 1024, [29, 185, 84, 255]);
    let decoded = decode_and_bound_artwork(&png).expect("decode 1024x1024 PNG");

    assert!(decoded.width <= 180 && decoded.height <= 180);
    assert_eq!(decoded.width, ARTWORK_MAX_DIM);
    assert_eq!(decoded.height, ARTWORK_MAX_DIM);
    assert_eq!(
        decoded.rgba.len(),
        (decoded.width * decoded.height * 4) as usize
    );
    assert!(
        decoded.rgba.len() <= 126 * 1024,
        "decoded RGBA {} bytes must stay <= 126 KiB",
        decoded.rgba.len()
    );
    assert!(
        decoded.rgba.len() <= ARTWORK_MAX_BYTES,
        "decoded RGBA {} bytes must stay <= ARTWORK_MAX_BYTES ({})",
        decoded.rgba.len(),
        ARTWORK_MAX_BYTES
    );
    assert_ne!(decoded.fingerprint, 0);
}

#[test]
fn wide_jpeg_preserves_aspect_ratio_and_small_png_is_not_upscaled() {
    let wide_jpg = encode_solid_jpeg(1600, 800, [30, 100, 235]);
    let decoded_wide = decode_and_bound_artwork(&wide_jpg).expect("decode wide JPEG");
    assert_eq!(decoded_wide.width, ARTWORK_MAX_DIM);
    assert_eq!(decoded_wide.height, ARTWORK_MAX_DIM / 2);
    assert!(decoded_wide.rgba.len() <= ARTWORK_MAX_BYTES);

    let small_png = encode_solid_png(96, 96, [230, 70, 50, 255]);
    let decoded_small = decode_and_bound_artwork(&small_png).expect("decode small PNG");
    assert_eq!(decoded_small.width, 96);
    assert_eq!(decoded_small.height, 96);
    assert_eq!(decoded_small.rgba.len(), 96 * 96 * 4);
}

#[test]
fn empty_or_corrupt_artwork_returns_clean_error_without_panicking() {
    assert!(matches!(
        decode_and_bound_artwork(&[]),
        Err(ArtworkError::Empty)
    ));
    assert!(matches!(
        decode_and_bound_artwork(b"not an image"),
        Err(ArtworkError::Decode(_))
    ));
}

// REG-123: see docs/regressions.md
#[test]
fn oversized_encoded_input_and_decompression_bomb_headers_are_rejected_before_decode() {
    let huge = vec![0u8; ARTWORK_MAX_ENCODED_BYTES + 1];
    assert!(matches!(
        decode_and_bound_artwork(&huge),
        Err(ArtworkError::TooLarge)
    ));

    let tiny = encode_solid_png(8, 8, [30, 200, 90, 255]);
    let bomb = with_png_dimensions(tiny, 100_000, 100_000);
    let started = Instant::now();
    let result = decode_and_bound_artwork(&bomb);
    assert!(
        matches!(result, Err(ArtworkError::Decode(_))),
        "a 100000x100000 header must be rejected by the reader limits, got {result:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "the bomb header must be rejected before a full decode, took {:?}",
        started.elapsed()
    );
}

#[test]
fn oklch_accent_preserves_vibrant_hue_and_applies_brightness_floor_for_dark_art() {
    // 1. Vibrant Spotify green (#1DB954) -> green hue (~140..165 deg), strong chroma, readable lightness.
    let green_png = encode_solid_png(256, 256, [0x1D, 0xB9, 0x54, 255]);
    let green = decode_and_bound_artwork(&green_png)
        .expect("decode green")
        .accent;
    assert!(
        (135.0..=165.0).contains(&green.h_deg),
        "expected green hue, got {:?}",
        green
    );
    assert!(green.c >= 0.12, "expected vivid chroma, got {:?}", green);
    assert!(
        (0.55..=0.82).contains(&green.l),
        "expected readable lightness, got {:?}",
        green
    );

    // 2. Vibrant blue (#1D63ED) -> blue hue (~250..275 deg).
    let blue_png = encode_solid_png(256, 256, [0x1D, 0x63, 0xED, 255]);
    let blue = decode_and_bound_artwork(&blue_png)
        .expect("decode blue")
        .accent;
    assert!(
        (248.0..=275.0).contains(&blue.h_deg),
        "expected blue hue, got {:?}",
        blue
    );
    assert!(blue.c >= 0.12, "expected vivid chroma, got {:?}", blue);

    // 3. Pure black cover (#000000) -> enforces brightness floor so accent stays visible on black notch.
    let black_rgba = [0u8, 0, 0, 255].repeat(16 * 16);
    let black_accent = extract_oklch_accent_rgba(&black_rgba, 16, 16);
    assert!(
        black_accent.l >= 0.55,
        "near-black cover must enforce brightness floor, got {:?}",
        black_accent
    );
    assert!(
        black_accent.c <= 0.05,
        "pure black cover must stay neutral low-chroma, got {:?}",
        black_accent
    );

    // 4. Mostly dark cover (75% black) with vibrant coral-red center subject -> extracts vibrant subject hue.
    let mut mixed = vec![0u8; 16 * 16 * 4];
    for y in 0..16 {
        for x in 0..16 {
            let i = (y * 16 + x) * 4;
            if (4..12).contains(&x) && (4..12).contains(&y) {
                mixed[i..i + 4].copy_from_slice(&[240, 56, 78, 255]);
            } else {
                mixed[i..i + 4].copy_from_slice(&[8, 8, 10, 255]);
            }
        }
    }
    let mixed_accent = extract_oklch_accent_rgba(&mixed, 16, 16);
    assert!(
        mixed_accent.c >= 0.12,
        "vibrant subject must dominate black backdrop, got {:?}",
        mixed_accent
    );
    assert!(
        mixed_accent.h_deg <= 38.0 || mixed_accent.h_deg >= 345.0,
        "expected red/coral hue, got {:?}",
        mixed_accent
    );
}

#[test]
fn elapsed_time_estimation_handles_playing_paused_stopped_clamping_and_formatting() {
    // Playing advances linearly from anchor timestamp and clamps to duration.
    assert!(
        (estimate_elapsed_secs(42.0, 100.0, 210.0, PlaybackState::Playing, 112.5) - 54.5).abs()
            < 1e-6
    );
    assert!(
        (estimate_elapsed_secs(200.0, 100.0, 210.0, PlaybackState::Playing, 140.0) - 210.0).abs()
            < 1e-6
    );
    // Clock jitter behind timestamp never rewinds position.
    assert!(
        (estimate_elapsed_secs(42.0, 100.0, 210.0, PlaybackState::Playing, 95.0) - 42.0).abs()
            < 1e-6
    );

    // Paused stays frozen regardless of how much wall time passes.
    assert!(
        (estimate_elapsed_secs(42.0, 100.0, 210.0, PlaybackState::Paused, 500.0) - 42.0).abs()
            < 1e-6
    );

    // Stopped always reports 0.0.
    assert_eq!(
        estimate_elapsed_secs(42.0, 100.0, 210.0, PlaybackState::Stopped, 120.0),
        0.0
    );

    // Non-finite or negative inputs clamp cleanly to 0.0.
    assert_eq!(
        estimate_elapsed_secs(f64::NAN, 100.0, 210.0, PlaybackState::Playing, 105.0),
        0.0
    );
    assert_eq!(progress_fraction(60.0, 0.0), 0.0);
    assert!((progress_fraction(105.0, 210.0) - 0.5).abs() < 1e-6);
    assert_eq!(progress_fraction(300.0, 210.0), 1.0);

    // Time labels.
    assert_eq!(format_media_time(-5.0), "0:00");
    assert_eq!(format_media_time(f64::NAN), "0:00");
    assert_eq!(format_media_time(65.9), "1:05");
    assert_eq!(format_media_time(3661.0), "1:01:01");

    // Repeat mode cycle.
    assert_eq!(RepeatMode::Off.next(), RepeatMode::All);
    assert_eq!(RepeatMode::All.next(), RepeatMode::One);
    assert_eq!(RepeatMode::One.next(), RepeatMode::Off);
}
