//! Cohesive "Machined Obsidian & Warm Platinum" design token system for Glance.
//!
//! Inspired by Braun, Leica, and Apple Studio hardware: warm obsidian surfaces, warm alabaster
//! typography, crisp warm-platinum primary controls, calm Nordic slate accents, and muted
//! botanical/mineral status tones (sage, sand, terracotta clay) — strictly zero neon colors.

use glance_core::calendar::CalendarColor;
use glance_core::media::OklchAccent;
use rune::color::srgb_decode;
use rune::{Color, Spring};

/// Pure hardware black used strictly for the MacBook notch silhouette bezel blend.
pub const NOTCH_BLACK: Color = Color::BLACK;

/// Precision 120 Hz spring governing organic Dynamic Island expansion bloom.
pub const NOTCH_SPRING_EXPAND: Spring = Spring::new(0.36, 0.05);
/// Width-leading spring on notch expansion so the bezel opens wide before dropping down.
pub const NOTCH_SPRING_EXPAND_WIDTH: Spring = Spring::new(0.32, 0.05);
/// Trailing vertical settle spring paired with [`NOTCH_SPRING_EXPAND_WIDTH`].
pub const NOTCH_SPRING_EXPAND_HEIGHT: Spring = Spring::new(0.40, 0.03);
/// Poised spring for compact live-activity pill appearances.
pub const NOTCH_SPRING_COMPACT: Spring = Spring::new(0.30, 0.04);
/// Brisk, critically damped collapse spring (faster exit than enter, zero bezel wobble).
pub const NOTCH_SPRING_COLLAPSE: Spring = Spring::new(0.24, 0.0);
/// Critically damped spring for `.matched(...)` sliding pills in headers, sidebar, and segments.
pub const PILL_SPRING: Spring = Spring::new(0.22, 0.0);
/// Tactile toggle knob spring with minimal authoritative settle.
pub const TOGGLE_SPRING: Spring = Spring::new(0.20, 0.04);

/// Converts 8-bit sRGB channels into Rune's linear sRGB [`Color`].
#[inline]
pub fn srgb(r: u8, g: u8, b: u8) -> Color {
    Color {
        r: srgb_decode(f32::from(r) / 255.0),
        g: srgb_decode(f32::from(g) / 255.0),
        b: srgb_decode(f32::from(b) / 255.0),
        a: 1.0,
    }
}

/// `#111113` — Warm obsidian main canvas.
#[inline]
pub fn canvas_bg() -> Color {
    srgb(17, 17, 19)
}

/// `#0D0D0F` — Recessed sidebar rail.
#[inline]
pub fn sidebar_bg() -> Color {
    srgb(13, 13, 15)
}

/// `#18181B` — Grouped inset card surface.
#[inline]
pub fn surface_card() -> Color {
    srgb(24, 24, 27)
}

/// `#212125` — Subtle raised hover/active surface.
#[inline]
pub fn surface_raised() -> Color {
    srgb(33, 33, 37)
}

/// `#0E0E11` — Recessed slider/segmented track trough.
#[inline]
pub fn surface_well() -> Color {
    srgb(14, 14, 17)
}

/// `#F3F2EE` — Warm alabaster primary ink.
#[inline]
pub fn ink_primary() -> Color {
    srgb(243, 242, 238)
}

/// `#A3A19B` — Warm stone secondary ink.
#[inline]
pub fn ink_secondary() -> Color {
    srgb(163, 161, 155)
}

/// `#6D6C67` — Muted graphite tertiary ink.
#[inline]
pub fn ink_tertiary() -> Color {
    srgb(109, 108, 103)
}

/// `#111113` — Crisp dark ink rendered atop warm-platinum active controls.
#[inline]
pub fn ink_inverse() -> Color {
    srgb(17, 17, 19)
}

/// `#EAE8E1` — Warm platinum primary active control fill (switches, CTA pills, play disc, sliders).
#[inline]
pub fn accent_platinum() -> Color {
    srgb(234, 232, 225)
}

/// `#8A9BB0` — Calm Nordic slate-steel for AirDrop/drop highlight and quiet technical accents.
#[inline]
pub fn accent_slate() -> Color {
    srgb(138, 155, 176)
}

/// `#7FAF8E` — Muted eucalyptus sage (charging / healthy / authorized).
#[inline]
pub fn status_sage() -> Color {
    srgb(127, 175, 142)
}

/// `#C9A46C` — Warm brushed ochre/sand (low power / near limit / pending).
#[inline]
pub fn status_sand() -> Color {
    srgb(201, 164, 108)
}

/// `#C4786E` — Muted terracotta clay (low battery / over budget / denied).
#[inline]
pub fn status_clay() -> Color {
    srgb(196, 120, 110)
}

/// Subtle warm structural hairline separator (`1 px`).
#[inline]
pub fn hairline_subtle() -> Color {
    ink_primary().alpha(0.075)
}

/// Quiet card border tone.
#[inline]
pub fn border_subtle() -> Color {
    ink_primary().alpha(0.085)
}

/// Top specular edge for subtle architectural rim lighting.
#[inline]
pub fn border_specular_top() -> Color {
    ink_primary().alpha(0.125)
}

/// Bottom specular fade paired with [`border_specular_top`].
#[inline]
pub fn border_specular_bottom() -> Color {
    ink_primary().alpha(0.035)
}

/// Subtle elevated panel fill inside the pure-black hardware notch bezel.
#[inline]
pub fn notch_card_fill() -> Color {
    ink_primary().alpha(0.042)
}

/// Subtle recessed control well inside the pure-black hardware notch bezel.
#[inline]
pub fn notch_well_fill() -> Color {
    ink_primary().alpha(0.062)
}

/// Harmonizes extracted album-art [`OklchAccent`] into a restrained gallery-grade wash:
/// clamps perceptual chroma to `<= 0.065` and constrains lightness to `0.66..=0.76` so cover art
/// casts a quiet, tailored warm tint without ever flashing neon.
#[inline]
pub fn harmonize_artwork_accent(accent: OklchAccent, alpha: f32) -> Color {
    let harmonized = OklchAccent::new(
        accent.l.clamp(0.66, 0.76),
        accent.c.clamp(0.0, 0.065),
        accent.h_deg,
    );
    let [r, g, b] = harmonized.to_linear_rgb();
    Color {
        r,
        g,
        b,
        a: alpha.clamp(0.0, 1.0),
    }
}

/// Softens raw EventKit sRGB [`CalendarColor`] ~45% toward warm stone (`#A3A19B`) in linear
/// light space so calendar indicator dots and reminder checkboxes sit effortlessly inside
/// obsidian surfaces without harsh saturation.
#[inline]
pub fn harmonize_calendar_color(c: CalendarColor) -> Color {
    let stone = ink_secondary();
    let r = srgb_decode(f32::from(c.r) / 255.0);
    let g = srgb_decode(f32::from(c.g) / 255.0);
    let b = srgb_decode(f32::from(c.b) / 255.0);
    Color {
        r: (0.55 * r + 0.45 * stone.r).clamp(0.0, 1.0),
        g: (0.55 * g + 0.45 * stone.g).clamp(0.0, 1.0),
        b: (0.55 * b + 0.45 * stone.b).clamp(0.0, 1.0),
        a: 1.0,
    }
}
