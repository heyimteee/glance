//! Single authoritative design token tables: colors, typography, spacing and radii.
//!
//! One Monochrome Studio sRGB palette covers every shipped surface, including the native
//! Settings window and the shared native view kernel. Color roles are semantic; raw palette
//! values live only inside [`TokenTable`]. Contrast is checked against the WCAG 2.x
//! relative-luminance formula so dark and light themes cannot drift.

/// 8-bit sRGB color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Straight normalized sRGB components (`0.0..=1.0`).
    pub const fn components(self) -> [f64; 3] {
        [
            self.r as f64 / 255.0,
            self.g as f64 / 255.0,
            self.b as f64 / 255.0,
        ]
    }

    fn channel_linear(channel: u8) -> f64 {
        let s = f64::from(channel) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }

    /// WCAG relative luminance in 0.0..=1.0.
    pub fn relative_luminance(&self) -> f64 {
        0.2126 * Self::channel_linear(self.r)
            + 0.7152 * Self::channel_linear(self.g)
            + 0.0722 * Self::channel_linear(self.b)
    }

    /// WCAG contrast ratio in 1.0..=21.0.
    pub fn contrast_ratio(&self, other: Rgb) -> f64 {
        let a = self.relative_luminance();
        let b = other.relative_luminance();
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
}

/// sRGB color with an alpha channel in 0.0..=1.0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f32,
}

impl Rgba {
    pub const fn from_rgb(rgb: Rgb, a: f32) -> Self {
        Self {
            r: rgb.r,
            g: rgb.g,
            b: rgb.b,
            a,
        }
    }

    pub const fn rgb(&self) -> Rgb {
        Rgb::new(self.r, self.g, self.b)
    }

    /// Returns this color with a new alpha channel.
    pub const fn with_alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }

    /// Straight normalized sRGB components and clamped alpha (`0.0..=1.0`).
    pub fn components(self) -> [f64; 4] {
        let rgb = self.rgb().components();
        let alpha = if self.a.is_finite() {
            f64::from(self.a).clamp(0.0, 1.0)
        } else {
            0.0
        };
        [rgb[0], rgb[1], rgb[2], alpha]
    }

    /// Composites this straight-alpha color over an opaque background.
    pub fn over(self, background: Rgb) -> Rgb {
        let a = if self.a.is_finite() {
            f64::from(self.a).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let channel = |foreground: u8, backdrop: u8| -> u8 {
            let value = f64::from(foreground) * a + f64::from(backdrop) * (1.0 - a);
            value.round().clamp(0.0, 255.0) as u8
        };
        Rgb::new(
            channel(self.r, background.r),
            channel(self.g, background.g),
            channel(self.b, background.b),
        )
    }
}

/// System appearance mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    Dark,
    Light,
}

impl ThemeMode {
    pub const ALL: [Self; 2] = [Self::Dark, Self::Light];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

/// Semantic color role. Widgets never name raw colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColorRole {
    Background,
    Sidebar,
    Surface,
    SurfaceRaised,
    Well,
    Hover,
    Ink,
    InkMuted,
    InkSubtle,
    Accent,
    AccentHover,
    /// Accent used as text or icon ink on neutral surfaces.
    AccentText,
    /// Ink rendered on the accent fill.
    AccentInk,
    Border,
    BorderStrong,
    Success,
    Warning,
    Danger,
    Knob,
    KnobOn,
    Focus,
    FocusOnTrack,
    FocusOnAccent,
    OverlayScrim,
}

impl ColorRole {
    pub const ALL: [ColorRole; 24] = [
        Self::Background,
        Self::Sidebar,
        Self::Surface,
        Self::SurfaceRaised,
        Self::Well,
        Self::Hover,
        Self::Ink,
        Self::InkMuted,
        Self::InkSubtle,
        Self::Accent,
        Self::AccentHover,
        Self::AccentText,
        Self::AccentInk,
        Self::Border,
        Self::BorderStrong,
        Self::Success,
        Self::Warning,
        Self::Danger,
        Self::Knob,
        Self::KnobOn,
        Self::Focus,
        Self::FocusOnTrack,
        Self::FocusOnAccent,
        Self::OverlayScrim,
    ];
}

/// Shared alpha constants for translucent washes and overlays.
pub const SCRIM_ALPHA: f32 = 0.55;
pub const CHIP_TINT_ALPHA: f32 = 0.14;
pub const ACCENT_TINT_ALPHA: f32 = 0.12;
pub const PRESSED_OVERLAY_ALPHA: f32 = 0.08;
pub const PAUSED_BAR_ALPHA: f32 = 0.72;
pub const BAR_ACCENT_ALPHAS: [f32; 3] = [0.85, 0.62, 0.42];

/// Required foreground/background/minimum-contrast pairs for both themes.
pub const REQUIRED_CONTRAST_PAIRS: &[(ColorRole, ColorRole, f64)] = &[
    (ColorRole::Ink, ColorRole::Background, 7.0),
    (ColorRole::Ink, ColorRole::Surface, 7.0),
    (ColorRole::Ink, ColorRole::SurfaceRaised, 7.0),
    (ColorRole::Ink, ColorRole::Sidebar, 7.0),
    (ColorRole::InkMuted, ColorRole::Surface, 4.5),
    (ColorRole::InkMuted, ColorRole::Background, 4.5),
    (ColorRole::InkMuted, ColorRole::Sidebar, 4.5),
    (ColorRole::InkSubtle, ColorRole::Surface, 3.0),
    (ColorRole::InkSubtle, ColorRole::Background, 3.0),
    (ColorRole::AccentInk, ColorRole::Accent, 4.5),
    (ColorRole::AccentText, ColorRole::Surface, 4.5),
    (ColorRole::AccentText, ColorRole::SurfaceRaised, 4.5),
    (ColorRole::AccentText, ColorRole::Background, 4.5),
    (ColorRole::Danger, ColorRole::Surface, 4.5),
    (ColorRole::Danger, ColorRole::Background, 4.5),
    (ColorRole::Warning, ColorRole::Surface, 4.5),
    (ColorRole::Warning, ColorRole::Background, 4.5),
    (ColorRole::Success, ColorRole::Surface, 4.5),
    (ColorRole::Success, ColorRole::Background, 4.5),
    (ColorRole::BorderStrong, ColorRole::Surface, 1.5),
    (ColorRole::KnobOn, ColorRole::Accent, 3.0),
    (ColorRole::Focus, ColorRole::Sidebar, 3.0),
    (ColorRole::Focus, ColorRole::Surface, 3.0),
    (ColorRole::Focus, ColorRole::Well, 3.0),
    (ColorRole::FocusOnTrack, ColorRole::Accent, 3.0),
    (ColorRole::FocusOnTrack, ColorRole::SurfaceRaised, 3.0),
    (ColorRole::FocusOnAccent, ColorRole::Accent, 3.0),
];

/// Authoritative semantic color table for one appearance mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenTable {
    pub mode: ThemeMode,
    background: Rgb,
    sidebar: Rgb,
    surface: Rgb,
    surface_raised: Rgb,
    well: Rgb,
    hover: Rgb,
    ink: Rgb,
    ink_muted: Rgb,
    ink_subtle: Rgb,
    accent: Rgb,
    accent_hover: Rgb,
    accent_text: Rgb,
    accent_ink: Rgb,
    border: Rgb,
    border_strong: Rgb,
    success: Rgb,
    warning: Rgb,
    danger: Rgb,
    knob: Rgb,
    knob_on: Rgb,
    focus: Rgb,
    focus_on_track: Rgb,
    focus_on_accent: Rgb,
    overlay_scrim: Rgb,
}

impl TokenTable {
    /// Monochrome Studio dark appearance (all shipped Settings dark values).
    pub const fn dark() -> Self {
        Self {
            mode: ThemeMode::Dark,
            background: Rgb::new(10, 10, 10),
            sidebar: Rgb::new(7, 7, 7),
            surface: Rgb::new(20, 20, 20),
            surface_raised: Rgb::new(29, 29, 29),
            well: Rgb::new(5, 5, 5),
            hover: Rgb::new(34, 34, 34),
            ink: Rgb::new(242, 242, 242),
            ink_muted: Rgb::new(163, 163, 163),
            // Canonical collapsed dark tertiary ink (the old copies used 138 and 126).
            ink_subtle: Rgb::new(143, 143, 143),
            accent: Rgb::new(169, 199, 220),
            accent_hover: Rgb::new(191, 216, 232),
            accent_text: Rgb::new(169, 199, 220),
            accent_ink: Rgb::new(10, 10, 10),
            border: Rgb::new(38, 38, 38),
            border_strong: Rgb::new(75, 83, 94),
            success: Rgb::new(143, 209, 158),
            warning: Rgb::new(230, 193, 122),
            danger: Rgb::new(224, 155, 147),
            knob: Rgb::new(242, 242, 242),
            knob_on: Rgb::new(10, 10, 10),
            focus: Rgb::new(242, 242, 242),
            // Mid-grey deliberately clears 3:1 against the pale accent track, the
            // near-black well/card and the raised surface (WCAG 2.4.11).
            focus_on_track: Rgb::new(104, 104, 104),
            focus_on_accent: Rgb::new(10, 10, 10),
            overlay_scrim: Rgb::new(0, 0, 0),
        }
    }

    /// Monochrome Studio light appearance. Semantic status inks keep the Settings capture/P3
    /// contrast margin rather than the older, lighter showcase swatches.
    pub const fn light() -> Self {
        Self {
            mode: ThemeMode::Light,
            background: Rgb::new(245, 245, 245),
            sidebar: Rgb::new(239, 239, 239),
            surface: Rgb::new(255, 255, 255),
            surface_raised: Rgb::new(240, 240, 240),
            well: Rgb::new(232, 232, 232),
            hover: Rgb::new(232, 232, 232),
            ink: Rgb::new(22, 22, 22),
            ink_muted: Rgb::new(95, 95, 95),
            ink_subtle: Rgb::new(104, 104, 104),
            accent: Rgb::new(63, 116, 146),
            accent_hover: Rgb::new(72, 124, 155),
            accent_text: Rgb::new(55, 108, 138),
            accent_ink: Rgb::new(255, 255, 255),
            border: Rgb::new(226, 226, 226),
            border_strong: Rgb::new(138, 132, 122),
            // Audited light chip text sits near 4.5:1 on the alpha wash; keep the deeper
            // Settings/P3 values so every capture clears the text floor.
            success: Rgb::new(52, 107, 74),
            warning: Rgb::new(128, 92, 36),
            danger: Rgb::new(156, 79, 69),
            knob: Rgb::new(255, 255, 255),
            knob_on: Rgb::new(255, 255, 255),
            focus: Rgb::new(22, 22, 22),
            focus_on_track: Rgb::new(22, 22, 22),
            focus_on_accent: Rgb::new(255, 255, 255),
            overlay_scrim: Rgb::new(0, 0, 0),
        }
    }

    pub const fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self::dark(),
            ThemeMode::Light => Self::light(),
        }
    }

    pub const fn color(&self, role: ColorRole) -> Rgb {
        match role {
            ColorRole::Background => self.background,
            ColorRole::Sidebar => self.sidebar,
            ColorRole::Surface => self.surface,
            ColorRole::SurfaceRaised => self.surface_raised,
            ColorRole::Well => self.well,
            ColorRole::Hover => self.hover,
            ColorRole::Ink => self.ink,
            ColorRole::InkMuted => self.ink_muted,
            ColorRole::InkSubtle => self.ink_subtle,
            ColorRole::Accent => self.accent,
            ColorRole::AccentHover => self.accent_hover,
            ColorRole::AccentText => self.accent_text,
            ColorRole::AccentInk => self.accent_ink,
            ColorRole::Border => self.border,
            ColorRole::BorderStrong => self.border_strong,
            ColorRole::Success => self.success,
            ColorRole::Warning => self.warning,
            ColorRole::Danger => self.danger,
            ColorRole::Knob => self.knob,
            ColorRole::KnobOn => self.knob_on,
            ColorRole::Focus => self.focus,
            ColorRole::FocusOnTrack => self.focus_on_track,
            ColorRole::FocusOnAccent => self.focus_on_accent,
            ColorRole::OverlayScrim => self.overlay_scrim,
        }
    }

    pub const fn rgba(&self, role: ColorRole) -> Rgba {
        let alpha = match role {
            ColorRole::OverlayScrim => SCRIM_ALPHA,
            _ => 1.0,
        };
        Rgba::from_rgb(self.color(role), alpha)
    }

    /// Validates every required contrast pair in this table.
    pub fn validate(&self) -> Result<(), String> {
        for &(fg, bg, minimum) in REQUIRED_CONTRAST_PAIRS {
            let ratio = self.color(fg).contrast_ratio(self.color(bg));
            if !ratio.is_finite() || ratio < minimum {
                return Err(format!(
                    "{:?} {fg:?} on {bg:?} contrast {ratio:.3} below {minimum}",
                    self.mode
                ));
            }
        }
        Ok(())
    }
}

/// Semantic typography role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TypeRole {
    Display,
    Title,
    Heading,
    Body,
    Caption,
    Label,
    Brand,
    PageTitle,
    PageSubtitle,
    SectionHeader,
    RowTitle,
    Subheading,
    RowCaption,
    BodySmall,
    LabelStrong,
    Control,
    ControlRegular,
    ControlSmall,
    CaptionMedium,
    Chip,
    Note,
    MotionValue,
    Micro,
    Footnote,
    FootnoteStrong,
    MetricLabel,
    Tiny,
    Metric,
    StatValue,
    Value,
}

impl TypeRole {
    pub const ALL: [TypeRole; 30] = [
        Self::Display,
        Self::Title,
        Self::Heading,
        Self::Body,
        Self::Caption,
        Self::Label,
        Self::Brand,
        Self::PageTitle,
        Self::PageSubtitle,
        Self::SectionHeader,
        Self::RowTitle,
        Self::Subheading,
        Self::RowCaption,
        Self::BodySmall,
        Self::LabelStrong,
        Self::Control,
        Self::ControlRegular,
        Self::ControlSmall,
        Self::CaptionMedium,
        Self::Chip,
        Self::Note,
        Self::MotionValue,
        Self::Micro,
        Self::Footnote,
        Self::FootnoteStrong,
        Self::MetricLabel,
        Self::Tiny,
        Self::Metric,
        Self::StatValue,
        Self::Value,
    ];
}

/// A concrete font spec in logical points (`weight` follows CSS numeric weights).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontSpec {
    pub size_pt: f32,
    pub weight: u16,
    pub line_height_pt: f32,
    pub tracking: f32,
    pub mono: bool,
}

const fn font(
    size_pt: f32,
    weight: u16,
    line_height_pt: f32,
    tracking: f32,
    mono: bool,
) -> FontSpec {
    FontSpec {
        size_pt,
        weight,
        line_height_pt,
        tracking,
        mono,
    }
}

/// Typography scale for a role; every Settings label, control and readout resolves here.
pub const fn type_spec(role: TypeRole) -> FontSpec {
    match role {
        TypeRole::Display => font(28.0, 700, 34.0, -0.4, false),
        TypeRole::Title => font(22.0, 700, 28.0, -0.2, false),
        TypeRole::Heading => font(16.0, 600, 21.0, 0.0, false),
        TypeRole::Body => font(13.0, 400, 18.0, 0.0, false),
        TypeRole::Label => font(12.0, 500, 16.0, 0.0, false),
        TypeRole::Caption => font(11.0, 400, 14.0, 0.1, false),
        TypeRole::Brand => font(14.0, 600, 18.0, 0.0, false),
        TypeRole::PageTitle => font(26.0, 600, 32.0, 0.0, false),
        TypeRole::PageSubtitle => font(13.0, 400, 18.0, 0.0, false),
        TypeRole::SectionHeader => font(11.0, 600, 14.0, 0.6, false),
        TypeRole::RowTitle => font(13.0, 500, 18.0, 0.0, false),
        TypeRole::Subheading => font(13.0, 600, 18.0, 0.0, false),
        TypeRole::RowCaption => font(11.5, 400, 15.0, 0.0, false),
        TypeRole::BodySmall => font(12.0, 400, 16.0, 0.0, false),
        TypeRole::LabelStrong => font(12.0, 600, 16.0, 0.0, false),
        TypeRole::Control => font(12.0, 500, 16.0, 0.0, false),
        TypeRole::ControlRegular => font(12.0, 400, 16.0, 0.0, false),
        TypeRole::ControlSmall => font(11.5, 500, 15.0, 0.0, false),
        TypeRole::CaptionMedium => font(11.0, 500, 14.0, 0.0, false),
        TypeRole::Chip => font(10.5, 500, 14.0, 0.0, false),
        TypeRole::Note => font(10.5, 400, 14.0, 0.0, false),
        TypeRole::MotionValue => font(10.5, 600, 14.0, 0.0, false),
        TypeRole::Micro => font(10.0, 400, 14.0, 0.0, false),
        TypeRole::Footnote => font(9.5, 400, 13.0, 0.0, false),
        TypeRole::FootnoteStrong => font(9.5, 600, 13.0, 0.0, false),
        TypeRole::MetricLabel => font(9.5, 500, 13.0, 0.0, false),
        TypeRole::Tiny => font(9.0, 400, 12.0, 0.0, false),
        TypeRole::Metric => font(32.0, 600, 38.0, 0.0, true),
        TypeRole::StatValue => font(13.0, 600, 18.0, 0.0, true),
        TypeRole::Value => font(11.0, 500, 14.0, 0.0, true),
    }
}

const SPACING: [f32; 8] = [0.0, 2.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0];

/// Spacing scale step (clamped to the table).
pub fn spacing(step: u8) -> f32 {
    SPACING[usize::from(step).min(SPACING.len() - 1)]
}

pub const fn radius_control() -> f32 {
    8.0
}

pub const fn radius_tile() -> f32 {
    9.0
}

pub const fn radius_card() -> f32 {
    12.0
}

pub const fn radius_chip() -> f32 {
    6.0
}

pub const fn radius_focus_ring() -> f32 {
    7.0
}

pub const fn radius_preview_body() -> f32 {
    10.0
}

pub const fn radius_preview_feature() -> f32 {
    2.5
}

pub const fn radius_pill() -> f32 {
    999.0
}
