//! Palette and typography for the native AppKit Settings window.
//!
//! The tokens mirror `glance-ui`'s Monochrome Studio palette exactly; the audited native
//! prototype is the design source of truth.

use objc2::rc::Retained;
use objc2_app_kit::{
    NSColor, NSFont, NSFontWeight, NSFontWeightMedium, NSFontWeightRegular, NSFontWeightSemibold,
};

pub use glance_core::contrast::{Ink, Palette, Rgb};

/// AppKit colour conversion for the shared sRGB palette tokens.
pub trait RgbColor {
    fn color(self) -> Retained<NSColor>;
}

impl RgbColor for Rgb {
    fn color(self) -> Retained<NSColor> {
        NSColor::colorWithSRGBRed_green_blue_alpha(self.r, self.g, self.b, self.a)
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
