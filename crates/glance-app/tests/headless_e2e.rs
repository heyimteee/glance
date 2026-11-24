//! End-to-end headless Metal visual & interaction tests for `glance-app`.
//!
//! Spawns the compiled `glance-app` binary with Rune's `--scene`, `--snap`, `--tree`,
//! and `--script` flags to verify rendered Metal PNGs, exact element & `.hit()` layout
//! bounds, zero blur passes, click-through outside the silhouette, hover delay, click
//! expansion, and Escape collapse.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-headless-e2e-{}-{tag}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_dir_all(&self.0) {
            eprintln!("temp dir cleanup {}: {err}", self.0.display());
        }
    }
}

fn run_glance(args: &[&str]) {
    let bin = env!("CARGO_BIN_EXE_glance-app");
    let output = Command::new(bin)
        .args(args)
        .output()
        .expect("spawn glance-app binary");
    assert!(
        output.status.success(),
        "glance-app {:?} failed (status {:?})\nstdout:\n{}\nstderr:\n{}",
        args,
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

fn read_tree(path: &Path) -> Value {
    let raw = fs::read_to_string(path).expect("read --tree JSON output");
    serde_json::from_str(&raw).expect("parse --tree JSON")
}

fn find_element_rect(tree: &Value, key: &str) -> [f64; 4] {
    let elements = tree["elements"].as_array().expect("elements array");
    let el = elements
        .iter()
        .find(|e| e["key"].as_str() == Some(key))
        .unwrap_or_else(|| panic!("missing element with key {key:?} in tree"));
    let rect = el["rect"].as_array().expect("element rect array");
    [
        rect[0].as_f64().expect("rect.x"),
        rect[1].as_f64().expect("rect.y"),
        rect[2].as_f64().expect("rect.w"),
        rect[3].as_f64().expect("rect.h"),
    ]
}

fn assert_rect_approx(actual: [f64; 4], expected: [f64; 4], eps: f64) {
    for i in 0..4 {
        assert!(
            (actual[i] - expected[i]).abs() <= eps,
            "rect mismatch at index {i}: actual={actual:?}, expected={expected:?}"
        );
    }
}

fn assert_valid_png(path: &Path) {
    let bytes = fs::read(path).expect("read rendered PNG snapshot");
    assert!(
        bytes.len() > 64 && bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "expected valid PNG at {}, got {} bytes",
        path.display(),
        bytes.len()
    );
}

fn assert_zero_blurs_and_warnings(tree: &Value) {
    let warnings = tree["warnings"].as_array().expect("warnings array");
    assert!(
        warnings.is_empty(),
        "unexpected duplicate-key warnings: {warnings:?}"
    );
    let elements = tree["elements"].as_array().expect("elements array");
    for el in elements {
        let blur = el["blur"].as_f64().unwrap_or(0.0);
        assert_eq!(blur, 0.0, "element {:?} must not trigger blur", el["key"]);
    }
}

#[test]
fn headless_closed_scene_renders_metal_png_and_exact_concave_bounds() {
    let tmp = TempDir::new("closed");
    let snap = tmp.path().join("closed.png");
    let tree_path = tmp.path().join("closed.json");

    run_glance(&[
        "--scene",
        "closed",
        "--snap",
        snap.to_str().expect("utf8 snap path"),
        "--tree",
        tree_path.to_str().expect("utf8 tree path"),
    ]);

    assert_valid_png(&snap);
    let tree = read_tree(&tree_path);
    assert_zero_blurs_and_warnings(&tree);

    assert_rect_approx(
        find_element_rect(&tree, "notch-silhouette"),
        [233.0, 0.0, 214.0, 38.0],
        0.5,
    );
    assert_rect_approx(
        find_element_rect(&tree, "notch-shoulder-left"),
        [233.0, 0.0, 6.0, 6.0],
        0.5,
    );
    assert_rect_approx(
        find_element_rect(&tree, "notch-core"),
        [239.0, 0.0, 202.0, 38.0],
        0.5,
    );
    assert_rect_approx(
        find_element_rect(&tree, "notch-shoulder-right"),
        [441.0, 0.0, 6.0, 6.0],
        0.5,
    );
}

#[test]
fn headless_expanded_scene_renders_metal_png_and_exact_expanded_bounds() {
    let tmp = TempDir::new("expanded");
    let snap = tmp.path().join("expanded.png");
    let tree_path = tmp.path().join("expanded.json");

    run_glance(&[
        "--scene",
        "expanded",
        "--snap",
        snap.to_str().expect("utf8 snap path"),
        "--tree",
        tree_path.to_str().expect("utf8 tree path"),
    ]);

    assert_valid_png(&snap);
    let tree = read_tree(&tree_path);
    assert_zero_blurs_and_warnings(&tree);

    assert_rect_approx(
        find_element_rect(&tree, "notch-silhouette"),
        [20.0, 0.0, 640.0, 190.0],
        0.5,
    );
    assert_rect_approx(
        find_element_rect(&tree, "notch-shoulder-left"),
        [20.0, 0.0, 19.0, 19.0],
        0.5,
    );
    assert_rect_approx(
        find_element_rect(&tree, "notch-core"),
        [39.0, 0.0, 602.0, 190.0],
        0.5,
    );
    assert_rect_approx(
        find_element_rect(&tree, "notch-shoulder-right"),
        [641.0, 0.0, 19.0, 19.0],
        0.5,
    );
}

#[test]
fn headless_script_click_expands_and_escape_collapses_while_outside_clicks_pass_through() {
    let tmp = TempDir::new("script");

    // 1. Clicking outside the closed notch silhouette must not expand it.
    let outside_script = tmp.path().join("outside.json");
    let outside_tree = tmp.path().join("outside-tree.json");
    fs::write(
        &outside_script,
        r#"[{"t": 0.05, "type": "click", "x": 40, "y": 18}]"#,
    )
    .expect("write outside script");
    run_glance(&[
        "--scene",
        "closed",
        "--script",
        outside_script.to_str().expect("utf8"),
        "--at",
        "0.5",
        "--tree",
        outside_tree.to_str().expect("utf8"),
    ]);
    assert_rect_approx(
        find_element_rect(&read_tree(&outside_tree), "notch-silhouette"),
        [233.0, 0.0, 214.0, 38.0],
        0.5,
    );

    // 2. Clicking the closed notch silhouette expands smoothly to 640x190.
    let click_script = tmp.path().join("click.json");
    let click_tree = tmp.path().join("click-tree.json");
    fs::write(
        &click_script,
        r#"[{"t": 0.05, "type": "click", "key": "notch-silhouette"}]"#,
    )
    .expect("write click script");
    run_glance(&[
        "--scene",
        "closed",
        "--script",
        click_script.to_str().expect("utf8"),
        "--at",
        "1.0",
        "--tree",
        click_tree.to_str().expect("utf8"),
    ]);
    assert_rect_approx(
        find_element_rect(&read_tree(&click_tree), "notch-silhouette"),
        [20.0, 0.0, 640.0, 190.0],
        0.5,
    );

    // 3. Hovering the closed notch expands cleanly after the configured hover delay.
    let hover_script = tmp.path().join("hover.json");
    let hover_tree = tmp.path().join("hover-tree.json");
    fs::write(
        &hover_script,
        r#"[{"t": 0.05, "type": "move", "key": "notch-silhouette"}]"#,
    )
    .expect("write hover script");
    run_glance(&[
        "--scene",
        "closed",
        "--script",
        hover_script.to_str().expect("utf8"),
        "--at",
        "1.2",
        "--tree",
        hover_tree.to_str().expect("utf8"),
    ]);
    assert_rect_approx(
        find_element_rect(&read_tree(&hover_tree), "notch-silhouette"),
        [20.0, 0.0, 640.0, 190.0],
        0.5,
    );

    // 4. Pressing Escape collapses the expanded notch back to 214x38.
    let esc_script = tmp.path().join("escape.json");
    let esc_tree = tmp.path().join("escape-tree.json");
    fs::write(
        &esc_script,
        r#"[{"t": 0.05, "type": "key", "name": "Escape"}]"#,
    )
    .expect("write escape script");
    run_glance(&[
        "--scene",
        "expanded",
        "--script",
        esc_script.to_str().expect("utf8"),
        "--at",
        "1.0",
        "--tree",
        esc_tree.to_str().expect("utf8"),
    ]);
    assert_rect_approx(
        find_element_rect(&read_tree(&esc_tree), "notch-silhouette"),
        [233.0, 0.0, 214.0, 38.0],
        0.5,
    );
}

fn assert_rect_contained_in(child: [f64; 4], parent: [f64; 4], label: &str) {
    let eps = 0.5;
    assert!(
        child[0] + eps >= parent[0]
            && child[1] + eps >= parent[1]
            && child[0] + child[2] <= parent[0] + parent[2] + eps
            && child[1] + child[3] <= parent[1] + parent[3] + eps,
        "{label} rect {child:?} overflows parent {parent:?}"
    );
}

#[test]
fn headless_expanded_calendar_scene_renders_metal_png_and_toggles_reminder_inline() {
    let tmp = TempDir::new("expanded-calendar");
    let snap = tmp.path().join("expanded-calendar.png");
    let tree_path = tmp.path().join("expanded-calendar.json");

    run_glance(&[
        "--scene",
        "expanded-calendar",
        "--snap",
        snap.to_str().expect("utf8 snap path"),
        "--tree",
        tree_path.to_str().expect("utf8 tree path"),
    ]);

    assert_valid_png(&snap);
    let tree = read_tree(&tree_path);
    assert_zero_blurs_and_warnings(&tree);

    let card = find_element_rect(&tree, "slot-calendar");
    let list = find_element_rect(&tree, "calendar-list");
    assert_rect_contained_in(list, card, "calendar-list");

    for key in [
        "calendar-item-ev-standup",
        "calendar-item-ev-design",
        "calendar-item-rem-pr",
    ] {
        assert_rect_contained_in(find_element_rect(&tree, key), card, key);
    }

    // Scripted click on reminder toggles completion inline without collapsing the notch.
    let toggle_script = tmp.path().join("toggle-reminder.json");
    let toggle_snap = tmp.path().join("expanded-calendar-toggled.png");
    let toggle_tree = tmp.path().join("expanded-calendar-toggled.json");
    fs::write(
        &toggle_script,
        r#"[{"t": 0.05, "type": "click", "key": "calendar-item-rem-pr"}]"#,
    )
    .expect("write toggle reminder script");
    run_glance(&[
        "--scene",
        "expanded-calendar",
        "--script",
        toggle_script.to_str().expect("utf8"),
        "--at",
        "0.3",
        "--snap",
        toggle_snap.to_str().expect("utf8"),
        "--tree",
        toggle_tree.to_str().expect("utf8"),
    ]);

    assert_valid_png(&toggle_snap);
    let toggled = read_tree(&toggle_tree);
    assert_zero_blurs_and_warnings(&toggled);
    assert_rect_approx(
        find_element_rect(&toggled, "notch-silhouette"),
        [20.0, 0.0, 640.0, 190.0],
        0.5,
    );
    assert_rect_contained_in(
        find_element_rect(&toggled, "calendar-reminder-toggle-rem-pr"),
        find_element_rect(&toggled, "slot-calendar"),
        "calendar-reminder-toggle-rem-pr",
    );
}

#[test]
fn headless_calendar_permission_and_empty_scenes_render_cleanly() {
    let tmp = TempDir::new("calendar-states");
    let cases = [
        ("expanded-calendar-request", "calendar-request-access"),
        ("expanded-calendar-denied", "calendar-open-settings"),
        ("expanded-calendar-empty", "calendar-empty"),
    ];

    for (scene, expected_key) in cases {
        let snap = tmp.path().join(format!("{scene}.png"));
        let tree_path = tmp.path().join(format!("{scene}.json"));
        run_glance(&[
            "--scene",
            scene,
            "--snap",
            snap.to_str().expect("utf8"),
            "--tree",
            tree_path.to_str().expect("utf8"),
        ]);
        assert_valid_png(&snap);
        let tree = read_tree(&tree_path);
        assert_zero_blurs_and_warnings(&tree);
        assert_rect_contained_in(
            find_element_rect(&tree, expected_key),
            find_element_rect(&tree, "slot-calendar"),
            expected_key,
        );
    }
}
