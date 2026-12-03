//! Real-pixel notch contrast proof.
//!
//! Renders our own build's headless Metal scenes (`--scene --snap --tree`), then samples the
//! actual PNG: the modal pixel in each text element is the background, and the pixel with the
//! highest WCAG contrast against it is the rendered ink. This catches compositing, alpha and
//! antialiasing mistakes that a token-only audit cannot.
//!
//! No window is shown, no cursor moves, no pasteboard is touched.

#![cfg(target_os = "macos")]

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use glance_core::contrast::{Srgba, TEXT_MIN, contrast_ratio};
use image::RgbaImage;
use serde_json::Value;

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("glance-contrast-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("create contrast temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_dir_all(&self.0) {
            eprintln!("contrast temp cleanup {}: {err}", self.0.display());
        }
    }
}

fn render(scene: &str, dir: &Path) -> (Value, RgbaImage) {
    static DATA_ROOT: OnceLock<PathBuf> = OnceLock::new();
    let data_root = DATA_ROOT.get_or_init(|| {
        let path =
            std::env::temp_dir().join(format!("glance-contrast-data-{}", std::process::id()));
        fs::create_dir_all(&path).expect("create contrast data root");
        assert!(
            !glance_core::data_root::is_production_data_dir(&path),
            "contrast data root must not be the production directory: {}",
            path.display()
        );
        path
    });
    let bin = env!("CARGO_BIN_EXE_glance-app");
    let snap = dir.join(format!("{scene}.png"));
    let tree = dir.join(format!("{scene}.json"));
    let output = Command::new(bin)
        .args([
            "--scene",
            scene,
            "--snap",
            snap.to_str().expect("utf8"),
            "--tree",
            tree.to_str().expect("utf8"),
        ])
        .env(glance_core::data_root::DATA_DIR_ENV, data_root)
        .output()
        .expect("spawn glance-app scene renderer");
    assert!(
        output.status.success(),
        "scene {scene} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let raw = fs::read_to_string(&tree).expect("read scene tree");
    let tree: Value = serde_json::from_str(&raw).expect("parse scene tree");
    let image = image::open(&snap).expect("open scene snapshot").to_rgba8();
    (tree, image)
}

fn find_rect(tree: &Value, key: &str) -> Option<[f64; 4]> {
    tree["elements"].as_array()?.iter().find_map(|element| {
        let element_key = element["key"].as_str()?;
        if element_key != key && !element_key.starts_with(key) {
            return None;
        }
        let rect = element["rect"].as_array()?;
        Some([
            rect[0].as_f64()?,
            rect[1].as_f64()?,
            rect[2].as_f64()?,
            rect[3].as_f64()?,
        ])
    })
}

fn srgb(pixel: [u8; 3]) -> Srgba {
    Srgba::new(
        f32::from(pixel[0]) / 255.0,
        f32::from(pixel[1]) / 255.0,
        f32::from(pixel[2]) / 255.0,
        1.0,
    )
}

fn hex(pixel: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", pixel[0], pixel[1], pixel[2])
}

/// Modal pixel = background; the pixel with the best contrast against it = rendered ink.
fn sampled_pair(image: &RgbaImage, rect: [f64; 4]) -> ([u8; 3], [u8; 3], f32) {
    let logical_width = 680.0;
    let scale = f64::from(image.width()) / logical_width;
    let x0 = (rect[0] * scale)
        .round()
        .clamp(0.0, f64::from(image.width())) as u32;
    let y0 = (rect[1] * scale)
        .round()
        .clamp(0.0, f64::from(image.height())) as u32;
    let x1 = ((rect[0] + rect[2]) * scale)
        .round()
        .clamp(0.0, f64::from(image.width())) as u32;
    let y1 = ((rect[1] + rect[3]) * scale)
        .round()
        .clamp(0.0, f64::from(image.height())) as u32;
    assert!(x1 > x0 && y1 > y0, "empty sample rect {rect:?}");

    let mut histogram: HashMap<[u8; 3], usize> = HashMap::new();
    for y in y0..y1 {
        for x in x0..x1 {
            let pixel = image.get_pixel(x, y).0;
            if pixel[3] < 16 {
                continue;
            }
            *histogram.entry([pixel[0], pixel[1], pixel[2]]).or_default() += 1;
        }
    }
    let background = histogram
        .iter()
        .max_by_key(|(_, count)| *count)
        .map(|(color, _)| *color)
        .expect("non-transparent pixels in sample rect");

    let mut best = background;
    let mut best_ratio = 1.0;
    for &color in histogram.keys() {
        let ratio = contrast_ratio(srgb(color), srgb(background));
        if ratio > best_ratio {
            best_ratio = ratio;
            best = color;
        }
    }
    (best, background, best_ratio)
}

#[test]
fn rendered_notch_text_clears_wcag_aa_in_every_interactive_state() {
    let dir = TempDir::new();
    // (scene, element key or prefix, minimum ratio)
    let cases: &[(&str, &str, f32)] = &[
        ("compact-music", "music-compact-title", TEXT_MIN),
        ("compact-music", "music-compact-artist", TEXT_MIN),
        ("compact-music", "music-compact-elapsed", TEXT_MIN),
        ("compact-music", "music-compact-duration", TEXT_MIN),
        ("compact-battery-low", "compact-battery-left-wing", TEXT_MIN),
        (
            "compact-battery-low",
            "compact-battery-right-wing",
            TEXT_MIN,
        ),
        (
            "compact-battery-charging",
            "compact-battery-left-wing",
            TEXT_MIN,
        ),
        (
            "compact-battery-plugged",
            "compact-battery-left-wing",
            TEXT_MIN,
        ),
        (
            "compact-battery-unplugged",
            "compact-battery-left-wing",
            TEXT_MIN,
        ),
        ("expanded-music", "slot-media", TEXT_MIN),
        ("expanded-music", "music-meta-subtitle", TEXT_MIN),
        ("expanded-music", "music-source-label", TEXT_MIN),
        ("expanded-music", "music-seek-elapsed", TEXT_MIN),
        ("expanded-music", "music-seek-duration", TEXT_MIN),
        ("expanded-music", "music-btn-play-pause", TEXT_MIN),
        ("expanded-music", "music-seek-bar", 3.0),
        ("expanded-calendar", "calendar-week-prev", 3.0),
        ("expanded-music-paused", "music-source-label", TEXT_MIN),
        ("expanded-music-empty", "music-empty-subtitle", TEXT_MIN),
        ("expanded-calendar", "calendar-header", TEXT_MIN),
        ("expanded-calendar", "calendar-count", TEXT_MIN),
        ("expanded-calendar", "calendar-list", TEXT_MIN),
        ("expanded-calendar-busy", "calendar-list", TEXT_MIN),
        (
            "expanded-calendar-request",
            "calendar-request-access",
            TEXT_MIN,
        ),
        (
            "expanded-calendar-denied",
            "calendar-open-settings",
            TEXT_MIN,
        ),
        ("expanded-shelf-populated", "shelf-item-name", TEXT_MIN),
        ("expanded-shelf-populated", "shelf-item-detail", TEXT_MIN),
        ("expanded-shelf-hover", "shelf-empty", TEXT_MIN),
        (
            "expanded-shelf-airdrop-hover",
            "airdrop-drop-badge",
            TEXT_MIN,
        ),
        ("expanded-shelf-sharing", "airdrop-status-badge", TEXT_MIN),
        ("expanded-shelf-drop-ready", "shelf-empty", TEXT_MIN),
        ("expanded-shelf-drop-error", "shelf-drop-error", TEXT_MIN),
    ];

    let mut rendered: HashMap<&str, (Value, Option<RgbaImage>)> = HashMap::new();
    let mut failures = Vec::new();
    for (scene, key, min) in cases {
        let entry = rendered.entry(scene).or_insert_with(|| {
            let (tree, image) = render(scene, dir.path());
            (tree, Some(image))
        });
        let tree = &entry.0;
        let image = entry.1.as_ref().expect("rendered image");
        let Some(rect) = find_rect(tree, key) else {
            failures.push(format!("{scene}/{key}: element not found"));
            continue;
        };
        let (foreground, background, ratio) = sampled_pair(image, rect);
        println!(
            "PIXEL_CONTRAST scene={scene} key={key} fg={} bg={} ratio={ratio:.2} min={min:.2}",
            hex(foreground),
            hex(background)
        );
        if ratio + 0.01 < *min {
            failures.push(format!(
                "{scene}/{key}: {ratio:.2}:1 < {min:.2}:1 (fg {}, bg {})",
                hex(foreground),
                hex(background)
            ));
        }
    }

    assert!(
        failures.is_empty(),
        "{} rendered contrast failure(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
}
