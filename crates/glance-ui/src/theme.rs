//! Soft Studio design tokens for Glance.
//!
//! Warm porcelain in light appearance, soft charcoal in dark appearance, one dusty-peach
//! accent, and muted sage/sand/clay reserved for semantic status. Surfaces are flat: one warm
//! 1 px hairline, generous rounding and negative space instead of gradients, specular rims,
//! embossing, glass or drop shadows.
//!
//! The notch still blends with the MacBook bezel: `NOTCH_BLACK` owns the outer silhouette, while
//! [`notch`] carries the flat warm-charcoal internal surface/ink tokens used by the media,
//! calendar, Shelf and compact-pill views. Motion springs live in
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

/// Flat warm-charcoal palette for the notch's internal surfaces.
///
/// `NOTCH_BLACK` remains reserved for the outer silhouette that blends into the MacBook bezel.
/// Everything drawn *inside* the notch uses these opaque warm surfaces, one quiet hairline and
/// the single dusty-peach accent; [`status_sage`]/[`status_sand`]/[`status_clay`] mark semantic
/// state only. No token carries a gradient, specular rim, emboss or shadow.
pub mod notch {
    use super::{Color, srgb};

    /// `#141210` — Warm-black canvas behind internal cards.
    #[inline]
    pub fn canvas_bg() -> Color {
        srgb(20, 18, 16)
    }

    /// `#1B1815` — Flat card and row surface.
    #[inline]
    pub fn surface_card() -> Color {
        srgb(27, 24, 21)
    }

    /// `#24201C` — Raised hover / selected fill.
    #[inline]
    pub fn surface_raised() -> Color {
        srgb(36, 32, 28)
    }

    /// `#0F0E0C` — Recessed well, trough and track.
    #[inline]
    pub fn surface_well() -> Color {
        srgb(15, 14, 12)
    }

    /// `#F2ECE4` — Warm primary ink.
    #[inline]
    pub fn ink_primary() -> Color {
        srgb(242, 236, 228)
    }

    /// `#B7ACA0` — Warm secondary ink.
    #[inline]
    pub fn ink_secondary() -> Color {
        srgb(183, 172, 160)
    }

    /// `#93897D` — Quiet tertiary ink (AA on every internal surface).
    #[inline]
    pub fn ink_tertiary() -> Color {
        srgb(147, 137, 125)
    }

    /// `#241F1B` — Dark ink rendered on the dusty-peach accent.
    #[inline]
    pub fn on_accent() -> Color {
        srgb(36, 31, 27)
    }

    /// `#E2A47F` — The single dusty-peach accent.
    #[inline]
    pub fn accent() -> Color {
        srgb(226, 164, 127)
    }

    /// `#EDB592` — Accent hover.
    #[inline]
    pub fn accent_hover() -> Color {
        srgb(237, 181, 146)
    }

    /// `#D9976F` — Accent press.
    #[inline]
    pub fn accent_pressed() -> Color {
        srgb(217, 151, 111)
    }

    /// `#9BC5A4` — Semantic healthy / charging.
    #[inline]
    pub fn status_sage() -> Color {
        srgb(155, 197, 164)
    }

    /// `#D9B97E` — Semantic pending / low power.
    #[inline]
    pub fn status_sand() -> Color {
        srgb(217, 185, 126)
    }

    /// `#DE978D` — Semantic error / low battery.
    #[inline]
    pub fn status_clay() -> Color {
        srgb(222, 151, 141)
    }

    /// The single warm 1 px hairline (primary ink at `0.08` alpha).
    #[inline]
    pub fn hairline() -> Color {
        ink_primary().alpha(0.08)
    }

    /// A quiet peach wash for selected fills and drop highlights.
    #[inline]
    pub fn accent_wash(alpha: f32) -> Color {
        accent().alpha(alpha.clamp(0.0, 1.0))
    }
}

/// The native elapsed/seek layer's style, filled from the current notch theme.
///
/// `glance-macos` never imports this module: the values cross the seam as plain
/// [`MediaTimeStyle`] data, so the Soft Studio notch restyle only edits this function.
///
/// SF Pro Text at `9.5/500` is deliberately used instead of SF Mono: the row's labels are
/// fixed at [`crate::music::SEEK_LABEL_WIDTH`], and the mono face widens an hours label past
/// that box. The native `CATextLayer` and the Rune fallback therefore resolve the same system
/// face, size and weight and land on the same baseline at settle.
pub fn media_time_style() -> MediaTimeStyle {
    MediaTimeStyle {
        font_family: String::from("System Font"),
        font_size: 9.5,
        font_weight: 500.0,
        elapsed_color: to_srgb(notch::ink_secondary()),
        duration_color: to_srgb(notch::ink_tertiary()),
        fill_color: to_srgb(notch::accent()),
        thumb_color: to_srgb(notch::accent()),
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
