//! Pure WCAG 2.x sRGB contrast math shared by the notch and Settings audits and tests.
//!
//! Two renderer-free APIs live here:
//! - the notch math below (`Srgba`, f32 channels) — straight sRGB `0.0..=1.0`, alpha composited
//!   over an opaque background before measuring;
//! - the native Settings token audit (`settings_pairings()`) at the bottom of this file,
//!   derived from the single `glance_design::tokens` table.
//!
//! No renderer types appear in either API; every input is composited over the surface it actually
//! sits on, so a translucent wash is judged by what the user sees. The semantic palette itself
//! lives only in `glance_design::tokens`; this module keeps contrast math and the audit.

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

// ---------------------------------------------------------------------------
// Native Settings token audit (#79, #197)
//
// The Settings window's pairings are derived from the single glance-design token table and
// composited over the surface they actually sit on before measuring WCAG 2.1: text >= 4.5:1,
// large text >= 3:1, state-conveying non-text UI >= 3:1.
// ---------------------------------------------------------------------------

use glance_design::tokens::{
    ACCENT_TINT_ALPHA, CHIP_TINT_ALPHA, ColorRole, Rgba, ThemeMode, TokenTable,
};

pub use glance_design::tokens::Rgb;

/// WCAG contrast ratio between two opaque token colors.
pub fn rgb_contrast_ratio(a: Rgb, b: Rgb) -> f64 {
    a.contrast_ratio(b)
}

/// What the pair is used for; selects the WCAG threshold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Element {
    /// Normal body text (< 18 pt regular / 14 pt bold).
    Text,
    /// Large text (≥ 18 pt regular / 14 pt bold): 3:1.
    LargeText,
    /// Icons, borders, focus rings, tracks, knobs and bars that convey state: 3:1.
    NonText,
    /// Decorative separators/fills that do not carry the only signal: reported, not enforced.
    Decorative,
}

impl Element {
    pub const fn minimum(self) -> f64 {
        match self {
            Self::Text => 4.5,
            Self::LargeText | Self::NonText => 3.0,
            Self::Decorative => 0.0,
        }
    }
}

/// One rendered token pairing.
#[derive(Clone, Debug)]
pub struct Pairing {
    pub control: &'static str,
    pub state: &'static str,
    pub mode: ThemeMode,
    pub element: Element,
    /// Foreground with its authored alpha; composited over `background` before measuring.
    pub foreground: Rgba,
    pub background: Rgb,
    pub screenshot: Option<&'static str>,
}

impl Pairing {
    pub fn effective_foreground(&self) -> Rgb {
        self.foreground.over(self.background)
    }

    pub fn ratio(&self) -> f64 {
        self.effective_foreground().contrast_ratio(self.background)
    }

    pub fn passes(&self) -> bool {
        self.element == Element::Decorative || self.ratio() >= self.element.minimum()
    }

    pub fn label(&self) -> String {
        format!("{} / {} / {}", self.control, self.state, self.mode.label())
    }
}

fn chip_background(table: &TokenTable, role: ColorRole, alpha: f32) -> Rgb {
    Rgba::from_rgb(table.color(role), alpha).over(table.color(ColorRole::Surface))
}

/// Every foreground/background pairing the native Settings window can render.
///
/// One row per control × visual state × appearance, derived from the one token table.
/// Window key state is called out explicitly: custom-drawn controls use the same inks when the
/// window is not key (AppKit only suppresses the focus ring), which is what the `non-key` rows
/// record.
pub fn settings_pairings() -> Vec<Pairing> {
    let mut rows = Vec::new();
    for mode in ThemeMode::ALL {
        let table = TokenTable::for_mode(mode);
        let ink = |role: ColorRole| table.color(role);
        let mut row = |control, state, element, fg: Rgb, bg: Rgb| {
            rows.push(Pairing {
                control,
                state,
                mode,
                element,
                foreground: Rgba::from_rgb(fg, 1.0),
                background: bg,
                screenshot: None,
            });
        };

        // Sidebar nav rows: text + icon, every state.
        for (state, bg) in [
            ("normal", ColorRole::Sidebar),
            ("hover", ColorRole::Hover),
            ("selected", ColorRole::Accent),
            ("selected+hover", ColorRole::Accent),
            ("non-key selected", ColorRole::Accent),
        ] {
            let text_role = if state.contains("selected") {
                ColorRole::AccentInk
            } else {
                ColorRole::Ink
            };
            let icon_role = if state.contains("selected") {
                ColorRole::AccentInk
            } else {
                ColorRole::InkSubtle
            };
            row(
                "sidebar label",
                state,
                Element::Text,
                ink(text_role),
                ink(bg),
            );
            row(
                "sidebar icon",
                state,
                Element::NonText,
                ink(icon_role),
                ink(bg),
            );
        }
        row(
            "sidebar focus ring",
            "keyboard focus",
            Element::NonText,
            ink(ColorRole::Focus),
            ink(ColorRole::Sidebar),
        );
        row(
            "sidebar focus ring",
            "keyboard focus on selected",
            Element::NonText,
            ink(ColorRole::FocusOnAccent),
            ink(ColorRole::Accent),
        );

        // Primary and Preview buttons.
        row(
            "primary button",
            "normal/pressed",
            Element::Text,
            ink(ColorRole::AccentInk),
            ink(ColorRole::Accent),
        );
        row(
            "primary button",
            "focused",
            Element::NonText,
            ink(ColorRole::FocusOnAccent),
            ink(ColorRole::Accent),
        );
        row(
            "preview button",
            "normal",
            Element::Text,
            ink(ColorRole::AccentText),
            ink(ColorRole::Surface),
        );
        row(
            "preview button",
            "hover",
            Element::Text,
            ink(ColorRole::AccentText),
            ink(ColorRole::SurfaceRaised),
        );
        row(
            "preview button",
            "pressed",
            Element::Text,
            ink(ColorRole::AccentText),
            ink(ColorRole::Hover),
        );
        row(
            "preview button",
            "disabled",
            Element::Text,
            ink(ColorRole::InkSubtle),
            ink(ColorRole::Surface),
        );
        row(
            "preview button",
            "focused",
            Element::NonText,
            ink(ColorRole::Focus),
            ink(ColorRole::Surface),
        );

        row(
            "page title",
            "large 26 pt",
            Element::LargeText,
            ink(ColorRole::Ink),
            ink(ColorRole::Background),
        );
        row(
            "memory footprint",
            "large 32 pt",
            Element::LargeText,
            ink(ColorRole::Ink),
            ink(ColorRole::Surface),
        );

        // Caption/status labels on their real surfaces.
        for (control, fg, bg) in [
            ("page title", ColorRole::Ink, ColorRole::Background),
            (
                "section header",
                ColorRole::InkSubtle,
                ColorRole::Background,
            ),
            ("row title", ColorRole::Ink, ColorRole::Surface),
            ("row caption", ColorRole::InkMuted, ColorRole::Surface),
            ("footer phase", ColorRole::InkMuted, ColorRole::Sidebar),
            ("footer native", ColorRole::InkSubtle, ColorRole::Sidebar),
            ("version label", ColorRole::InkSubtle, ColorRole::Sidebar),
            ("memory value", ColorRole::Ink, ColorRole::Surface),
            ("memory note", ColorRole::InkMuted, ColorRole::Surface),
            ("motion value", ColorRole::Ink, ColorRole::Surface),
            ("motion caption", ColorRole::InkMuted, ColorRole::Surface),
            (
                "motion value disabled",
                ColorRole::InkSubtle,
                ColorRole::Surface,
            ),
        ] {
            row(control, "normal", Element::Text, ink(fg), ink(bg));
        }

        // Segmented controls.
        row(
            "segmented selected text",
            "normal/hover",
            Element::Text,
            ink(ColorRole::AccentInk),
            ink(ColorRole::Accent),
        );
        row(
            "segmented text",
            "normal",
            Element::Text,
            ink(ColorRole::Ink),
            ink(ColorRole::SurfaceRaised),
        );
        row(
            "segmented text",
            "disabled",
            Element::Text,
            ink(ColorRole::InkSubtle),
            ink(ColorRole::SurfaceRaised),
        );
        row(
            "segmented focus ring",
            "keyboard focus",
            Element::NonText,
            ink(ColorRole::Focus),
            ink(ColorRole::SurfaceRaised),
        );

        // Popup buttons.
        row(
            "popup text",
            "normal",
            Element::Text,
            ink(ColorRole::Ink),
            ink(ColorRole::SurfaceRaised),
        );
        row(
            "popup text",
            "hover",
            Element::Text,
            ink(ColorRole::Ink),
            ink(ColorRole::Hover),
        );
        row(
            "popup text",
            "pressed",
            Element::Text,
            ink(ColorRole::Ink),
            ink(ColorRole::Well),
        );
        row(
            "popup focus ring",
            "focused",
            Element::NonText,
            ink(ColorRole::Focus),
            ink(ColorRole::SurfaceRaised),
        );

        // Switch tracks and thumbs.
        row(
            "switch track",
            "on",
            Element::NonText,
            ink(ColorRole::Accent),
            ink(ColorRole::Surface),
        );
        row(
            "switch thumb",
            "on",
            Element::NonText,
            ink(ColorRole::KnobOn),
            ink(ColorRole::Accent),
        );
        row(
            "switch track",
            "off",
            Element::Decorative,
            ink(ColorRole::Well),
            ink(ColorRole::Surface),
        );
        row(
            "switch thumb",
            "off",
            Element::Decorative,
            ink(ColorRole::Knob),
            ink(ColorRole::Well),
        );
        row(
            "switch border",
            "off",
            Element::NonText,
            ink(ColorRole::InkSubtle),
            ink(ColorRole::Surface),
        );
        row(
            "switch focus ring",
            "focused",
            Element::NonText,
            ink(ColorRole::Focus),
            ink(ColorRole::Surface),
        );
        row(
            "switch focus ring on",
            "focused",
            Element::NonText,
            ink(ColorRole::FocusOnTrack),
            ink(ColorRole::Accent),
        );
        row(
            "switch focus ring on raised",
            "focused",
            Element::NonText,
            ink(ColorRole::FocusOnTrack),
            ink(ColorRole::SurfaceRaised),
        );
        row(
            "switch focus ring off",
            "focused",
            Element::NonText,
            ink(ColorRole::Focus),
            ink(ColorRole::Well),
        );

        // Slider, steppers.
        row(
            "slider fill",
            "normal",
            Element::NonText,
            ink(ColorRole::Accent),
            ink(ColorRole::Well),
        );
        row(
            "slider thumb",
            "normal",
            Element::NonText,
            ink(ColorRole::KnobOn),
            ink(ColorRole::Accent),
        );
        row(
            "stepper text",
            "normal",
            Element::Text,
            ink(ColorRole::Ink),
            ink(ColorRole::SurfaceRaised),
        );
        row(
            "stepper border",
            "normal",
            Element::NonText,
            ink(ColorRole::InkSubtle),
            ink(ColorRole::SurfaceRaised),
        );
        row(
            "stepper focus ring",
            "focused",
            Element::NonText,
            ink(ColorRole::Focus),
            ink(ColorRole::SurfaceRaised),
        );

        // Memory bars and separators.
        row(
            "bar fill",
            "accent",
            Element::NonText,
            ink(ColorRole::Accent),
            ink(ColorRole::Well),
        );
        row(
            "bar fill",
            "sage",
            Element::NonText,
            ink(ColorRole::Success),
            ink(ColorRole::Well),
        );
        row(
            "bar fill",
            "clay",
            Element::NonText,
            ink(ColorRole::Danger),
            ink(ColorRole::Well),
        );
        row(
            "bar fill",
            "ink3",
            Element::NonText,
            ink(ColorRole::InkSubtle),
            ink(ColorRole::Well),
        );
        row(
            "hairline separator",
            "decorative",
            Element::Decorative,
            ink(ColorRole::Border),
            ink(ColorRole::Surface),
        );
        row(
            "hairline separator",
            "on canvas",
            Element::Decorative,
            ink(ColorRole::Border),
            ink(ColorRole::Background),
        );

        row(
            "notch preview silhouette",
            "expanded/compact",
            Element::NonText,
            ink(ColorRole::Ink),
            ink(ColorRole::Surface),
        );

        // Tinted chips: the tint is alpha-composited over the card first.
        for (tone_name, tone, alpha) in [
            ("sage", ColorRole::Success, CHIP_TINT_ALPHA),
            ("sand", ColorRole::Warning, CHIP_TINT_ALPHA),
            ("clay", ColorRole::Danger, CHIP_TINT_ALPHA),
            ("accent", ColorRole::Accent, ACCENT_TINT_ALPHA),
            ("neutral", ColorRole::InkSubtle, CHIP_TINT_ALPHA),
        ] {
            let bg = chip_background(&table, tone, alpha);
            let fg = if tone == ColorRole::Accent {
                ink(ColorRole::AccentText)
            } else {
                ink(tone)
            };
            row("chip text", tone_name, Element::Text, fg, bg);
        }
    }
    rows
}

/// All pairings that miss their WCAG threshold.
pub fn contrast_failures() -> Vec<Pairing> {
    settings_pairings()
        .into_iter()
        .filter(|pairing| !pairing.passes())
        .collect()
}

#[cfg(test)]
mod settings_audit_tests {
    use super::*;

    #[test]
    fn compositing_and_contrast_match_known_values() {
        assert!(
            (rgb_contrast_ratio(Rgb::new(0, 0, 0), Rgb::new(255, 255, 255)) - 21.0).abs() < 0.01
        );
        let translucent = Rgba::from_rgb(Rgb::new(0, 0, 0), 0.5);
        let composited = translucent.over(Rgb::new(255, 255, 255));
        assert_eq!(composited, Rgb::new(128, 128, 128));
        assert!((composited.r as f64 / 255.0 - 0.5).abs() < 0.002);
    }

    // REG-064 class: source tokens must clear the 4.5 text floor with a small margin because
    // the audited ScreenCaptureKit pixels are Display-P3 encoded and anti-aliased (the light
    // sage pair measured 4.4955 there while the source pair was 4.59).
    #[test]
    fn switch_focus_ring_contrasts_with_track_and_panel() {
        for mode in ThemeMode::ALL {
            let table = TokenTable::for_mode(mode);
            for (name, fg, bg) in [
                ("on/track", ColorRole::FocusOnTrack, ColorRole::Accent),
                (
                    "on/raised",
                    ColorRole::FocusOnTrack,
                    ColorRole::SurfaceRaised,
                ),
                ("off/track", ColorRole::Focus, ColorRole::Well),
                ("off/card", ColorRole::Focus, ColorRole::Surface),
            ] {
                let ratio = rgb_contrast_ratio(table.color(fg), table.color(bg));
                assert!(
                    ratio >= 3.0,
                    "{} switch focus {name} is {ratio:.2}:1",
                    mode.label()
                );
            }
        }
    }

    #[test]
    fn tinted_chip_text_clears_the_text_floor_with_capture_margin() {
        for mode in ThemeMode::ALL {
            let table = TokenTable::for_mode(mode);
            for (tone, ink) in [
                ("sage", ColorRole::Success),
                ("sand", ColorRole::Warning),
                ("clay", ColorRole::Danger),
                ("accent", ColorRole::AccentText),
            ] {
                let (tone_role, alpha) = if tone == "accent" {
                    (ColorRole::Accent, ACCENT_TINT_ALPHA)
                } else {
                    (ink, CHIP_TINT_ALPHA)
                };
                let bg = chip_background(&table, tone_role, alpha);
                let ratio = rgb_contrast_ratio(table.color(ink), bg);
                assert!(
                    ratio >= 4.6,
                    "{} chip {tone} is {ratio:.3}:1 (fg {:?} bg {:?})",
                    mode.label(),
                    table.color(ink),
                    bg
                );
            }
        }
    }
}
