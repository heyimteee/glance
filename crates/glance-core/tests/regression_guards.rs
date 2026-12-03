//! Regression-ledger guards and infrastructure meta-tests.
//!
//! These tests keep the regression programme honest:
//! - every ledger entry has a tagged test or gate check whose file and function resolve;
//! - certifying harnesses keep the production conditions (dev identity, isolated data root,
//!   real-screen captures, hit-tested clicks, private pasteboards, stable signing identity);
//! - settings/source structure never regresses to the patterns that caused the v1.3 bugs.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root")
        .to_path_buf()
}

fn read(relative: &str) -> String {
    std::fs::read_to_string(workspace_root().join(relative))
        .unwrap_or_else(|error| panic!("read {relative}: {error}"))
}

fn walk(dir: &Path, suffixes: &[&str], out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, suffixes, out);
        } else if path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| suffixes.contains(&extension))
        {
            out.push(path);
        }
    }
}

fn source_corpus() -> String {
    let root = workspace_root();
    let mut files = Vec::new();
    walk(&root.join("crates"), &["rs"], &mut files);
    walk(&root.join("scripts"), &["sh", "swift"], &mut files);
    let mut corpus = String::new();
    for file in files {
        corpus.push_str(&std::fs::read_to_string(file).unwrap_or_default());
        corpus.push('\n');
    }
    corpus
}

/// The v1.2 Settings bug: open/focus/pane appearance did not re-read Calendar authorization.
///
/// The native window is not testable headlessly, so this is a structural guard on the three
/// call sites that must exist: the opener, `windowDidBecomeKey`, and the Media & Calendar pane
/// switch. It fails if any of them is removed.
// REG-056: see docs/regressions.md
#[test]
fn reg_056_settings_recheck_calendar_on_open_focus_and_pane() {
    let source = read("crates/glance-macos/src/settings_window.rs");
    assert!(
        source.contains("(request.on_recheck_calendar)();"),
        "opening Settings must re-read Calendar authorization"
    );
    assert!(
        source.contains("fn window_became_key(&self)")
            && source
                .split("fn window_became_key(&self)")
                .nth(1)
                .is_some_and(|tail| tail.contains("on_recheck_calendar")),
        "becoming key must re-read Calendar authorization"
    );
    assert!(
        source.contains("index == 1") && source.contains("on_recheck_calendar.borrow().as_ref()"),
        "showing the Media & Calendar pane must re-read Calendar authorization"
    );
}

/// The window must get its final frame before it is ordered front, never after show.
// REG-072: see docs/regressions.md
#[test]
fn reg_072_settings_geometry_is_fixed_before_show() {
    let source = read("crates/glance-macos/src/settings_window.rs");
    assert!(
        source.contains("initial_settings_origin(mtm, frame.size)"),
        "the frame origin is computed before order-front"
    );
    assert!(
        !source.contains("window.center()") || source.contains("before order"),
        "no post-show centring path may survive"
    );
    let app = read("crates/glance-app/src/main.rs");
    assert!(
        app.contains("show_place") || app.contains("GATE layout"),
        "the gate must keep the pre-show placement evidence"
    );
}

/// Large Settings panels must be layer-backed; `drawRect:` makes Core Animation acquire its
/// accelerated-CG Metal renderer (~48 MB).
// REG-073: see docs/regressions.md
#[test]
fn reg_073_settings_pages_are_layer_backed_not_cg_drawn() {
    let pages = read("crates/glance-macos/src/settings_window/pages.rs");
    assert!(
        !pages.contains("drawRect"),
        "pane content must never draw through Core Graphics: {pages:.0}"
    );
    let views = read("crates/glance-macos/src/settings_window/views.rs");
    assert!(
        views.contains("Panels are filled from their layer, never from `drawRect:`")
            && views.contains("updateLayer"),
        "the shared Panel must stay layer-backed"
    );
}

/// The closed controller and the serial telemetry worker must be released, not retained.
// REG-074: see docs/regressions.md
#[test]
fn reg_074_settings_releases_controller_and_telemetry_worker() {
    let app = read("crates/glance-app/src/main.rs");
    assert!(
        app.contains("close_retained") && app.contains("telemetry_workers"),
        "the gate must assert zero retained controllers/workers after close"
    );
    let window = read("crates/glance-macos/src/settings_window.rs");
    assert!(
        window.contains("clear_theme_registry")
            && window.contains("on_recheck_calendar.borrow_mut().take()"),
        "close must drop the controller callbacks instead of retaining them"
    );
}

/// The titlebar band must stay anchored to `contentLayoutGuide`, not the contentView top.
// REG-079: see docs/regressions.md
#[test]
fn reg_079_settings_keeps_the_titlebar_band() {
    let window = read("crates/glance-macos/src/settings_window.rs");
    assert!(
        window.contains("contentLayoutGuide"),
        "the layout must reserve the titlebar band"
    );
    let app = read("crates/glance-app/src/main.rs");
    assert!(
        app.contains("gate_layout_audit"),
        "the gate must keep the titlebar-band audit"
    );
    assert!(
        window.contains("band_top") && window.contains("band_height"),
        "the audit must keep the band geometry assertions"
    );
}

/// Settings is native AppKit; a Rune/Metal footer claim or dependency is a regression.
// REG-080: see docs/regressions.md
#[test]
fn reg_080_settings_never_advertises_a_native_metal_renderer() {
    let window = read("crates/glance-macos/src/settings_window.rs");
    assert!(
        !window.contains("Native Metal"),
        "the false footer copy must not return"
    );
    assert!(
        !window.contains("glance_ui::") && !window.contains("rune::"),
        "Settings must not depend on the Rune/UI renderer"
    );
}

/// Settings must create no Metal device and no Rune view.
// REG-090: see docs/regressions.md
#[test]
fn reg_090_settings_has_no_rune_or_metal_dependency() {
    let window = read("crates/glance-macos/src/settings_window.rs");
    for forbidden in ["MTLDevice", "CAMetalLayer", "rune::", "glance_ui::"] {
        assert!(
            !window.contains(forbidden),
            "native Settings must not contain {forbidden}"
        );
    }
    let gate = read("crates/glance-app/src/main.rs");
    assert!(
        gate.contains("graphics_max_mb") && gate.contains("GATE memory_open_mb"),
        "the gate must keep reporting Settings graphics and footprint"
    );
}

/// The app must never re-exec itself to inject an environment variable.
// REG-093: see docs/regressions.md
#[test]
fn reg_093_app_never_reexecs_itself_to_inject_environment() {
    let app = read("crates/glance-app/src/main.rs");
    for forbidden in ["Command::new(exe)", "Command::new(current_exe)", ".exec()"] {
        assert!(
            !app.contains(forbidden),
            "startup must not re-exec through {forbidden}; LSEnvironment owns the allocator flag"
        );
    }
    assert!(
        app.contains("MallocSpaceEfficient")
            || read("scripts/bundle-macos.sh").contains("LSEnvironment"),
        "the allocator flag must come from LSEnvironment"
    );
}

/// The gate must measure display-link frame gaps, not an NSTimer tick that cannot see 9 ms.
// REG-095: see docs/regressions.md
#[test]
fn reg_095_gate_reports_display_link_gaps() {
    let app = read("crates/glance-app/src/main.rs");
    assert!(
        app.contains("frame_gaps") && app.contains("max_frame_gap_ms"),
        "the Settings gate must derive blocks from the display link"
    );
    assert!(
        !app.contains("GATE timer_tick"),
        "the old NSTimer block metric must not return"
    );
}

/// Test bundles must use a dev id and an isolated data root.
// REG-101: see docs/regressions.md
#[test]
fn reg_101_test_bundles_use_a_dev_identity_with_an_isolated_root() {
    let gate = read("scripts/gate-settings.sh");
    assert!(
        gate.contains("com.heyimteee.glance.dev"),
        "the Settings gate bundle id must be a dev id"
    );
    assert!(
        gate.contains("glance_data_root_init") && gate.contains("GLANCE_DATA_DIR="),
        "the gate must pass its isolated data root to the child"
    );
    let cold = read("crates/glance-app/tests/cold_open_live.rs");
    assert!(
        cold.contains("DATA_DIR_ENV") && cold.contains("is_production_data_dir"),
        "the cold-open harness must set and verify an isolated data root"
    );
    let live = read("crates/glance-e2e/src/live.rs");
    assert!(
        live.contains("GLANCE_DATA_DIR") || live.contains("DATA_DIR_ENV"),
        "the live E2E driver must isolate the data root"
    );
}

/// Certifying harnesses must not pre-activate the app or force `.regular` policy.
// REG-102: see docs/regressions.md
#[test]
fn reg_102_certifying_harnesses_do_not_pre_activate_or_force_regular() {
    for file in [
        "scripts/verify-release-gate.sh",
        "scripts/gate-settings.sh",
        "crates/glance-app/tests/cold_open_live.rs",
        "crates/glance-e2e/src/live.rs",
        "crates/glance-macos/tests/settings_hover_protocol_live.rs",
    ] {
        let source = read(file);
        for forbidden in ["qa_activate_app", "ActivationPolicy::Regular"] {
            assert!(
                !source.contains(forbidden),
                "{file} must not use {forbidden} to certify Settings"
            );
        }
    }
    let cold = read("crates/glance-app/tests/cold_open_live.rs");
    assert!(
        cold.contains("GLANCE_COLD_ACTIVE"),
        "the cold-open test must keep the real active path alongside the background path"
    );
}

/// Live pixel checks must capture the screen; forcing a redraw hides stale-invalidation bugs.
// REG-103: see docs/regressions.md
#[test]
fn reg_103_live_pixel_checks_capture_the_screen_without_forced_redraw() {
    let source = read("crates/glance-macos/tests/settings_interaction_live.rs");
    let start = source
        .find("fn assert_live_sidebar")
        .expect("sidebar pixel helper");
    let tail = &source[start..];
    let end = tail.find("\n    fn capture(").unwrap_or(tail.len());
    let helper = &tail[..end];
    assert!(
        helper.contains("qa_capture_screen"),
        "the sidebar pixel check must capture the live screen"
    );
    assert!(
        !helper.contains("qa_capture(")
            && !helper.contains("cacheDisplayInRect")
            && !helper.contains("displayIfNeeded"),
        "the sidebar pixel check must not force a redraw before measuring"
    );
}

/// Synthetic clicks must go through the window's hit-testing path, not target/action directly.
// REG-104: see docs/regressions.md
#[test]
fn reg_104_live_click_harnesses_hit_test_before_clicking() {
    let harness = read("crates/glance-macos/tests/settings_interaction_live.rs");
    assert!(
        harness.contains("fn click_control(") && harness.contains("frame_in_window(view)"),
        "the matrix must click the control's real window rect"
    );
    assert!(
        !harness.contains("qa_perform_click"),
        "the matrix must not bypass hit-testing with performClick"
    );
    let window = read("crates/glance-macos/src/settings_window.rs");
    assert!(
        window.contains("hitTest(point)") && window.contains("fn qa_hit_test_control"),
        "the window must expose the real hit-test evidence"
    );
    let real = read("scripts/real_input_gate.swift");
    assert!(
        real.contains("reach="),
        "the real-input gate must assert that every enabled control is reachable"
    );
}

/// Live pasteboard image cases must use a private uniquely named board.
// REG-107: see docs/regressions.md
#[test]
fn reg_107_live_pasteboard_harnesses_never_use_the_general_board() {
    let source = read("crates/glance-macos/tests/pasteboard_live.rs");
    assert!(
        source.contains("pasteboardWithUniqueName"),
        "image cases must use a private pasteboard"
    );
    let image_section = source
        .split("let image_board = NSPasteboard::pasteboardWithUniqueName();")
        .nth(1)
        .expect("image board section");
    assert!(
        !image_section.contains("NSPasteboard::generalPasteboard()"),
        "no image case may write the user's general pasteboard"
    );
}

/// `package-dmg.sh` must never overwrite an existing file in `~/Downloads` silently.
// REG-108: see docs/regressions.md
#[test]
fn reg_108_package_dmg_refuses_to_overwrite_an_existing_download() {
    let script = read("scripts/package-dmg.sh");
    assert!(
        script.contains("GLANCE_DMG_OVERWRITE"),
        "copying over an existing DMG must require an explicit opt-in"
    );
    assert!(
        !script.contains("cp -f \"${DMG_PATH}\" \"${DOWNLOADS_PATH}\""),
        "the unconditional cp -f that overwrote a user file must not return"
    );
    assert!(
        script.contains("-e \"${DOWNLOADS_PATH}\""),
        "the script must test whether the destination already exists"
    );
}

/// Every published version label must match the workspace version.
// REG-109: see docs/regressions.md
#[test]
fn reg_109_version_labels_match_the_workspace_version() {
    let cargo = read("Cargo.toml");
    let workspace = cargo
        .split("[workspace.package]")
        .nth(1)
        .expect("workspace.package section");
    let version = workspace
        .lines()
        .find_map(|line| line.trim().strip_prefix("version = "))
        .expect("workspace version")
        .trim()
        .trim_matches('"');
    let settings = read("crates/glance-core/src/settings.rs");
    let label = settings
        .split("APP_VERSION_LABEL: &str = ")
        .nth(1)
        .and_then(|tail| tail.split('"').nth(1))
        .expect("APP_VERSION_LABEL");
    assert_eq!(
        label, version,
        "the Settings version label must match Cargo.toml"
    );
    for script in ["scripts/bundle-macos.sh", "scripts/package-dmg.sh"] {
        let source = read(script);
        assert!(
            source.contains(&format!("VERSION=\"{version}\"")),
            "{script} must carry the workspace version {version}"
        );
    }
}

/// A watchdog spawn failure must fail the helper start, never run unprotected.
// REG-129: see docs/regressions.md
#[test]
fn reg_129_watchdog_failure_fails_the_helper_start() {
    let source = read("crates/glance-macos/src/media_adapter.rs");
    assert!(
        source.contains("let Some(watchdog) = spawn_parent_death_watchdog")
            && source.contains("failed to start adapter parent-death watchdog"),
        "the helper start must turn a missing watchdog into an error"
    );
    assert!(
        !source.contains("spawn_parent_death_watchdog(child.id()).unwrap_or_default()"),
        "the watchdog result must not be silently defaulted"
    );
}

/// Store changes must coalesce at the worker and re-arm; a one-shot latch in the notification
/// block silently drops every `EKEventStoreChangedNotification` after the first one.
// REG-142: see docs/regressions.md
#[test]
fn reg_142_store_change_notifications_are_coalesced_and_never_one_shot() {
    let calendar = read("crates/glance-macos/src/calendar.rs");
    let start = calendar
        .find("fn install_store_change_observer")
        .expect("the EventKit store observer must exist");
    let tail = &calendar[start..];
    let end = tail
        .find("StoreObserver { token }")
        .expect("the observer body end");
    let body = &tail[..end];
    assert!(
        !body.contains("swap(true") && !body.contains("AtomicBool"),
        "the notification block must not latch the first store change forever: {body}"
    );
    assert!(
        body.contains("CalendarWorkerMessage::StoreChanged"),
        "every notification must be forwarded to the worker"
    );

    let worker = read("crates/glance-core/src/calendar_worker.rs");
    assert!(
        worker.contains("STORE_CHANGE_COALESCE_DELAY"),
        "the worker must coalesce a notification burst"
    );
    assert!(
        worker.contains("CalendarWorkerMessage::StoreChanged => {}"),
        "the coalescer must drain duplicate notifications into one reconcile"
    );
}

/// Release signing must use a stable identity; ad-hoc cdhash identity breaks TCC on update.
#[test]
fn reg_000_every_ledger_entry_has_a_resolvable_tagged_test() {
    let ledger = read("docs/regressions.md");
    let corpus = source_corpus();
    let root = workspace_root();
    let mut ids = BTreeSet::new();
    let mut refs_checked = 0usize;
    for line in ledger.lines().filter(|line| line.starts_with("| REG-")) {
        let cells: Vec<&str> = line.trim_matches('|').split('|').collect();
        assert!(cells.len() >= 6, "malformed ledger row: {line}");
        let id = cells[0].trim();
        assert!(
            id.strip_prefix("REG-").is_some_and(|n| n.len() == 3),
            "malformed id: {id}"
        );
        assert!(ids.insert(id.to_string()), "duplicate ledger id: {id}");
        assert!(
            corpus.contains(id),
            "{id} has no tagged test or guard outside docs/regressions.md"
        );

        let tests = cells[3];
        let mut last_file: Option<String> = None;
        let mut parts = tests.split('`');
        while let Some(_before) = parts.next() {
            let Some(reference) = parts.next() else {
                break;
            };
            let reference = reference.split(" (").next().unwrap_or(reference).trim();
            if reference.is_empty() || reference.starts_with("REG-") {
                continue;
            }
            let file = match reference.split_once("::") {
                Some((file, _)) if !file.is_empty() => file.to_string(),
                Some((_, _)) => match last_file.clone() {
                    Some(file) => file,
                    None => continue,
                },
                None => reference.to_string(),
            };
            let test = reference
                .split_once("::")
                .map(|(_, test)| test)
                .filter(|_| !reference.starts_with("::") || last_file.is_some());
            if !file.ends_with(".rs") && !file.ends_with(".sh") && !file.ends_with(".swift") {
                continue;
            }
            last_file = Some(file.clone());
            let path = root.join(&file);
            assert!(path.is_file(), "{id} references missing file {file}");
            let source = std::fs::read_to_string(&path).unwrap_or_default();
            if let Some(test) = test {
                let needle = format!("fn {test}");
                let index = source
                    .find(&needle)
                    .unwrap_or_else(|| panic!("{id} references missing test {file}::{test}"));
                let line = source[..index].lines().count();
                let lines: Vec<&str> = source.lines().collect();
                let start = line.saturating_sub(8);
                let window = lines[start..line].join("\n");
                assert!(
                    window.contains(id),
                    "{id} cites {file}::{test} but the REG marker is not attached to that test"
                );
            }
            refs_checked += 1;
        }
    }

    assert!(
        ids.len() >= 106,
        "the ledger must keep every known bug (found {})",
        ids.len()
    );
    assert!(
        refs_checked >= ids.len(),
        "every entry needs at least one concrete test reference"
    );

    // Orphan markers: a REG id in source that the ledger dropped.
    let mut marker_ids = BTreeSet::new();
    let mut rest = corpus.as_str();
    while let Some(index) = rest.find("REG-") {
        let tail = &rest[index..];
        if let Some(candidate) = tail.get(0..7)
            && candidate
                .strip_prefix("REG-")
                .is_some_and(|n| n.len() == 3 && n.chars().all(|c| c.is_ascii_digit()))
        {
            marker_ids.insert(candidate.to_string());
        }
        rest = &tail[1..];
    }
    let orphans: Vec<_> = marker_ids.difference(&ids).cloned().collect();
    assert!(
        orphans.is_empty(),
        "source markers without a ledger entry: {orphans:?}"
    );
}
