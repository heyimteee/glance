//! Soft Studio design tokens for Glance.
//!
//! Warm porcelain in light appearance, soft charcoal in dark appearance, one dusty-peach
//! accent, and muted sage/sand/clay reserved for semantic status. Surfaces are flat: one warm
//! 1 px hairline, generous rounding and negative space instead of gradients, specular rims,
//! embossing, glass or drop shadows.
//!
//! The notch still blends with the MacBook bezel, so its black-bezel palette lives in
//! [`notch`] unchanged until the notch restyle lands. Motion springs live in
//! [`glance_core::motion::MotionSpec`], not here.

use glance_core::calendar::CalendarColor;
use glance_core::media::OklchAccent;
use glance_core::media_time::{MediaTimeStyle, RgbaSrgb};
use rune::color::srgb_decode;
use rune::{Color, Family, TextStyle};

/// Pure hardware black used strictly for the MacBook notch silhouette bezel blend.
pub const NOTCH_BLACK: Color = Color::BLACK;

/// SF Pro Rounded, falling back to the app's sans slot off macOS.
pub const ROUNDED_FAMILY: Family = Family::Named("SF Pro Rounded");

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

/// Heading face: SF Pro Rounded where macOS provides it, otherwise the sans slot.
#[inline]
pub const fn heading(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).family(ROUNDED_FAMILY)
}

/// Body face: SF Pro Text through the app's sans slot.
#[inline]
pub const fn body(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight)
}

/// Tabular figures: SF Mono through the app's mono slot, with tabular numerals enabled.
#[inline]
pub const fn number(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).mono().features("'tnum' 1")
}

/// One resolved Soft Studio palette for a light or dark appearance.
///
/// Keep every surface flat: use [`Palette::hairline`] for the single 1 px border and
/// [`Palette::surface_raised`] for hover/selected fills. No token carries a gradient.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// Whether this palette is the dark appearance.
    pub is_dark: bool,
    /// Warm porcelain / soft charcoal main canvas.
    pub canvas_bg: Color,
    /// Slightly deeper sidebar rail.
    pub sidebar_bg: Color,
    /// Card and window surface.
    pub surface_card: Color,
    /// Hover, selected and raised-but-flat control fill.
    pub surface_raised: Color,
    /// Recessed slider, segment and toggle trough.
    pub surface_well: Color,
    /// Primary ink.
    pub ink_primary: Color,
    /// Secondary ink for supporting copy.
    pub ink_secondary: Color,
    /// Tertiary ink for quiet metadata.
    pub ink_tertiary: Color,
    /// Ink rendered on the dusty-peach accent.
    pub on_accent: Color,
    /// The single dusty-peach accent.
    pub accent: Color,
    /// Accent hover.
    pub accent_hover: Color,
    /// Accent press.
    pub accent_pressed: Color,
    /// Semantic healthy / authorized / charging.
    pub status_sage: Color,
    /// Semantic pending / near limit.
    pub status_sand: Color,
    /// Semantic error / denied / over budget.
    pub status_clay: Color,
    /// The one warm 1 px structural hairline.
    pub hairline: Color,
    /// Visible keyboard focus ring.
    pub focus: Color,
    /// Toggle thumb and slider thumb porcelain.
    pub knob: Color,
}

impl Palette {
    /// Warm porcelain light appearance.
    pub fn light() -> Self {
        Self {
            is_dark: false,
            canvas_bg: srgb(246, 241, 233),
            sidebar_bg: srgb(240, 233, 223),
            surface_card: srgb(255, 252, 247),
            surface_raised: srgb(244, 236, 225),
            surface_well: srgb(234, 225, 212),
            ink_primary: srgb(44, 40, 35),
            ink_secondary: srgb(92, 84, 75),
            ink_tertiary: srgb(111, 99, 85),
            on_accent: srgb(33, 28, 23),
            accent: srgb(201, 122, 82),
            accent_hover: srgb(208, 132, 92),
            accent_pressed: srgb(190, 112, 72),
            status_sage: srgb(78, 114, 86),
            status_sand: srgb(138, 100, 40),
            status_clay: srgb(156, 79, 69),
            hairline: srgb(226, 215, 199),
            focus: srgb(44, 40, 35),
            knob: srgb(255, 253, 249),
        }
    }

    /// Soft charcoal dark appearance.
    pub fn dark() -> Self {
        Self {
            is_dark: true,
            canvas_bg: srgb(33, 31, 29),
            sidebar_bg: srgb(27, 25, 24),
            surface_card: srgb(42, 39, 36),
            surface_raised: srgb(52, 48, 44),
            surface_well: srgb(25, 23, 22),
            ink_primary: srgb(241, 234, 225),
            ink_secondary: srgb(183, 174, 162),
            ink_tertiary: srgb(163, 153, 140),
            on_accent: srgb(36, 31, 27),
            accent: srgb(226, 164, 127),
            accent_hover: srgb(237, 181, 146),
            accent_pressed: srgb(217, 151, 111),
            status_sage: srgb(155, 197, 164),
            status_sand: srgb(217, 185, 126),
            status_clay: srgb(222, 151, 141),
            hairline: srgb(61, 57, 52),
            focus: srgb(241, 234, 225),
            knob: srgb(244, 237, 228),
        }
    }

    /// Resolves the system appearance.
    #[inline]
    pub fn for_appearance(system_dark: bool) -> Self {
        if system_dark {
            Self::dark()
        } else {
            Self::light()
        }
    }

    /// A translucent wash of `color`, for quiet selected fills.
    #[inline]
    pub fn wash(&self, color: Color, alpha: f32) -> Color {
        color.alpha(alpha.clamp(0.0, 1.0))
    }
}

impl Default for Palette {
    fn default() -> Self {
        Self::light()
    }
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
/// the black notch bezel without harsh saturation.
#[inline]
pub fn harmonize_calendar_color(c: CalendarColor) -> Color {
    let stone = notch::ink_secondary();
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

/// The black-bezel notch palette.
///
/// The notch sits on a true-black hardware silhouette, so it keeps its warm-obsidian surface
/// values and specular rims until the notch restyle. Settings must use [`Palette`] instead.
pub mod notch {
    use super::{Color, srgb};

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

    /// `#EAE8E1` — Warm platinum primary active control fill.
    #[inline]
    pub fn accent_platinum() -> Color {
        srgb(234, 232, 225)
    }

    /// `#8A9BB0` — Calm Nordic slate-steel for AirDrop/drop highlight.
    #[inline]
    pub fn accent_slate() -> Color {
        srgb(138, 155, 176)
    }

    /// `#7FAF8E` — Muted eucalyptus sage.
    #[inline]
    pub fn status_sage() -> Color {
        srgb(127, 175, 142)
    }

    /// `#C9A46C` — Warm brushed ochre/sand.
    #[inline]
    pub fn status_sand() -> Color {
        srgb(201, 164, 108)
    }

    /// `#C4786E` — Muted terracotta clay.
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

    /// Top specular edge for the notch's rim lighting.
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
}

/// The native elapsed/seek layer's style, filled from the current notch theme.
///
/// `glance-macos` never imports this module: the values cross the seam as plain
/// [`MediaTimeStyle`] data, so the Soft Studio notch restyle only edits this function.
pub fn media_time_style() -> MediaTimeStyle {
    MediaTimeStyle {
        font_family: String::from("System Font"),
        font_size: 9.5,
        font_weight: 500.0,
        elapsed_color: to_srgb(notch::ink_secondary()),
        duration_color: to_srgb(notch::ink_tertiary()),
        fill_color: to_srgb(notch::ink_primary().alpha(0.84)),
        thumb_color: to_srgb(notch::ink_primary()),
        track_height: 3.0,
        thumb_size: 8.0,
        corner_radius: 1.5,
    }
}

/// Converts Rune's linear-light [`Color`] into straight sRGB components for Core Animation.
#[inline]
pub fn to_srgb(color: Color) -> RgbaSrgb {
    RgbaSrgb::new(
        encode_srgb(color.r),
        encode_srgb(color.g),
        encode_srgb(color.b),
        color.a.clamp(0.0, 1.0),
    )
}

#[inline]
fn encode_srgb(linear: f32) -> f32 {
    let channel = linear.clamp(0.0, 1.0);
    if channel <= 0.003_130_8 {
        12.92 * channel
    } else {
        1.055 * channel.powf(1.0 / 2.4) - 0.055
    }
}
