//! End-to-end headless Metal visual & interaction tests for `glance-app`.
//!
//! Spawns the compiled `glance-app` binary with Rune's `--scene`, `--snap`, `--tree`,
//! and `--script` flags to verify rendered Metal PNGs, Tier 0 Dormant empty hit-regions,
//! compact pill and expanded notch bounds, zero blur passes, click-through outside the
//! silhouette, hover delay, click expansion, drag-to-Shelf, and Escape collapse to WarmDormant.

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

fn has_element(tree: &Value, key: &str) -> bool {
    tree["elements"]
        .as_array()
        .expect("elements array")
        .iter()
        .any(|e| e["key"].as_str() == Some(key))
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

fn find_element_text(tree: &Value, key: &str) -> String {
    let elements = tree["elements"].as_array().expect("elements array");
    let el = elements
        .iter()
        .find(|e| e["key"].as_str() == Some(key))
        .unwrap_or_else(|| panic!("missing element with key {key:?} in tree"));
    el["text"]
        .as_str()
        .unwrap_or_else(|| panic!("missing text for element {key:?}"))
        .to_string()
}

fn find_element_label(tree: &Value, key: &str) -> String {
    let elements = tree["elements"].as_array().expect("elements array");
    let el = elements
        .iter()
        .find(|e| e["key"].as_str() == Some(key))
        .unwrap_or_else(|| panic!("missing element with key {key:?} in tree"));
    el["label"]
        .as_str()
        .unwrap_or_else(|| panic!("missing label for element {key:?}"))
        .to_string()
}

fn find_element_fill(tree: &Value, key: &str) -> String {
    let elements = tree["elements"].as_array().expect("elements array");
    let el = elements
        .iter()
        .find(|e| e["key"].as_str() == Some(key))
        .unwrap_or_else(|| panic!("missing element with key {key:?} in tree"));
    el["fill"]
        .as_str()
        .unwrap_or_else(|| panic!("missing fill for element {key:?}"))
        .to_string()
}

fn assert_all_text_inside_window(tree: &Value) {
    for element in tree["elements"].as_array().expect("elements array") {
        let has_text = element["text"].as_str().is_some_and(|t| !t.is_empty());
        if !has_text {
            continue;
        }
        let rect = element["rect"].as_array().expect("element rect");
        let (x, y, w, h) = (
            rect[0].as_f64().unwrap_or(0.0),
            rect[1].as_f64().unwrap_or(0.0),
            rect[2].as_f64().unwrap_or(0.0),
            rect[3].as_f64().unwrap_or(0.0),
        );
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        assert!(
            x >= -0.5 && y >= -0.5 && x + w <= 720.5 && y + h <= 500.5,
            "text {:?} overflows 720x500 at {rect:?}",
            element["text"].as_str().unwrap_or("")
        );
    }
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

fn assert_pixels_only_inside(png: &Path, logical_rect: [f64; 4], label: &str) {
    let image = image::open(png)
        .unwrap_or_else(|err| panic!("decode {}: {err}", png.display()))
        .to_rgba8();
    let (width, height) = image.dimensions();
    let scale = f64::from(width) / 680.0;
    let bounds = [
        logical_rect[0] * scale,
        logical_rect[1] * scale,
        (logical_rect[0] + logical_rect[2]) * scale,
        (logical_rect[1] + logical_rect[3]) * scale,
    ];
    let mut outside = 0usize;
    let mut inside = 0usize;
    for y in 0..height {
        for x in 0..width {
            let alpha = image.get_pixel(x, y).0[3];
            if alpha <= 8 {
                continue;
            }
            let px = f64::from(x) + 0.5;
            let py = f64::from(y) + 0.5;
            if px < bounds[0] - 1.0
                || px > bounds[2] + 1.0
                || py < bounds[1] - 1.0
                || py > bounds[3] + 1.0
            {
                outside += 1;
            } else {
                inside += 1;
            }
        }
    }
    assert_eq!(
        outside, 0,
        "{label}: {outside} painted pixels spilled outside the shell {logical_rect:?} \
         ({width}x{height})"
    );
    assert!(
        inside > 0,
        "{label}: the shell bounds contain no painted pixels"
    );
}

#[test]
fn headless_dormant_scenes_render_transparent_root_with_no_silhouette() {
    for scene in ["warm-dormant", "deep-dormant"] {
        let tmp = TempDir::new(scene);
        let snap = tmp.path().join(format!("{scene}.png"));
        let tree_path = tmp.path().join(format!("{scene}.json"));

        run_glance(&[
            "--scene",
            scene,
            "--snap",
            snap.to_str().expect("utf8 snap path"),
            "--tree",
            tree_path.to_str().expect("utf8 tree path"),
        ]);

        assert_valid_png(&snap);
        let tree = read_tree(&tree_path);
        assert_zero_blurs_and_warnings(&tree);
        assert!(has_element(&tree, "notch-root"));
        assert!(
            !has_element(&tree, "notch-silhouette"),
            "{scene} must render zero opaque notch silhouette"
        );
    }
}

#[test]
fn headless_compact_pill_scene_renders_metal_png_and_exact_concave_bounds() {
    let tmp = TempDir::new("compact-pill");
    let snap = tmp.path().join("compact-pill.png");
    let tree_path = tmp.path().join("compact-pill.json");

    run_glance(&[
        "--scene",
        "compact-pill",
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
        [110.0, 0.0, 460.0, 38.0],
        0.5,
    );
    assert_rect_approx(
        find_element_rect(&tree, "notch-shoulder-left"),
        [110.0, 0.0, 6.0, 6.0],
        0.5,
    );
    assert_rect_approx(
        find_element_rect(&tree, "notch-core"),
        [116.0, 0.0, 448.0, 38.0],
        0.5,
    );
    assert_rect_approx(
        find_element_rect(&tree, "notch-shoulder-right"),
        [564.0, 0.0, 6.0, 6.0],
        0.5,
    );

    // Widened compact interior: 3-bar synth + elapsed time on the left wing; the right-wing
    // metadata group puts the cover on its left. The 202 pt camera housing spans x=239..441.
    let spectrum = find_element_rect(&tree, "music-compact-spectrum");
    assert_rect_approx(spectrum, [128.0, 12.5, 11.5, 13.0], 0.5);
    assert!(
        spectrum[0] + spectrum[2] <= 239.0,
        "compact spectrum must clear the left housing edge: {spectrum:?}"
    );
    let time = find_element_rect(&tree, "music-compact-time");
    assert!(
        time[0] > spectrum[0] + spectrum[2],
        "compact time must sit right of the spectrum: {time:?}"
    );
    assert!(
        (time[0] + time[2] - 227.0).abs() <= 0.5,
        "compact time must end 12 pt before the housing: {time:?}"
    );
    let art = find_element_rect(&tree, "music-compact-art");
    assert_rect_approx(art, [449.0, 7.0, 24.0, 24.0], 0.5);
    assert!(
        art[0] >= 449.0,
        "compact art must clear the right housing edge with the 8 pt notch gap: {art:?}"
    );
}

#[test]
fn headless_expanded_scenes_render_metal_png_and_exact_expanded_bounds() {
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
    assert!(has_element(&tree, "slot-media"));
    assert!(has_element(&tree, "slot-calendar"));
    assert!(
        has_element(&tree, "tab-active-underline"),
        "the expanded snapshot must render the single matched active tab underline"
    );
    assert!(
        !has_element(&tree, "tab-active-pill-bg"),
        "the old sibling pill background must not render"
    );
    assert_eq!(
        find_element_text(&tree, "tab-home-label"),
        "Now",
        "the active underline rides under the plain Now label"
    );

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

    // Shelf scene renders AirDrop + File Shelf slots inside the same expanded silhouette.
    let shelf_snap = tmp.path().join("expanded-shelf.png");
    let shelf_tree_path = tmp.path().join("expanded-shelf.json");
    run_glance(&[
        "--scene",
        "expanded-shelf",
        "--snap",
        shelf_snap.to_str().expect("utf8"),
        "--tree",
        shelf_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&shelf_snap);
    let shelf_tree = read_tree(&shelf_tree_path);
    assert_zero_blurs_and_warnings(&shelf_tree);
    assert_rect_approx(
        find_element_rect(&shelf_tree, "slot-airdrop"),
        [57.0, 49.0, 154.0, 125.0],
        0.5,
    );
    assert_rect_approx(
        find_element_rect(&shelf_tree, "slot-shelf"),
        [223.0, 49.0, 400.0, 125.0],
        0.5,
    );

    // Text entries render as bounded tiles: the first line is laid out, never the full text.
    let text_snap = tmp.path().join("expanded-shelf-text.png");
    let text_tree_path = tmp.path().join("expanded-shelf-text.json");
    run_glance(&[
        "--scene",
        "expanded-shelf-text",
        "--snap",
        text_snap.to_str().expect("utf8"),
        "--tree",
        text_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&text_snap);
    let text_tree = read_tree(&text_tree_path);
    assert_zero_blurs_and_warnings(&text_tree);
    let elements = text_tree["elements"].as_array().expect("elements array");
    let tile_count = elements
        .iter()
        .filter(|e| {
            e["key"].as_str().is_some_and(|key| {
                key.starts_with("shelf-item-")
                    && !key.starts_with("shelf-item-icon-")
                    && !key.starts_with("shelf-item-name-")
                    && !key.starts_with("shelf-item-detail-")
            })
        })
        .count();
    assert_eq!(tile_count, 4, "one page holds four text tiles");
    assert!(
        elements
            .iter()
            .any(|e| e["text"].as_str() == Some("Ship the v1.3 Shelf")),
        "the text tile title is the bounded first line"
    );
    assert!(
        !elements.iter().any(|e| e["text"]
            .as_str()
            .is_some_and(|text| text.contains('\n') || text.contains("with four text tiles"))),
        "the tile must never lay out the full multi-line snippet"
    );
}

#[test]
fn headless_script_click_hover_and_escape_lifecycle_verified_end_to_end() {
    let tmp = TempDir::new("script");

    // 1. Clicking outside the compact pill must pass through without expanding.
    let outside_script = tmp.path().join("outside.json");
    let outside_tree = tmp.path().join("outside-tree.json");
    fs::write(
        &outside_script,
        r#"[{"t": 0.05, "type": "click", "x": 40, "y": 18}]"#,
    )
    .expect("write outside script");
    run_glance(&[
        "--scene",
        "compact-pill",
        "--script",
        outside_script.to_str().expect("utf8"),
        "--at",
        "0.5",
        "--tree",
        outside_tree.to_str().expect("utf8"),
    ]);
    assert_rect_approx(
        find_element_rect(&read_tree(&outside_tree), "notch-silhouette"),
        [110.0, 0.0, 460.0, 38.0],
        0.5,
    );

    // 2. Clicking the compact pill expands smoothly to 640x190.
    let click_script = tmp.path().join("click.json");
    let click_tree = tmp.path().join("click-tree.json");
    fs::write(
        &click_script,
        r#"[{"t": 0.05, "type": "click", "key": "notch-silhouette"}]"#,
    )
    .expect("write click script");
    run_glance(&[
        "--scene",
        "compact-pill",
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

    // 3. Hovering the compact pill expands cleanly after hover delay.
    let hover_script = tmp.path().join("hover.json");
    let hover_tree = tmp.path().join("hover-tree.json");
    fs::write(
        &hover_script,
        r#"[{"t": 0.05, "type": "move", "key": "notch-silhouette"}]"#,
    )
    .expect("write hover script");
    run_glance(&[
        "--scene",
        "compact-pill",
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

    // 4. Pressing Escape on expanded (no live activity) collapses cleanly into WarmDormant.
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
        "0.5",
        "--tree",
        esc_tree.to_str().expect("utf8"),
    ]);
    let after_esc = read_tree(&esc_tree);
    assert!(
        !has_element(&after_esc, "notch-silhouette"),
        "Escape with no live activity must enter WarmDormant with no silhouette"
    );
}

#[test]
fn headless_first_grow_and_collapse_frames_keep_content_inside_the_shell() {
    let tmp = TempDir::new("wake-grow-pixels");

    // 1. The first visible grow frame: compact shell primed, body mounted at target size and
    // clipped to the small shell. No content pixel may reach the desktop.
    let grow_png = tmp.path().join("first-grow.png");
    let grow_tree_path = tmp.path().join("first-grow.json");
    run_glance(&[
        "--scene",
        "wake-priming",
        "--at",
        "0.0",
        "--snap",
        grow_png.to_str().expect("utf8"),
        "--tree",
        grow_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&grow_png);
    let grow = read_tree(&grow_tree_path);
    assert_zero_blurs_and_warnings(&grow);
    let silhouette = find_element_rect(&grow, "notch-silhouette");
    assert_rect_approx(silhouette, [110.0, 0.0, 460.0, 38.0], 0.6);
    assert!(
        has_element(&grow, "notch-expanded-body"),
        "the expanded body must already be mounted on the first visible grow frame"
    );
    assert!(
        has_element(&grow, "notch-content"),
        "the player/calendar content must be mounted on the grow frame"
    );
    let grow_body = find_element_rect(&grow, "notch-expanded-body");
    assert!(
        (grow_body[0] - 39.0).abs() <= 1.0
            && (grow_body[2] - 602.0).abs() <= 1.0
            && (grow_body[3] - 190.0).abs() <= 1.0,
        "the body keeps its target size and center while the shell is still compact: {grow_body:?}"
    );
    assert!(
        has_element(&grow, "notch-header"),
        "the header is the first content slice inside the small shell"
    );
    assert_pixels_only_inside(&grow_png, silhouette, "first-grow");

    // 2. A collapsing shell: the body stays at its target x and is clipped by the closed
    // notch; content must not slide right or spill.
    let collapse_png = tmp.path().join("mid-collapse.png");
    let collapse_tree_path = tmp.path().join("mid-collapse.json");
    run_glance(&[
        "--scene",
        "wake-collapsing",
        "--at",
        "0.0",
        "--snap",
        collapse_png.to_str().expect("utf8"),
        "--tree",
        collapse_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&collapse_png);
    let collapse = read_tree(&collapse_tree_path);
    assert_zero_blurs_and_warnings(&collapse);
    let shrinking = find_element_rect(&collapse, "notch-silhouette");
    assert_rect_approx(shrinking, [233.0, 0.0, 214.0, 38.0], 0.6);
    assert!(
        has_element(&collapse, "notch-content"),
        "the body stays mounted while the shell shrinks over it"
    );
    assert_rect_approx(
        find_element_rect(&collapse, "notch-expanded-body"),
        [39.0, 0.0, 602.0, 190.0],
        1.0,
    );
    assert_rect_approx(
        find_element_rect(&collapse, "notch-content"),
        [57.0, 49.0, 566.0, 125.0],
        1.0,
    );
    assert_pixels_only_inside(&collapse_png, shrinking, "mid-collapse");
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
fn headless_expanded_calendar_scene_renders_week_bar_and_selected_day_schedule() {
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
    let bar = find_element_rect(&tree, "calendar-week-bar");
    let list = find_element_rect(&tree, "calendar-list");
    assert_rect_contained_in(bar, card, "calendar-week-bar");
    assert_rect_contained_in(list, card, "calendar-list");

    for index in 0..7 {
        let key = format!("calendar-day-{index}");
        assert_rect_contained_in(find_element_rect(&tree, &key), bar, &key);
    }
    let today = find_element_rect(&tree, "calendar-today-marker");
    let tuesday = find_element_rect(&tree, "calendar-day-1");
    assert_rect_contained_in(today, tuesday, "calendar-today-marker");
    let selected = find_element_rect(&tree, "calendar-day-selected");
    assert_rect_contained_in(selected, tuesday, "calendar-day-selected");

    // Every event on the selected day is built, even when the bounded viewport clips it.
    for key in [
        "calendar-item-ev-standup",
        "calendar-item-ev-design",
        "calendar-item-rem-pr",
        "calendar-item-ev-late",
    ] {
        assert!(has_element(&tree, key), "missing selected-day item {key}");
    }
    assert!(
        !has_element(&tree, "calendar-item-ev-planning"),
        "items from other days must not render in the selected day's list"
    );

    // Three full agenda rows fit; the fourth starts exactly below the viewport rather than
    // being half-cut. The time column is start-only and always ends before the title.
    for (id, expected_time) in [
        ("ev-standup", "10:00"),
        ("ev-design", "11:00"),
        ("rem-pr", "14:00"),
    ] {
        let row_key = format!("calendar-item-{id}");
        let row = find_element_rect(&tree, &row_key);
        assert_rect_contained_in(row, list, &row_key);
        assert!(
            row[1] + row[3] <= list[1] + list[3] + 0.5,
            "{row_key} must be fully visible: {row:?} vs {list:?}"
        );
        let time = find_element_rect(&tree, &format!("calendar-time-{id}"));
        let title = find_element_rect(&tree, &format!("calendar-title-{id}"));
        assert_eq!(
            find_element_text(&tree, &format!("calendar-time-{id}")),
            expected_time
        );
        assert!(
            time[0] + time[2] <= title[0] + 0.5,
            "{id} time {time:?} must end before title {title:?}"
        );
        assert!(
            title[0] + title[2] <= list[0] + list[2] + 0.5,
            "{id} title {title:?} must stay inside the list"
        );
        if id == "ev-standup" {
            let now = find_element_rect(&tree, "calendar-now-ev-standup");
            assert!(
                title[0] + title[2] <= now[0] + 0.5,
                "the active title {title:?} must truncate before NOW {now:?}"
            );
        }
    }
    let late = find_element_rect(&tree, "calendar-item-ev-late");
    assert!(
        late[1] >= list[1] + list[3] - 0.5,
        "the fourth row must start below the viewport, not be half-visible: {late:?} vs {list:?}"
    );

    // The week bar selects Friday with one click and swaps the schedule, no EventKit command.
    let select_script = tmp.path().join("select-friday.json");
    let select_tree_path = tmp.path().join("expanded-calendar-friday.json");
    fs::write(
        &select_script,
        r#"[{"t": 0.05, "type": "click", "key": "calendar-day-4"}]"#,
    )
    .expect("write select friday script");
    run_glance(&[
        "--scene",
        "expanded-calendar",
        "--script",
        select_script.to_str().expect("utf8"),
        "--at",
        "0.9",
        "--tree",
        select_tree_path.to_str().expect("utf8"),
    ]);
    let selected_tree = read_tree(&select_tree_path);
    assert_zero_blurs_and_warnings(&selected_tree);
    assert!(has_element(&selected_tree, "calendar-item-ev-planning"));
    assert!(!has_element(&selected_tree, "calendar-item-ev-standup"));
    assert_rect_contained_in(
        find_element_rect(&selected_tree, "calendar-day-selected"),
        find_element_rect(&selected_tree, "calendar-day-4"),
        "calendar-day-selected",
    );
}

#[test]
fn headless_calendar_busy_day_scrolls_to_reveal_every_item() {
    let tmp = TempDir::new("expanded-calendar-busy");
    let snap = tmp.path().join("expanded-calendar-busy.png");
    let tree_path = tmp.path().join("expanded-calendar-busy.json");

    run_glance(&[
        "--scene",
        "expanded-calendar-busy",
        "--snap",
        snap.to_str().expect("utf8"),
        "--tree",
        tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&snap);
    let tree = read_tree(&tree_path);
    assert_zero_blurs_and_warnings(&tree);
    let list = find_element_rect(&tree, "calendar-list");
    let last = find_element_rect(&tree, "calendar-item-ev-busy-13");
    assert!(
        last[1] >= list[1] + list[3] - 1.0,
        "the last busy-day item should start below the bounded viewport"
    );

    let scroll_script = tmp.path().join("scroll-day.json");
    let scrolled_tree_path = tmp.path().join("expanded-calendar-busy-scrolled.json");
    let wheels: Vec<String> = (0..12)
        .map(|index| {
            format!(
                r#"{{"t": {}, "type": "wheel", "key": "calendar-list", "dy": -120}}"#,
                0.05 + index as f64 * 0.03
            )
        })
        .collect();
    fs::write(&scroll_script, format!("[{}]", wheels.join(","))).expect("write scroll script");
    run_glance(&[
        "--scene",
        "expanded-calendar-busy",
        "--script",
        scroll_script.to_str().expect("utf8"),
        "--at",
        "0.9",
        "--snap",
        tmp.path()
            .join("expanded-calendar-busy-scrolled.png")
            .to_str()
            .expect("utf8"),
        "--tree",
        scrolled_tree_path.to_str().expect("utf8"),
    ]);

    let scrolled = read_tree(&scrolled_tree_path);
    assert_zero_blurs_and_warnings(&scrolled);
    let scrolled_list = find_element_rect(&scrolled, "calendar-list");
    let last = find_element_rect(&scrolled, "calendar-item-ev-busy-13");
    assert!(
        last[1] < scrolled_list[1] + scrolled_list[3] && last[1] + last[3] > scrolled_list[1],
        "scrolling must reveal the final busy-day item inside the viewport: {last:?} vs {scrolled_list:?}"
    );
}

#[test]
fn headless_calendar_truncation_is_attributed_to_the_selected_day() {
    let tmp = TempDir::new("calendar-truncated");
    let snap = tmp.path().join("expanded-calendar-truncated.png");
    let tree_path = tmp.path().join("expanded-calendar-truncated.json");

    run_glance(&[
        "--scene",
        "expanded-calendar-truncated",
        "--snap",
        snap.to_str().expect("utf8"),
        "--tree",
        tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&snap);
    let tree = read_tree(&tree_path);
    assert_zero_blurs_and_warnings(&tree);
    let card = find_element_rect(&tree, "slot-calendar");
    let count = find_element_rect(&tree, "calendar-count");
    assert_rect_contained_in(count, card, "calendar-count");
    assert_eq!(find_element_text(&tree, "calendar-count"), "96 · +4");

    // The same truncated week with a complete day selected: the +N must disappear.
    let complete_tree_path = tmp.path().join("expanded-calendar-truncated-complete.json");
    run_glance(&[
        "--scene",
        "expanded-calendar-truncated-complete",
        "--tree",
        complete_tree_path.to_str().expect("utf8"),
    ]);
    let complete = read_tree(&complete_tree_path);
    assert_zero_blurs_and_warnings(&complete);
    assert_eq!(find_element_text(&complete, "calendar-count"), "1 item");
    assert_rect_contained_in(
        find_element_rect(&complete, "calendar-day-selected"),
        find_element_rect(&complete, "calendar-day-4"),
        "calendar-day-selected",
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
        if scene == "expanded-calendar-empty" {
            let bar = find_element_rect(&tree, "calendar-week-bar");
            assert_rect_contained_in(
                bar,
                find_element_rect(&tree, "slot-calendar"),
                "calendar-week-bar",
            );
            let today = find_element_rect(&tree, "calendar-today-marker");
            assert_rect_contained_in(
                today,
                find_element_rect(&tree, "calendar-day-1"),
                "calendar-today-marker",
            );
        }
    }
}

#[test]
fn headless_compact_music_scene_renders_widened_pill_with_time_and_left_aligned_metadata() {
    let tmp = TempDir::new("compact-wing-time");
    let snap = tmp.path().join("compact-wing-time.png");
    let tree_path = tmp.path().join("compact-wing-time.json");

    run_glance(&[
        "--scene",
        "compact-music",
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
        [110.0, 0.0, 460.0, 38.0],
        0.5,
    );
    assert_eq!(
        find_element_label(&tree, "notch-compact-inner"),
        "Spotify",
        "compact pill must expose the real source label to accessibility"
    );
    let core = find_element_rect(&tree, "notch-core");
    assert_rect_approx(core, [116.0, 0.0, 448.0, 38.0], 0.5);

    // Widened row: synth + time → spacer → right-wing group with cover on the left, then
    // left-aligned title/artist to the right of the cover.
    let spectrum = find_element_rect(&tree, "music-compact-spectrum");
    assert_rect_approx(spectrum, [128.0, 12.5, 11.5, 13.0], 0.5);
    assert!(
        spectrum[0] + spectrum[2] <= 239.0,
        "compact spectrum must clear the left housing edge: {spectrum:?}"
    );
    let time = find_element_rect(&tree, "music-compact-time");
    assert!(
        time[0] > spectrum[0] + spectrum[2],
        "compact time must sit right of the spectrum: {time:?}"
    );
    assert!(
        (time[0] + time[2] - 227.0).abs() <= 0.5,
        "compact time must end 12 pt before the housing: {time:?}"
    );
    let art = find_element_rect(&tree, "music-compact-art");
    assert_rect_approx(art, [449.0, 7.0, 24.0, 24.0], 0.5);
    assert!(
        art[0] >= 449.0,
        "compact art must clear the right housing edge with the 8 pt notch gap: {art:?}"
    );
    let meta = find_element_rect(&tree, "music-compact-meta");
    assert!(
        (meta[0] - 480.0).abs() <= 0.5 && (meta[2] - 72.0).abs() <= 0.5,
        "compact metadata column must start at 480 with a 72 pt width: {meta:?}"
    );
    let meta_left = art[0] + art[2] + 7.0;
    let meta_right = core[0] + core[2] - 12.0;
    for key in ["music-compact-title", "music-compact-artist"] {
        let text = find_element_rect(&tree, key);
        assert!(
            (text[0] - meta_left).abs() <= 0.5,
            "{key} must start 7 pt right of the cover: {text:?}, art {art:?}"
        );
        assert!(
            text[0] + text[2] <= meta_right + 0.5,
            "{key} must not overflow the inner padding: {text:?}"
        );
    }
    assert_rect_contained_in(art, core, "music-compact-art");
    assert_rect_contained_in(spectrum, core, "music-compact-spectrum");
    assert_rect_contained_in(time, core, "music-compact-time");
    for idx in 0..3 {
        let key = format!("music-spectrum-bar-{idx}");
        assert_rect_contained_in(find_element_rect(&tree, &key), core, &key);
    }
}

#[test]
fn headless_expanded_music_scenes_render_player_and_handle_scripted_controls() {
    let tmp = TempDir::new("expanded-music");
    let snap = tmp.path().join("expanded-music.png");
    let tree_path = tmp.path().join("expanded-music.json");

    run_glance(&[
        "--scene",
        "expanded-music",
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
    assert_eq!(
        find_element_text(&tree, "music-source-label"),
        "Spotify",
        "playing provider label must use the real source label"
    );
    let card = find_element_rect(&tree, "slot-media");
    for key in [
        "music-expanded-art",
        "music-seek-bar",
        "music-seek-fill",
        "music-seek-thumb",
        "music-btn-shuffle",
        "music-btn-prev",
        "music-btn-play-pause",
        "music-btn-next",
        "music-btn-repeat",
    ] {
        assert_rect_contained_in(find_element_rect(&tree, key), card, key);
    }

    // Scripted transport clicks + seek drag must keep notch expanded cleanly with zero blurs.
    let script = tmp.path().join("music-controls.json");
    let after_snap = tmp.path().join("expanded-music-after.png");
    let after_tree_path = tmp.path().join("expanded-music-after.json");
    fs::write(
        &script,
        r#"[
            {"t": 0.05, "type": "click", "key": "music-btn-shuffle"},
            {"t": 0.12, "type": "click", "key": "music-btn-repeat"},
            {"t": 0.20, "type": "drag", "key": "music-seek-bar", "dx": 45, "dy": 0, "dur": 0.12},
            {"t": 0.40, "type": "click", "key": "music-btn-play-pause"}
        ]"#,
    )
    .expect("write music controls script");
    run_glance(&[
        "--scene",
        "expanded-music",
        "--script",
        script.to_str().expect("utf8"),
        "--at",
        "0.6",
        "--snap",
        after_snap.to_str().expect("utf8"),
        "--tree",
        after_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&after_snap);
    let after_tree = read_tree(&after_tree_path);
    assert_zero_blurs_and_warnings(&after_tree);
    assert_rect_approx(
        find_element_rect(&after_tree, "notch-silhouette"),
        [20.0, 0.0, 640.0, 190.0],
        0.5,
    );

    // Paused scene renders cleanly too.
    let paused_snap = tmp.path().join("expanded-music-paused.png");
    let paused_tree_path = tmp.path().join("expanded-music-paused.json");
    run_glance(&[
        "--scene",
        "expanded-music-paused",
        "--snap",
        paused_snap.to_str().expect("utf8"),
        "--tree",
        paused_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&paused_snap);
    let paused_tree = read_tree(&paused_tree_path);
    assert_zero_blurs_and_warnings(&paused_tree);
    assert_eq!(
        find_element_text(&paused_tree, "music-source-label"),
        "Paused"
    );
    assert_rect_contained_in(
        find_element_rect(&paused_tree, "music-expanded-art"),
        find_element_rect(&paused_tree, "slot-media"),
        "music-expanded-art",
    );
}

#[test]
fn headless_system_now_playing_scenes_show_real_source_labels() {
    let tmp = TempDir::new("system-media");
    let compact_snap = tmp.path().join("compact-music-system.png");
    let compact_tree_path = tmp.path().join("compact-music-system.json");
    run_glance(&[
        "--scene",
        "compact-music-system",
        "--snap",
        compact_snap.to_str().expect("utf8 snap path"),
        "--tree",
        compact_tree_path.to_str().expect("utf8 tree path"),
    ]);
    assert_valid_png(&compact_snap);
    let compact_tree = read_tree(&compact_tree_path);
    assert_zero_blurs_and_warnings(&compact_tree);
    assert_eq!(
        find_element_label(&compact_tree, "notch-compact-inner"),
        "Helium"
    );

    let system_snap = tmp.path().join("expanded-music-system.png");
    let system_tree_path = tmp.path().join("expanded-music-system.json");
    run_glance(&[
        "--scene",
        "expanded-music-system",
        "--snap",
        system_snap.to_str().expect("utf8 snap path"),
        "--tree",
        system_tree_path.to_str().expect("utf8 tree path"),
    ]);
    assert_valid_png(&system_snap);
    let system_tree = read_tree(&system_tree_path);
    assert_zero_blurs_and_warnings(&system_tree);
    assert_eq!(
        find_element_text(&system_tree, "music-source-label"),
        "Helium"
    );

    let unknown_snap = tmp.path().join("expanded-music-unknown.png");
    let unknown_tree_path = tmp.path().join("expanded-music-unknown.json");
    run_glance(&[
        "--scene",
        "expanded-music-unknown",
        "--snap",
        unknown_snap.to_str().expect("utf8 snap path"),
        "--tree",
        unknown_tree_path.to_str().expect("utf8 tree path"),
    ]);
    assert_valid_png(&unknown_snap);
    let unknown_tree = read_tree(&unknown_tree_path);
    assert_zero_blurs_and_warnings(&unknown_tree);
    assert_eq!(
        find_element_text(&unknown_tree, "music-source-label"),
        "Now Playing"
    );
}

#[test]
fn headless_expanded_music_empty_state_centers_on_the_narrower_media_pane() {
    let tmp = TempDir::new("expanded-music-empty");
    let snap = tmp.path().join("expanded-music-empty.png");
    let tree_path = tmp.path().join("expanded-music-empty.json");
    run_glance(&[
        "--scene",
        "expanded-music-empty",
        "--snap",
        snap.to_str().expect("utf8 snap path"),
        "--tree",
        tree_path.to_str().expect("utf8 tree path"),
    ]);
    assert_valid_png(&snap);
    let tree = read_tree(&tree_path);
    assert_zero_blurs_and_warnings(&tree);

    let media = find_element_rect(&tree, "slot-media");
    let calendar = find_element_rect(&tree, "slot-calendar");
    assert_rect_approx(media, [57.0, 49.0, 300.0, 125.0], 0.6);
    assert_rect_approx(calendar, [366.0, 49.0, 257.0, 125.0], 0.6);
    assert!(!has_element(&tree, "music-seek-bar"));

    let row = find_element_rect(&tree, "music-empty-row");
    let subtitle = find_element_rect(&tree, "music-empty-subtitle");
    let center = media[0] + media[2] * 0.5;
    assert!(
        (row[0] + row[2] * 0.5 - center).abs() < 0.6,
        "empty-state row must be centered: {row:?} vs pane {media:?}"
    );
    assert!(
        (subtitle[0] + subtitle[2] * 0.5 - center).abs() < 0.6,
        "empty-state subtitle must be centered: {subtitle:?} vs pane {media:?}"
    );
    assert_rect_contained_in(row, media, "music-empty-row");
    assert_rect_contained_in(subtitle, media, "music-empty-subtitle");
}

#[test]
fn headless_compact_battery_alert_scenes_render_metal_png_clear_notch_and_click_expands() {
    let tmp = TempDir::new("compact-battery");

    let cases = [
        ("compact-battery-charging", true, false),
        ("compact-battery-unplugged", false, false),
        ("compact-battery-low", false, false),
        ("compact-battery-plugged", false, true),
    ];

    for (scene, expect_bolt, expect_plug) in cases {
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

        assert_rect_approx(
            find_element_rect(&tree, "notch-silhouette"),
            [136.0, 0.0, 408.0, 38.0],
            0.5,
        );
        assert_rect_approx(
            find_element_rect(&tree, "notch-shoulder-left"),
            [136.0, 0.0, 6.0, 6.0],
            0.5,
        );
        let core = find_element_rect(&tree, "notch-core");
        assert_rect_approx(core, [142.0, 0.0, 396.0, 38.0], 0.5);
        assert_rect_approx(
            find_element_rect(&tree, "notch-shoulder-right"),
            [538.0, 0.0, 6.0, 6.0],
            0.5,
        );

        let left = find_element_rect(&tree, "compact-battery-left-wing");
        let right = find_element_rect(&tree, "compact-battery-right-wing");
        let fill = find_element_rect(&tree, "compact-battery-fill");
        assert_rect_contained_in(left, core, "compact-battery-left-wing");
        assert_rect_contained_in(right, core, "compact-battery-right-wing");
        assert_rect_contained_in(fill, core, "compact-battery-fill");

        // Clear 202 pt center MacBook hardware notch (`x = 239..441`).
        assert!(
            left[0] + left[2] <= 239.0,
            "{scene}: left wing {left:?} overlaps hardware notch"
        );
        assert!(
            right[0] >= 441.0,
            "{scene}: right wing {right:?} overlaps hardware notch"
        );
        assert_eq!(
            has_element(&tree, "compact-battery-bolt"),
            expect_bolt,
            "{scene}: unexpected bolt presence"
        );
        assert_eq!(
            has_element(&tree, "compact-battery-plug"),
            expect_plug,
            "{scene}: unexpected plug presence"
        );
    }

    // Clicking the compact charging pill expands smoothly into ExpandedNotch showing header pill.
    let click_script = tmp.path().join("click-battery-pill.json");
    let click_tree = tmp.path().join("click-battery-pill-tree.json");
    fs::write(
        &click_script,
        r#"[{"t": 0.05, "type": "click", "key": "notch-silhouette"}]"#,
    )
    .expect("write script");
    run_glance(&[
        "--scene",
        "compact-battery-charging",
        "--script",
        click_script.to_str().expect("utf8"),
        "--at",
        "0.9",
        "--tree",
        click_tree.to_str().expect("utf8"),
    ]);
    let expanded = read_tree(&click_tree);
    assert_zero_blurs_and_warnings(&expanded);
    assert_rect_approx(
        find_element_rect(&expanded, "notch-silhouette"),
        [20.0, 0.0, 640.0, 190.0],
        0.5,
    );
    assert!(has_element(&expanded, "notch-battery-pill"));
}

#[test]
fn headless_expanded_battery_header_scenes_render_charging_low_power_and_low_battery_states() {
    let tmp = TempDir::new("expanded-battery");
    let cases = [
        ("expanded-battery", true, false),
        ("expanded-battery-plugged", false, true),
        ("expanded-battery-low-power", false, false),
        ("expanded-battery-low", false, false),
    ];

    for (scene, expect_bolt, expect_plug) in cases {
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

        let header = find_element_rect(&tree, "notch-header");
        let pill = find_element_rect(&tree, "notch-battery-pill");
        let fill = find_element_rect(&tree, "battery-header-fill");
        let esc = find_element_rect(&tree, "notch-esc-hint");

        assert_rect_contained_in(pill, header, "notch-battery-pill");
        assert_rect_contained_in(fill, pill, "battery-header-fill");
        assert!(
            pill[0] + pill[2] <= esc[0] + 0.5,
            "{scene}: battery pill {pill:?} overlaps ESC badge {esc:?}"
        );
        assert_eq!(
            has_element(&tree, "battery-header-bolt"),
            expect_bolt,
            "{scene}: unexpected header bolt presence"
        );
        assert_eq!(
            has_element(&tree, "battery-header-plug"),
            expect_plug,
            "{scene}: unexpected header plug presence"
        );
    }
}

#[test]
fn headless_non_notched_display_and_fullscreen_auto_hidden_scenes_render_cleanly() {
    let tmp = TempDir::new("multimonitor-fullscreen");

    // 1. Non-notched external display sizes compact pill cleanly to fallback menu-bar height (32 pt).
    let ext_snap = tmp.path().join("compact-non-notched.png");
    let ext_tree_path = tmp.path().join("compact-non-notched.json");
    run_glance(&[
        "--scene",
        "compact-non-notched",
        "--snap",
        ext_snap.to_str().expect("utf8"),
        "--tree",
        ext_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&ext_snap);
    let ext_tree = read_tree(&ext_tree_path);
    assert_zero_blurs_and_warnings(&ext_tree);
    assert_rect_approx(
        find_element_rect(&ext_tree, "notch-silhouette"),
        [110.0, 0.0, 460.0, 32.0],
        0.5,
    );

    // 2. Active full-screen Space auto-hides the closed music pill -> transparent root, zero silhouette.
    let fs_snap = tmp.path().join("fullscreen-auto-hidden.png");
    let fs_tree_path = tmp.path().join("fullscreen-auto-hidden.json");
    run_glance(&[
        "--scene",
        "fullscreen-auto-hidden",
        "--snap",
        fs_snap.to_str().expect("utf8"),
        "--tree",
        fs_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&fs_snap);
    let fs_tree = read_tree(&fs_tree_path);
    assert_zero_blurs_and_warnings(&fs_tree);
    assert!(has_element(&fs_tree, "notch-root"));
    assert!(
        !has_element(&fs_tree, "notch-silhouette"),
        "full-screen auto-hidden state must render zero opaque notch silhouette"
    );
}

#[test]
fn headless_expanded_shelf_empty_hover_and_populated_scenes_render_cleanly() {
    let tmp = TempDir::new("expanded-shelf-states");

    // 1. Empty shelf scene: AirDrop seam on left, File Shelf empty drop prompt on right.
    let empty_snap = tmp.path().join("expanded-shelf-empty.png");
    let empty_tree_path = tmp.path().join("expanded-shelf-empty.json");
    run_glance(&[
        "--scene",
        "expanded-shelf-empty",
        "--snap",
        empty_snap.to_str().expect("utf8"),
        "--tree",
        empty_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&empty_snap);
    let empty_tree = read_tree(&empty_tree_path);
    assert_zero_blurs_and_warnings(&empty_tree);

    let core = find_element_rect(&empty_tree, "notch-core");
    let header = find_element_rect(&empty_tree, "shelf-header");
    let airdrop = find_element_rect(&empty_tree, "slot-airdrop");
    let shelf = find_element_rect(&empty_tree, "slot-shelf");
    // The rendered zones must match the shared core drop layout exactly.
    assert_rect_approx(header, [235.0, 57.0, 376.0, 14.0], 0.6);
    assert_rect_approx(airdrop, [57.0, 49.0, 154.0, 125.0], 0.6);
    assert_rect_approx(shelf, [223.0, 49.0, 400.0, 125.0], 0.6);
    assert_rect_contained_in(airdrop, core, "slot-airdrop");
    assert_rect_contained_in(shelf, core, "slot-shelf");
    assert!(
        (airdrop[0] + airdrop[2] + 12.0 - shelf[0]).abs() <= 0.5,
        "the tray {shelf:?} must sit 12 pt right of the AirDrop column {airdrop:?}"
    );
    assert!(
        (airdrop[1] - shelf[1]).abs() <= 0.5 && (airdrop[3] - shelf[3]).abs() <= 0.5,
        "the AirDrop column and tray share the content row"
    );
    assert_rect_contained_in(header, shelf, "shelf-header");
    assert_rect_contained_in(
        find_element_rect(&empty_tree, "shelf-empty"),
        shelf,
        "shelf-empty",
    );
    assert!(!has_element(&empty_tree, "shelf-drop-badge"));
    assert!(!has_element(&empty_tree, "shelf-grid"));

    // 2. Neutral drop-ready scene: a drag over the notch shows only the neutral rim.
    let ready_snap = tmp.path().join("expanded-shelf-drop-ready.png");
    let ready_tree_path = tmp.path().join("expanded-shelf-drop-ready.json");
    run_glance(&[
        "--scene",
        "expanded-shelf-drop-ready",
        "--snap",
        ready_snap.to_str().expect("utf8"),
        "--tree",
        ready_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&ready_snap);
    let ready_tree = read_tree(&ready_tree_path);
    assert_zero_blurs_and_warnings(&ready_tree);
    assert!(has_element(&ready_tree, "notch-drop-ready-rim"));
    assert!(!has_element(&ready_tree, "shelf-drop-badge"));
    assert!(!has_element(&ready_tree, "airdrop-drop-badge"));
    assert!(!has_element(&ready_tree, "shelf-grid"));

    // 3. Drop-hover shelf scene: active highlight badge & clear drop feedback.
    let hover_snap = tmp.path().join("expanded-shelf-hover.png");
    let hover_tree_path = tmp.path().join("expanded-shelf-hover.json");
    run_glance(&[
        "--scene",
        "expanded-shelf-hover",
        "--snap",
        hover_snap.to_str().expect("utf8"),
        "--tree",
        hover_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&hover_snap);
    let hover_tree = read_tree(&hover_tree_path);
    assert_zero_blurs_and_warnings(&hover_tree);
    let hover_shelf = find_element_rect(&hover_tree, "slot-shelf");
    let hover_header = find_element_rect(&hover_tree, "shelf-header");
    assert_rect_approx(hover_shelf, [223.0, 49.0, 400.0, 125.0], 0.6);
    assert_rect_contained_in(
        find_element_rect(&hover_tree, "shelf-drop-badge"),
        hover_header,
        "shelf-drop-badge",
    );
    assert_rect_contained_in(
        find_element_rect(&hover_tree, "shelf-empty"),
        hover_shelf,
        "shelf-empty",
    );
    assert!(has_element(&hover_tree, "notch-drop-ready-rim"));
    assert!(
        !has_element(&hover_tree, "airdrop-drop-badge"),
        "Shelf hover must not highlight AirDrop"
    );

    // 4. AirDrop hover scene: only AirDrop highlights.
    let airdrop_snap = tmp.path().join("expanded-shelf-airdrop-hover.png");
    let airdrop_tree_path = tmp.path().join("expanded-shelf-airdrop-hover.json");
    run_glance(&[
        "--scene",
        "expanded-shelf-airdrop-hover",
        "--snap",
        airdrop_snap.to_str().expect("utf8"),
        "--tree",
        airdrop_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&airdrop_snap);
    let airdrop_tree = read_tree(&airdrop_tree_path);
    assert_zero_blurs_and_warnings(&airdrop_tree);
    let airdrop_slot = find_element_rect(&airdrop_tree, "slot-airdrop");
    assert_rect_contained_in(
        find_element_rect(&airdrop_tree, "airdrop-drop-badge"),
        airdrop_slot,
        "airdrop-drop-badge",
    );
    assert!(
        !has_element(&airdrop_tree, "shelf-drop-badge"),
        "AirDrop hover must not highlight the Shelf"
    );

    // 5. Populated shelf scene: 5 staged entries — one text snippet plus four files
    //    (2 QuickLook RGBA thumbnails + 2 vector icons), four tiles per page.
    let pop_snap = tmp.path().join("expanded-shelf-populated.png");
    let pop_tree_path = tmp.path().join("expanded-shelf-populated.json");
    run_glance(&[
        "--scene",
        "expanded-shelf-populated",
        "--snap",
        pop_snap.to_str().expect("utf8"),
        "--tree",
        pop_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&pop_snap);
    let pop_tree = read_tree(&pop_tree_path);
    assert_zero_blurs_and_warnings(&pop_tree);

    let pop_shelf = find_element_rect(&pop_tree, "slot-shelf");
    let grid = find_element_rect(&pop_tree, "shelf-grid");
    assert_rect_contained_in(grid, pop_shelf, "shelf-grid");
    assert!(!has_element(&pop_tree, "shelf-empty"));

    let elements = pop_tree["elements"].as_array().expect("elements array");
    // Only the tile itself is an entry; its icon/name/detail/thumbnail children share the
    // `shelf-item-*`/`shelf-thumb-*` prefixes but are not separate entries.
    let card_keys: Vec<&str> = elements
        .iter()
        .filter_map(|e| e["key"].as_str())
        .filter(|k| {
            k.starts_with("shelf-item-")
                && !k.starts_with("shelf-item-icon-")
                && !k.starts_with("shelf-item-name-")
                && !k.starts_with("shelf-item-detail-")
        })
        .collect();
    let thumb_keys: Vec<&str> = elements
        .iter()
        .filter_map(|e| e["key"].as_str())
        .filter(|k| k.starts_with("shelf-thumb-"))
        .collect();
    // The intended sample is 5 entries (4 files + 1 text). The Shelf shows 4 per page, so page 0
    // renders the text snippet first plus three files; the count header and paging prove the
    // fifth entry is staged on page 2.
    assert_eq!(
        card_keys.len(),
        4,
        "expected 4 visible tiles on page 0, got {card_keys:?}"
    );
    assert_eq!(
        find_element_text(&pop_tree, "shelf-count"),
        "5 items",
        "the sample must stage 4 files and 1 text snippet"
    );
    assert_eq!(
        thumb_keys.len(),
        2,
        "expected 2 RGBA thumbnail previews, got {thumb_keys:?}"
    );
    assert!(has_element(&pop_tree, "shelf-page-prev"));
    assert!(has_element(&pop_tree, "shelf-page-next"));

    // The text tile is a first-class entry: first-line name, character detail, and no thumbnail.
    let note = glance_core::shelf::ShelfEntry::text(
        "Remember to ship the v1.2 Shelf\nText snippets stay bounded",
    )
    .expect("sample text shelf entry");
    let note_key = format!("shelf-item-{}", note.id());
    assert!(
        card_keys.contains(&note_key.as_str()),
        "the text snippet must render as a Shelf tile: {card_keys:?}"
    );
    assert_eq!(
        find_element_text(&pop_tree, &format!("shelf-item-name-{}", note.id())),
        "Remember to ship the v1.2 Shelf"
    );
    assert_eq!(
        find_element_text(&pop_tree, &format!("shelf-item-detail-{}", note.id())),
        "58 characters"
    );
    assert!(!has_element(
        &pop_tree,
        &format!("shelf-thumb-{}", note.id())
    ));
    for key in &card_keys {
        assert_rect_contained_in(find_element_rect(&pop_tree, key), pop_shelf, key);
    }
    for key in &thumb_keys {
        assert_rect_contained_in(find_element_rect(&pop_tree, key), pop_shelf, key);
    }
}

#[test]
fn headless_script_shelf_drop_files_and_context_menu_remove() {
    let tmp = TempDir::new("shelf-script");
    let report_path = "/Users/tester/Desktop/Report.pdf";
    let mockup_path = "/Users/tester/Desktop/Mockup.png";
    let report_id = glance_core::shelf::stable_path_id(Path::new(report_path));
    let mockup_id = glance_core::shelf::stable_path_id(Path::new(mockup_path));
    let report_key = format!("shelf-item-{report_id}");
    let mockup_key = format!("shelf-item-{mockup_id}");

    // 1. Scripted drag-hover + drop of 2 files (with 1 duplicate) onto empty Shelf stages 2 cards.
    let drop_script = tmp.path().join("drop.json");
    let drop_snap = tmp.path().join("after-drop.png");
    let drop_tree_path = tmp.path().join("after-drop.json");
    fs::write(
        &drop_script,
        format!(
            r#"[{{"t": 0.05, "drop_files": {{"paths": ["{report_path}", "{mockup_path}", "{report_path}"], "key": "slot-shelf", "hover": 0.1}}}}]"#
        ),
    )
    .expect("write drop script");
    run_glance(&[
        "--scene",
        "expanded-shelf-empty",
        "--script",
        drop_script.to_str().expect("utf8"),
        "--at",
        "0.35",
        "--snap",
        drop_snap.to_str().expect("utf8"),
        "--tree",
        drop_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&drop_snap);
    let drop_tree = read_tree(&drop_tree_path);
    assert_zero_blurs_and_warnings(&drop_tree);
    assert!(has_element(&drop_tree, "shelf-grid"));
    assert!(has_element(&drop_tree, &report_key));
    assert!(has_element(&drop_tree, &mockup_key));
    assert!(!has_element(&drop_tree, "shelf-empty"));

    // 2. Drop then right-click Report.pdf and pick "remove" from native PopupMenu.
    let remove_script = tmp.path().join("drop-and-remove.json");
    let remove_snap = tmp.path().join("after-remove.png");
    let remove_tree_path = tmp.path().join("after-remove.json");
    fs::write(
        &remove_script,
        format!(
            r#"[
                {{"t": 0.05, "drop_files": {{"paths": ["{report_path}", "{mockup_path}"], "key": "slot-shelf", "hover": 0.05}}}},
                {{"t": 0.25, "type": "secondary-click", "key": "{report_key}"}},
                {{"t": 0.35, "type": "menu-pick", "id": "remove"}}
            ]"#
        ),
    )
    .expect("write remove script");
    run_glance(&[
        "--scene",
        "expanded-shelf-empty",
        "--script",
        remove_script.to_str().expect("utf8"),
        "--at",
        "0.55",
        "--snap",
        remove_snap.to_str().expect("utf8"),
        "--tree",
        remove_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&remove_snap);
    let remove_tree = read_tree(&remove_tree_path);
    assert_zero_blurs_and_warnings(&remove_tree);
    assert!(
        !has_element(&remove_tree, &report_key),
        "removed shelf item must disappear after context menu Remove"
    );
    assert!(
        has_element(&remove_tree, &mockup_key),
        "remaining shelf item must stay staged"
    );
    assert_rect_approx(
        find_element_rect(&remove_tree, "notch-silhouette"),
        [20.0, 0.0, 640.0, 190.0],
        0.5,
    );
}

#[test]
fn headless_expanded_shelf_airdrop_hover_and_sharing_scenes_render_cleanly() {
    let tmp = TempDir::new("airdrop-scenes");

    // 1. AirDrop drop-hover scene: left slot glows electric-blue dashed with badge, right stays calm.
    let hover_snap = tmp.path().join("expanded-shelf-airdrop-hover.png");
    let hover_tree_path = tmp.path().join("expanded-shelf-airdrop-hover.json");
    run_glance(&[
        "--scene",
        "expanded-shelf-airdrop-hover",
        "--snap",
        hover_snap.to_str().expect("utf8"),
        "--tree",
        hover_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&hover_snap);
    let hover_tree = read_tree(&hover_tree_path);
    assert_zero_blurs_and_warnings(&hover_tree);

    let core = find_element_rect(&hover_tree, "notch-core");
    let airdrop = find_element_rect(&hover_tree, "slot-airdrop");
    let shelf = find_element_rect(&hover_tree, "slot-shelf");
    assert_rect_contained_in(airdrop, core, "slot-airdrop");
    assert_rect_contained_in(shelf, core, "slot-shelf");
    assert_rect_contained_in(
        find_element_rect(&hover_tree, "airdrop-drop-badge"),
        airdrop,
        "airdrop-drop-badge",
    );
    assert!(
        !has_element(&hover_tree, "shelf-drop-badge"),
        "hovering AirDrop zone must not simultaneously highlight Shelf drop badge"
    );

    // 2. Active AirDrop sharing scene: status badge inside slot-airdrop + populated shelf with quick-share.
    let sharing_snap = tmp.path().join("expanded-shelf-sharing.png");
    let sharing_tree_path = tmp.path().join("expanded-shelf-sharing.json");
    run_glance(&[
        "--scene",
        "expanded-shelf-sharing",
        "--snap",
        sharing_snap.to_str().expect("utf8"),
        "--tree",
        sharing_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&sharing_snap);
    let sharing_tree = read_tree(&sharing_tree_path);
    assert_zero_blurs_and_warnings(&sharing_tree);

    let sharing_airdrop = find_element_rect(&sharing_tree, "slot-airdrop");
    let sharing_shelf = find_element_rect(&sharing_tree, "slot-shelf");
    assert_rect_contained_in(
        find_element_rect(&sharing_tree, "airdrop-status-badge"),
        sharing_airdrop,
        "airdrop-status-badge",
    );
    assert_rect_contained_in(
        find_element_rect(&sharing_tree, "shelf-share-all"),
        find_element_rect(&sharing_tree, "shelf-header"),
        "shelf-share-all",
    );
    assert_rect_contained_in(
        find_element_rect(&sharing_tree, "shelf-grid"),
        sharing_shelf,
        "shelf-grid",
    );
}

#[test]
fn headless_drop_payload_rejections_render_in_the_matching_zone() {
    let tmp = TempDir::new("drop-payload-errors");

    let shelf_snap = tmp.path().join("shelf-drop-error.png");
    let shelf_tree_path = tmp.path().join("shelf-drop-error.json");
    run_glance(&[
        "--scene",
        "expanded-shelf-drop-error",
        "--snap",
        shelf_snap.to_str().expect("utf8"),
        "--tree",
        shelf_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&shelf_snap);
    let shelf_tree = read_tree(&shelf_tree_path);
    assert_zero_blurs_and_warnings(&shelf_tree);
    let shelf_header = find_element_rect(&shelf_tree, "shelf-header");
    assert_rect_contained_in(
        find_element_rect(&shelf_tree, "shelf-drop-error"),
        shelf_header,
        "shelf-drop-error",
    );
    assert!(
        !has_element(&shelf_tree, "airdrop-drop-error"),
        "a Shelf rejection must not paint an AirDrop badge"
    );

    let airdrop_snap = tmp.path().join("airdrop-drop-error.png");
    let airdrop_tree_path = tmp.path().join("airdrop-drop-error.json");
    run_glance(&[
        "--scene",
        "expanded-shelf-airdrop-drop-error",
        "--snap",
        airdrop_snap.to_str().expect("utf8"),
        "--tree",
        airdrop_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&airdrop_snap);
    let airdrop_tree = read_tree(&airdrop_tree_path);
    assert_zero_blurs_and_warnings(&airdrop_tree);
    let airdrop_slot = find_element_rect(&airdrop_tree, "slot-airdrop");
    assert_rect_contained_in(
        find_element_rect(&airdrop_tree, "airdrop-drop-error"),
        airdrop_slot,
        "airdrop-drop-error",
    );
    assert!(
        !has_element(&airdrop_tree, "shelf-drop-error"),
        "an AirDrop rejection must not paint a Shelf badge"
    );
}

#[test]
fn headless_materialized_image_path_is_accepted_by_both_zones() {
    let tmp = TempDir::new("materialized-image");
    let image_path = tmp.path().join("Pasted Image.png");
    // Header-only PNG: enough for the bounded probe and for real QuickLook staging.
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    png.extend_from_slice(&13u32.to_be_bytes());
    png.extend_from_slice(b"IHDR");
    png.extend_from_slice(&32u32.to_be_bytes());
    png.extend_from_slice(&32u32.to_be_bytes());
    png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    fs::write(&image_path, png).expect("write materialized image");

    let image_id = glance_core::shelf::stable_path_id(&image_path);
    let image_key = format!("shelf-item-{image_id}");

    // Shelf zone: the materialized path stages exactly like a Finder file.
    let shelf_script = tmp.path().join("materialized-shelf.json");
    let shelf_tree_path = tmp.path().join("materialized-shelf-tree.json");
    fs::write(
        &shelf_script,
        format!(
            r#"[{{"t": 0.05, "drop_files": {{"paths": ["{}"], "key": "slot-shelf", "hover": 0.08}}}}]"#,
            image_path.display()
        ),
    )
    .expect("write shelf script");
    run_glance(&[
        "--scene",
        "expanded-shelf-empty",
        "--script",
        shelf_script.to_str().expect("utf8"),
        "--at",
        "0.45",
        "--tree",
        shelf_tree_path.to_str().expect("utf8"),
    ]);
    let shelf_tree = read_tree(&shelf_tree_path);
    assert_zero_blurs_and_warnings(&shelf_tree);
    assert!(
        has_element(&shelf_tree, &image_key),
        "a materialized image path must stage on the Shelf"
    );

    // AirDrop zone: the same materialized path shares directly and never stages.
    let airdrop_script = tmp.path().join("materialized-airdrop.json");
    let airdrop_tree_path = tmp.path().join("materialized-airdrop-tree.json");
    fs::write(
        &airdrop_script,
        format!(
            r#"[{{"t": 0.05, "drop_files": {{"paths": ["{}"], "key": "slot-airdrop", "hover": 0.08}}}}]"#,
            image_path.display()
        ),
    )
    .expect("write airdrop script");
    run_glance(&[
        "--scene",
        "expanded-shelf-empty",
        "--script",
        airdrop_script.to_str().expect("utf8"),
        "--at",
        "0.45",
        "--tree",
        airdrop_tree_path.to_str().expect("utf8"),
    ]);
    let airdrop_tree = read_tree(&airdrop_tree_path);
    assert_zero_blurs_and_warnings(&airdrop_tree);
    assert!(
        has_element(&airdrop_tree, "airdrop-status-badge"),
        "a materialized image path must start the AirDrop share"
    );
    assert!(
        has_element(&airdrop_tree, "shelf-empty"),
        "an AirDrop drop must not stage the materialized image"
    );
}

#[test]
fn headless_script_airdrop_zone_drop_starts_share_without_staging_and_fences_collapse() {
    let tmp = TempDir::new("airdrop-script");
    let deck_path = "/Users/tester/Desktop/Deck.pdf";

    // 1. AirDrop-zone drop starts the native share, stages nothing, and holds the close
    //    fence even after the pointer leaves the notch. Escape cancels and collapses.
    let drop_script = tmp.path().join("airdrop-drop.json");
    let drop_tree_path = tmp.path().join("airdrop-after-drop.json");
    fs::write(
        &drop_script,
        format!(
            r#"[
                {{"t": 0.05, "type": "move", "key": "slot-airdrop"}},
                {{"t": 0.10, "drop_files": {{"paths": ["{deck_path}"], "key": "slot-airdrop", "hover": 0.08}}}},
                {{"t": 0.25, "type": "move", "x": 8, "y": 205}}
            ]"#
        ),
    )
    .expect("write airdrop drop script");
    run_glance(&[
        "--scene",
        "expanded-shelf-empty",
        "--script",
        drop_script.to_str().expect("utf8"),
        "--at",
        "0.90",
        "--tree",
        drop_tree_path.to_str().expect("utf8"),
    ]);
    let drop_tree = read_tree(&drop_tree_path);
    assert_zero_blurs_and_warnings(&drop_tree);
    assert!(
        has_element(&drop_tree, "notch-silhouette"),
        "an active AirDrop share must fence auto-collapse"
    );
    assert!(
        has_element(&drop_tree, "airdrop-status-badge"),
        "a dropped AirDrop share must show its active state in the zone"
    );
    assert!(
        has_element(&drop_tree, "shelf-empty"),
        "an AirDrop drop must never stage files onto the Shelf"
    );

    let esc_script = tmp.path().join("airdrop-drop-escape.json");
    let esc_tree_path = tmp.path().join("airdrop-drop-escape.json.tree");
    fs::write(
        &esc_script,
        format!(
            r#"[
                {{"t": 0.05, "type": "move", "key": "slot-airdrop"}},
                {{"t": 0.10, "drop_files": {{"paths": ["{deck_path}"], "key": "slot-airdrop", "hover": 0.08}}}},
                {{"t": 0.20, "type": "key", "name": "Escape"}}
            ]"#
        ),
    )
    .expect("write airdrop drop escape script");
    run_glance(&[
        "--scene",
        "expanded-shelf-empty",
        "--script",
        esc_script.to_str().expect("utf8"),
        "--at",
        "0.50",
        "--tree",
        esc_tree_path.to_str().expect("utf8"),
    ]);
    let esc_tree = read_tree(&esc_tree_path);
    assert!(
        !has_element(&esc_tree, "notch-silhouette"),
        "Escape during a dropped AirDrop share must cancel and collapse"
    );

    // 2. Quick AirDrop of staged items holds the close fence until Escape dismisses it.
    let share_script = tmp.path().join("airdrop-quick-share.json");
    let share_tree_path = tmp.path().join("airdrop-quick-share-tree.json");
    fs::write(
        &share_script,
        r#"[
            {"t": 0.05, "type": "click", "key": "airdrop-send-staged"},
            {"t": 0.25, "type": "move", "x": 8, "y": 205}
        ]"#,
    )
    .expect("write quick share script");
    run_glance(&[
        "--scene",
        "expanded-shelf-populated",
        "--script",
        share_script.to_str().expect("utf8"),
        "--at",
        "0.90",
        "--snap",
        tmp.path()
            .join("airdrop-quick-share.png")
            .to_str()
            .expect("utf8"),
        "--tree",
        share_tree_path.to_str().expect("utf8"),
    ]);
    let share_tree = read_tree(&share_tree_path);
    assert_zero_blurs_and_warnings(&share_tree);
    assert_rect_approx(
        find_element_rect(&share_tree, "notch-silhouette"),
        [20.0, 0.0, 640.0, 190.0],
        0.5,
    );
    assert!(
        has_element(&share_tree, "airdrop-status-badge"),
        "active quick AirDrop must hold the close fence"
    );

    let esc_script = tmp.path().join("airdrop-escape.json");
    let esc_tree_path = tmp.path().join("airdrop-escape.json.tree");
    fs::write(
        &esc_script,
        r#"[
            {"t": 0.05, "type": "click", "key": "airdrop-send-staged"},
            {"t": 0.20, "type": "key", "name": "Escape"}
        ]"#,
    )
    .expect("write escape script");
    run_glance(&[
        "--scene",
        "expanded-shelf-populated",
        "--script",
        esc_script.to_str().expect("utf8"),
        "--at",
        "0.50",
        "--tree",
        esc_tree_path.to_str().expect("utf8"),
    ]);
    let esc_tree = read_tree(&esc_tree_path);
    assert!(
        !has_element(&esc_tree, "notch-silhouette"),
        "Escape during active AirDrop must cancel share and collapse into WarmDormant"
    );

    // 3. Right-click staged shelf card -> pick "share" -> move pointer outside -> stays fenced!
    let photo_id =
        glance_core::shelf::stable_path_id(Path::new("/Users/tester/Pictures/Sunset-Coast.png"));
    let photo_key = format!("shelf-item-{photo_id}");
    let share_script = tmp.path().join("context-share.json");
    let share_tree_path = tmp.path().join("context-share-tree.json");
    fs::write(
        &share_script,
        format!(
            r#"[
                {{"t": 0.05, "type": "secondary-click", "key": "{photo_key}"}},
                {{"t": 0.15, "type": "menu-pick", "id": "share"}},
                {{"t": 0.25, "type": "move", "x": 8, "y": 205}}
            ]"#
        ),
    )
    .expect("write context share script");
    run_glance(&[
        "--scene",
        "expanded-shelf-populated",
        "--script",
        share_script.to_str().expect("utf8"),
        "--at",
        "0.90",
        "--tree",
        share_tree_path.to_str().expect("utf8"),
    ]);
    let share_tree = read_tree(&share_tree_path);
    assert_zero_blurs_and_warnings(&share_tree);
    assert_rect_approx(
        find_element_rect(&share_tree, "notch-silhouette"),
        [20.0, 0.0, 640.0, 190.0],
        0.5,
    );
    assert!(
        has_element(&share_tree, "airdrop-status-badge"),
        "picking Share… from context menu must keep close-fence held while pointer is outside"
    );
}

#[test]
fn headless_settings_window_scenes_and_scripted_interactions_render_with_zero_blurs() {
    let tmp = TempDir::new("settings-scenes");

    // 1. All 3 Settings scenes render crisp 720x500 Metal PNGs with zero blurs/warnings and exact bounds.
    let cases = [
        (
            "settings-general",
            &[
                "settings-sidebar",
                "settings-content",
                "settings-display-auto",
                "settings-toggle-auto-switch",
                "settings-fs-any-app",
                "settings-slider-hover-delay",
                "settings-dormant-60",
                "settings-toggle-capture",
                "settings-toggle-menubar",
            ][..],
        ),
        (
            "settings-media-calendar",
            &[
                "settings-sidebar",
                "settings-content",
                "settings-toggle-mediaremote",
                "settings-media-helper-status",
                "settings-toggle-calendar",
                "settings-calendar-auth-badge",
                "settings-calendar-request-btn",
            ][..],
        ),
        (
            "settings-memory",
            &[
                "settings-sidebar",
                "settings-content",
                "settings-memory-footprint",
                "settings-memory-phase-badge",
                "settings-stat-peak",
                "settings-stat-resident",
                "settings-stat-cpu",
                "settings-stat-fds",
                "settings-btn-force-deep-dormant",
            ][..],
        ),
    ];

    for (scene, expected_keys) in cases {
        let snap = tmp.path().join(format!("{scene}.png"));
        let tree_path = tmp.path().join(format!("{scene}.json"));
        run_glance(&[
            "--window",
            "settings",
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

        let root = find_element_rect(&tree, "settings-root");
        assert_rect_approx(root, [0.0, 0.0, 720.0, 500.0], 0.5);
        for key in expected_keys {
            assert_rect_contained_in(find_element_rect(&tree, key), root, key);
        }
        if scene == "settings-memory" {
            let current = find_element_text(&tree, "settings-memory-footprint");
            assert_ne!(
                current, "Measuring…",
                "deterministic scene snaps show the settled current footprint"
            );
            assert!(
                current.ends_with(" MB"),
                "the Memory scene must render a numeric settled footprint, got {current:?}"
            );
        }
    }

    // 2. Scripted navigation from General -> Media & Calendar -> Memory & Performance + Force Deep Dormant!
    let nav_script = tmp.path().join("settings-nav.json");
    let nav_snap = tmp.path().join("settings-nav-after.png");
    let nav_tree_path = tmp.path().join("settings-nav-after.json");
    fs::write(
        &nav_script,
        r#"[
            {"t": 0.05, "type": "click", "key": "settings-toggle-capture"},
            {"t": 0.12, "type": "click", "key": "settings-fs-now-playing"},
            {"t": 0.20, "type": "click", "key": "settings-nav-media"},
            {"t": 0.30, "type": "click", "key": "settings-toggle-mediaremote"},
            {"t": 0.40, "type": "click", "key": "settings-nav-memory"},
            {"t": 0.55, "type": "click", "key": "settings-btn-force-deep-dormant"}
        ]"#,
    )
    .expect("write settings nav script");
    run_glance(&[
        "--window",
        "settings",
        "--scene",
        "settings-general",
        "--script",
        nav_script.to_str().expect("utf8"),
        "--at",
        "0.85",
        "--snap",
        nav_snap.to_str().expect("utf8"),
        "--tree",
        nav_tree_path.to_str().expect("utf8"),
    ]);
    assert_valid_png(&nav_snap);
    let nav_tree = read_tree(&nav_tree_path);
    assert_zero_blurs_and_warnings(&nav_tree);
    assert!(has_element(&nav_tree, "settings-memory-footprint"));
    assert!(has_element(&nav_tree, "settings-btn-force-deep-dormant"));
}

#[test]
fn headless_settings_monochrome_tabs_cover_light_and_dark_without_clipping() {
    let tmp = TempDir::new("settings-monochrome");

    for (theme, canvas, accent) in [
        ("light", "#f5f5f5ff", "#3f7492ff"),
        ("dark", "#0a0a0aff", "#a9c7dcff"),
    ] {
        for scene in [
            "settings-general",
            "settings-media-calendar",
            "settings-memory",
        ] {
            let snap = tmp.path().join(format!("{scene}-{theme}.png"));
            let tree_path = tmp.path().join(format!("{scene}-{theme}.json"));
            run_glance(&[
                "--window",
                "settings",
                "--scene",
                scene,
                "--theme",
                theme,
                "--snap",
                snap.to_str().expect("utf8"),
                "--tree",
                tree_path.to_str().expect("utf8"),
            ]);
            assert_valid_png(&snap);
            let tree = read_tree(&tree_path);
            assert_zero_blurs_and_warnings(&tree);

            let root = find_element_rect(&tree, "settings-root");
            assert_rect_approx(root, [0.0, 0.0, 720.0, 500.0], 0.5);
            assert_eq!(
                find_element_fill(&tree, "settings-root"),
                canvas,
                "{scene} must use the {theme} monochrome canvas"
            );
            assert_eq!(
                find_element_fill(&tree, "settings-nav-active-pill"),
                accent,
                "{scene} must mark the active tab with the glacier accent"
            );
            assert_all_text_inside_window(&tree);
        }
    }
}
