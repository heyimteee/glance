//! Compile-time static SVG vector paths rasterized at the device size into tiny cached
//! `Pixels` images (zero `resvg` dependency, one image-atlas slot per icon/colour pair).
//!
//! Rune's `icon()` element rasterizes every icon into its 4 MB `2048x2048` glyph atlas,
//! which the notch never gives back while it is warm. Glance draws its ~30 monochrome
//! icons through the same AAA coverage rasterizer, but into bounded `Pixels` images that
//! share the artwork/thumbnail image atlas instead, so parking the notch leaves zero
//! glyph-atlas pages behind.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use rune::color::srgb_encode;
use rune::{Color, El, Icon, Pixels, el};

/// Device pixels per point for icon rasterization (Retina; 1x displays downsample).
const ICON_SCALE: f32 = 2.0;

/// Raster-side buckets in device pixels. A handful of buckets keeps the shared image atlas
/// small while every icon stays crisp at its drawn size.
const ICON_BUCKETS: [u32; 4] = [20, 28, 40, 48];

/// One cached `Pixels` per icon, device-size bucket and exact opaque ink RGB. Alpha is applied
/// with `El::opacity`, so colour/opacity springs never mint new atlas slots.
type IconKey = (&'static str, u32, [u32; 3]);

static ICON_CACHE: OnceLock<Mutex<HashMap<IconKey, Pixels>>> = OnceLock::new();

fn encode_channel(c: f32) -> u8 {
    (srgb_encode(c).clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Returns the cached opaque sRGB `Pixels` for `icon` at the device-pixel bucket nearest `px`
/// for `color`; the caller applies `color.a` as element opacity.
fn icon_pixels(icon: &'static Icon, px: u32, color: Color) -> Pixels {
    let bucket = ICON_BUCKETS
        .iter()
        .copied()
        .find(|&b| b >= px)
        .unwrap_or(ICON_BUCKETS[ICON_BUCKETS.len() - 1]);
    let key = (
        icon.name,
        bucket,
        [color.r.to_bits(), color.g.to_bits(), color.b.to_bits()],
    );
    let cache = ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry(key)
        .or_insert_with(|| {
            let coverage = rune_text::icon_coverage(icon, bucket);
            let (r, g, b) = (
                encode_channel(color.r),
                encode_channel(color.g),
                encode_channel(color.b),
            );
            let mut rgba = Vec::with_capacity(coverage.len() * 4);
            for c in coverage {
                rgba.extend_from_slice(&[r, g, b, c]);
            }
            let pixels = Pixels::new();
            pixels.set(bucket, bucket, rgba);
            pixels
        })
        .clone()
}

/// Draws `icon` at `size` points in `color` from its cached image raster, with no glyph-atlas
/// allocation. Callers size the element as before; the raster is crisp at Retina scale.
pub fn icon(icon: &'static Icon, size: f32, color: Color) -> El {
    let px = ((size * ICON_SCALE).ceil() as u32).max(1);
    let pixels = icon_pixels(icon, px, color);
    el().size(size, size)
        .pixels(&pixels)
        .opacity(color.a.clamp(0.0, 1.0))
}

/// Left concave top shoulder fillet joining the screen top edge (`y = 0`) down
/// tangentially into the left vertical edge of the notch core.
///
/// In a `24×24` viewBox, the filled region sits in the upper-right between `(0, 0)`,
/// `(24, 0)`, and `(24, 24)` bounded by the quadratic Bézier `Q 24 0 24 24`, matching
/// macOS hardware notch curvature.
pub static NOTCH_SHOULDER_LEFT: Icon = Icon {
    name: "glance.notch.shoulder.left",
    view: 24.0,
    body: r#"<path d="M0 0L24 0L24 24Q24 0 0 0Z"/>"#,
};

/// Right concave top shoulder fillet joining the right vertical edge of the notch
/// core smoothly out to the screen top edge (`y = 0`).
pub static NOTCH_SHOULDER_RIGHT: Icon = Icon {
    name: "glance.notch.shoulder.right",
    view: 24.0,
    body: r#"<path d="M0 0L24 0Q0 0 0 24Z"/>"#,
};

/// Minimal calendar glyph for Calendar & Reminders empty/opt-in states.
pub static CALENDAR_ICON: Icon = Icon {
    name: "glance.calendar",
    view: 16.0,
    body: r#"<rect x="2" y="3.2" width="12" height="10.8" rx="2.2" fill="none" stroke="currentColor" stroke-width="1.35"/><line x1="2.5" y1="6.8" x2="13.5" y2="6.8" stroke="currentColor" stroke-width="1.2"/><line x1="5.2" y1="1.8" x2="5.2" y2="4.4" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><line x1="10.8" y1="1.8" x2="10.8" y2="4.4" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

/// Crisp checkmark glyph rendered inside completed reminder checkboxes.
pub static CHECK_ICON: Icon = Icon {
    name: "glance.check",
    view: 12.0,
    body: r#"<polyline points="2.3,6.3 4.9,8.9 9.7,3.3" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Minimal privacy lock glyph shown when macOS EventKit access is denied.
pub static LOCK_ICON: Icon = Icon {
    name: "glance.lock",
    view: 16.0,
    body: r#"<rect x="3.2" y="7.2" width="9.6" height="6.8" rx="1.8" fill="none" stroke="currentColor" stroke-width="1.35"/><path d="M5.4 7.2V5.3a2.6 2.6 0 0 1 5.2 0v1.9" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

/// Minimal music note glyph shown when no album artwork or active track is available.
pub static MUSIC_NOTE_ICON: Icon = Icon {
    name: "glance.music.note",
    view: 16.0,
    body: r#"<path d="M6.4 11.6V4.1l6.2-1.4v7.3" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/><circle cx="4.8" cy="11.8" r="1.7" fill="currentColor"/><circle cx="11.0" cy="10.2" r="1.7" fill="currentColor"/>"#,
};

/// Crisp play triangle glyph for expanded music transport controls.
pub static PLAY_ICON: Icon = Icon {
    name: "glance.music.play",
    view: 16.0,
    body: r#"<path d="M4.6 3.1c0-.7.76-1.14 1.37-.79l7.75 4.46c.61.35.61 1.23 0 1.58l-7.75 4.46c-.61.35-1.37-.09-1.37-.79V3.1Z" fill="currentColor"/>"#,
};

/// Crisp dual-bar pause glyph for expanded music transport controls.
pub static PAUSE_ICON: Icon = Icon {
    name: "glance.music.pause",
    view: 16.0,
    body: r#"<rect x="4.0" y="2.8" width="2.8" height="10.4" rx="1.1" fill="currentColor"/><rect x="9.2" y="2.8" width="2.8" height="10.4" rx="1.1" fill="currentColor"/>"#,
};

/// Previous-track skip glyph.
pub static PREV_TRACK_ICON: Icon = Icon {
    name: "glance.music.prev",
    view: 16.0,
    body: r#"<rect x="2.8" y="3.3" width="1.8" height="9.4" rx="0.9" fill="currentColor"/><path d="M12.6 3.6c0-.66-.72-1.07-1.29-.73L5.6 6.27c-.56.33-.56 1.13 0 1.46l5.71 3.4c.57.34 1.29-.07 1.29-.73V3.6Z" fill="currentColor"/>"#,
};

/// Next-track skip glyph.
pub static NEXT_TRACK_ICON: Icon = Icon {
    name: "glance.music.next",
    view: 16.0,
    body: r#"<path d="M3.4 3.6c0-.66.72-1.07 1.29-.73l5.71 3.4c.56.33.56 1.13 0 1.46l-5.71 3.4c-.57.34-1.29-.07-1.29-.73V3.6Z" fill="currentColor"/><rect x="11.4" y="3.3" width="1.8" height="9.4" rx="0.9" fill="currentColor"/>"#,
};

/// Shuffle glyph for music playback controls.
pub static SHUFFLE_ICON: Icon = Icon {
    name: "glance.music.shuffle",
    view: 16.0,
    body: r#"<path d="M2.4 4.8h2.2c1.1 0 1.9.6 2.7 1.7l1.8 2.6c.8 1.1 1.6 1.7 2.7 1.7h1.6" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><path d="M2.4 10.8h2.2c1.1 0 1.9-.6 2.7-1.7l1.8-2.6c.8-1.1 1.6-1.7 2.7-1.7h1.6" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><polyline points="11.4,3.1 13.4,4.8 11.4,6.5" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/><polyline points="11.4,9.1 13.4,10.8 11.4,12.5" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Repeat-all / repeat-off loop glyph.
pub static REPEAT_ICON: Icon = Icon {
    name: "glance.music.repeat",
    view: 16.0,
    body: r#"<path d="M12.6 4.8H5.3a2.7 2.7 0 0 0-2.7 2.7v.3" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><polyline points="10.8,3.1 12.8,4.8 10.8,6.5" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/><path d="M3.4 11.2h7.3a2.7 2.7 0 0 0 2.7-2.7v-.3" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><polyline points="5.2,9.5 3.2,11.2 5.2,12.9" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Repeat-one loop glyph with a crisp center indicator dot.
pub static REPEAT_ONE_ICON: Icon = Icon {
    name: "glance.music.repeat.one",
    view: 16.0,
    body: r#"<path d="M12.6 4.8H5.3a2.7 2.7 0 0 0-2.7 2.7v.3" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><polyline points="10.8,3.1 12.8,4.8 10.8,6.5" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/><path d="M3.4 11.2h7.3a2.7 2.7 0 0 0 2.7-2.7v-.3" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><polyline points="5.2,9.5 3.2,11.2 5.2,12.9" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/><circle cx="8.0" cy="8.0" r="1.45" fill="currentColor"/>"#,
};

/// Crisp charging lightning bolt glyph for battery indicators (SF Symbols proportions).
pub static BOLT_ICON: Icon = Icon {
    name: "glance.battery.bolt",
    view: 16.0,
    body: r#"<path d="M9.4 1.5L3.6 9.1H8.0L6.6 14.5L12.4 6.9H8.0L9.4 1.5Z"/>"#,
};

/// Minimal AC power plug glyph shown when connected to AC power without actively charging
/// (e.g., 100% charged or macOS Optimized Battery Charging on hold).
pub static PLUG_ICON: Icon = Icon {
    name: "glance.battery.plug",
    view: 16.0,
    body: r#"<line x1="5.6" y1="1.8" x2="5.6" y2="5.4" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/><line x1="10.4" y1="1.8" x2="10.4" y2="5.4" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/><path d="M3.6 5.2H12.4V8.1Q12.4 12.1 8.0 12.1Q3.6 12.1 3.6 8.1Z"/><line x1="8.0" y1="11.8" x2="8.0" y2="14.4" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/>"#,
};

/// Concentric AirDrop broadcast arcs (extension seam icon for Ticket #8).
pub static AIRDROP_ICON: Icon = Icon {
    name: "glance.airdrop",
    view: 20.0,
    body: r#"<circle cx="10" cy="11.2" r="1.45"/><path d="M7.1 13.7A3.9 3.9 0 1 1 12.9 13.7" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round"/><path d="M4.6 15.6A6.8 6.8 0 1 1 15.4 15.6" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round"/>"#,
};

/// Drop-into-tray arrow icon for empty and active drop-hover File Shelf states.
pub static SHELF_DROP_ICON: Icon = Icon {
    name: "glance.shelf.drop",
    view: 20.0,
    body: r#"<path d="M3.2 12.2v2.4a2 2 0 0 0 2 2h9.6a2 2 0 0 0 2-2v-2.4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/><line x1="10" y1="3.4" x2="10" y2="12.2" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><polyline points="6.8,9.1 10,12.4 13.2,9.1" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Classic folded-corner generic file glyph.
pub static FILE_GENERIC_ICON: Icon = Icon {
    name: "glance.file.generic",
    view: 20.0,
    body: r#"<path d="M5.2 2.8h6.2l3.4 3.4v10a1.4 1.4 0 0 1-1.4 1.4H5.2a1.4 1.4 0 0 1-1.4-1.4V4.2a1.4 1.4 0 0 1 1.4-1.4Z" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/><polyline points="11.4,2.8 11.4,6.2 14.8,6.2" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>"#,
};

/// Clean macOS folder outline glyph.
pub static FILE_FOLDER_ICON: Icon = Icon {
    name: "glance.file.folder",
    view: 20.0,
    body: r#"<path d="M2.8 5.2a1.4 1.4 0 0 1 1.4-1.4h3.7l1.5 1.7h6.4a1.4 1.4 0 0 1 1.4 1.4v7.9a1.4 1.4 0 0 1-1.4 1.4H4.2a1.4 1.4 0 0 1-1.4-1.4V5.2Z" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/>"#,
};

/// Framed image / photograph glyph.
pub static FILE_IMAGE_ICON: Icon = Icon {
    name: "glance.file.image",
    view: 20.0,
    body: r#"<rect x="2.8" y="3.8" width="14.4" height="12.4" rx="2.1" fill="none" stroke="currentColor" stroke-width="1.4"/><circle cx="7.1" cy="7.9" r="1.25"/><path d="M4.2 14.6l3.7-3.6 2.5 2.4 2.2-2.1 3.2 3.3" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Document with horizontal text lines glyph.
pub static FILE_DOC_ICON: Icon = Icon {
    name: "glance.file.doc",
    view: 20.0,
    body: r#"<path d="M5.2 2.8h6.2l3.4 3.4v10a1.4 1.4 0 0 1-1.4 1.4H5.2a1.4 1.4 0 0 1-1.4-1.4V4.2a1.4 1.4 0 0 1 1.4-1.4Z" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/><line x1="6.8" y1="9.2" x2="12.4" y2="9.2" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/><line x1="6.8" y1="12.0" x2="12.4" y2="12.0" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/><line x1="6.8" y1="14.6" x2="10.2" y2="14.6" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#,
};

/// Text snippet card glyph with three quiet text rules.
pub static TEXT_QUOTE_ICON: Icon = Icon {
    name: "glance.file.text",
    view: 20.0,
    body: r#"<rect x="3.2" y="3.4" width="13.6" height="13.2" rx="2.0" fill="none" stroke="currentColor" stroke-width="1.4"/><line x1="6.4" y1="7.2" x2="13.6" y2="7.2" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><line x1="6.4" y1="10.1" x2="13.6" y2="10.1" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><line x1="6.4" y1="13.0" x2="11.0" y2="13.0" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

/// Source code angle-brackets glyph.
pub static FILE_CODE_ICON: Icon = Icon {
    name: "glance.file.code",
    view: 20.0,
    body: r#"<polyline points="6.8,6.6 3.2,10 6.8,13.4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/><polyline points="13.2,6.6 16.8,10 13.2,13.4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/><line x1="11.2" y1="5.2" x2="8.8" y2="14.8" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};

/// Audio file eighth-note glyph.
pub static FILE_AUDIO_ICON: Icon = Icon {
    name: "glance.file.audio",
    view: 20.0,
    body: r#"<path d="M8.4 14.2V5.4l7.2-1.4v8.6" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/><circle cx="6.6" cy="14.4" r="1.9" fill="none" stroke="currentColor" stroke-width="1.4"/><circle cx="13.8" cy="12.8" r="1.9" fill="none" stroke="currentColor" stroke-width="1.4"/>"#,
};

/// Video file play-frame glyph.
pub static FILE_VIDEO_ICON: Icon = Icon {
    name: "glance.file.video",
    view: 20.0,
    body: r#"<rect x="2.8" y="4.2" width="14.4" height="11.6" rx="2.1" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M8.6 7.5L13.1 10L8.6 12.5Z"/>"#,
};

/// Archive / compressed bundle box glyph.
pub static FILE_ARCHIVE_ICON: Icon = Icon {
    name: "glance.file.archive",
    view: 20.0,
    body: r#"<rect x="3.2" y="3.8" width="13.6" height="3.2" rx="1.1" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M4.6 7.0v7.8a1.4 1.4 0 0 0 1.4 1.4h8a1.4 1.4 0 0 0 1.4-1.4V7.0" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/><line x1="8.2" y1="10.4" x2="11.8" y2="10.4" stroke="currentColor" stroke-width="1.45" stroke-linecap="round"/>"#,
};

/// Subtle left chevron for Shelf pagination.
pub static CHEVRON_LEFT_ICON: Icon = Icon {
    name: "glance.chevron.left",
    view: 12.0,
    body: r#"<polyline points="7.6,2.6 4.2,6.0 7.6,9.4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Subtle right chevron for Shelf pagination.
pub static CHEVRON_RIGHT_ICON: Icon = Icon {
    name: "glance.chevron.right",
    view: 12.0,
    body: r#"<polyline points="4.4,2.6 7.8,6.0 4.4,9.4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Minimal macOS share box-and-up-arrow glyph for Quick Share triggers.
pub static SHARE_ICON: Icon = Icon {
    name: "glance.share",
    view: 16.0,
    body: r#"<path d="M4.2 7.4v5.0a1.4 1.4 0 0 0 1.4 1.4h4.8a1.4 1.4 0 0 0 1.4-1.4v-5.0" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/><line x1="8.0" y1="9.6" x2="8.0" y2="2.4" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><polyline points="5.4,4.8 8.0,2.2 10.6,4.8" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Minimal home/dashboard glyph for the expanded notch segmented tab bar.
pub static HOME_ICON: Icon = Icon {
    name: "glance.tab.home",
    view: 16.0,
    body: r#"<path d="M2.6 7.4L8.0 2.8L13.4 7.4" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/><path d="M4.1 6.7V12.6a1.1 1.1 0 0 0 1.1 1.1h5.6a1.1 1.1 0 0 0 1.1-1.1V6.7" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Minimal file-tray glyph for the expanded notch Shelf tab.
pub static SHELF_TRAY_ICON: Icon = Icon {
    name: "glance.tab.shelf",
    view: 16.0,
    body: r#"<rect x="2.4" y="3.2" width="11.2" height="9.6" rx="2.1" fill="none" stroke="currentColor" stroke-width="1.35"/><path d="M2.6 8.8h3.1l1.1 1.5h2.4l1.1-1.5h3.1" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Precision gear glyph for Settings buttons in the expanded notch header and Preferences.
pub static SETTINGS_GEAR_ICON: Icon = Icon {
    name: "glance.settings.gear",
    view: 16.0,
    body: r#"<circle cx="8.0" cy="8.0" r="2.2" fill="none" stroke="currentColor" stroke-width="1.35"/><path d="M8.0 2.0v1.6M8.0 12.4V14.0M2.0 8.0h1.6M12.4 8.0H14.0M3.8 3.8l1.1 1.1M11.1 11.1l1.1 1.1M12.2 3.8l-1.1 1.1M4.9 11.1l-1.1 1.1" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/><circle cx="8.0" cy="8.0" r="4.5" fill="none" stroke="currentColor" stroke-width="1.2"/>"#,
};

/// Preference sliders glyph for the Settings General tab.
pub static SLIDERS_ICON: Icon = Icon {
    name: "glance.settings.sliders",
    view: 16.0,
    body: r#"<line x1="2.4" y1="4.4" x2="13.6" y2="4.4" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><circle cx="5.6" cy="4.4" r="1.5" fill="currentColor"/><line x1="2.4" y1="8.0" x2="13.6" y2="8.0" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><circle cx="10.4" cy="8.0" r="1.5" fill="currentColor"/><line x1="2.4" y1="11.6" x2="13.6" y2="11.6" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><circle cx="6.8" cy="11.6" r="1.5" fill="currentColor"/>"#,
};

/// Live telemetry pulse glyph for the Settings Memory & Performance tab.
pub static ACTIVITY_ICON: Icon = Icon {
    name: "glance.settings.activity",
    view: 16.0,
    body: r#"<polyline points="1.8,8.4 4.5,8.4 6.2,3.4 9.2,12.6 11.2,7.2 14.2,7.2" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Sleek desktop/MacBook monitor glyph for display target cards.
pub static DISPLAY_ICON: Icon = Icon {
    name: "glance.settings.display",
    view: 16.0,
    body: r#"<rect x="2.0" y="2.8" width="12.0" height="8.2" rx="1.6" fill="none" stroke="currentColor" stroke-width="1.35"/><line x1="5.6" y1="13.2" x2="10.4" y2="13.2" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/><line x1="8.0" y1="11.0" x2="8.0" y2="13.2" stroke="currentColor" stroke-width="1.35"/>"#,
};

/// Official Glance minimalist brand emblem (`assets/menubar-icon.svg`): two opposing tilted
/// curved arcs framing a centered floating pill.
pub static GLANCE_MARK_ICON: Icon = Icon {
    name: "glance.brand.mark",
    view: 24.0,
    body: r#"<g transform="rotate(-16 12 12)"><path d="M 3.15 8.42 A 9.55 9.55 0 0 1 20.85 8.42 A 1.35 1.35 0 0 1 18.35 9.43 A 6.85 6.85 0 0 0 5.65 9.43 A 1.35 1.35 0 0 1 3.15 8.42 Z" fill="currentColor"/><path d="M 20.85 15.58 A 9.55 9.55 0 0 1 3.15 15.58 A 1.35 1.35 0 0 1 5.65 14.57 A 6.85 6.85 0 0 0 18.35 14.57 A 1.35 1.35 0 0 1 20.85 15.58 Z" fill="currentColor" opacity="0.55"/></g><rect x="8.6" y="10.7" width="6.8" height="2.6" rx="1.3" fill="currentColor"/>"#,
};

/// Clean power-park / trim glyph for the Force Deep Dormant action button.
pub static PARK_ICON: Icon = Icon {
    name: "glance.settings.park",
    view: 16.0,
    body: r#"<path d="M10.8 2.8A5.4 5.4 0 1 0 13.2 10.6A4.2 4.2 0 1 1 10.8 2.8Z" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/>"#,
};

/// Minimal hairline close cross for frameless Preferences window chrome.
pub static CLOSE_ICON: Icon = Icon {
    name: "glance.window.close",
    view: 12.0,
    body: r#"<line x1="3.1" y1="3.1" x2="8.9" y2="8.9" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/><line x1="8.9" y1="3.1" x2="3.1" y2="8.9" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};
