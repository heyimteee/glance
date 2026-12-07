//! Pure WCAG 2.x sRGB contrast math shared by the notch and Settings audits and tests.
//!
//! Two renderer-free APIs live here:
//! - the notch math below (`Srgba`, f32 channels) — straight sRGB `0.0..=1.0`, alpha composited
//!   over an opaque background before measuring;
//! - the native Settings palette and audit (`Rgb`, `Palette`, `settings_pairings()`, f64
//!   channels) at the bottom of this file.
//!
//! No renderer types appear in either API; every input is composited over the surface it actually
//! sits on, so a translucent wash is judged by what the user sees.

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
// Native Settings palette and WCAG audit (#79)
//
// The Settings window and its interaction harness read one palette from this
// module. `settings_pairings()` enumerates every foreground/background pairing
// the window can render (control x state x appearance), composites translucent
// fills over the surface they actually sit on, and enforces WCAG 2.1: text
// >= 4.5:1, large text >= 3:1, state-conveying non-text UI >= 3:1.
//
// This is the f64 palette variant; the notch math above is the f32 sRGB variant.
// The two APIs are deliberately separate (different types, different surfaces),
// and both are exercised by their own test suites.
// ---------------------------------------------------------------------------

/// One sRGB colour in 0…1 components.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgb {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self {
            r: r as f64 / 255.0,
            g: g as f64 / 255.0,
            b: b as f64 / 255.0,
            a: 1.0,
        }
    }

    pub const fn alpha(self, alpha: f64) -> Self {
        Self { a: alpha, ..self }
    }

    /// WCAG relative luminance (sRGB, linearised).
    pub fn luminance(self) -> f64 {
        fn channel(value: f64) -> f64 {
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * channel(self.r) + 0.7152 * channel(self.g) + 0.0722 * channel(self.b)
    }

    /// `self` composited over an opaque `background`.
    pub fn over(self, background: Self) -> Self {
        let a = self.a;
        Self {
            r: self.r * a + background.r * (1.0 - a),
            g: self.g * a + background.g * (1.0 - a),
            b: self.b * a + background.b * (1.0 - a),
            a: 1.0,
        }
    }
}

/// WCAG contrast ratio between two opaque colours.
pub fn rgb_contrast_ratio(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (a.luminance(), b.luminance());
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Semantic ink roles used by labels and images.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ink {
    Primary,
    Secondary,
    Tertiary,
    Accent,
    OnAccent,
    Sage,
    Sand,
    Clay,
}

/// Light/dark token set.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub canvas: Rgb,
    pub sidebar: Rgb,
    pub card: Rgb,
    pub raised: Rgb,
    pub well: Rgb,
    /// Neutral hover fill; deliberately not the selection accent so hover never reads selected.
    pub hover: Rgb,
    pub ink: Rgb,
    pub ink2: Rgb,
    pub ink3: Rgb,
    pub on_accent: Rgb,
    pub accent: Rgb,
    pub accent_hover: Rgb,
    /// Accent used as text/icon ink on neutral surfaces (darker than the pill fill).
    pub accent_ink: Rgb,
    pub sage: Rgb,
    pub sand: Rgb,
    pub clay: Rgb,
    pub hairline: Rgb,
    pub knob: Rgb,
    /// Switch thumb on top of the accent track.
    pub knob_on: Rgb,
    pub focus: Rgb,
    /// Focus ring drawn over a switch track (accent when on, well when off).
    pub focus_on_track: Rgb,
    /// Focus ring drawn on top of the accent fill.
    pub focus_on_accent: Rgb,
}

impl Palette {
    pub const fn light() -> Self {
        Self {
            canvas: Rgb::new(245, 245, 245),
            sidebar: Rgb::new(239, 239, 239),
            card: Rgb::new(255, 255, 255),
            raised: Rgb::new(240, 240, 240),
            well: Rgb::new(232, 232, 232),
            hover: Rgb::new(232, 232, 232),
            ink: Rgb::new(22, 22, 22),
            ink2: Rgb::new(95, 95, 95),
            ink3: Rgb::new(104, 104, 104),
            on_accent: Rgb::new(255, 255, 255),
            accent: Rgb::new(63, 116, 146),
            accent_hover: Rgb::new(72, 124, 155),
            accent_ink: Rgb::new(55, 108, 138),
            // Audited light chip text was 4.4955:1 on the rendered #E5EBE7 wash; keep a
            // capture/P3 margin over the 4.5 text floor (source pair is 5.13:1).
            sage: Rgb::new(52, 107, 74),
            sand: Rgb::new(128, 92, 36),
            clay: Rgb::new(156, 79, 69),
            hairline: Rgb::new(226, 226, 226),
            knob: Rgb::new(255, 255, 255),
            knob_on: Rgb::new(255, 255, 255),
            focus: Rgb::new(22, 22, 22),
            focus_on_track: Rgb::new(22, 22, 22),
            focus_on_accent: Rgb::new(255, 255, 255),
        }
    }

    pub const fn dark() -> Self {
        Self {
            canvas: Rgb::new(10, 10, 10),
            sidebar: Rgb::new(7, 7, 7),
            card: Rgb::new(20, 20, 20),
            raised: Rgb::new(29, 29, 29),
            well: Rgb::new(5, 5, 5),
            hover: Rgb::new(34, 34, 34),
            ink: Rgb::new(242, 242, 242),
            ink2: Rgb::new(163, 163, 163),
            ink3: Rgb::new(143, 143, 143),
            on_accent: Rgb::new(10, 10, 10),
            accent: Rgb::new(169, 199, 220),
            accent_hover: Rgb::new(191, 216, 232),
            accent_ink: Rgb::new(169, 199, 220),
            sage: Rgb::new(143, 209, 158),
            sand: Rgb::new(230, 193, 122),
            clay: Rgb::new(224, 155, 147),
            hairline: Rgb::new(38, 38, 38),
            knob: Rgb::new(242, 242, 242),
            knob_on: Rgb::new(10, 10, 10),
            focus: Rgb::new(242, 242, 242),
            // Mid-grey deliberately clears 3:1 against the pale accent track, the
            // near-black well/card and the raised surface (WCAG 2.4.11).
            focus_on_track: Rgb::new(104, 104, 104),
            focus_on_accent: Rgb::new(10, 10, 10),
        }
    }

    pub fn ink(self, role: Ink) -> Rgb {
        match role {
            Ink::Primary => self.ink,
            Ink::Secondary => self.ink2,
            Ink::Tertiary => self.ink3,
            Ink::Accent => self.accent,
            Ink::OnAccent => self.on_accent,
            Ink::Sage => self.sage,
            Ink::Sand => self.sand,
            Ink::Clay => self.clay,
        }
    }
}

/// Appearance of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance {
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [Self; 2] = [Self::Light, Self::Dark];

    pub const fn palette(self) -> Palette {
        match self {
            Self::Light => Palette::light(),
            Self::Dark => Palette::dark(),
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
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

/// One rendered pairing.
#[derive(Clone, Debug)]
pub struct Pairing {
    pub control: &'static str,
    pub state: &'static str,
    pub appearance: Appearance,
    pub element: Element,
    /// Foreground with its authored alpha; composited over `background` before measuring.
    pub foreground: Rgb,
    pub background: Rgb,
    pub screenshot: Option<&'static str>,
}

impl Pairing {
    pub fn effective_foreground(&self) -> Rgb {
        self.foreground.over(self.background)
    }

    pub fn ratio(&self) -> f64 {
        rgb_contrast_ratio(self.effective_foreground(), self.background)
    }

    pub fn passes(&self) -> bool {
        self.element == Element::Decorative || self.ratio() >= self.element.minimum()
    }

    pub fn label(&self) -> String {
        format!(
            "{} / {} / {}",
            self.control,
            self.state,
            self.appearance.label()
        )
    }
}

fn chip_background(palette: Palette, tone: Rgb) -> Rgb {
    tone.alpha(0.14).over(palette.card)
}

/// Every foreground/background pairing the native Settings window can render.
///
/// One row per control × visual state × appearance. Window key state is called out explicitly:
/// custom-drawn controls use the same inks when the window is not key (AppKit only suppresses the
/// focus ring), which is what the `non-key` rows record.
pub fn settings_pairings() -> Vec<Pairing> {
    let mut rows = Vec::new();
    for appearance in Appearance::ALL {
        let p = appearance.palette();
        let mut row = |control, state, element, fg: Rgb, bg: Rgb| {
            rows.push(Pairing {
                control,
                state,
                appearance,
                element,
                foreground: fg,
                background: bg,
                screenshot: None,
            });
        };

        // Sidebar nav rows: text + icon, every state.
        for (state, bg) in [
            ("normal", p.sidebar),
            ("hover", p.hover),
            ("selected", p.accent),
            ("selected+hover", p.accent),
            ("non-key selected", p.accent),
        ] {
            let ink = if state.contains("selected") {
                p.on_accent
            } else {
                p.ink
            };
            let icon = if state.contains("selected") {
                p.on_accent
            } else {
                p.ink3
            };
            row("sidebar label", state, Element::Text, ink, bg);
            row("sidebar icon", state, Element::NonText, icon, bg);
        }
        row(
            "sidebar focus ring",
            "keyboard focus",
            Element::NonText,
            p.focus,
            p.sidebar,
        );
        row(
            "sidebar focus ring",
            "keyboard focus on selected",
            Element::NonText,
            p.focus_on_accent,
            p.accent,
        );

        // Primary and Preview buttons.
        row(
            "primary button",
            "normal/pressed",
            Element::Text,
            p.on_accent,
            p.accent,
        );
        row(
            "primary button",
            "focused",
            Element::NonText,
            p.focus_on_accent,
            p.accent,
        );
        row(
            "preview button",
            "normal",
            Element::Text,
            p.accent_ink,
            p.card,
        );
        row(
            "preview button",
            "hover",
            Element::Text,
            p.accent_ink,
            p.raised,
        );
        row(
            "preview button",
            "pressed",
            Element::Text,
            p.accent_ink,
            p.hover,
        );
        row("preview button", "disabled", Element::Text, p.ink3, p.card);
        row(
            "preview button",
            "focused",
            Element::NonText,
            p.focus,
            p.card,
        );

        row(
            "page title",
            "large 26 pt",
            Element::LargeText,
            p.ink,
            p.canvas,
        );
        row(
            "memory footprint",
            "large 32 pt",
            Element::LargeText,
            p.ink,
            p.card,
        );

        // Caption/status labels on their real surfaces.
        for (control, ink, bg) in [
            ("page title", p.ink, p.canvas),
            ("section header", p.ink3, p.canvas),
            ("row title", p.ink, p.card),
            ("row caption", p.ink2, p.card),
            ("footer phase", p.ink2, p.sidebar),
            ("footer native", p.ink3, p.sidebar),
            ("version label", p.ink3, p.sidebar),
            ("memory value", p.ink, p.card),
            ("memory note", p.ink2, p.card),
            ("motion value", p.ink, p.card),
            ("motion caption", p.ink2, p.card),
            ("motion value disabled", p.ink3, p.card),
        ] {
            row(control, "normal", Element::Text, ink, bg);
        }

        // Segmented controls.
        row(
            "segmented selected text",
            "normal/hover",
            Element::Text,
            p.on_accent,
            p.accent,
        );
        row("segmented text", "normal", Element::Text, p.ink, p.raised);
        row(
            "segmented text",
            "disabled",
            Element::Text,
            p.ink3,
            p.raised,
        );
        row(
            "segmented focus ring",
            "keyboard focus",
            Element::NonText,
            p.focus,
            p.raised,
        );

        // Popup buttons.
        row("popup text", "normal", Element::Text, p.ink, p.raised);
        row("popup text", "hover", Element::Text, p.ink, p.hover);
        row("popup text", "pressed", Element::Text, p.ink, p.well);
        row(
            "popup focus ring",
            "focused",
            Element::NonText,
            p.focus,
            p.raised,
        );

        // Switch tracks and thumbs.
        row("switch track", "on", Element::NonText, p.accent, p.card);
        row("switch thumb", "on", Element::NonText, p.knob_on, p.accent);
        row("switch track", "off", Element::Decorative, p.well, p.card);
        row("switch thumb", "off", Element::Decorative, p.knob, p.well);
        row("switch border", "off", Element::NonText, p.ink3, p.card);
        row(
            "switch focus ring",
            "focused",
            Element::NonText,
            p.focus,
            p.card,
        );
        row(
            "switch focus ring on",
            "focused",
            Element::NonText,
            p.focus_on_track,
            p.accent,
        );
        row(
            "switch focus ring on raised",
            "focused",
            Element::NonText,
            p.focus_on_track,
            p.raised,
        );
        row(
            "switch focus ring off",
            "focused",
            Element::NonText,
            p.focus,
            p.well,
        );

        // Slider, steppers.
        row("slider fill", "normal", Element::NonText, p.accent, p.well);
        row(
            "slider thumb",
            "normal",
            Element::NonText,
            p.knob_on,
            p.accent,
        );
        row("stepper text", "normal", Element::Text, p.ink, p.raised);
        row(
            "stepper border",
            "normal",
            Element::NonText,
            p.ink3,
            p.raised,
        );
        row(
            "stepper focus ring",
            "focused",
            Element::NonText,
            p.focus,
            p.raised,
        );

        // Memory bars and separators.
        row("bar fill", "accent", Element::NonText, p.accent, p.well);
        row("bar fill", "sage", Element::NonText, p.sage, p.well);
        row("bar fill", "clay", Element::NonText, p.clay, p.well);
        row("bar fill", "ink3", Element::NonText, p.ink3, p.well);
        row(
            "hairline separator",
            "decorative",
            Element::Decorative,
            p.hairline,
            p.card,
        );
        row(
            "hairline separator",
            "on canvas",
            Element::Decorative,
            p.hairline,
            p.canvas,
        );

        row(
            "notch preview silhouette",
            "expanded/compact",
            Element::NonText,
            p.ink,
            p.card,
        );

        // Tinted chips: the tint is alpha-composited over the card first.
        for (tone_name, tone) in [
            ("sage", p.sage),
            ("sand", p.sand),
            ("clay", p.clay),
            ("accent", p.accent),
            ("neutral", p.ink3),
        ] {
            let bg = chip_background(p, tone);
            let ink = match tone_name {
                "accent" => p.accent_ink,
                _ => tone,
            };
            row("chip text", tone_name, Element::Text, ink, bg);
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
        let translucent = Rgb::new(0, 0, 0).alpha(0.5);
        let composited = translucent.over(Rgb::new(255, 255, 255));
        assert!((composited.r - 0.5).abs() < 1e-9);
    }

    // REG-064 class: source tokens must clear the 4.5 text floor with a small margin because
    // the audited ScreenCaptureKit pixels are Display-P3 encoded and anti-aliased (the light
    // sage pair measured 4.4955 there while the source pair was 4.59).
    #[test]
    fn switch_focus_ring_contrasts_with_track_and_panel() {
        for appearance in Appearance::ALL {
            let p = appearance.palette();
            for (name, fg, bg) in [
                ("on/track", p.focus_on_track, p.accent),
                ("on/raised", p.focus_on_track, p.raised),
                ("off/track", p.focus, p.well),
                ("off/card", p.focus, p.card),
            ] {
                let ratio = rgb_contrast_ratio(fg, bg);
                assert!(
                    ratio >= 3.0,
                    "{} switch focus {name} is {ratio:.2}:1",
                    appearance.label()
                );
            }
        }
    }

    #[test]
    fn tinted_chip_text_clears_the_text_floor_with_capture_margin() {
        for appearance in Appearance::ALL {
            let p = appearance.palette();
            for (tone, ink) in [
                ("sage", p.sage),
                ("sand", p.sand),
                ("clay", p.clay),
                ("accent", p.accent_ink),
            ] {
                let bg = chip_background(p, if tone == "accent" { p.accent } else { ink });
                let ratio = rgb_contrast_ratio(ink, bg);
                assert!(
                    ratio >= 4.6,
                    "{} chip {tone} is {ratio:.3}:1 (fg {:?} bg {:?})",
                    appearance.label(),
                    ink,
                    bg
                );
            }
        }
    }
}
