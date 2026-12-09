//! Monochrome Studio design tokens for Glance.
//!
//! System-aware neutral Settings surfaces, a near-black cardless notch interior, off-white ink,
//! neutral cool grays and one glacier-blue accent. Surfaces stay flat: one 1 px hairline and
//! negative space carry structure instead of gradients, specular rims, embossing, glass or
//! shadows.
//!
//! The notch still blends with the MacBook bezel: `NOTCH_BLACK` owns the outer silhouette, while
//! [`notch`] carries the near-black internal canvas/ink tokens used by the media, calendar,
//! Shelf and compact-pill views. Motion springs live in [`glance_core::motion::MotionSpec`],
//! not here.

use glance_core::calendar::CalendarColor;
use glance_core::media::OklchAccent;
use glance_core::media_time::{
    COMPACT_SPECTRUM_HEIGHT, CompactMediaTimeStyle, MediaTimeStyle, RgbaSrgb,
};
use rune::color::srgb_decode;
use rune::{Color, Family, TextStyle};

/// Pure hardware black used strictly for the MacBook notch silhouette bezel blend.
pub const NOTCH_BLACK: Color = Color::BLACK;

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

/// Heading face: the system SF Pro Display/Text face through the sans slot.
#[inline]
pub const fn heading(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).family(Family::Sans)
}

/// Body face: the system SF Pro Text face through the app's sans slot.
#[inline]
pub const fn body(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight)
}

/// Tabular figures: the system SF Pro Text face with tabular numerals enabled.
///
/// A dedicated mono face is deliberately avoided: the system face is sleeker and does not add
/// another font page to the Glyph atlas.
#[inline]
pub const fn number(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).features("'tnum' 1")
}

/// One resolved Monochrome palette for a light or dark appearance.
///
/// Keep every surface flat: use [`Palette::hairline`] for the single 1 px border and
/// [`Palette::surface_raised`] for hover/selected fills. No token carries a gradient.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// Whether this palette is the dark appearance.
    pub is_dark: bool,
    /// Neutral main canvas.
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
    /// Ink rendered on the glacier accent.
    pub on_accent: Color,
    /// The single glacier-blue accent.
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
    /// The one neutral 1 px structural hairline.
    pub hairline: Color,
    /// Visible keyboard focus ring.
    pub focus: Color,
    /// Toggle thumb and slider thumb.
    pub knob: Color,
}

impl Palette {
    /// Neutral light appearance.
    pub fn light() -> Self {
        Self {
            is_dark: false,
            canvas_bg: srgb(245, 245, 245),
            sidebar_bg: srgb(239, 239, 239),
            surface_card: srgb(255, 255, 255),
            surface_raised: srgb(240, 240, 240),
            surface_well: srgb(232, 232, 232),
            ink_primary: srgb(22, 22, 22),
            ink_secondary: srgb(95, 95, 95),
            // Slightly deeper than the raw spec swatch so tertiary metadata clears WCAG AA on
            // the recessed well as well as the canvas and cards.
            ink_tertiary: srgb(104, 104, 104),
            on_accent: srgb(255, 255, 255),
            accent: srgb(63, 116, 146),
            accent_hover: srgb(72, 124, 155),
            accent_pressed: srgb(55, 105, 131),
            // A touch deeper than the showcase swatch so semantic text clears AA on raised
            // Settings fills.
            status_sage: srgb(59, 116, 81),
            status_sand: srgb(138, 100, 40),
            status_clay: srgb(156, 79, 69),
            hairline: srgb(226, 226, 226),
            focus: srgb(22, 22, 22),
            knob: srgb(255, 255, 255),
        }
    }

    /// Neutral dark appearance.
    pub fn dark() -> Self {
        Self {
            is_dark: true,
            canvas_bg: srgb(10, 10, 10),
            sidebar_bg: srgb(7, 7, 7),
            surface_card: srgb(20, 20, 20),
            surface_raised: srgb(29, 29, 29),
            surface_well: srgb(5, 5, 5),
            ink_primary: srgb(242, 242, 242),
            ink_secondary: srgb(163, 163, 163),
            // Lifted from the raw spec swatch so tertiary metadata clears AA on the raised
            // surface as well as the card.
            ink_tertiary: srgb(138, 138, 138),
            on_accent: srgb(10, 10, 10),
            accent: srgb(169, 199, 220),
            accent_hover: srgb(191, 216, 232),
            accent_pressed: srgb(143, 180, 204),
            status_sage: srgb(143, 209, 158),
            status_sand: srgb(230, 193, 122),
            status_clay: srgb(224, 155, 147),
            hairline: srgb(38, 38, 38),
            focus: srgb(242, 242, 242),
            knob: srgb(242, 242, 242),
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
/// casts a quiet, tailored tint without ever flashing neon.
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

/// Softens raw EventKit sRGB [`CalendarColor`] ~45% toward neutral secondary ink in linear
/// light space. Calendar rows now use neutral dots, so this only serves any future colored
/// indicator that must sit inside the black notch without harsh saturation.
#[inline]
pub fn harmonize_calendar_color(c: CalendarColor) -> Color {
    let neutral = notch::ink_secondary();
    let r = srgb_decode(f32::from(c.r) / 255.0);
    let g = srgb_decode(f32::from(c.g) / 255.0);
    let b = srgb_decode(f32::from(c.b) / 255.0);
    Color {
        r: (0.55 * r + 0.45 * neutral.r).clamp(0.0, 1.0),
        g: (0.55 * g + 0.45 * neutral.g).clamp(0.0, 1.0),
        b: (0.55 * b + 0.45 * neutral.b).clamp(0.0, 1.0),
        a: 1.0,
    }
}

/// Flat near-black palette for the notch's internal canvas.
///
/// `NOTCH_BLACK` remains reserved for the outer silhouette that blends into the MacBook bezel.
/// Everything drawn *inside* the notch uses these opaque near-black surfaces, one quiet
/// hairline and the single glacier-blue accent; [`status_sage`]/[`status_sand`]/[`status_clay`]
/// mark semantic state only. No token carries a gradient, specular rim, emboss or shadow.
pub mod notch {
    use super::{Color, srgb};

    /// `#050505` — Near-black canvas; content floats directly on it.
    #[inline]
    pub fn canvas_bg() -> Color {
        srgb(5, 5, 5)
    }

    /// `#0A0A0A` — Rare functional well, never a section card.
    #[inline]
    pub fn surface_card() -> Color {
        srgb(10, 10, 10)
    }

    /// `#121212` — Hover / selected row wash.
    #[inline]
    pub fn surface_raised() -> Color {
        srgb(18, 18, 18)
    }

    /// `#606060` — Seek trough / recessed control.
    ///
    /// The unfilled track is a state-conveying boundary (progress against the remaining track),
    /// so it must clear 3:1 against the near-black canvas; a black trough disappeared into it.
    #[inline]
    pub fn surface_well() -> Color {
        srgb(96, 96, 96)
    }

    /// `#F5F5F5` — Off-white primary ink.
    #[inline]
    pub fn ink_primary() -> Color {
        srgb(245, 245, 245)
    }

    /// `#A3A3A3` — Cool secondary ink.
    #[inline]
    pub fn ink_secondary() -> Color {
        srgb(163, 163, 163)
    }

    /// `#7E7E7E` — Quiet tertiary ink (AA on the canvas, card and raised row).
    #[inline]
    pub fn ink_tertiary() -> Color {
        srgb(126, 126, 126)
    }

    /// `#050505` — Near-black ink rendered on the glacier accent.
    #[inline]
    pub fn on_accent() -> Color {
        srgb(5, 5, 5)
    }

    /// `#A9C7DC` — The single glacier-blue accent.
    #[inline]
    pub fn accent() -> Color {
        srgb(169, 199, 220)
    }

    /// `#BFD8E8` — Accent hover.
    #[inline]
    pub fn accent_hover() -> Color {
        srgb(191, 216, 232)
    }

    /// `#8FB4CC` — Accent press.
    #[inline]
    pub fn accent_pressed() -> Color {
        srgb(143, 180, 204)
    }

    /// `#8FD19E` — Semantic healthy / charging.
    #[inline]
    pub fn status_sage() -> Color {
        srgb(143, 209, 158)
    }

    /// `#E6C17A` — Semantic pending / low power.
    #[inline]
    pub fn status_sand() -> Color {
        srgb(230, 193, 122)
    }

    /// `#E09B93` — Semantic error / low battery.
    #[inline]
    pub fn status_clay() -> Color {
        srgb(224, 155, 147)
    }

    /// The one neutral 1 px hairline (primary ink at `0.10` alpha).
    #[inline]
    pub fn hairline() -> Color {
        ink_primary().alpha(0.10)
    }

    /// Disabled glyph/icon opacity. Still clears 3:1 against the notch canvas so the
    /// unavailable state is readable, not invisible.
    pub const DISABLED_INK_ALPHA: f32 = 0.75;
    /// Battery gauge track opacity for the normal (primary ink) state.
    pub const GAUGE_TRACK_NORMAL_ALPHA: f32 = 0.40;
    /// Battery gauge track opacity for semantic (charging/low-power/low) states.
    pub const GAUGE_TRACK_SEMANTIC_ALPHA: f32 = 0.55;
    /// Paused compact spectrum bar opacity.
    pub const PAUSED_BAR_ALPHA: f32 = 0.72;
    /// Neutral drop-ready rim opacity (must clear 3:1 on the canvas).
    pub const DROP_READY_RIM_ALPHA: f32 = 0.42;
    /// AirDrop zone border opacities: idle, active share, drop hover.
    pub const AIRDROP_IDLE_BORDER_ALPHA: f32 = 0.62;
    pub const AIRDROP_ACTIVE_BORDER_ALPHA: f32 = 0.55;
    pub const AIRDROP_HOVER_BORDER_ALPHA: f32 = 0.70;
    /// Shelf tile selection/highlight border opacities.
    pub const TILE_SELECTED_BORDER_ALPHA: f32 = 0.50;
    pub const TILE_HIGHLIGHTED_BORDER_ALPHA: f32 = 0.72;

    /// A quiet glacier wash for selected fills and drop highlights.
    #[inline]
    pub fn accent_wash(alpha: f32) -> Color {
        accent().alpha(alpha.clamp(0.0, 1.0))
    }
}

/// The native elapsed/seek layer's style, filled from the current notch theme.
///
/// `glance-macos` never imports this module: the values cross the seam as plain
/// [`MediaTimeStyle`] data, so the Monochrome notch restyle only edits this function.
///
/// The system SF Pro Text face at `9.5/500` is deliberately used instead of a mono face: the
/// labels are at least [`crate::music::SEEK_LABEL_WIDTH`] wide (growing for `h:mm:ss`), and the
/// system face is sleeker while tabular (`tnum`) figures keep the clock from jittering. The
/// native `CATextLayer` and the Rune fallback resolve the same face, size and weight and land
/// on the same baseline at settle.
pub fn media_time_style() -> MediaTimeStyle {
    MediaTimeStyle {
        font_family: String::from("System Font"),
        font_size: 9.5,
        font_weight: 500.0,
        elapsed_color: to_srgb(notch::ink_secondary()),
        duration_color: to_srgb(notch::ink_tertiary()),
        fill_color: to_srgb(notch::accent()),
        thumb_color: to_srgb(notch::accent()),
        track_height: 2.0,
        thumb_size: 6.0,
        corner_radius: 1.0,
    }
}

/// The compact left-wing native layer's style, filled from the current notch theme.
pub fn compact_media_time_style() -> CompactMediaTimeStyle {
    CompactMediaTimeStyle {
        font_family: String::from("System Font"),
        font_size: 9.0,
        font_weight: 500.0,
        elapsed_color: to_srgb(notch::ink_secondary()),
        duration_color: to_srgb(notch::ink_tertiary()),
        slash_color: to_srgb(notch::ink_tertiary()),
        bar_color: to_srgb(notch::accent()),
        paused_bar_color: to_srgb(notch::ink_tertiary().alpha(notch::PAUSED_BAR_ALPHA)),
        bar_width: 2.5,
        bar_stride: 4.5,
        bar_height: COMPACT_SPECTRUM_HEIGHT,
        bar_corner_radius: 1.25,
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
