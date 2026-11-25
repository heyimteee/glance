//! Live macOS wake harness: 100 real pointer entries into the top-edge wake band.
//!
//! Gated by `GLANCE_LIVE_WAKE=1` because it moves the real cursor and runs for about two
//! minutes. The app under test is the same debug binary the headless e2e suite uses, launched
//! with `GLANCE_WAKE_TRACE=1`; each settled wake prints one `GLANCE_WAKE_TRACE` line.
//!
//!   GLANCE_LIVE_WAKE=1 cargo test -p glance-app --test wake_live -- --nocapture
//!
//! The harness leaves the cursor where it started and kills only its own child process.

#![cfg(target_os = "macos")]

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{CGDisplayBounds, CGMainDisplayID, CGWarpMouseCursorPosition};

const DEFAULT_TRIALS: usize = 100;

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let rank = (p / 100.0 * (sorted.len() - 1) as f64).round() as usize;
    sorted[rank.min(sorted.len() - 1)]
}

fn warp(x: f64, y: f64) {
    CGWarpMouseCursorPosition(CGPoint { x, y });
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
    // The shared warm target directory is used by other worktrees; a concurrent `cargo build`
    // can replace the top-level `debug/glance-app` mid-run. `GLANCE_LIVE_BIN` lets the caller
    // copy this worktree's unit artifact to a private path first.
    let bin = std::env::var("GLANCE_LIVE_BIN")
        .unwrap_or_else(|_| env!("CARGO_BIN_EXE_glance-app").to_string());
    let mut child = Command::new(&bin)
        .env("GLANCE_WAKE_TRACE", "1")
        .env("GLANCE_HOVER_DELAY_MS", "100")
        .env("GLANCE_DEEP_DORMANT_MS", "250")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn glance-app");
    let stderr = child.stderr.take().expect("stderr pipe");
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
    if let Ok(Some(status)) = child.try_wait() {
        panic!("glance-app {bin} exited before the trials: {status:?}");
    }
    eprintln!("wake_live: app pid={} bin={bin}", child.id());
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
    drop(child.kill());
    drop(child.wait());
    drop(reader.join());
    warp(outside.0, outside.1);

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
