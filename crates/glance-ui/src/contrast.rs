//! Notch contrast helpers: linear theme colors in, WCAG ratios out.
//!
//! Rendering never uses this module; the pure seam audit and its tests do. Alpha is composited
//! over the actual notch surface before measuring, so translucent washes are judged by the
//! pixels the user sees.

use rune::Color;

pub use glance_core::contrast::{
    LARGE_TEXT_MIN, NON_TEXT_MIN, Srgba, TEXT_MIN, contrast_ratio,
};

/// Converts a Rune linear-light color to straight sRGB + alpha (`0.0..=1.0`).
pub fn srgb(color: Color) -> Srgba {
    let c = crate::theme::to_srgb(color);
    Srgba::new(c.r, c.g, c.b, c.a)
}

/// Composites `foreground` over an opaque `background`, returning opaque sRGB.
pub fn over(foreground: Color, background: Color) -> Srgba {
    srgb(foreground).over(srgb(background))
}

/// Contrast ratio between a (possibly translucent) foreground and opaque background.
pub fn ratio(foreground: Color, background: Color) -> f32 {
    contrast_ratio(srgb(foreground), srgb(background))
}
