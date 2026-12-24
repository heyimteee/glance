//! Token-discipline contract for the shipped AppKit Settings window (#197).
//!
//! The Settings source may resolve colours, radii and typography only from
//! `glance_design::tokens`. This structural guard fails the build if a second palette, a raw
//! RGB literal, an inline font size/weight or a hard-coded corner radius returns.

use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("glance-app lives under crates/")
        .to_path_buf()
}

fn read(root: &Path, relative: &str) -> String {
    fs::read_to_string(root.join(relative))
        .unwrap_or_else(|error| panic!("cannot read {relative}: {error}"))
}

fn assert_no_literal_colors(relative: &str, source: &str) {
    for forbidden in [
        "theme::",
        "Palette",
        "RgbColor",
        "Rgb::new",
        "Ink::",
        "NSColor::blackColor",
        "NSColor::whiteColor",
        "NSColor::grayColor",
        "colorWithAlphaComponent",
    ] {
        assert!(
            !source.contains(forbidden),
            "{relative} must not contain `{forbidden}` (resolve tokens from glance_design)"
        );
    }
    for (number, line) in source.lines().enumerate() {
        let line = line.trim();
        if line.starts_with("//") {
            continue;
        }
        assert!(
            !line.contains("setCornerRadius(")
                || !line
                    .split("setCornerRadius(")
                    .nth(1)
                    .is_some_and(|arg| arg.starts_with(|c: char| c.is_ascii_digit())),
            "{relative}:{} hard-codes a corner radius: {line}",
            number + 1
        );
    }
}

#[test]
fn shipped_settings_has_no_second_palette_or_literal_rgb_and_theme_module_is_gone() {
    let root = repo_root();
    assert!(
        !root
            .join("crates/glance-macos/src/settings_window/theme.rs")
            .exists(),
        "settings_window/theme.rs palette module must be deleted (#197)"
    );
    let sources = [
        "crates/glance-macos/src/settings_window.rs",
        "crates/glance-macos/src/settings_window/views.rs",
        "crates/glance-macos/src/settings_window/pages.rs",
        "crates/glance-macos/src/settings_window/geometry.rs",
    ];
    for relative in sources {
        let source = read(&root, relative);
        assert_no_literal_colors(relative, &source);
        assert!(
            !source.contains("font(1") && !source.contains("mono_font("),
            "{relative} contains an inline typography size/helper"
        );
        assert!(
            !source.contains("setFont(Some(&font("),
            "{relative} builds an inline AppKit font instead of resolving a TypeRole"
        );
    }
    let views = read(&root, "crates/glance-macos/src/settings_window/views.rs");
    assert_eq!(
        views
            .matches("NSColor::colorWithSRGBRed_green_blue_alpha")
            .count(),
        1,
        "the only sRGB NSColor conversion must be the token helper in views.rs"
    );
    for required in [
        "token_color(",
        "font_for(",
        "radius_card(",
        "radius_control(",
        "radius_tile(",
        "radius_chip(",
        "radius_focus_ring(",
        "radius_preview_body(",
        "radius_preview_feature(",
        "ColorRole::Background",
        "TypeRole::PageTitle",
        "TypeRole::RowTitle",
    ] {
        assert!(
            views.contains(required),
            "views.rs must resolve Settings values through `{required}`"
        );
    }
    let pages = read(&root, "crates/glance-macos/src/settings_window/pages.rs");
    for required in ["TypeRole::Metric", "TypeRole::StatValue", "TypeRole::Value"] {
        assert!(
            pages.contains(required),
            "pages.rs must resolve Settings typography through `{required}`"
        );
    }
    let window = read(&root, "crates/glance-macos/src/settings_window.rs");
    assert!(
        window.contains("effectiveAppearance()") && window.contains("pub fn is_dark()"),
        "Settings must resolve system dark/light from the effective appearance"
    );
    assert!(
        window.contains("appearance_restyle()"),
        "an appearance change must trigger restyle from tokens"
    );
}

#[test]
fn duplicate_core_palette_is_gone_and_the_one_table_drives_contrast_and_media_defaults() {
    let root = repo_root();
    let contrast = read(&root, "crates/glance-core/src/contrast.rs");
    for forbidden in [
        "pub struct Palette",
        "pub enum Ink",
        "pub struct Rgb",
        "pub enum Appearance",
    ] {
        assert!(
            !contrast.contains(forbidden),
            "glance-core::contrast must not define a second palette: found `{forbidden}`"
        );
    }
    assert!(
        contrast.contains("glance_design::tokens"),
        "contrast must derive its pairings from glance_design::tokens"
    );
    let media_time = read(&root, "crates/glance-core/src/media_time.rs");
    assert!(
        media_time.contains("TokenTable") && media_time.contains("ColorRole::InkSubtle"),
        "MediaTimeStyle defaults must resolve from the token table"
    );
    let rune_theme = read(&root, "crates/glance-ui/src/theme.rs");
    assert!(
        rune_theme.contains("pub struct Palette"),
        "the Rune palette stays only in glance-ui until Phase 6"
    );
}
