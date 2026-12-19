//! Single authoritative design token tables: colors, typography, spacing and radii.
//!
//! Color roles are semantic; raw palette values live only inside [`TokenTable`]. Contrast is
//! checked against the WCAG 2.x relative-luminance formula so dark and light themes cannot drift.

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
}

/// System appearance mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    Dark,
    Light,
}

/// Semantic color role. Widgets never name raw colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColorRole {
    Background,
    Surface,
    SurfaceRaised,
    Ink,
    InkMuted,
    InkSubtle,
    Accent,
    AccentInk,
    Border,
    BorderStrong,
    Danger,
    Warning,
    Success,
    OverlayScrim,
}

impl ColorRole {
    pub const ALL: [ColorRole; 14] = [
        Self::Background,
        Self::Surface,
        Self::SurfaceRaised,
        Self::Ink,
        Self::InkMuted,
        Self::InkSubtle,
        Self::Accent,
        Self::AccentInk,
        Self::Border,
        Self::BorderStrong,
        Self::Danger,
        Self::Warning,
        Self::Success,
        Self::OverlayScrim,
    ];
}

/// Required foreground/background/minimum-contrast pairs for both themes.
pub const REQUIRED_CONTRAST_PAIRS: &[(ColorRole, ColorRole, f64)] = &[
    (ColorRole::Ink, ColorRole::Background, 7.0),
    (ColorRole::Ink, ColorRole::Surface, 7.0),
    (ColorRole::Ink, ColorRole::SurfaceRaised, 7.0),
    (ColorRole::InkMuted, ColorRole::Surface, 4.5),
    (ColorRole::InkMuted, ColorRole::Background, 4.5),
    (ColorRole::InkSubtle, ColorRole::Surface, 3.0),
    (ColorRole::AccentInk, ColorRole::Accent, 4.5),
    (ColorRole::Danger, ColorRole::Surface, 4.5),
    (ColorRole::Warning, ColorRole::Surface, 4.5),
    (ColorRole::Success, ColorRole::Surface, 4.5),
    (ColorRole::BorderStrong, ColorRole::Surface, 1.5),
];

/// Authoritative semantic color table for one appearance mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenTable {
    pub mode: ThemeMode,
    background: Rgb,
    surface: Rgb,
    surface_raised: Rgb,
    ink: Rgb,
    ink_muted: Rgb,
    ink_subtle: Rgb,
    accent: Rgb,
    accent_ink: Rgb,
    border: Rgb,
    border_strong: Rgb,
    danger: Rgb,
    warning: Rgb,
    success: Rgb,
    overlay_scrim: Rgb,
}

impl TokenTable {
    pub const fn dark() -> Self {
        Self {
            mode: ThemeMode::Dark,
            background: Rgb::new(0x0B, 0x0C, 0x0E),
            surface: Rgb::new(0x15, 0x17, 0x1A),
            surface_raised: Rgb::new(0x1D, 0x20, 0x25),
            ink: Rgb::new(0xF5, 0xF6, 0xF7),
            ink_muted: Rgb::new(0xB8, 0xBE, 0xC6),
            ink_subtle: Rgb::new(0x8A, 0x91, 0x9B),
            accent: Rgb::new(0x4F, 0x5B, 0xE8),
            accent_ink: Rgb::new(0xFF, 0xFF, 0xFF),
            border: Rgb::new(0x2A, 0x2F, 0x37),
            border_strong: Rgb::new(0x4B, 0x53, 0x5E),
            danger: Rgb::new(0xFF, 0x7A, 0x7A),
            warning: Rgb::new(0xFF, 0xB0, 0x20),
            success: Rgb::new(0x4A, 0xDE, 0x80),
            overlay_scrim: Rgb::new(0x00, 0x00, 0x00),
        }
    }

    pub const fn light() -> Self {
        Self {
            mode: ThemeMode::Light,
            background: Rgb::new(0xF7, 0xF6, 0xF3),
            surface: Rgb::new(0xFF, 0xFF, 0xFF),
            surface_raised: Rgb::new(0xF0, 0xEE, 0xE9),
            ink: Rgb::new(0x1A, 0x1B, 0x1E),
            ink_muted: Rgb::new(0x4A, 0x4F, 0x57),
            ink_subtle: Rgb::new(0x5E, 0x64, 0x6C),
            accent: Rgb::new(0x4F, 0x46, 0xE5),
            accent_ink: Rgb::new(0xFF, 0xFF, 0xFF),
            border: Rgb::new(0xD9, 0xD5, 0xCD),
            border_strong: Rgb::new(0x8A, 0x84, 0x7A),
            danger: Rgb::new(0xB4, 0x23, 0x18),
            warning: Rgb::new(0x8A, 0x4B, 0x08),
            success: Rgb::new(0x06, 0x76, 0x47),
            overlay_scrim: Rgb::new(0x00, 0x00, 0x00),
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
            ColorRole::Surface => self.surface,
            ColorRole::SurfaceRaised => self.surface_raised,
            ColorRole::Ink => self.ink,
            ColorRole::InkMuted => self.ink_muted,
            ColorRole::InkSubtle => self.ink_subtle,
            ColorRole::Accent => self.accent,
            ColorRole::AccentInk => self.accent_ink,
            ColorRole::Border => self.border,
            ColorRole::BorderStrong => self.border_strong,
            ColorRole::Danger => self.danger,
            ColorRole::Warning => self.warning,
            ColorRole::Success => self.success,
            ColorRole::OverlayScrim => self.overlay_scrim,
        }
    }

    pub const fn rgba(&self, role: ColorRole) -> Rgba {
        let alpha = match role {
            ColorRole::OverlayScrim => 0.55,
            ColorRole::Border | ColorRole::BorderStrong => 1.0,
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
}

/// A concrete font spec in logical points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontSpec {
    pub size_pt: f32,
    pub weight: u16,
    pub line_height_pt: f32,
    pub tracking: f32,
}

/// Typography scale for a role.
pub const fn type_spec(role: TypeRole) -> FontSpec {
    match role {
        TypeRole::Display => FontSpec {
            size_pt: 28.0,
            weight: 700,
            line_height_pt: 34.0,
            tracking: -0.4,
        },
        TypeRole::Title => FontSpec {
            size_pt: 22.0,
            weight: 700,
            line_height_pt: 28.0,
            tracking: -0.2,
        },
        TypeRole::Heading => FontSpec {
            size_pt: 16.0,
            weight: 600,
            line_height_pt: 21.0,
            tracking: 0.0,
        },
        TypeRole::Body => FontSpec {
            size_pt: 13.0,
            weight: 400,
            line_height_pt: 18.0,
            tracking: 0.0,
        },
        TypeRole::Label => FontSpec {
            size_pt: 12.0,
            weight: 500,
            line_height_pt: 16.0,
            tracking: 0.0,
        },
        TypeRole::Caption => FontSpec {
            size_pt: 11.0,
            weight: 400,
            line_height_pt: 14.0,
            tracking: 0.1,
        },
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

pub const fn radius_card() -> f32 {
    14.0
}

pub const fn radius_pill() -> f32 {
    999.0
}
