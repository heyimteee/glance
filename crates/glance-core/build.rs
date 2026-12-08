//! Reads the committed `release.toml` (ADR 0006) and compiles its ceilings into constants.
//!
//! The file is the user approval, not a default: every key is required, and a malformed or
//! incomplete file fails the build instead of falling back to a number in code. The shell gate
//! reads the same file through `scripts/release_ceilings.py`.

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

fn lookup<'a>(document: &'a toml::Value, path: &str) -> Option<&'a toml::Value> {
    path.split('.')
        .try_fold(document, |value, key| value.get(key))
}

fn value<'a>(document: &'a toml::Value, path: &str) -> &'a toml::Value {
    lookup(document, path).unwrap_or_else(|| panic!("release.toml is missing {path}"))
}

fn mb(document: &toml::Value, section: &str, key: &str) -> f64 {
    let path = format!("{section}.{key}");
    let value = value(document, &path);
    let number = value
        .as_float()
        .or_else(|| value.as_integer().map(|value| value as f64))
        .unwrap_or_else(|| panic!("release.toml {path} must be a number, got {value}"));
    if !number.is_finite() || number < 0.0 {
        panic!("release.toml {path} must be finite and non-negative, got {value}");
    }
    number
}

/// Reads one floor and refuses a floor above its maximum, naming both keys. The floor is the
/// development goal; the existing key stays the enforced maximum.
fn floor(document: &toml::Value, section: &str, floor_key: &str, max_key: &str) -> f64 {
    let floor = mb(document, section, floor_key);
    let max = mb(document, section, max_key);
    assert!(
        floor <= max,
        "release.toml {section}.{floor_key} ({floor}) must not exceed {section}.{max_key} ({max})"
    );
    floor
}

fn count(document: &toml::Value, section: &str, key: &str) -> u64 {
    let path = format!("{section}.{key}");
    let value = value(document, &path);
    let number = value
        .as_integer()
        .unwrap_or_else(|| panic!("release.toml {path} must be an integer, got {value}"));
    if number < 0 {
        panic!("release.toml {path} must be non-negative, got {value}");
    }
    number as u64
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let path = manifest.join("../../release.toml");
    println!("cargo:rerun-if-changed={}", path.display());
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    let document: toml::Value =
        toml::from_str(&text).unwrap_or_else(|error| panic!("invalid {}: {error}", path.display()));
    let schema = document
        .get("schema")
        .and_then(toml::Value::as_integer)
        .unwrap_or_else(|| panic!("release.toml is missing schema = 1"));
    assert_eq!(schema, 1, "release.toml schema must be 1, got {schema}");

    let mut generated = String::new();
    generated.push_str("// Generated from release.toml by build.rs. Do not edit.\n");
    generated.push_str("pub const COMMITTED: Ceilings = Ceilings {\n");
    for (field, section, key) in [
        ("settings_open_floor_mb", "settings.memory", "open_floor_mb"),
        ("settings_open_mb", "settings.memory", "open_mb"),
        (
            "settings_closed_floor_mb",
            "settings.memory",
            "closed_floor_mb",
        ),
        ("settings_closed_mb", "settings.memory", "closed_mb"),
        ("settings_graphics_mb", "settings.memory", "graphics_mb"),
        (
            "settings_first_switch_ms",
            "settings.latency",
            "first_switch_ms",
        ),
        (
            "settings_first_switch_drops",
            "settings.latency",
            "first_switch_drops",
        ),
        (
            "settings_first_switch_commit_ms",
            "settings.latency",
            "first_switch_commit_ms",
        ),
        (
            "standard_switch_ms",
            "settings.latency",
            "standard_switch_ms",
        ),
        (
            "standard_switch_commit_ms",
            "settings.latency",
            "standard_switch_commit_ms",
        ),
        (
            "standard_switch_drops",
            "settings.latency",
            "standard_switch_drops",
        ),
        ("settings_preview_ms", "settings.latency", "preview_ms"),
        (
            "settings_preview_drops",
            "settings.latency",
            "preview_drops",
        ),
        (
            "notch_deep_dormant_floor_mb",
            "notch.memory",
            "deep_dormant_floor_mb",
        ),
        ("notch_deep_dormant_mb", "notch.memory", "deep_dormant_mb"),
        (
            "notch_warm_dormant_floor_mb",
            "notch.memory",
            "warm_dormant_floor_mb",
        ),
        ("notch_warm_dormant_mb", "notch.memory", "warm_dormant_mb"),
        ("notch_compact_floor_mb", "notch.memory", "compact_floor_mb"),
        ("notch_compact_mb", "notch.memory", "compact_mb"),
        (
            "notch_expanded_floor_mb",
            "notch.memory",
            "expanded_floor_mb",
        ),
        ("notch_expanded_mb", "notch.memory", "expanded_mb"),
        (
            "notch_warmed_deep_dormant_floor_mb",
            "notch.memory",
            "warmed_deep_dormant_floor_mb",
        ),
        (
            "notch_warmed_deep_dormant_mb",
            "notch.memory",
            "warmed_deep_dormant_mb",
        ),
    ] {
        if field.ends_with("_ms") || field.ends_with("_drops") {
            writeln!(
                generated,
                "    {field}: {}u64,",
                count(&document, section, key)
            )
            .expect("write committed ceilings constants");
        } else if field.ends_with("_floor_mb") {
            // A missing floor or a floor above its maximum fails the build by name.
            let base = key
                .strip_suffix("_floor_mb")
                .expect("a floor field maps to a floor key");
            let max_key = format!("{base}_mb");
            writeln!(
                generated,
                "    {field}: {:?}f64,",
                floor(&document, section, key, &max_key)
            )
            .expect("write committed ceilings constants");
        } else {
            writeln!(
                generated,
                "    {field}: {:?}f64,",
                mb(&document, section, key)
            )
            .expect("write committed ceilings constants");
        }
    }
    generated.push_str("};\n");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("committed_ceilings.rs"), generated)
        .expect("write committed ceilings constants");
}
