//! Regression-ledger guards and infrastructure meta-tests.
//!
//! These tests keep the regression programme honest:
//! - every ledger entry has a tagged test or gate check whose file and function resolve;
//! - certifying harnesses keep the production conditions (dev identity, isolated data root,
//!   real-screen captures, hit-tested clicks, private pasteboards, stable signing identity);
//! - settings/source structure never regresses to the patterns that caused the v1.3 bugs.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// WindowServer-based no-go: the topmost WS owner decides. Finder desktop permits hover but
/// never a click; any other non-test owner (Dock/menu bar/user window) is blocked.
fn ws_point_allowed(ws_pid: i32, ws_level: i32, ours: bool, click: bool) -> bool {
    if ours {
        return true;
    }
    !click && ws_pid == 658 && ws_level < -1_000_000
}

/// Any on-screen window, regardless of level, blocks a real-cursor point. Chrome rectangles
/// (menu bar/Dock) are included by the caller.
fn point_blocked(point: (f64, f64), windows: &[(f64, f64, f64, f64)]) -> bool {
    windows
        .iter()
        .any(|w| point.0 >= w.0 && point.0 < w.0 + w.2 && point.1 >= w.1 && point.1 < w.1 + w.3)
}

/// Teardown must not read the final focus state until peer/test pids are gone and the user's
/// baseline front app is back. Timeout is reported as not settled.
fn teardown_settled(
    front_pid: i32,
    baseline_pid: i32,
    peer_running: bool,
    dev_running: bool,
    timeout: bool,
) -> bool {
    !timeout && !peer_running && !dev_running && front_pid == baseline_pid
}

/// True when a line is an actual shell step, not a comment. The tier map must be enforced by
/// executable gate code, not by prose that a reviewer can satisfy by editing a comment.
fn active_line(source: &str, needle: &str) -> bool {
    source
        .lines()
        .any(|line| !line.trim_start().starts_with('#') && line.contains(needle))
}

/// The absolute safety rule: harness code may launch/activate only our repo-owned test peer.
/// `open -W <test build>` is allowed because it launches the exact app path, but `open -a/-b`
/// is never allowed (it selects an app by name, including Discord). Self-activation via NSApp
/// and activation of the repo-owned peer variable are the only `.activate(` exceptions.
fn repo_peer_target(line: &str) -> bool {
    line.contains("peerRunning") || line.contains("peerApp")
}

// The repo-owned test build is the only non-peer app the harness may activate (warm-run
// Settings open); the user's apps stay forbidden.
fn repo_dev_target(line: &str) -> bool {
    line.contains("dev.activate(")
}

fn app_activation_violation(line: &str) -> Option<&'static str> {
    let line = line.trim_start();
    if line.starts_with('#') || line.starts_with("//") {
        return None;
    }
    if line.contains("open -a") || line.contains("open -b") {
        return Some("open -a/-b");
    }
    if line.contains("osascript")
        && (line.contains("activate") || line.contains("tell application"))
    {
        return Some("osascript app activation");
    }
    if line.contains("NSWorkspace")
        && (line.contains(".open")
            || line.contains(".launch")
            || line.contains("openApplication")
            || line.contains("launchApplication"))
    {
        return Some("NSWorkspace open/launch");
    }
    if line.contains(".activate(")
        && !line.contains("NSApp.")
        && !line.contains("NSApplication.shared")
        && !repo_peer_target(line)
        && !repo_dev_target(line)
    {
        return Some("activate non-test app");
    }
    None
}

fn activation_files() -> Vec<PathBuf> {
    let root = workspace_root();
    let mut files = Vec::new();
    walk(&root.join("scripts"), &["sh", "swift", "py"], &mut files);
    walk(
        &root.join("tools/vsession"),
        &["sh", "swift", "m", "c", "py"],
        &mut files,
    );
    files
}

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
    walk(&root.join("scripts"), &["sh", "swift", "py"], &mut files);
    walk(
        &root.join("tools/vsession"),
        &["sh", "swift", "m", "c", "py"],
        &mut files,
    );
    let mut corpus = String::new();
    for file in files {
        corpus.push_str(&std::fs::read_to_string(file).unwrap_or_default());
        corpus.push('\n');
    }
    corpus
}

/// A loop whose body polls HIDIdleTime is an auto-start gate, not a manual away tier.
fn wait_loop_polls_hidle(source: &str) -> bool {
    let lines: Vec<&str> = source.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        if !line.trim_start().starts_with("while") {
            continue;
        }
        for candidate in lines.iter().skip(index + 1).take(10) {
            if candidate.contains("HIDIdleTime") && candidate.contains("sleep") {
                return true;
            }
            if candidate.contains("HIDIdleTime") {
                for tail in lines.iter().skip(index + 1).take(10) {
                    if tail.contains("sleep") || tail.contains("sleepMs") {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Free-region placement in top-left screen coordinates. Returns the first origin whose
/// margin-expanded rectangle clears every obstacle and the other harness window.
fn free_origin(
    screen: (f64, f64),
    size: (f64, f64),
    obstacles: &[(f64, f64, f64, f64)],
    avoid: &[(f64, f64, f64, f64)],
    margin: f64,
) -> Option<(f64, f64)> {
    let mut y = margin;
    while y + size.1 + margin <= screen.1 {
        let mut x = margin;
        while x + size.0 + margin <= screen.0 {
            let rect = (
                x - margin,
                y - margin,
                size.0 + 2.0 * margin,
                size.1 + 2.0 * margin,
            );
            let hit = |o: &(f64, f64, f64, f64)| {
                rect.0 < o.0 + o.2
                    && o.0 < rect.0 + rect.2
                    && rect.1 < o.1 + o.3
                    && o.1 < rect.1 + rect.3
            };
            if !obstacles.iter().any(hit) && !avoid.iter().any(hit) {
                return Some((x, y));
            }
            x += 20.0;
        }
        y += 20.0;
    }
    None
}

// REG-170 exception: exactly one token-gated calibration script may gracefully quit the user's
// production Glance, by exact executable path/PID, paired with a verified relaunch. Everything
// else, including any other osascript app form, stays a violation.
fn allowed_production_glance_quit(source: &str, line: &str) -> bool {
    line.contains("osascript")
        && line.contains("com.heyimteee.glance")
        && line.contains("to quit")
        && source.contains("--user-approved-away")
        && source.contains("/Applications/Glance.app/Contents/MacOS/Glance")
        && source.contains("pgrep -f")
        && source.contains("open /Applications/Glance.app")
        && source.contains("relaunch")
}

// REG-170: no harness script may launch/activate another app. The killed idle loop is a
// fixture in the test; a real repository file with the same text fails the scan.
#[test]
fn reg_170_scripts_never_launch_or_activate_other_apps() {
    let killed = "while :; do\n  open -a Discord\n  sleep 30\ndone";
    let detected: Vec<_> = killed
        .lines()
        .filter_map(app_activation_violation)
        .collect();
    assert_eq!(detected.len(), 1, "the killed idle loop must be rejected");
    for forbidden in [
        "open -b com.apple.Safari",
        "osascript -e 'tell application \"Discord\" to activate'",
        "NSWorkspace.shared.open(url)",
        "otherApp.activate(options: [])",
    ] {
        assert!(
            app_activation_violation(forbidden).is_some(),
            "missed: {forbidden}"
        );
    }
    let allowed = "#!/bin/bash\nTOKEN=${1:?}\n# --user-approved-away token required\npid=$(pgrep -f '^/Applications/Glance.app/Contents/MacOS/Glance$')\nps -p $pid -o command= | grep -qx '/Applications/Glance.app/Contents/MacOS/Glance'\nosascript -e 'tell application id \"com.heyimteee.glance\" to quit'\nrelaunch() { open /Applications/Glance.app; }\n";
    let quit_line = "osascript -e 'tell application id \"com.heyimteee.glance\" to quit'";
    assert!(allowed_production_glance_quit(allowed, quit_line));
    assert!(!allowed_production_glance_quit(
        "no token, no relaunch",
        quit_line
    ));
    assert!(!allowed_production_glance_quit(
        allowed,
        "osascript -e 'tell application \"Discord\" to activate'"
    ));
    let peer_plist = read("tools/vsession/peer/Info.plist");
    assert!(peer_plist.contains("com.heyimteee.glance.dev.peer"));
    let peer_build = read("tools/vsession/peer/build.sh");
    assert!(peer_build.contains("dist/GlancePeer.app"));
    assert!(peer_build.contains("codesign --force --sign -"));

    if let Ok(path) = std::env::var("REG170_EXTRA") {
        let source = std::fs::read_to_string(&path).expect("read REG170_EXTRA");
        for (number, line) in source.lines().enumerate() {
            if allowed_production_glance_quit(&source, line) {
                continue;
            }
            if let Some(reason) = app_activation_violation(line) {
                panic!("{}:{}: {}: {line}", path, number + 1, reason);
            }
        }
    }
    for path in activation_files() {
        let source = std::fs::read_to_string(&path).unwrap_or_default();
        for (number, line) in source.lines().enumerate() {
            if allowed_production_glance_quit(&source, line) {
                continue;
            }
            if let Some(reason) = app_activation_violation(line) {
                panic!("{}:{}: {}: {line}", path.display(), number + 1, reason);
            }
        }
    }
}

// REG-172: the visible/real away tier is manual; no script may wait on HIDIdleTime to start it,
// and the away bundle must refuse without an explicit --user-approved-away token.
#[test]
fn reg_172_away_tier_requires_explicit_approval() {
    let away = read("scripts/vsession-away-bundle.sh");
    assert!(away.contains("--user-approved-away"));
    assert!(away.contains("APPROVAL"));
    assert!(!wait_loop_polls_hidle(&away));
    assert!(!std::path::Path::new("scripts/vsession-wait-away.sh").exists());
    let killed = "while :; do\n  ns=$(ioreg HIDIdleTime)\n  sleep 30\ndone";
    assert!(
        wait_loop_polls_hidle(killed),
        "the killed idle loop must be rejected"
    );
    for file in [
        "scripts/vsession-visible-oracle.py",
        "scripts/vsession-fidelity.py",
        "scripts/vsession-fidelity.sh",
        "scripts/vsession-peer-tie.py",
        "scripts/gate-settings.sh",
        "scripts/focus-ab.sh",
        "scripts/real_input_gate.swift",
        "scripts/verify-release-gate.sh",
    ] {
        let source = read(file);
        assert!(
            source.contains("--user-approved-away") || source.contains("GLANCE_USER_APPROVED_AWAY"),
            "{file} lacks approval gate"
        );
        assert!(
            !wait_loop_polls_hidle(&source),
            "{file} waits on HIDIdleTime"
        );
    }
}

// REG-174: real-tier Settings/peer placement uses only read-only WindowServer data and a pure
// free-region search; no free region aborts instead of covering a user window.
#[test]
fn reg_174_dynamic_placement_finds_only_free_regions() {
    let full = [(0.0, 39.0, 1800.0, 1130.0)];
    assert_eq!(
        free_origin((1800.0, 1169.0), (720.0, 500.0), &full, &[], 20.0),
        None
    );
    let user_glance = [(820.0, 557.0, 720.0, 500.0)];
    let origin = free_origin((1800.0, 1169.0), (720.0, 500.0), &user_glance, &[], 20.0)
        .expect("a free region exists for Settings");
    assert!(
        origin.0 + 720.0 <= 820.0
            || origin.0 >= 1540.0
            || origin.1 + 500.0 <= 557.0
            || origin.1 >= 1057.0
    );
    let settings = (origin.0, origin.1, 720.0, 500.0);
    // With this obstacle pair no peer region remains; the real tier must abort, not overlap.
    assert!(
        free_origin(
            (1800.0, 1169.0),
            (800.0, 560.0),
            &user_glance,
            &[settings],
            20.0
        )
        .is_none()
    );
}

// REG-175: teardown waits for peer/test pids to disappear and for the baseline front app to
// return before reading user_ok.
#[test]
fn reg_175_teardown_waits_for_focus_settle() {
    assert!(!teardown_settled(3242, 15502, true, false, false));
    assert!(!teardown_settled(3242, 15502, false, false, false));
    assert!(teardown_settled(15502, 15502, false, false, false));
    assert!(!teardown_settled(3242, 15502, false, false, true));
}

// REG-176: no-go covers non-layer-0 user surfaces (Dock, floating panels); only topmost test
// windows are safe.
#[test]
fn reg_176_no_go_covers_dock_and_floating_windows() {
    let dock = (0.0, 1100.0, 1800.0, 69.0);
    let floating = (100.0, 100.0, 200.0, 200.0);
    assert!(point_blocked((900.0, 1130.0), &[dock]));
    assert!(point_blocked((150.0, 150.0), &[floating]));
    assert!(!point_blocked((900.0, 600.0), &[dock, floating]));
}

// REG-178: WS-based no-go fixtures: invisible Screenshot overlay over Finder desktop is
// hover-safe; Dock/menu bar and a real user window are blocked; clicks are test-only.
#[test]
fn reg_178_ws_no_go_fixtures() {
    let finder_desktop = (658, -2_147_483_603);
    let dock_or_menu = (411, 24);
    let user_window = (15502, 0);
    assert!(ws_point_allowed(
        finder_desktop.0,
        finder_desktop.1,
        false,
        false
    ));
    assert!(!ws_point_allowed(
        finder_desktop.0,
        finder_desktop.1,
        false,
        true
    ));
    assert!(!ws_point_allowed(
        dock_or_menu.0,
        dock_or_menu.1,
        false,
        false
    ));
    assert!(!ws_point_allowed(
        user_window.0,
        user_window.1,
        false,
        false
    ));
    assert!(ws_point_allowed(user_window.0, user_window.1, true, true));
}

// REG-T156-1: the WindowServer's cursor is a window at the cursor level, owned by the
// WindowServer process. It hides by itself, so it is not a user window; identity is the owner
// plus the level, never the window id or the size.
fn is_system_cursor_window(owner_is_window_server: bool, layer: i32, cursor_level: i32) -> bool {
    owner_is_window_server && layer == cursor_level
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct FixtureWindow {
    bounds: String,
    onscreen: bool,
    layer: i32,
}

type FixtureWindowMap = std::collections::BTreeMap<i32, FixtureWindow>;

/// tuples: id, owner is WindowServer, layer, on-screen, bounds
fn fixture_user_windows(
    records: &[(i32, bool, i32, bool, &str)],
    cursor_level: i32,
) -> FixtureWindowMap {
    records
        .iter()
        .filter(|(_, owner_is_window_server, layer, _, _)| {
            !is_system_cursor_window(*owner_is_window_server, *layer, cursor_level)
        })
        .map(|(id, _, layer, onscreen, bounds)| {
            (
                *id,
                FixtureWindow {
                    bounds: (*bounds).to_string(),
                    onscreen: *onscreen,
                    layer: *layer,
                },
            )
        })
        .collect()
}

fn fixture_user_window_diff(
    before: &[(i32, bool, i32, bool, &str)],
    after: &[(i32, bool, i32, bool, &str)],
    cursor_level: i32,
) -> (Vec<i32>, Vec<i32>, Vec<i32>) {
    let before = fixture_user_windows(before, cursor_level);
    let after = fixture_user_windows(after, cursor_level);
    let mut closed = Vec::new();
    let mut moved = Vec::new();
    let mut added = Vec::new();
    for (id, b) in &before {
        match after.get(id) {
            None => closed.push(*id),
            Some(a) if a.bounds != b.bounds => moved.push(*id),
            Some(_) => {}
        }
    }
    for id in after.keys() {
        if !before.contains_key(id) {
            added.push(*id);
        }
    }
    (closed, moved, added)
}

// REG-T156-1: the recorded run 20261207T124727 had only WindowServer's cursor window id 2
// (28x40 at the cursor level) disappear; every other close/move/add, at any level, still fails.
#[test]
fn reg_t156_1_system_cursor_is_not_a_user_window() {
    // CGWindowLevelForKey(.cursorWindow) on the recorded host; the Swift fixture prints the same.
    const CURSOR: i32 = 2_147_483_630;
    let recorded = [
        (2, true, CURSOR, true, "451.0,611.0,28.0,40.0"),
        (67, false, -2_147_483_601, true, "8.0,39.0,180.0,180.0"),
        (45632, false, 24, true, "0.0,0.0,1800.0,1169.0"),
        (107258, false, 24, true, "0.0,0.0,1800.0,39.0"),
    ];
    let after = &recorded[1..];
    assert_eq!(
        fixture_user_window_diff(&recorded, after, CURSOR),
        (vec![], vec![], vec![])
    );
    assert!(!fixture_user_windows(&recorded, CURSOR).contains_key(&2));
    assert_eq!(
        fixture_user_windows(&recorded, CURSOR)
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![67, 45632, 107258]
    );
    assert_eq!(
        fixture_user_window_diff(
            &recorded[..1],
            &[(3, true, CURSOR, true, "600.0,500.0,28.0,40.0")],
            CURSOR
        ),
        (vec![], vec![], vec![])
    );

    let normal = &recorded[1..];
    let closed: Vec<_> = normal.iter().copied().filter(|r| r.0 != 45632).collect();
    assert_eq!(
        fixture_user_window_diff(normal, &closed, CURSOR),
        (vec![45632], vec![], vec![])
    );
    let mut moved = normal.to_vec();
    moved[0].4 = "28.0,39.0,180.0,180.0";
    assert_eq!(
        fixture_user_window_diff(normal, &moved, CURSOR),
        (vec![], vec![67], vec![])
    );
    let mut added = normal.to_vec();
    added.push((9001, false, 0, true, "0.0,0.0,10.0,10.0"));
    assert_eq!(
        fixture_user_window_diff(normal, &added, CURSOR),
        (vec![], vec![], vec![9001])
    );

    // A floating window is a user window too.
    assert_eq!(
        fixture_user_window_diff(
            &[(77, false, 3, true, "100.0,100.0,200.0,200.0")],
            &[],
            CURSOR
        ),
        (vec![77], vec![], vec![])
    );
    // A non-WindowServer window at the cursor level still fails.
    assert_eq!(
        fixture_user_window_diff(
            &[(2, false, CURSOR, true, "451.0,611.0,28.0,40.0")],
            &[],
            CURSOR
        ),
        (vec![2], vec![], vec![])
    );
    // The cursor id and size are not identity: the same shape at layer 0 is a user window.
    assert_eq!(
        fixture_user_window_diff(&[(2, false, 0, true, "451.0,611.0,28.0,40.0")], &[], CURSOR),
        (vec![2], vec![], vec![])
    );
    // Only the cursor level is special; another WindowServer window still fails.
    assert_eq!(
        fixture_user_window_diff(
            &[(88, true, 24, true, "0.0,0.0,1800.0,1169.0")],
            &[],
            CURSOR
        ),
        (vec![88], vec![], vec![])
    );
}

// REG-158: the tier map must be enforced by executable gate steps, not comments.
// FAST-135 (user approval 2026-12-08): a final visible-only run replaces the hidden tier with
// the stored proof that the full hidden gate and soak passed for the same app.
#[test]
fn reg_158_gate_tier_steps_are_executable_not_comments() {
    assert!(!active_line(
        "# vsession-away-bundle.sh",
        "vsession-away-bundle.sh"
    ));
    assert!(active_line(
        "\"$ROOT/scripts/vsession-away-bundle.sh\"",
        "vsession-away-bundle.sh"
    ));
    assert!(!active_line(
        "# real_input_gate.swift",
        "real_input_gate.swift"
    ));
    assert!(active_line(
        "xcrun swiftc -O \"$ROOT/scripts/real_input_gate.swift\"",
        "real_input_gate.swift"
    ));
    let gate = read("scripts/verify-release-gate.sh");
    assert!(active_line(&gate, "--visible-only"));
    assert!(active_line(&gate, "PROOF_ARGS=(proved --root"));
    assert!(active_line(&gate, "--require-live-app"));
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
    // #184 exception, scoped to its delimited block: the ephemeral share helper is the one
    // sanctioned self-spawn (it presents one sheet in a throwaway process and exits; it is
    // not a startup re-exec and injects no environment). Everywhere else in `main.rs` the
    // original prohibition still applies verbatim.
    let block_start = app
        .find("#184 ephemeral share helper")
        .expect("the #184 delimited share-helper block must exist in main.rs");
    let block_end = app[block_start..]
        .find("\nfn main() {")
        .map(|end| block_start + end)
        .expect("the #184 share-helper block must end at fn main");
    let outside_block = format!("{}{}", &app[..block_start], &app[block_end..]);
    let helper_block = &app[block_start..block_end];
    assert!(
        helper_block.contains("SHARE_HELPER_FLAG")
            && helper_block.contains("run_ephemeral_share_request")
            && app.contains("args_contain_share_helper(std::env::args_os())")
            && app.contains("std::process::exit(run_share_helper_mode())"),
        "the #184 self-spawn must stay the delimited helper entry at the top of main"
    );
    for forbidden in ["Command::new(exe)", "Command::new(current_exe)", ".exec()"] {
        assert!(
            !outside_block.contains(forbidden),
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

/// The release profile must unwind so `objc_guard` can contain a panic, and every AppKit
/// callback must actually run inside the one guard: every `#[unsafe(method)]` body crosses
/// `objc_guard`, and no raw `catch_unwind` or bare block constructor bypasses it outside
/// `objc_guard.rs` (#114, REG-T114-1).
// REG-143: see docs/regressions.md
#[test]
fn reg_143_release_unwinds_and_every_appkit_callback_is_guarded() {
    let cargo = read("Cargo.toml");
    let release = cargo
        .split("[profile.release]")
        .nth(1)
        .and_then(|tail| tail.split("\n[").next())
        .expect("[profile.release]");
    // Ignore comments: the profile's own comment names the setting it forbids.
    let keys: String = release
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !keys.contains("panic = \"abort\""),
        "panic=abort makes every catch_unwind guard inert in the shipped build"
    );
    assert!(
        keys.contains("panic = \"unwind\""),
        "the release profile must unwind for the AppKit guards to contain a panic"
    );

    let mut files = Vec::new();
    walk(
        &workspace_root().join("crates/glance-macos/src"),
        &["rs"],
        &mut files,
    );
    let mut unguarded = Vec::new();
    for file in &files {
        let source = std::fs::read_to_string(file).unwrap_or_default();
        let lines: Vec<&str> = source.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            let Some(method_at) = line.find("#[unsafe(method") else {
                continue;
            };
            let attr = &line[method_at..];
            let selector_start = attr
                .find("method_id(")
                .map(|index| index + "method_id(".len())
                .or_else(|| attr.find("method(").map(|index| index + "method(".len()));
            let Some(selector_start) = selector_start else {
                continue;
            };
            let after = &attr[selector_start..];
            let Some(selector_end) = after.find(')') else {
                continue;
            };
            let selector = after[..selector_end].to_string();
            let body_start = lines[index..(index + 30).min(lines.len())]
                .iter()
                .position(|candidate| candidate.contains("fn "));
            let Some(relative) = body_start else {
                continue;
            };
            let mut body = String::new();
            for candidate in &lines[index + relative..] {
                body.push_str(candidate);
                body.push('\n');
                if candidate.trim_start().starts_with('}') {
                    break;
                }
            }
            let guarded = body.contains("objc_guard::guard")
                || body.contains("guarded")
                || body.contains("ffi_guard::guard");
            if !guarded {
                unguarded.push(format!(
                    "{}:{} {selector}",
                    file.file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("?"),
                    index + 1
                ));
            }
        }
    }
    assert!(
        unguarded.is_empty(),
        "AppKit callbacks without an objc_guard guard: {unguarded:?}"
    );

    // The guard is the only way to create an Objective-C block callback, and the only place
    // a raw `catch_unwind` may appear: `objc_guard.rs` holds both mechanisms (#114).
    let mut bypasses = Vec::new();
    for file in &files {
        if file.file_name().and_then(|name| name.to_str()) == Some("objc_guard.rs") {
            continue;
        }
        let source = std::fs::read_to_string(file).unwrap_or_default();
        for (index, line) in source.lines().enumerate() {
            for token in [
                "catch_unwind",
                "RcBlock::new",
                "ConcreteBlock",
                "StackBlock",
            ] {
                if line.contains(token) {
                    bypasses.push(format!(
                        "{}:{} {token}",
                        file.file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("?"),
                        index + 1
                    ));
                }
            }
        }
    }
    assert!(
        bypasses.is_empty(),
        "FFI callbacks bypassing objc_guard (raw catch_unwind or bare block constructors \
         outside objc_guard.rs): {bypasses:?}"
    );
}

/// A failed or panicking staged build must take the normal close path: `SettingsClosed` is
/// delivered, the restyle hook is released and no controller is retained.
// REG-144: see docs/regressions.md
#[test]
fn reg_144_failed_or_panicking_build_tears_down_and_closes() {
    let window = read("crates/glance-macos/src/settings_window.rs");
    let fail = window
        .split("fn fail_build(")
        .nth(1)
        .and_then(|tail| tail.split("fn run_build_stage").next())
        .expect("fail_build helper");
    assert!(
        fail.contains("self.teardown_and_close()"),
        "a failed build must close through teardown_and_close: {fail}"
    );
    let advance = window
        .split("fn advance_build_timer(")
        .nth(1)
        .and_then(|tail| tail.split("#[unsafe(method(makeKeyDeferred").next())
        .expect("advanceBuild callback");
    assert!(
        advance.contains("guarded(") && advance.contains("self.fail_build("),
        "advanceBuild: must be guarded and fail the build on a contained panic: {advance}"
    );
    assert!(
        window.contains("Some(Err(err)) => {\n                self.fail_build(&err);"),
        "an ordinary build-stage error must fail through fail_build"
    );
    assert!(
        window.contains("self.fail_build(\"build stage panicked\")"),
        "a contained build-stage panic must fail through fail_build"
    );

    let teardown = window
        .split("fn teardown_and_close(")
        .nth(1)
        .and_then(|tail| tail.split("fn refresh_session").next())
        .expect("teardown body");
    assert!(teardown.contains("on_close"), "on_close must run");
    assert!(
        teardown.contains("clear_theme_registry"),
        "the RESTYLE_HOOK must be released"
    );
    assert!(
        teardown.contains("handle_close()"),
        "the Settings session must close (hover re-arms)"
    );
    assert!(
        teardown.contains("CURRENT_CONTROLLER") && teardown.contains("slot.borrow_mut().take()"),
        "the controller slot must be cleared so the controller drops"
    );
    let app = read("crates/glance-app/src/main.rs");
    assert!(
        app.contains("state.dispatch(PlatformEvent::SettingsClosed, tx)"),
        "the close handler must dispatch SettingsClosed"
    );
}

/// Reopening Settings must keep a size the user chose; the designed size is pinned only while a
/// fresh window builds its initial pane, never on show or reopen.
// REG-145: see docs/regressions.md
#[test]
fn reg_145_reopen_never_resets_a_user_resized_settings_window() {
    let window = read("crates/glance-macos/src/settings_window.rs");
    let show = window
        .split("fn show(&self, focused: bool)")
        .nth(1)
        .and_then(|tail| tail.split("fn reopen(").next())
        .expect("show body");
    assert!(
        !show.contains("setContentSize"),
        "show must not resize the window: {show}"
    );
    let reopen = window
        .split("fn reopen(")
        .nth(1)
        .and_then(|tail| tail.split("fn sync(").next())
        .expect("reopen body");
    assert!(
        !reopen.contains("setContentSize") && !reopen.contains("setFrame"),
        "reopen must not resize the window: {reopen}"
    );
    let initial = window
        .split("fn build_initial_pane(")
        .nth(1)
        .and_then(|tail| tail.split("fn build_order_front(").next())
        .expect("build_initial_pane body");
    assert!(
        initial.contains("window.setContentSize(NSSize::new(WINDOW_MIN_W, WINDOW_DEFAULT_H))"),
        "a fresh window must pin the designed size before its initial pane is built: {initial}"
    );
}

/// Target 1 must measure from the click/request, not from the start of the staged build.
// REG-146: see docs/regressions.md
#[test]
fn reg_146_target1_measures_from_the_user_request() {
    let app = read("crates/glance-app/src/main.rs");
    assert!(
        app.contains("let latency_origin = if request_at != 0"),
        "target 1 must use the request timestamp as its origin"
    );
    assert!(
        app.contains("first.saturating_sub(latency_origin)")
            && app.contains("shown.saturating_sub(latency_origin)"),
        "open/first-frame latency must be measured from the request origin"
    );
    assert!(
        !app.contains("first.saturating_sub(action_at)"),
        "the old build-stage origin excluded pre-build latency"
    );
    assert!(
        app.contains("latency_origin=request"),
        "the gate log must state which origin it used"
    );
}

/// The Media first-switch ceiling is a user-accepted exception and must stay documented.
// REG-147: see docs/regressions.md
#[test]
fn reg_147_media_first_switch_ceiling_is_the_documented_accepted_exception() {
    use glance_core::ceilings::COMMITTED;
    assert_eq!(
        COMMITTED.settings_first_switch_ms, 17,
        "the accepted Media first-switch ceiling must not change"
    );
    assert_eq!(COMMITTED.settings_first_switch_drops, 1);
    const {
        assert!(
            COMMITTED.settings_first_switch_ms > COMMITTED.standard_switch_ms
                && COMMITTED.settings_first_switch_drops > COMMITTED.standard_switch_drops,
            "the accepted exception must stay a real exception, not the standard budget"
        );
    }
    let ledger = read("docs/regressions.md");
    assert!(
        ledger.contains("REG-147") && ledger.contains("user-accepted"),
        "the ledger must record the accepted exception"
    );
}

/// Real-input certification must drive the binary just built and park Settings bottom-left.
// REG-148: see docs/regressions.md
#[test]
fn reg_148_real_input_certifies_the_built_binary_and_places_settings_bottom_left() {
    let script = read("scripts/gate-settings.sh");
    let real = script
        .split("if [[ \"${1:-}\" == \"--real-input\" ]]")
        .nth(1)
        .and_then(|tail| tail.split("SHELL_ARG=").next())
        .expect("real-input branch");
    assert!(
        real.contains("bundle-macos.sh"),
        "the real-input path must build the bundle it certifies"
    );
    assert!(
        real.contains("GLANCE_REAL_INPUT_BUILD_ID") && real.contains("shasum -a 256"),
        "the driver must receive the freshly built binary's build id"
    );

    let driver = read("scripts/real_input_gate.swift");
    assert!(
        driver.contains("expected_build_id") && driver.contains("func sha256("),
        "the driver must assert the running executable matches the built binary"
    );
    assert!(
        driver.contains("func isBottomLeft(") && driver.contains("bottom_left="),
        "the driver must assert Settings is bottom-left"
    );

    let window = read("crates/glance-macos/src/settings_window.rs");
    let placement = window
        .split("fn harness_bottom_left()")
        .nth(1)
        .and_then(|tail| tail.split("fn place_bottom_left").next())
        .expect("harness placement");
    assert!(
        placement.contains("|| real_input()"),
        "the real-input harness must place Settings bottom-left"
    );
}

/// A non-production override must not slip under a symlinked production ancestor just because
/// the override leaf does not exist yet.
// REG-151: see docs/regressions.md
#[test]
fn reg_151_missing_override_leaf_under_a_symlinked_production_ancestor_is_refused() {
    let data_root = read("crates/glance-core/src/data_root.rs");
    assert!(
        data_root.contains("fn canonicalize_nearest_existing"),
        "the containment check must canonicalize the nearest existing ancestor"
    );
    assert!(
        !data_root.contains("match (fs::canonicalize(&path), fs::canonicalize(&parent))"),
        "the old both-paths-exist check let a missing leaf escape"
    );
}

/// `bundle-macos.sh` must default to the dev identity; production needs an explicit flag.
// REG-152: see docs/regressions.md
#[test]
fn reg_152_bundle_defaults_to_dev_and_production_needs_an_explicit_flag() {
    let bundle = read("scripts/bundle-macos.sh");
    assert!(
        bundle.contains("BUNDLE_ID=\"${GLANCE_BUNDLE_ID:-com.heyimteee.glance.dev}\""),
        "the default bundle id must be the dev id"
    );
    assert!(
        bundle.contains("--production") && bundle.contains("PRODUCTION=1"),
        "production must require an explicit flag"
    );
    assert!(
        bundle.contains("the production bundle id requires --production"),
        "setting the production id without --production must fail"
    );
    let dmg = read("scripts/package-dmg.sh");
    assert!(
        dmg.contains("bundle-macos.sh\" --production"),
        "package-dmg must request the production identity explicitly"
    );
    assert!(
        dmg.contains("CFBundleIdentifier") && dmg.contains("com.heyimteee.glance"),
        "package-dmg must verify the packaged identity"
    );
}

/// A ledger row's red-proof status. `observed red` means the cited guard was watched failing
/// against the unfixed code, a named mutation or the documented pre-fix pattern; `unproven`
/// means no such run is recorded. Only observed rows may be cited as release evidence.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RedProof {
    Observed,
    Unproven,
}

fn is_iso_date(text: &str) -> bool {
    if !text.is_ascii() {
        return false;
    }
    let bytes = text.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
        && text[5..7]
            .parse::<u8>()
            .is_ok_and(|month| (1..=12).contains(&month))
        && text[8..10]
            .parse::<u8>()
            .is_ok_and(|day| (1..=31).contains(&day))
}

fn contains_id(text: &str, id: &str) -> bool {
    text.match_indices(id).any(|(index, _)| {
        let before = text[..index].chars().next_back();
        let after = text[index + id.len()..].chars().next();
        !before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-')
            && !after.is_some_and(|c| c.is_ascii_digit())
    })
}

/// Length of a `REG-` id at the start of `text`: a legacy `REG-NNN`, or a ticket-derived
/// `REG-T<issue>-<n>` (for example `REG-T102-1`). New rows use the ticket form so parallel
/// branches never contend for "the next free number".
fn reg_id_len(text: &str) -> Option<usize> {
    let rest = text.strip_prefix("REG-")?;
    let bytes = rest.as_bytes();
    if bytes.len() >= 3
        && bytes[..3].iter().all(u8::is_ascii_digit)
        && bytes.get(3).is_none_or(|byte| !byte.is_ascii_digit())
    {
        return Some(7);
    }
    if bytes.first() != Some(&b'T') {
        return None;
    }
    let mut index = 1;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
    }
    if index == 1 || bytes.get(index) != Some(&b'-') {
        return None;
    }
    index += 1;
    let sequence = index;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
    }
    (index > sequence).then_some(4 + index)
}

fn is_reg_id(id: &str) -> bool {
    reg_id_len(id) == Some(id.len())
}

/// Every well-formed REG id in a piece of source or prose.
fn reg_ids_in(text: &str) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    let mut rest = text;
    while let Some(index) = rest.find("REG-") {
        if index > 0
            && rest[..index]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric())
        {
            rest = &rest[index + 1..];
            continue;
        }
        if let Some(length) = reg_id_len(&rest[index..]) {
            ids.insert(rest[index..index + length].to_string());
        }
        rest = &rest[index + 1..];
    }
    ids
}

/// The `reg_` test-name spelling of an id: `REG-194` -> `194`, `REG-T102-1` -> `t102_1`.
fn reg_test_key(id: &str) -> String {
    id.strip_prefix("REG-")
        .unwrap_or(id)
        .to_ascii_lowercase()
        .replace('-', "_")
}

/// Canonical id order: legacy `REG-NNN` numerically, then `REG-T<issue>-<n>` by issue number
/// and then sequence. Different tickets therefore insert at different positions instead of
/// appending at EOF and colliding.
fn reg_order_key(id: &str) -> (u8, u32, u32) {
    let rest = id.strip_prefix("REG-").expect("validated id");
    match rest.split_once('-') {
        Some((ticket, sequence)) => (
            1,
            ticket
                .strip_prefix('T')
                .and_then(|ticket| ticket.parse().ok())
                .unwrap_or(u32::MAX),
            sequence.parse().unwrap_or(u32::MAX),
        ),
        None => (0, rest.parse().unwrap_or(u32::MAX), 0),
    }
}

/// Name the neighbours the out-of-order id belongs between, so the author can move it without
/// searching the table.
fn position_hint(label: &str, ids: &[String], current: &str) -> String {
    let mut rest: Vec<&String> = ids.iter().filter(|id| id.as_str() != current).collect();
    rest.sort_by_key(|id| reg_order_key(id.as_str()));
    let position = rest.partition_point(|id| reg_order_key(id.as_str()) < reg_order_key(current));
    let before = position.checked_sub(1).map(|index| rest[index].as_str());
    let after = rest.get(position).map(|id| id.as_str());
    match (before, after) {
        (Some(before), Some(after)) => {
            format!("{label}: `{current}` belongs between `{before}` and `{after}`")
        }
        (Some(before), None) => format!("{label}: `{current}` belongs after `{before}`"),
        (None, Some(after)) => format!("{label}: `{current}` belongs before `{after}`"),
        (None, None) => format!("{label}: `{current}` is the only id"),
    }
}

fn assert_canonical_order(label: &str, ids: &[String]) {
    for pair in ids.windows(2) {
        if reg_order_key(&pair[0]) >= reg_order_key(&pair[1]) {
            panic!(
                "{} (found `{}` after `{}`); order is legacy REG-NNN numerically, then \
                 REG-T<issue>-<n> by issue then n",
                position_hint(label, ids, &pair[1]),
                pair[1],
                pair[0]
            );
        }
    }
}

/// Parse and validate the red-proof cell. The field must be machine-readable: the leading
/// token is the status, an optional ISO date follows, and a parenthetical records the evidence.
fn parse_red_proof(id: &str, cell: &str) -> RedProof {
    if let Some(rest) = cell.strip_prefix("unproven") {
        let evidence = rest.trim();
        assert!(
            evidence.starts_with('(') && evidence.ends_with(')') && evidence.len() > 2,
            "{id}: unproven must carry the reason in parentheses, found {cell:?}"
        );
        return RedProof::Unproven;
    }
    let Some(rest) = cell.strip_prefix("observed red") else {
        panic!(
            "{id}: red proof must be `observed red [date] (...)` or `unproven (...)`, found {cell:?}"
        );
    };
    let mut evidence = rest.trim();
    if evidence.starts_with(|c: char| c.is_ascii_digit()) {
        assert!(
            evidence.is_ascii() && evidence.len() >= 10,
            "{id}: observed-red date {evidence:?} is not YYYY-MM-DD"
        );
        let (date, tail) = evidence.split_at(10);
        assert!(
            is_iso_date(date),
            "{id}: observed-red date {date:?} is not YYYY-MM-DD"
        );
        evidence = tail.trim();
    }
    assert!(
        evidence.starts_with('(') && evidence.ends_with(')') && evidence.len() > 2,
        "{id}: observed red must name the evidence in parentheses, found {cell:?}"
    );
    for contradiction in [
        "not re-proven",
        "not re-run",
        "added with fix",
        "no failing run recorded",
        "not observed",
        "confirmation only",
    ] {
        assert!(
            !cell.contains(contradiction),
            "{id}: an observed-red row cannot also say {contradiction:?}; mark it unproven"
        );
    }
    RedProof::Observed
}

/// The comment and attribute lines directly attached to a function, with no blank line
/// between them. An ID merely near a function name is not a link to that function's test.
fn attached_block(source: &str, index: usize) -> Vec<&str> {
    let before: Vec<&str> = source[..index].lines().collect();
    let mut block = Vec::new();
    let mut cursor = before.len();
    if before.last().is_some_and(|line| line.trim().is_empty()) {
        cursor -= 1;
    }
    while cursor > 0 {
        let line = before[cursor - 1].trim();
        if line.starts_with("#[")
            || line.starts_with("//")
            || line.starts_with("/*")
            || line.starts_with('*')
            || line == "*/"
        {
            block.push(line);
            cursor -= 1;
        } else {
            break;
        }
    }
    block
}

/// A cited test must be a real `#[test]` whose contiguous comment block carries the row's
/// marker. A `reg_NNN_*` guard must also carry the same number as the row, so a marker cannot
/// be moved onto an unrelated test.
fn assert_test_link(id: &str, file: &str, test: &str, source: &str) {
    let needle = format!("fn {test}(");
    let index = source
        .find(&needle)
        .unwrap_or_else(|| panic!("{id} references missing test {file}::{test}"));
    let block = attached_block(source, index);
    assert!(
        block.iter().any(|line| line.starts_with("#[test]")),
        "{id}: {file}::{test} has no #[test] attribute in its attached block"
    );
    assert!(
        block
            .iter()
            .any(|line| line.starts_with("//") && contains_id(line, id)),
        "{id}: the REG marker is not attached to {file}::{test}; it must sit in the contiguous \
         comment block immediately above the test, not merely near the function name"
    );
    if let Some(rest) = test.strip_prefix("reg_") {
        let id_rest = id.strip_prefix("REG-").unwrap_or(id);
        if id_rest.len() == 3 && id_rest.bytes().all(|byte| byte.is_ascii_digit()) {
            assert!(
                rest.starts_with(&format!("{id_rest}_")),
                "{id}: cites {file}::{test} but the guard number does not match the row"
            );
        } else if rest.starts_with('t') {
            let key = reg_test_key(id);
            assert!(
                rest.starts_with(&format!("{key}_")),
                "{id}: cites {file}::{test} but the guard name does not match the ticket id"
            );
        }
    }
}

/// The ledger is evidence, not citations: every row states its red proof, every cited test is a
/// real `#[test]` whose attached comment block carries the row's marker, the admission snapshot
/// prevents silent deletion, and a row only leaves through the retirement table.
// REG-T102-1: see docs/regressions.md
#[test]
fn reg_000_every_ledger_entry_has_a_resolvable_tagged_test() {
    let ledger = read("docs/regressions.md");
    let corpus = source_corpus();
    let root = workspace_root();
    let (active, retired) = ledger
        .split_once("## Retired entries")
        .expect("the ledger needs a `## Retired entries` section");
    let mut ids = BTreeSet::new();
    let mut observed = BTreeSet::new();
    let mut unproven = BTreeSet::new();
    let mut tiers_seen = BTreeSet::new();
    let allowed_tiers: BTreeSet<&str> = [
        "headless",
        "hidden",
        "visible",
        "real-cursor",
        "real-display-perf",
    ]
    .into_iter()
    .collect();
    let mut refs_checked = 0usize;
    let mut row_order = Vec::new();
    for line in active.lines().filter(|line| line.starts_with("| REG-")) {
        let cells: Vec<&str> = line.trim_matches('|').split('|').collect();
        assert_eq!(cells.len(), 6, "malformed ledger row (six cells): {line}");
        let id = cells[0].trim();
        assert!(is_reg_id(id), "malformed id: {id}");
        assert!(ids.insert(id.to_string()), "duplicate ledger id: {id}");
        row_order.push(id.to_string());
        assert!(
            corpus.contains(id),
            "{id} has no tagged test or guard outside docs/regressions.md"
        );

        let tier_cell = cells[4].trim();
        assert!(!tier_cell.is_empty(), "{id} has an empty tier");
        for tier in tier_cell.split(',') {
            let tier = tier.trim();
            assert!(
                allowed_tiers.contains(tier),
                "{id} has unknown tier {tier:?}; allowed: {allowed_tiers:?}"
            );
            tiers_seen.insert(tier.to_string());
        }

        match parse_red_proof(id, cells[5].trim()) {
            RedProof::Observed => {
                observed.insert(id.to_string());
            }
            RedProof::Unproven => {
                unproven.insert(id.to_string());
            }
        }

        let tests = cells[3];
        let mut last_file: Option<String> = None;
        let mut row_refs = 0usize;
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
            if !file.ends_with(".rs")
                && !file.ends_with(".sh")
                && !file.ends_with(".swift")
                && !file.ends_with(".c")
                && !file.ends_with(".py")
            {
                continue;
            }
            last_file = Some(file.clone());
            let path = root.join(&file);
            assert!(path.is_file(), "{id} references missing file {file}");
            let source = std::fs::read_to_string(&path).unwrap_or_default();
            if let Some(test) = test {
                if file.ends_with(".py") {
                    let method = test.rsplit("::").next().unwrap_or(test);
                    assert!(
                        method.starts_with("test_"),
                        "{id}: {file}::{test} is not a test method"
                    );
                    assert!(
                        source.contains(&format!("def {method}(")),
                        "{id} references missing test {file}::{test}"
                    );
                    assert!(
                        source.lines().any(|line| contains_id(line, id)),
                        "{id}: {file} has no REG marker for the cited test"
                    );
                } else if file.ends_with(".rs") {
                    assert_test_link(id, &file, test, &source);
                }
            } else if file.ends_with(".rs") {
                assert!(
                    source
                        .lines()
                        .any(|line| line.trim_start().starts_with("//") && contains_id(line, id)),
                    "{id}: the whole-file reference {file} carries no REG marker; cite the tagged \
                     test or add the marker at the guarded code"
                );
            }
            row_refs += 1;
            refs_checked += 1;
        }
        assert!(
            row_refs > 0,
            "{id} has no concrete guard reference (a test, harness binary or gate script)"
        );
    }

    assert_canonical_order("docs/regressions.md rows", &row_order);

    // The ledger may not shrink silently. Every id ever admitted stays in the snapshot; a row
    // leaves only through an explicit retirement record with a date and a reason.
    let snapshot = read("docs/regressions.ids");
    let mut snapshot_ids = BTreeSet::new();
    let mut snapshot_order = Vec::new();
    for line in snapshot.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        assert!(
            is_reg_id(line),
            "malformed id in docs/regressions.ids: {line:?}"
        );
        assert!(
            snapshot_ids.insert(line.to_string()),
            "duplicate id in docs/regressions.ids: {line}"
        );
        snapshot_order.push(line.to_string());
    }
    assert_canonical_order("docs/regressions.ids", &snapshot_order);
    for id in &ids {
        assert!(
            snapshot_ids.contains(id),
            "{id} is missing from docs/regressions.ids; insert every new ledger id in canonical \
             order (legacy REG-NNN numerically, then REG-T<issue>-<n> by issue then n)"
        );
    }
    let mut retired_ids = BTreeSet::new();
    let mut retired_order = Vec::new();
    for line in retired.lines().filter(|line| line.starts_with("| REG-")) {
        let cells: Vec<&str> = line.trim_matches('|').split('|').collect();
        assert_eq!(
            cells.len(),
            3,
            "malformed retired row (three cells): {line}"
        );
        let id = cells[0].trim();
        assert!(is_reg_id(id), "malformed retired id: {id}");
        assert!(
            retired_ids.insert(id.to_string()),
            "duplicate retired id: {id}"
        );
        retired_order.push(id.to_string());
        assert!(
            is_iso_date(cells[1].trim()),
            "{id}: retirement date {:?} is not YYYY-MM-DD",
            cells[1].trim()
        );
        assert!(
            !cells[2].trim().is_empty(),
            "{id}: retirement needs a reason"
        );
    }
    assert_canonical_order("docs/regressions.md retired rows", &retired_order);
    for id in &retired_ids {
        assert!(!ids.contains(id), "{id} is both active and retired");
        assert!(
            snapshot_ids.contains(id),
            "retired {id} must stay in docs/regressions.ids"
        );
    }
    for id in &snapshot_ids {
        assert!(
            ids.contains(id) || retired_ids.contains(id),
            "{id} was admitted to the ledger but is neither active nor retired; restore the row \
             or add it to the Retired entries table with a date and reason"
        );
    }

    println!(
        "ledger: {} entries, {} observed red, {} unproven; unproven: {}",
        ids.len(),
        observed.len(),
        unproven.len(),
        unproven.iter().cloned().collect::<Vec<_>>().join(", ")
    );

    // Every tier used by the ledger must be exercised by executable release-gate code. The
    // visible tier is the away bundle (--recalibrate) and the visible-only final memory stages;
    // a final visible-only run proves the hidden tier from stored verdicts and starts nothing
    // hidden (FAST-135, 2026-12-08).
    let gate = read("scripts/verify-release-gate.sh");
    let away = read("scripts/vsession-away-bundle.sh");
    let tier_steps: [(&str, &str, &str); 8] = [
        ("headless", &gate, "check-regressions.sh"),
        ("hidden", &gate, "vsession-mac-gate.sh"),
        ("hidden", &gate, "VSESSION_SOAK_MODE=chained"),
        ("visible", &away, "vsession-visible-oracle.py"),
        ("visible", &away, "vsession-fidelity.sh"),
        ("real-cursor", &away, "real_input_gate.swift"),
        ("real-cursor", &away, "GLANCE_REAL_INPUT_APP"),
        ("real-display-perf", &gate, "/usr/bin/footprint"),
    ];
    for (tier, source, step) in tier_steps {
        assert!(
            tiers_seen.contains(tier),
            "no ledger entry exercises the {tier} tier"
        );
        assert!(
            active_line(source, step),
            "release gate has no executable {tier} step ({step})"
        );
    }
    assert!(
        active_line(&gate, "--visible-only"),
        "the final visible-only path must be an executable gate step"
    );
    assert!(
        active_line(&gate, "PROOF_ARGS=(proved --root"),
        "the final visible-only path must run glance-gate proved, not only say so in a comment"
    );
    assert!(
        active_line(&gate, "vsession-away-bundle.sh"),
        "release gate must invoke the away bundle for visible/real-cursor"
    );
    assert!(
        refs_checked >= ids.len(),
        "every entry needs at least one concrete test reference"
    );

    // Orphan markers: a REG id in source that the ledger dropped.
    let marker_ids = reg_ids_in(&corpus);
    let known: BTreeSet<String> = ids.union(&retired_ids).cloned().collect();
    let orphans: Vec<_> = marker_ids.difference(&known).cloned().collect();
    assert!(
        orphans.is_empty(),
        "source markers without a ledger entry: {orphans:?}"
    );
}

/// New rows use a ticket-derived id so two branches never contend for "the next free number".
/// The parser keeps every legacy `REG-NNN` id and accepts `REG-T<issue>-<n>`, while rejecting
/// malformed or ambiguous forms.
#[test]
fn ticket_ids_are_collision_free_and_legacy_ids_stay_valid() {
    assert!(is_reg_id("REG-001"));
    assert!(is_reg_id("REG-194"));
    assert!(is_reg_id("REG-T102-1"));
    let second_ticket = format!("REG-T{}-{}", 143, 12);
    assert!(is_reg_id(&second_ticket));
    assert!(!is_reg_id("REG-12"));
    assert!(!is_reg_id("REG-1000"));
    assert!(!is_reg_id("REG-abc"));
    assert!(!is_reg_id("REG-T102"));
    assert!(!is_reg_id("REG-T102-"));
    assert!(!is_reg_id("REG-T-1"));
    assert!(!is_reg_id("REG-T102-1x"));
    assert!(!is_reg_id("REG-102-1"));

    let found = reg_ids_in("see REG-T102-1 and REG-194, not REG-T102-");
    assert!(found.contains("REG-T102-1"));
    assert!(found.contains("REG-194"));
    assert!(!found.contains("REG-T102"));

    assert_eq!(reg_test_key("REG-194"), "194");
    assert_eq!(reg_test_key("REG-T102-1"), "t102_1");

    assert!(reg_order_key("REG-196") < reg_order_key("REG-197"));
    assert!(reg_order_key("REG-197") < reg_order_key("REG-T102-1"));
    let next_on_ticket = format!("REG-T{}-{}", 102, 2);
    assert!(reg_order_key("REG-T102-1") < reg_order_key(&next_on_ticket));
    let another_ticket = format!("REG-T{}-{}", 143, 1);
    assert!(reg_order_key(&next_on_ticket) < reg_order_key(&another_ticket));

    let ticket_named =
        "// REG-T102-1: see docs/regressions.md\n#[test]\nfn reg_t102_1_ledger_is_honest() {}\n";
    assert_test_link(
        "REG-T102-1",
        "tests/example.rs",
        "reg_t102_1_ledger_is_honest",
        ticket_named,
    );
    // A ticket row may cite an older guard by its legacy name; the attached marker is the link.
    let legacy_named =
        "// REG-T102-1: see docs/regressions.md\n#[test]\nfn reg_000_existing_guard() {}\n";
    assert_test_link(
        "REG-T102-1",
        "tests/example.rs",
        "reg_000_existing_guard",
        legacy_named,
    );
}

/// The audit found 43 of 48 guards asserting on source text. Every source-reading `reg_*`
/// guard is inventoried in `docs/regression-guards-pending.md` with either a behavioural
/// replacement and a follow-up ticket, or the structural decision it encodes. This test keeps
/// that inventory complete so a new string guard cannot slip in unaccounted for.
#[test]
fn source_text_guards_are_listed_for_later_replacement() {
    let guards = read("crates/glance-core/tests/regression_guards.rs");
    let inventory = read("docs/regression-guards-pending.md");
    let mut source_guards = BTreeSet::new();
    for part in guards.split("#[test]").skip(1) {
        let Some(rest) = part.split_once("fn reg_") else {
            continue;
        };
        let name = format!("reg_{}", rest.1.split('(').next().unwrap_or(""));
        let body = part.split("\n#[test]").next().unwrap_or(part);
        if body.contains("read(")
            || body.contains("source_corpus()")
            || body.contains("activation_files()")
            || body.contains("wait_loop_polls_hidle(")
        {
            assert!(
                inventory.contains(&format!("`{name}`")),
                "{name} reads repository source but is missing from \
                 docs/regression-guards-pending.md; list it with a disposition"
            );
            source_guards.insert(name);
        }
    }
    for name in inventory
        .split('`')
        .skip(1)
        .step_by(2)
        .filter(|token| token.starts_with("reg_") && !token.contains('*'))
    {
        assert!(
            guards.contains(&format!("fn {name}(")),
            "docs/regression-guards-pending.md names a guard that no longer exists: {name}"
        );
        assert!(
            source_guards.contains(name),
            "{name} is listed as a source guard but no longer reads source; update the inventory"
        );
    }
}

/// The user-approved Media first-switch and Preview dropped-frame ceilings must not be
/// loosened. A new user decision must update ADR 0006, `release.toml` and this guard together.
// REG-179: see docs/regressions.md
#[test]
fn reg_179_switch_and_preview_ceilings_stay_user_approved() {
    use glance_core::ceilings::COMMITTED;
    assert_eq!(
        COMMITTED.settings_first_switch_ms, 17,
        "Media first-switch ceiling was loosened without a user decision"
    );
    assert_eq!(
        COMMITTED.settings_first_switch_drops, 1,
        "Media first-switch dropped-frame ceiling was loosened without a user decision"
    );
    assert_eq!(
        COMMITTED.settings_preview_ms, 28,
        "Preview visible ceiling was loosened above 28 ms"
    );
    assert_eq!(
        COMMITTED.settings_preview_drops, 3,
        "Preview dropped-frame ceiling was loosened above 3"
    );
    let ledger = read("docs/regressions.md");
    assert!(
        ledger.contains("REG-147") && ledger.contains("user-accepted"),
        "the ledger must record the user-accepted exception"
    );
}

/// Non-input certifying gates must use the repo-owned peer, never launch/activate TextEdit.
// REG-180: see docs/regressions.md
#[test]
fn reg_180_gate_uses_repo_peer_not_textedit() {
    let script = read("scripts/gate-settings.sh");
    assert!(
        script.contains("tools/vsession/peer")
            && script.contains("GlancePeer")
            && script.contains("GLANCE_GATE_PEER_BUNDLE"),
        "the gate must launch the repo-owned peer and pass its bundle id"
    );
    assert!(
        !script.contains("com.apple.TextEdit")
            && !script.contains("open -a TextEdit")
            && !script.contains("open -n -a TextEdit"),
        "the gate must never launch or activate TextEdit"
    );
    let app = read("crates/glance-app/src/main.rs");
    assert!(
        app.contains("GLANCE_GATE_PEER_BUNDLE"),
        "the gate app must activate the peer bundle from the script"
    );
    assert!(
        !app.contains("activate_bundle(\"com.apple.TextEdit\")")
            && !app.contains("frontmost-not-textedit"),
        "the gate app must not activate or require TextEdit"
    );
}

/// `exit()` bypasses Swift's top-level `defer`, so every post-launch abort path must restore
/// cursor/focus explicitly; an unknown-pid peer must also be terminated by bundle id.
// REG-181: see docs/regressions.md
#[test]
fn reg_181_real_gate_aborts_restore_before_exit() {
    let source = read("scripts/real_input_gate.swift");
    assert!(
        source.contains("defer { restore() }"),
        "the normal-exit restore path must stay"
    );
    let lines: Vec<&str> = source.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        if !["exit(1)", "exit(4)", "exit(5)", "exit(6)"]
            .iter()
            .any(|needle| line.trim() == *needle)
        {
            continue;
        }
        let start = index.saturating_sub(4);
        assert!(
            lines[start..index]
                .iter()
                .any(|prior| prior.trim() == "restore()"),
            "post-launch exit at line {} must call restore() first",
            index + 1
        );
    }
    assert!(
        source.contains("runningApplications(withBundleIdentifier: peerBundle)"),
        "restore must find a peer whose pid was never recorded"
    );
}

/// A final release needs a matching one-time real-cursor calibration; missing or stale
/// environment/tool-binary records fail closed with "calibration required". FAST-135 keeps the
/// ten real-cursor rounds and adds the visible-only proof path; schema 6 is the record shape.
// REG-182: see docs/regressions.md
#[test]
fn reg_182_final_requires_matching_calibration() {
    let gate = read("scripts/verify-release-gate.sh");
    let verifier = read("scripts/check-release.sh");
    assert!(
        gate.contains("check-release.sh")
            && gate.contains("calibration required")
            && verifier.contains("vsession-calibration.py"),
        "final must verify the record and fail with calibration required"
    );
    assert!(
        gate.contains("--hidden") && gate.contains("HIDDEN=1"),
        "the hidden final path must exist (releases no longer need the user away)"
    );
    assert!(
        gate.contains("--visible-only") && gate.contains("--require-live-app"),
        "final visible-only must prove the hidden tier and bind the record to the proved app"
    );
    assert!(
        gate.contains("--expect-runner")
            && gate.contains("--stop-after-proof")
            && gate.contains("vsession-proof-check.py"),
        "final visible-only must check the strict proof line and offer --stop-after-proof"
    );
    let calibration = read("scripts/vsession-calibration.py");
    assert!(
        calibration.contains("macos_build")
            && calibration.contains("TOOL_BINARIES")
            && calibration.contains("hardware")
            && calibration.contains("protocol")
            && calibration.contains("no record")
            && calibration.contains("run-dir"),
        "the calibration record must bind macOS build, hardware, display, tool binaries and protocol"
    );
    assert!(
        calibration.contains("SCHEMA = 6")
            && calibration.contains("REQUIRED_CURRENT_ROUNDS = 10")
            && calibration.contains("OPTIONAL_EVIDENCE"),
        "schema 6 keeps ten real-cursor rounds and makes REG-154/hidden Settings optional"
    );
    assert!(
        calibration.contains("numbers_ok")
            && calibration.contains("GATE done")
            && calibration.contains("shipped_level"),
        "the record needs GATE done, every certified number and the shipped window level"
    );
    assert!(
        workspace_root()
            .join("scripts/vsession-proof-check.py")
            .is_file()
            && workspace_root()
                .join("scripts/glance-proof-stages.txt")
                .is_file(),
        "the strict proof checker and the committed hidden-stage list must exist"
    );
    assert!(
        workspace_root()
            .join("tools/vsession/tests/test_calibration.py")
            .is_file(),
        "the stale environment/tool-binary record logic needs its headless test"
    );
}

/// Hidden gate-settings records system load and labels contended numeric failures as
/// load-flagged instead of silently passing or failing them.
// REG-183: see docs/regressions.md
#[test]
fn reg_183_hidden_gate_flags_load() {
    let gate = read("scripts/gate-settings.sh");
    assert!(
        gate.contains("--hidden")
            && gate.contains("GLANCE_GATE_HIDDEN=1")
            && gate.contains("vsession-load.py")
            && gate.contains("vsession-gate-classify.py")
            && gate.contains("--peer-hidden"),
        "the hidden Settings gate needs load sampling, classification and a hidden peer"
    );
    let load = read("scripts/vsession-load.py");
    assert!(
        load.contains("GATE_LOAD_SUMMARY") && load.contains("other_cpu_pct"),
        "load samples must record other-process CPU and a summary"
    );
    let classify = read("scripts/vsession-gate-classify.py");
    assert!(
        classify.contains("INCONCLUSIVE") && classify.contains("structural"),
        "the classifier must make timing inconclusive and keep structural failures separate"
    );
}

/// Hidden Settings audit captures our own window by id and avoids displayIfNeeded; the
/// activation canary peer has a below-wallpaper hidden mode.
// REG-184: see docs/regressions.md
#[test]
fn reg_184_hidden_audit_uses_own_window_capture() {
    let settings = read("crates/glance-macos/src/settings_window.rs");
    assert!(
        settings.contains("fn qa_capture_own")
            && settings.contains("qa_capture_own(path: &str)")
            && settings.contains("capture_window_id_png"),
        "the hidden audit needs own-window capture by window id"
    );
    let audit = settings
        .find("pub fn gate_layout_audit")
        .map(|start| &settings[start..])
        .expect("gate layout audit");
    assert!(
        audit.contains("if !hidden") && audit.contains("window.displayIfNeeded()"),
        "hidden layout audit must not force a display"
    );
    let app = read("crates/glance-app/src/main.rs");
    assert!(
        app.contains("qa_capture_own") && app.contains("GLANCE_VHIDDEN"),
        "the Settings gate must select own-window capture when hidden"
    );
    let peer = read("tools/vsession/peer/Sources/main.swift");
    assert!(
        peer.contains("--peer-hidden") && peer.contains("-2_147_483_643"),
        "the hidden peer must sit in the below-wallpaper band"
    );
}

/// Calibration records are evidence-bound: every required file is hashed and parsed, the app
/// commit/code hash is stored, and check re-verifies files and results.
// REG-185: see docs/regressions.md
#[test]
fn reg_185_calibration_is_evidence_bound() {
    let calibration = read("scripts/vsession-calibration.py");
    assert!(
        calibration.contains("EVIDENCE = (")
            && calibration.contains("_sha256(")
            && calibration.contains("executable_sha256")
            && calibration.contains("apply_ab")
            && calibration.contains("failed evidence"),
        "write/check must hash and parse evidence and keep the app code hash as provenance"
    );
    assert!(
        !calibration.contains("calibration = {key: True"),
        "there must be no default-pass flag set"
    );
    assert!(
        workspace_root()
            .join("tools/vsession/tests/test_calibration.py")
            .is_file(),
        "behavioural calibration tests are required"
    );
}

/// Sustained load makes timing INCONCLUSIVE (nonzero), never a pass; memory/structural are
/// never load-classified, and relative A/B is the only load-time certification path.
// REG-186: see docs/regressions.md
#[test]
fn reg_186_load_is_inconclusive_not_pass() {
    let classify = read("scripts/vsession-gate-classify.py");
    assert!(
        classify.contains("INCONCLUSIVE")
            && classify.contains("sustained_busy")
            && classify.contains("--ab-evidence")
            && classify.contains("return 75"),
        "sustained load must exit nonzero and expose the A/B path"
    );
    let load = read("scripts/vsession-load.py");
    assert!(
        load.contains("sustained_busy") && load.contains(">= 0.5"),
        "busy must require sustained samples"
    );
    let compare = read("scripts/vsession-settings-compare.py");
    assert!(
        compare.contains("SETTINGS_COMPARE INCONCLUSIVE") && compare.contains("--ab-evidence"),
        "the Settings comparison must also be inconclusive under load"
    );
}

/// Hidden memory is evidence only; final certification requires the visible memory result from
/// the calibration record.
// REG-187: see docs/regressions.md
#[test]
fn reg_187_hidden_memory_deferred_to_visible() {
    let gate = read("scripts/verify-release-gate.sh");
    let verifier = read("scripts/check-release.sh");
    assert!(
        gate.contains("GATE_MEMORY deferred=visible")
            && verifier.contains("vsession-calibration.py"),
        "hidden memory must be deferred to the visible calibration record"
    );
    let calibration = read("scripts/vsession-calibration.py");
    assert!(
        calibration.contains("visible_memory") && calibration.contains("settings-visible.log"),
        "the calibration record must carry the visible Settings memory result"
    );
}

/// The final gate certifies the .dev build but proves code identity with the production bundle
/// after removing signatures; bundle id/name plist keys are the only allowed difference.
// REG-188: see docs/regressions.md
#[test]
fn reg_188_final_requires_production_code_identity() {
    let identity = read("scripts/vsession-app-identity.py");
    assert!(
        identity.contains("--remove-signature")
            && identity.contains("executable_sha256")
            && identity.contains("ALLOWED_PLIST_DIFF")
            && identity.contains("dev-dev"),
        "the identity proof must compare unsigned executables and allowed plist keys, including the proved-vs-measured dev pair"
    );
    let gate = read("scripts/verify-release-gate.sh");
    assert!(
        gate.contains("vsession-app-identity.py") && gate.contains("production app identity"),
        "final must refuse a production identity mismatch"
    );
    assert!(
        gate.contains("--pair dev-dev") && gate.contains("proved app and the measured app"),
        "visible-only final must compare the proved app with the measured release build"
    );
}

/// Review follow-ups: -25204 needs a real menu window; key notifications are posted once; QA
/// hooks are inert outside a harness; tag docs/manifest agree on input-mode semantics.
// REG-189: see docs/regressions.md
#[test]
fn reg_189_review_followups() {
    let scenario = read("tools/vsession/scenario/Sources/Scenarios.swift");
    assert!(
        scenario.contains("statusMenuWindows()") && scenario.contains("menu_windows"),
        "the -25204 status press must assert a menu window exists"
    );
    let focus = read("tools/vsession/dylib/src/vp_focus.m");
    assert!(
        !focus.contains("vp_notify_window")
            && !focus.contains("vp_post(NSWindowDidBecomeKeyNotification")
            && !focus.contains("vp_post(NSWindowDidResignKeyNotification"),
        "key notifications must not be posted twice"
    );
    let settings = read("crates/glance-macos/src/settings_window.rs");
    let tray = read("crates/glance-macos/src/tray.rs");
    assert!(
        settings.contains("fn qa_harness_enabled")
            && settings.contains("if qa_harness_enabled()")
            && tray.contains("qa_harness_enabled()"),
        "placement and tray QA hooks must be inert without a harness"
    );
    let manifest = read("tools/vsession/dylib/src/vp_manifest.m");
    let private = read("tools/vsession/docs/PRIVATE_APIS.md");
    assert!(
        manifest.contains("input-mode") && private.contains("0x200") && private.contains("0x400"),
        "manifest and PRIVATE_APIS must agree on tag semantics"
    );
}

/// Hidden windows intentionally sit below user windows; when the virtual focus is ours, the
/// routed click must still be ours even if a user window (Discord video) is the real WS front.
// REG-190: see docs/regressions.md
#[test]
fn reg_190_hidden_front_wins_below_user_window() {
    let route = read("tools/vsession/dylib/src/vp_route.c");
    assert!(
        route.contains("VP_REASON_HIDDEN_FRONT")
            && route.contains("focus.hidden && !focus.other_front"),
        "the pure route model must prefer our hidden window when virtual focus is ours"
    );
    let adapter = read("tools/vsession/dylib/src/vp_route_ws.m");
    assert!(
        adapter.contains("{ gVP.other_front, gVP.hidden }"),
        "the adapter must pass the hidden flag into the route model"
    );
    let fixture = read("tools/vsession/dylib/tests/test_route.c");
    assert!(
        fixture.contains("hidden virtual front wins"),
        "the hidden-front rule needs a pure route fixture"
    );
}

/// The hidden enforcer is event-driven/throttled: it still runs in the ordering turn (no
/// flash) but does not enumerate windows on every run-loop pass.
// REG-191: see docs/regressions.md
#[test]
fn reg_191_hidden_enforcer_is_throttled() {
    let hidden = read("tools/vsession/dylib/src/vp_hidden.m");
    assert!(
        hidden.contains("gEnforceDirty") && hidden.contains("gEnforceDirty = YES"),
        "window ordering must mark the enforcer dirty"
    );
    assert!(
        hidden.contains("now - gLastEnforce < 0.25"),
        "the run-loop observer must throttle idle enforcement"
    );
}

/// The overlay panel (a live `NSWindow`) must never have its runtime class
/// replaced, and the one remaining content-view class replacement must be
/// preceded by the real-isa KVO guard (rc2 `-[NSWindow dealloc]` crash,
/// REG-T184-3). The forbidden tokens are assembled at runtime so this guard
/// does not trip its own scan of the macOS sources.
// REG-T184-3: see docs/regressions.md
#[test]
fn reg_t184_3_panel_never_isa_swizzled_and_kvo_guard_precedes_set_class() {
    let panel_class = ["Glance", "Panel", "Keys"].concat();
    let panel_pin = ["pin_overlay_key", "_forwarding"].concat();
    let panel_set = ["set_class(&", "panel"].concat();
    let mut files = Vec::new();
    walk(
        &workspace_root().join("crates/glance-macos/src"),
        &["rs"],
        &mut files,
    );
    assert!(!files.is_empty(), "macOS source walk found no files");
    for file in &files {
        let source = std::fs::read_to_string(file).unwrap_or_default();
        for forbidden in [&panel_class, &panel_pin, &panel_set] {
            assert!(
                !source.contains(forbidden.as_str()),
                "{} must not contain {forbidden}: a live NSWindow/NSPanel isa \
                 must never be replaced (REG-T184-3)",
                file.display()
            );
        }
    }
    let window = read("crates/glance-macos/src/window.rs");
    assert!(
        window.contains("object_getClass") && window.contains("NSKVONotifying_"),
        "window.rs must read the real isa and name the KVO subclass prefix"
    );
    let pin_body = window
        .split("fn pin_first_mouse_on_view")
        .nth(1)
        .and_then(|tail| tail.split("pub fn pin_overlay_first_mouse").next())
        .expect("pin_first_mouse_on_view body");
    let guard_at = pin_body
        .find("isa_safe_for_set_class")
        .expect("pin must consult the KVO-safety guard");
    let set_at = pin_body
        .find("AnyObject::set_class(")
        .expect("pin must keep its single guarded class replacement");
    assert!(
        guard_at < set_at,
        "the KVO-safety guard must run before AnyObject::set_class"
    );
}
