//! Pure WCAG 2.x sRGB contrast math shared by the notch theme audit and tests.
//!
//! No renderer types: inputs are straight sRGB `0.0..=1.0` channels. Alpha is composited over
//! an opaque background before measuring, so a translucent wash is judged by what the user
//! actually sees.

/// Straight sRGB color with alpha (`0.0..=1.0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Srgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Srgba {
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// Opaque white.
    pub const WHITE: Self = Self::new(1.0, 1.0, 1.0, 1.0);

    /// Opaque black.
    pub const BLACK: Self = Self::new(0.0, 0.0, 0.0, 1.0);

    pub fn clamped(self) -> Self {
        Self {
            r: self.r.clamp(0.0, 1.0),
            g: self.g.clamp(0.0, 1.0),
            b: self.b.clamp(0.0, 1.0),
            a: self.a.clamp(0.0, 1.0),
        }
    }

    /// Composites `self` over an opaque `background` (straight alpha, sRGB space).
    pub fn over(self, background: Self) -> Self {
        let fg = self.clamped();
        let bg = background.clamped();
        let a = fg.a;
        Self {
            r: fg.r * a + bg.r * (1.0 - a),
            g: fg.g * a + bg.g * (1.0 - a),
            b: fg.b * a + bg.b * (1.0 - a),
            a: 1.0,
        }
    }

    /// WCAG relative luminance of the opaque color.
    pub fn relative_luminance(self) -> f32 {
        let channel = |value: f32| {
            let value = value.clamp(0.0, 1.0);
            if value <= 0.040_45 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(self.r) + 0.7152 * channel(self.g) + 0.0722 * channel(self.b)
    }
}

/// WCAG contrast ratio between `foreground` and an opaque `background`, compositing alpha first.
pub fn contrast_ratio(foreground: Srgba, background: Srgba) -> f32 {
    let fg = foreground.over(background).relative_luminance();
    let bg = background.clamped().relative_luminance();
    let (lighter, darker) = if fg >= bg { (fg, bg) } else { (bg, fg) };
    (lighter + 0.05) / (darker + 0.05)
}

/// Minimum ratio for normal-sized text (WCAG AA).
pub const TEXT_MIN: f32 = 4.5;
/// Minimum ratio for large text (>= 14 pt bold or >= 18 pt regular, WCAG AA).
pub const LARGE_TEXT_MIN: f32 = 3.0;
/// Minimum ratio for non-text UI that conveys state or a boundary (WCAG 1.4.11).
pub const NON_TEXT_MIN: f32 = 3.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_wcag_ratios_match_the_spec() {
        let white = Srgba::WHITE;
        let black = Srgba::BLACK;
        assert!((contrast_ratio(white, black) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(black, white) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(white, white) - 1.0).abs() < 0.0001);
        // #767676 on white is the classic 4.54:1 AA boundary.
        let gray = Srgba::new(118.0 / 255.0, 118.0 / 255.0, 118.0 / 255.0, 1.0);
        assert!((contrast_ratio(gray, white) - 4.54).abs() < 0.02);
    }

    #[test]
    fn alpha_is_composited_before_measuring() {
        let half_white = Srgba::new(1.0, 1.0, 1.0, 0.5);
        let over_black = half_white.over(Srgba::BLACK);
        assert!((over_black.r - 0.5).abs() < 1e-6);
        assert!(
            contrast_ratio(half_white, Srgba::BLACK) < contrast_ratio(Srgba::WHITE, Srgba::BLACK)
        );
    }
}
