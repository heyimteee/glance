//! Live macOS wake harness: 100 real pointer entries into the top-edge wake band.
//!
//! Gated by `GLANCE_LIVE_WAKE=1` because it moves the real cursor and runs for about two
//! minutes. The app under test is the same debug binary the headless e2e suite uses, launched
//! in Background mode with `GLANCE_WAKE_TRACE=1`; each settled wake prints one
//! `GLANCE_WAKE_TRACE` line.
//!
//!   GLANCE_LIVE_WAKE=1 cargo test -p glance-app --test wake_live -- --nocapture
//!   GLANCE_LIVE_WAKE=1 GLANCE_LIVE_WAKE_CURSOR_ONLY=1 cargo test ... # cursor contract only
//!
//! The harness is cursor-safe on early return and panic: [`CursorGuard`] restores the original
//! pointer position from `Drop` (within the OS warp quantization of one point), and the child is
//! launched with `GLANCE_BACKGROUND=1` so the wake stages never request keys or activate Glance.
//! It kills only its own child process.

#![cfg(target_os = "macos")]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{
    CGDisplayBounds, CGEvent, CGEventTapLocation, CGEventType, CGMainDisplayID, CGMouseButton,
    CGWarpMouseCursorPosition,
};

const DEFAULT_TRIALS: usize = 100;

/// Reads the exact current pointer position in the same coordinate space as the warp call.
fn cursor_position() -> CGPoint {
    CGEvent::new(None)
        .map(|event| CGEvent::location(Some(&event)))
        .unwrap_or(CGPoint { x: 0.0, y: 0.0 })
}

/// Exact-pointer restore guard for a test that warps the real cursor.
///
/// `Drop` runs on normal return and on panic (the dev test profile unwinds), so an assertion
/// failure cannot leave the user's pointer at a test coordinate. The warp lands within one point
/// of the captured fractional position (CoreGraphics snaps the warp to a device point).
struct CursorGuard {
    original: CGPoint,
}

impl CursorGuard {
    fn capture() -> Self {
        Self {
            original: cursor_position(),
        }
    }

    fn original(&self) -> CGPoint {
        self.original
    }
}

impl Drop for CursorGuard {
    fn drop(&mut self) {
        let _ = CGWarpMouseCursorPosition(self.original);
        std::thread::sleep(Duration::from_millis(60));
    }
}

/// Kills only this harness's child on every exit path, including a panic.
struct ChildGuard {
    child: Child,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self { child }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _kill = self.child.kill();
        let _wait = self.child.wait();
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let rank = (p / 100.0 * (sorted.len() - 1) as f64).round() as usize;
    sorted[rank.min(sorted.len() - 1)]
}

fn warp(x: f64, y: f64) {
    let point = CGPoint { x, y };
    let _ = CGWarpMouseCursorPosition(point);
    // A warp alone does not reliably reach global `NSEvent` monitors on current macOS; post an
    // explicit HID mouse-moved event so the child's passive edge monitor sees the entry. The
    // event does not click, and the CursorGuard restores the pointer afterward.
    if let Some(event) =
        CGEvent::new_mouse_event(None, CGEventType::MouseMoved, point, CGMouseButton(0))
    {
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
    }
    std::thread::sleep(Duration::from_millis(60));
}

struct TraceSample {
    origin: String,
    enter: f64,
    first_frame: Option<f64>,
    content: Option<f64>,
    settled: Option<f64>,
}

fn parse_trace(line: &str) -> Option<TraceSample> {
    let rest = line.strip_prefix("GLANCE_WAKE_TRACE ")?;
    let mut origin = None;
    let mut enter = None;
    let mut first_frame = None;
    let mut content = None;
    let mut settled = None;
    for field in rest.split_whitespace() {
        let (key, value) = field.split_once('=')?;
        match key {
            "origin" => origin = Some(value.to_string()),
            "enter" => enter = value.parse().ok(),
            "first_frame" if value != "none" => first_frame = value.parse().ok(),
            "content" if value != "none" => content = value.parse().ok(),
            "settled" if value != "none" => settled = value.parse().ok(),
            _ => {}
        }
    }
    Some(TraceSample {
        origin: origin?,
        enter: enter?,
        first_frame,
        content,
        settled,
    })
}

#[test]
fn live_wake_trials_report_p50_and_p95_from_deep_dormant() {
    if std::env::var_os("GLANCE_LIVE_WAKE").is_none() {
        eprintln!("wake_live skipped: set GLANCE_LIVE_WAKE=1 to move the real cursor");
        return;
    }

    let trials: usize = std::env::var("GLANCE_LIVE_TRIALS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_TRIALS);
    // Capture before spawn, warp, or any panic path: Drop restores this exact point.
    let cursor = CursorGuard::capture();
    let original = cursor.original();
    eprintln!(
        "wake_live: original cursor ({:.1},{:.1})",
        original.x, original.y
    );
    // The shared warm target directory is used by other worktrees; a concurrent `cargo build`
    // can replace the top-level `debug/glance-app` mid-run. `GLANCE_LIVE_BIN` lets the caller
    // copy this worktree's unit artifact to a private path first.
    let bin = std::env::var("GLANCE_LIVE_BIN")
        .unwrap_or_else(|_| env!("CARGO_BIN_EXE_glance-app").to_string());
    let data_root = std::env::temp_dir().join(format!(
        "glance-wake-live-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&data_root).expect("create wake live temp data root");
    assert!(
        !glance_core::data_root::is_production_data_dir(&data_root),
        "wake-live data root must not be the production directory: {}",
        data_root.display()
    );
    let child = Command::new(&bin)
        // #48: the wake harness itself must not request keys or activate Glance. Its child
        // exercises the real notch stages in the same background policy as the gate.
        .env("GLANCE_BACKGROUND", "1")
        .env("GLANCE_WAKE_TRACE", "1")
        .env(glance_core::data_root::DATA_DIR_ENV, &data_root)
        .env("GLANCE_HOVER_DELAY_MS", "100")
        .env("GLANCE_DEEP_DORMANT_MS", "250")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn glance-app");
    let mut child = ChildGuard::new(child);
    let stderr = child.child.stderr.take().expect("stderr pipe");
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let all_lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&lines);
    let all_sink = Arc::clone(&all_lines);
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if line.contains("GLANCE_WAKE_TRACE")
                && let Ok(mut guard) = sink.lock()
            {
                guard.push(line);
            } else if let Ok(mut guard) = all_sink.lock()
                && guard.len() < 100
            {
                guard.push(line);
            }
        }
    });

    let bounds = CGDisplayBounds(CGMainDisplayID());
    let width = bounds.size.width;
    let height = bounds.size.height;
    assert!(width > 0.0 && height > 0.0, "primary display bounds");
    let outside = (width * 0.5, height * 0.5);
    let inside = (width * 0.5, 5.0);

    std::thread::sleep(Duration::from_millis(1500));
    if let Ok(Some(status)) = child.child.try_wait() {
        panic!("glance-app {bin} exited before the trials: {status:?}");
    }
    eprintln!("wake_live: app pid={} bin={bin}", child.child.id());
    warp(outside.0, outside.1);

    for trial in 0..trials {
        warp(outside.0, outside.1);
        std::thread::sleep(Duration::from_millis(500));
        warp(inside.0, inside.1);
        // Hover delay 100 ms + grow spring 360 ms + one frame of margin.
        std::thread::sleep(Duration::from_millis(780));
        if trial % 20 == 19 {
            eprintln!("wake_live: {} trials", trial + 1);
        }
    }
    std::thread::sleep(Duration::from_millis(300));
    drop(child);
    drop(reader.join());
    // Explicit restore proof; the guard also does this on any earlier panic.
    // `CGWarpMouseCursorPosition` snaps to the nearest device point, so a fractional trackpad
    // position can differ by less than one point. That is the OS limit, not a test coordinate.
    const CURSOR_RESTORE_TOLERANCE_POINTS: f64 = 1.0;
    drop(cursor);
    let restored = cursor_position();
    let dx = (restored.x - original.x).abs();
    let dy = (restored.y - original.y).abs();
    assert!(
        dx < CURSOR_RESTORE_TOLERANCE_POINTS && dy < CURSOR_RESTORE_TOLERANCE_POINTS,
        "wake_live must restore the original cursor within one point: original=({:.2},{:.2}) restored=({:.2},{:.2}) delta=({dx:.2},{dy:.2})",
        original.x,
        original.y,
        restored.x,
        restored.y,
    );
    eprintln!(
        "WAKE_LIVE_CURSOR original=({:.2},{:.2}) restored=({:.2},{:.2}) delta=({dx:.2},{dy:.2}) within_one_point=true",
        original.x, original.y, restored.x, restored.y
    );

    // The real-pointer latency assertions need the child's global mouse monitor to receive the
    // synthetic HID events. Some automation hosts (or TCC contexts) deliver warps but drop the
    // events; the cursor-restore contract can still be exercised without pretending the latency
    // sample ran.
    if std::env::var_os("GLANCE_LIVE_WAKE_CURSOR_ONLY").is_some() {
        eprintln!(
            "WAKE_LIVE_TRACE skipped: GLANCE_LIVE_WAKE_CURSOR_ONLY=1; cursor restore contract verified"
        );
        return;
    }

    let lines = lines.lock().expect("trace lines");
    if lines.is_empty() {
        eprintln!(
            "wake_live: app stderr:\n{}",
            all_lines.lock().expect("stderr").join("\n")
        );
    }
    let mut content_ms = Vec::new();
    let mut first_frame_ms = Vec::new();
    let mut settled_ms = Vec::new();
    let mut deep = 0usize;
    let mut origins: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for (index, line) in lines.iter().enumerate() {
        let Some(sample) = parse_trace(line) else {
            continue;
        };
        *origins.entry(sample.origin.clone()).or_default() += 1;
        if index < 3 {
            eprintln!("wake_live sample: {line}");
        }
        if sample.origin != "deep_dormant" {
            continue;
        }
        deep += 1;
        if let Some(first_frame) = sample.first_frame {
            first_frame_ms.push((first_frame - sample.enter) * 1000.0);
        }
        if let Some(content) = sample.content {
            content_ms.push((content - sample.enter) * 1000.0);
        }
        if let Some(settled) = sample.settled {
            settled_ms.push((settled - sample.enter) * 1000.0);
        }
    }

    content_ms.sort_by(f64::total_cmp);
    first_frame_ms.sort_by(f64::total_cmp);
    settled_ms.sort_by(f64::total_cmp);
    let p50_content = percentile(&content_ms, 50.0);
    let p95_content = percentile(&content_ms, 95.0);
    let p50_settled = percentile(&settled_ms, 50.0);
    let p95_settled = percentile(&settled_ms, 95.0);
    let p95_first = percentile(&first_frame_ms, 95.0);
    eprintln!(
        "WAKE_LIVE_OK trials={} deep={} origins={origins:?} content_p50_ms={p50_content:.1} \
         content_p95_ms={p95_content:.1} first_frame_p95_ms={p95_first:.1} \
         settled_p50_ms={p50_settled:.1} settled_p95_ms={p95_settled:.1}",
        content_ms.len(),
        deep,
    );

    assert!(
        deep >= trials * 9 / 10,
        "only {deep} deep-dormant wakes recorded out of {trials}"
    );
    assert!(
        content_ms.len() >= trials * 9 / 10,
        "only {} wakes reached content",
        content_ms.len()
    );
    assert!(
        p95_content <= 350.0,
        "p95 enter→content {p95_content:.1} ms is not materially better than the v1.1 ~400 ms gate"
    );
    assert!(
        p95_content >= 90.0,
        "p95 enter→content {p95_content:.1} ms is below the configured 100 ms hover delay; \
         the harness likely measured a non-wake"
    );
}
