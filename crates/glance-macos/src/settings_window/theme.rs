//! Palette and typography for the native AppKit Settings window.
//!
//! The tokens mirror `glance-ui`'s Monochrome Studio palette exactly; the audited native
//! prototype is the design source of truth.

use objc2::rc::Retained;
use objc2_app_kit::{
    NSColor, NSFont, NSFontWeight, NSFontWeightMedium, NSFontWeightRegular, NSFontWeightSemibold,
};

/// One sRGB colour in 0…1 components.
#[derive(Clone, Copy, Debug)]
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

    pub fn color(self) -> Retained<NSColor> {
        NSColor::colorWithSRGBRed_green_blue_alpha(self.r, self.g, self.b, self.a)
    }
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
    pub ink: Rgb,
    pub ink2: Rgb,
    pub ink3: Rgb,
    pub on_accent: Rgb,
    pub accent: Rgb,
    pub accent_hover: Rgb,
    pub sage: Rgb,
    pub sand: Rgb,
    pub clay: Rgb,
    pub hairline: Rgb,
    pub knob: Rgb,
    pub focus: Rgb,
}

impl Palette {
    pub const fn light() -> Self {
        Self {
            canvas: Rgb::new(245, 245, 245),
            sidebar: Rgb::new(239, 239, 239),
            card: Rgb::new(255, 255, 255),
            raised: Rgb::new(240, 240, 240),
            well: Rgb::new(232, 232, 232),
            ink: Rgb::new(22, 22, 22),
            ink2: Rgb::new(95, 95, 95),
            ink3: Rgb::new(104, 104, 104),
            on_accent: Rgb::new(255, 255, 255),
            accent: Rgb::new(63, 116, 146),
            accent_hover: Rgb::new(72, 124, 155),
            sage: Rgb::new(59, 116, 81),
            sand: Rgb::new(138, 100, 40),
            clay: Rgb::new(156, 79, 69),
            hairline: Rgb::new(226, 226, 226),
            knob: Rgb::new(255, 255, 255),
            focus: Rgb::new(22, 22, 22),
        }
    }

    pub const fn dark() -> Self {
        Self {
            canvas: Rgb::new(10, 10, 10),
            sidebar: Rgb::new(7, 7, 7),
            card: Rgb::new(20, 20, 20),
            raised: Rgb::new(29, 29, 29),
            well: Rgb::new(5, 5, 5),
            ink: Rgb::new(242, 242, 242),
            ink2: Rgb::new(163, 163, 163),
            ink3: Rgb::new(138, 138, 138),
            on_accent: Rgb::new(10, 10, 10),
            accent: Rgb::new(169, 199, 220),
            accent_hover: Rgb::new(191, 216, 232),
            sage: Rgb::new(143, 209, 158),
            sand: Rgb::new(230, 193, 122),
            clay: Rgb::new(224, 155, 147),
            hairline: Rgb::new(38, 38, 38),
            knob: Rgb::new(242, 242, 242),
            focus: Rgb::new(242, 242, 242),
        }
    }

    pub const fn ink(self, role: Ink) -> Rgb {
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

thread_local! {
    static QA_DARK: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// QA-only appearance override so a light capture changes the Settings window, not the whole
/// accessory process (and does not pay a full app-level appearance transition).
pub fn set_qa_dark(dark: Option<bool>) {
    QA_DARK.with(|slot| slot.set(dark));
}

pub fn qa_dark_override() -> Option<bool> {
    QA_DARK.with(std::cell::Cell::get)
}

/// The app-level effective appearance drives both palettes (the prototype's contract).
#[cfg(target_os = "macos")]
pub fn is_dark() -> bool {
    if let Some(dark) = qa_dark_override() {
        return dark;
    }
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    NSApplication::sharedApplication(mtm)
        .effectiveAppearance()
        .name()
        .to_string()
        .contains("Dark")
}

#[cfg(not(target_os = "macos"))]
pub fn is_dark() -> bool {
    false
}

pub fn palette() -> Palette {
    if is_dark() {
        Palette::dark()
    } else {
        Palette::light()
    }
}

pub fn regular() -> NSFontWeight {
    // SAFETY: `NSFontWeightRegular` is an AppKit-linked constant.
    unsafe { NSFontWeightRegular }
}

pub fn medium() -> NSFontWeight {
    // SAFETY: `NSFontWeightMedium` is an AppKit-linked constant.
    unsafe { NSFontWeightMedium }
}

pub fn semibold() -> NSFontWeight {
    // SAFETY: `NSFontWeightSemibold` is an AppKit-linked constant.
    unsafe { NSFontWeightSemibold }
}

pub fn font(size: f64, weight: NSFontWeight) -> Retained<NSFont> {
    NSFont::systemFontOfSize_weight(size, weight)
}

pub fn mono_font(size: f64, weight: NSFontWeight) -> Retained<NSFont> {
    NSFont::monospacedDigitSystemFontOfSize_weight(size, weight)
}
