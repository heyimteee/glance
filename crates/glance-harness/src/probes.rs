//! Live probes and pacing/dormant/compact/media-time threads moved out of the shipped
//! app (#124). Each driver is spawned only by the harness host hooks; none is reachable
//! from the release binary.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use glance_app::host::HostContext;
use glance_core::machine::NotchTab;
use glance_core::media::{MediaCommand, PlaybackState};
use glance_core::platform::PlatformEvent;
use glance_ui::notch_shell::NotchShellState;
use rune::{AppHandle, OverlayHandle};

/// Reads the newest product wake-trace sample (dispatch → first grow frame) from the overlay.
///
/// The release gate uses this for its advisory `GATE_REVEAL_LATENCY` line; it is also the
/// headless-friendly alternative to a real cursor warp for a synthetic hover. This is a
/// read-only observer: `update_if(.., false)` runs the read on the UI thread without drawing,
/// so polling it inside the latency window does not add frames to the measurement (#152).
pub(crate) fn latest_wake_sample(
    overlay: &OverlayHandle<NotchShellState>,
) -> Option<glance_core::wake::WakeSample> {
    let slot = Arc::new(Mutex::new(None));
    let out = Arc::clone(&slot);
    overlay.update_if(move |state, _tx| {
        if let Some(latest) = state.wake_trace().latest()
            && let Ok(mut guard) = out.lock()
        {
            *guard = Some(*latest);
        }
        false
    });
    std::thread::sleep(Duration::from_millis(6));
    slot.lock().ok().and_then(|guard| *guard)
}

pub(crate) fn latency_percentile(mut samples: Vec<f64>, p: f64) -> f64 {
    if samples.is_empty() {
        return f64::NAN;
    }
    samples.sort_by(f64::total_cmp);
    let rank = (p / 100.0 * (samples.len() - 1) as f64).round() as usize;
    samples[rank.min(samples.len() - 1)]
}

/// `GLANCE_PACING_PROBE=1` measures the grow's present cadence with the retained surface and
/// after the product's 3 s GPU release. Synthetic events only; no cursor, keys, media or
/// passive-edge monitor. Diagnostic; no product path uses it.
pub(crate) fn spawn_pacing_probe(
    overlay: OverlayHandle<NotchShellState>,
    app_handle: AppHandle<()>,
) {
    let trials: usize = std::env::var("GLANCE_PACING_PROBE_TRIALS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(12);
    let hover_delay_secs = std::env::var("GLANCE_HOVER_DELAY_MS")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(100.0)
        / 1000.0;
    if let Err(err) = std::thread::Builder::new()
    .name("glance-pacing-probe".into())
    .spawn(move || {
        let dispatch = |event: PlatformEvent| {
            overlay.update(move |state, tx| {
                let _ = state.dispatch(event, tx);
            });
        };
        let collapse = || {
            dispatch(PlatformEvent::EscapePressed);
            dispatch(PlatformEvent::PointerLeftNotch);
        };
        let measure = || -> Option<(Vec<f64>, f64)> {
            let baseline_window = overlay.window_number();
            let baseline_presents = overlay.surface_stats().totals.presents;
            let mut last_window = baseline_window;
            let mut last_presents = baseline_presents;
            let mut times = Vec::new();
            eprintln!(
                "PACING_PROBE_DISPATCH window={baseline_window:?} presents={baseline_presents}"
            );
            let start = Instant::now();
            dispatch(PlatformEvent::PointerEnteredNotch);
            while start.elapsed() < Duration::from_millis(900) {
                let stats = overlay.surface_stats();
                let window = overlay.window_number();
                if window != last_window {
                    last_window = window;
                    last_presents = stats.totals.presents;
                }
                if stats.totals.presents != last_presents {
                    times.push(start.elapsed().as_secs_f64());
                    last_presents = stats.totals.presents;
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            collapse();
            std::thread::sleep(Duration::from_millis(300));
            let cutoff = hover_delay_secs * 0.9;
            let grow: Vec<f64> = times.into_iter().filter(|at| *at >= cutoff).collect();
            let first = *grow.first()?;
            let last = *grow.last()?;
            Some((grow, last - first))
        };

        std::thread::sleep(Duration::from_millis(1500));
        dispatch(PlatformEvent::MediaPlaybackCleared);
        collapse();
        std::thread::sleep(Duration::from_millis(350));

        let mut warm_intervals = Vec::new();
        let mut warm_presents = Vec::new();
        for trial in 0..trials {
            collapse();
            std::thread::sleep(Duration::from_millis(1000));
            let Some((grow, span)) = measure() else {
                eprintln!("PACING_PROBE phase=warm trial={trial} no_presents");
                continue;
            };
            let intervals: Vec<f64> =
                grow.windows(2).map(|pair| (pair[1] - pair[0]) * 1000.0).collect();
            let max_gap = intervals.iter().copied().fold(0.0, f64::max);
            let long_gaps = intervals.iter().filter(|gap| **gap > 12.0).count();
            println!(
                "PACING_PROBE phase=warm trial={trial} presents={} span_ms={:.2} fps={:.1} p50_ms={:.2} p95_ms={:.2} long_gaps={long_gaps} max_gap_ms={max_gap:.2}",
                grow.len(),
                span * 1000.0,
                (grow.len().saturating_sub(1)) as f64 / span.max(1e-9),
                latency_percentile(intervals.clone(), 50.0),
                latency_percentile(intervals.clone(), 95.0),
            );
            warm_intervals.extend(intervals);
            warm_presents.push(grow.len());
        }

        let mut release_intervals = Vec::new();
        let mut release_presents = Vec::new();
        let mut release_parked = 0;
        for trial in 0..trials {
            collapse();
            let wait = Instant::now();
            while wait.elapsed() < Duration::from_secs(5) && overlay.window_number().is_some() {
                std::thread::sleep(Duration::from_millis(10));
            }
            if overlay.window_number().is_none() {
                release_parked += 1;
            }
            let Some((grow, span)) = measure() else {
                eprintln!("PACING_PROBE phase=release trial={trial} no_presents");
                continue;
            };
            let intervals: Vec<f64> =
                grow.windows(2).map(|pair| (pair[1] - pair[0]) * 1000.0).collect();
            let max_gap = intervals.iter().copied().fold(0.0, f64::max);
            let long_gaps = intervals.iter().filter(|gap| **gap > 12.0).count();
            println!(
                "PACING_PROBE phase=release trial={trial} presents={} span_ms={:.2} fps={:.1} p50_ms={:.2} p95_ms={:.2} long_gaps={long_gaps} max_gap_ms={max_gap:.2}",
                grow.len(),
                span * 1000.0,
                (grow.len().saturating_sub(1)) as f64 / span.max(1e-9),
                latency_percentile(intervals.clone(), 50.0),
                latency_percentile(intervals.clone(), 95.0),
            );
            release_intervals.extend(intervals);
            release_presents.push(grow.len());
        }

        let p50 = |values: &[usize]| {
            if values.is_empty() {
                return f64::NAN;
            }
            let mut sorted = values.to_vec();
            sorted.sort_unstable();
            sorted[sorted.len() / 2] as f64
        };
        println!(
            "PACING_PROBE_SUMMARY warm_trials={} warm_p50_interval_ms={:.2} warm_p95_interval_ms={:.2} warm_presents_p50={:.0} release_trials={} release_p50_interval_ms={:.2} release_p95_interval_ms={:.2} release_presents_p50={:.0} release_parked={release_parked}/{trials}",
            warm_presents.len(),
            latency_percentile(warm_intervals.clone(), 50.0),
            latency_percentile(warm_intervals, 95.0),
            p50(&warm_presents),
            release_presents.len(),
            latency_percentile(release_intervals.clone(), 50.0),
            latency_percentile(release_intervals, 95.0),
            p50(&release_presents),
        );
        app_handle.quit();
    })
{
    eprintln!("failed to spawn pacing probe: {err}");
}
}

/// `GLANCE_WAKE_AUTOPILOT=<n>` runs `n` real deep-dormant wake cycles for live diagnostics.
///
/// It drives the same pointer state events the passive monitor emits, so the real overlay
/// surface is prewarmed, shown and parked each time; `GLANCE_WAKE_TRACE=1` prints one line per
/// settled wake. Intended for QA on a GUI session, never for normal runs.
pub(crate) fn wake_autopilot_trials() -> Option<usize> {
    std::env::var("GLANCE_WAKE_AUTOPILOT")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|n| *n > 0)
}

pub(crate) fn spawn_wake_autopilot(
    overlay: OverlayHandle<NotchShellState>,
    app_handle: AppHandle<()>,
    trials: usize,
) {
    if let Err(err) = std::thread::Builder::new()
        .name("glance-wake-autopilot".into())
        .spawn(move || {
            let warm = std::env::var_os("GLANCE_WAKE_AUTOPILOT_WARM").is_some();
            std::thread::sleep(Duration::from_millis(1000));
            for trial in 0..trials {
                // Park whatever the last cycle left, then clear the deliberate-dismissal
                // latch with a real leave before entering the wake band again.
                let force_deep = !warm;
                overlay.update(move |state, tx| {
                    let _ = state.dispatch(PlatformEvent::PointerLeftNotch, tx);
                    if force_deep {
                        let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
                    }
                });
                std::thread::sleep(Duration::from_millis(if warm { 450 } else { 700 }));
                overlay.update(|state, tx| {
                    let _ = state.dispatch(PlatformEvent::PointerLeftNotch, tx);
                });
                std::thread::sleep(Duration::from_millis(100));
                overlay.update(|state, tx| {
                    let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
                });
                // Hover delay + grow spring + one frame of margin.
                std::thread::sleep(Duration::from_millis(800));
                if let Some(snapshot) = procwatch::snapshot() {
                    eprintln!(
                        "GLANCE_WAKE_AUTOPILOT_MEM trial={} expanded_mb={:.2}",
                        trial + 1,
                        snapshot.footprint as f64 / 1_048_576.0
                    );
                }
                overlay.update(|state, tx| {
                    let _ = state.dispatch(PlatformEvent::PointerLeftNotch, tx);
                });
                std::thread::sleep(Duration::from_millis(700));
                if trial % 20 == 19 {
                    eprintln!("GLANCE_WAKE_AUTOPILOT progress={}", trial + 1);
                }
            }
            eprintln!("GLANCE_WAKE_AUTOPILOT_DONE trials={trials}");
            app_handle.quit();
        })
    {
        eprintln!("glance: failed to spawn wake autopilot: {err}");
    }
}

/// Optional live macOS probe (`GLANCE_DORMANT_PROBE=1`) verifying WarmDormant footprint,
/// zero idle drawable callbacks, sub-5 ms WarmDormant reveal, DeepDormant Metal parking
/// (`window_number == None` & `surface_description == None`), idle CPU %, and clean unpark.
pub(crate) fn spawn_dormant_probe(
    overlay: OverlayHandle<NotchShellState>,
    app_handle: AppHandle<()>,
) {
    if let Err(err) = std::thread::Builder::new()
    .name("glance-dormant-probe".into())
    .spawn(move || {
        let mb = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);

        // 1. Settle startup WarmDormant (past Apple Metal driver's launch cache init),
        //    then sample a clean 2.0s steady-state idle window.
        std::thread::sleep(Duration::from_millis(3000));
        let s_init0 = overlay.surface_stats();
        let m_init0 = glance_macos::memory::current_process_metrics().unwrap_or_default();
        let t_init0 = Instant::now();
        std::thread::sleep(Duration::from_millis(2000));
        let dt_init = t_init0.elapsed().as_secs_f64();
        let s_init1 = overlay.surface_stats();
        let m_init1 = glance_macos::memory::current_process_metrics().unwrap_or_default();
        let init_cpu_pct =
            ((m_init1.cpu_seconds - m_init0.cpu_seconds).max(0.0) / dt_init) * 100.0;
        println!(
            "PROBE warm_dormant_initial footprint_mb={:.2} resident_mb={:.2} cpu_pct={:.4} presents_delta={} redraws_delta={} turns_delta={} wakes_delta={} pacing={} window_number={:?}",
            mb(m_init1.phys_footprint_bytes),
            mb(m_init1.resident_bytes),
            init_cpu_pct,
            s_init1
                .totals
                .presents
                .saturating_sub(s_init0.totals.presents),
            s_init1
                .totals
                .redraws
                .saturating_sub(s_init0.totals.redraws),
            s_init1.totals.turns.saturating_sub(s_init0.totals.turns),
            s_init1.totals.wakes.saturating_sub(s_init0.totals.wakes),
            s_init1.pacing,
            overlay.window_number(),
        );

        // 2. First expand (warms CoreText fonts & layout once), settle 2.5s, measure ExpandedNotch.
        let cold_presents = overlay.surface_stats().totals.presents;
        let cold_start = Instant::now();
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
        });
        let mut cold_reveal_ms = -1.0;
        while cold_start.elapsed() < Duration::from_secs(2) {
            if overlay.surface_stats().totals.presents > cold_presents {
                cold_reveal_ms = cold_start.elapsed().as_secs_f64() * 1000.0;
                break;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        std::thread::sleep(Duration::from_millis(2500));
        let expanded_m = glance_macos::memory::current_process_metrics().unwrap_or_default();
        let expanded_procwatch = procwatch::snapshot()
            .map(|s| s.footprint as f64 / (1024.0 * 1024.0))
            .unwrap_or(-1.0);
        println!(
            "PROBE expanded footprint_mb={:.2} procwatch_mb={expanded_procwatch:.2} \
             cold_first_reveal_ms={:.3} window_number={:?}",
            mb(expanded_m.phys_footprint_bytes),
            cold_reveal_ms,
            overlay.window_number(),
        );

        // 3. Collapse into post-close WarmDormant, allow Metal driver purge threads to settle,
        //    then sample a clean 2.5s steady-state idle window.
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
        });
        std::thread::sleep(Duration::from_millis(3000));
        let s0 = overlay.surface_stats();
        let m0 = glance_macos::memory::current_process_metrics().unwrap_or_default();
        let t0 = Instant::now();
        std::thread::sleep(Duration::from_millis(2500));
        let dt = t0.elapsed().as_secs_f64();
        let s1 = overlay.surface_stats();
        let m1 = glance_macos::memory::current_process_metrics().unwrap_or_default();
        let warm_cpu_pct = ((m1.cpu_seconds - m0.cpu_seconds).max(0.0) / dt) * 100.0;
        let warm_presents_delta = s1.totals.presents.saturating_sub(s0.totals.presents);
        let warm_redraws_delta = s1.totals.redraws.saturating_sub(s0.totals.redraws);
        let warm_turns_delta = s1.totals.turns.saturating_sub(s0.totals.turns);
        let warm_wakes_delta = s1.totals.wakes.saturating_sub(s0.totals.wakes);
        let warm_win = overlay.window_number();
        println!(
            "PROBE warm_dormant footprint_mb={:.2} resident_mb={:.2} cpu_pct={:.4} presents_delta={} redraws_delta={} turns_delta={} wakes_delta={} pacing={} window_number={:?} surface={:?}",
            mb(m1.phys_footprint_bytes),
            mb(m1.resident_bytes),
            warm_cpu_pct,
            warm_presents_delta,
            warm_redraws_delta,
            warm_turns_delta,
            warm_wakes_delta,
            s1.pacing,
            warm_win,
            overlay.surface_description(),
        );

        // 4. Measure WarmDormant -> ExpandedNotch reveal latency (retained surface + warm fonts).
        let before = overlay.surface_stats().totals;
        let reveal_start = Instant::now();
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
        });
        let mut redraw_ms = -1.0;
        let mut present_ms = -1.0;
        while reveal_start.elapsed() < Duration::from_secs(2) {
            let now_totals = overlay.surface_stats().totals;
            if redraw_ms < 0.0 && now_totals.redraws > before.redraws {
                redraw_ms = reveal_start.elapsed().as_secs_f64() * 1000.0;
            }
            if now_totals.presents > before.presents {
                present_ms = reveal_start.elapsed().as_secs_f64() * 1000.0;
                break;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        println!(
            "PROBE warm_reveal redraw_ms={:.3} present_ms={:.3} window_number={:?}",
            redraw_ms,
            present_ms,
            overlay.window_number(),
        );

        // 5. Collapse back to WarmDormant, then wait for DeepDormant timeout to park Metal.
        std::thread::sleep(Duration::from_millis(200));
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
        });
        let wait_start = Instant::now();
        while wait_start.elapsed() < Duration::from_secs(15) {
            if overlay.window_number().is_none() && overlay.surface_description().is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        // Allow XNU / Metal teardown to settle, then sample 2.5s steady-state idle DeepDormant.
        std::thread::sleep(Duration::from_millis(1500));
        let ds0 = overlay.surface_stats();
        let dm0 = glance_macos::memory::current_process_metrics().unwrap_or_default();
        let dt0 = Instant::now();
        std::thread::sleep(Duration::from_millis(2500));
        let ddt = dt0.elapsed().as_secs_f64();
        let ds1 = overlay.surface_stats();
        let dm1 = glance_macos::memory::current_process_metrics().unwrap_or_default();
        let deep_cpu_pct = ((dm1.cpu_seconds - dm0.cpu_seconds).max(0.0) / ddt) * 100.0;
        println!(
            "PROBE deep_dormant footprint_mb={:.2} peak_mb={:.2} resident_mb={:.2} cpu_pct={:.4} turns_delta={} wakes_delta={} pacing={} window_number={:?} surface={:?}",
            mb(dm1.phys_footprint_bytes),
            mb(dm1.footprint_peak_bytes),
            mb(dm1.resident_bytes),
            deep_cpu_pct,
            ds1.totals.turns.saturating_sub(ds0.totals.turns),
            ds1.totals.wakes.saturating_sub(ds0.totals.wakes),
            ds1.pacing,
            overlay.window_number(),
            overlay.surface_description(),
        );

        // 6. Wake from DeepDormant via DragEnteredNotch and confirm clean Metal unpark.
        let wake_start = Instant::now();
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::DragEnteredNotch, tx);
        });
        let mut deep_wake_ms = -1.0;
        while wake_start.elapsed() < Duration::from_secs(3) {
            if overlay.window_number().is_some() && overlay.surface_description().is_some() {
                deep_wake_ms = wake_start.elapsed().as_secs_f64() * 1000.0;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        println!(
            "PROBE deep_wake latency_ms={:.3} window_number={:?} surface={:?}",
            deep_wake_ms,
            overlay.window_number(),
            overlay.surface_description(),
        );

        std::thread::sleep(Duration::from_millis(150));
        app_handle.quit();
    })
{
    eprintln!("failed to spawn dormant probe thread: {err}");
}
}

/// Live proof for ticket #54 (`GLANCE_COMPACT_LIVE_PROBE=1`) on real playback.
///
/// Play any track (Apple Music, Spotify or a browser) and leave Glance in its compact pill.
/// Once the native left wing is attached with all three bars animating, the probe measures a
/// five-second idle window and prints every left-wing contract value: no Rune Metal presents,
/// at most one app wake per displayed second, the synth running in the window server, and the
/// settled footprint. It never sends play/pause/next and never touches another app.
pub(crate) fn spawn_compact_live_probe(overlay: OverlayHandle<NotchShellState>) {
    if let Err(err) = std::thread::Builder::new()
    .name("glance-compact-live-probe".into())
    .spawn(move || {
        let mb = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
        let stats = || glance_macos::media_time::media_time_overlay_stats();
        let snap = || procwatch::snapshot().unwrap_or_default();

        println!(
            "COMPACT_LIVE_PROBE waiting=1 hint=\"play a track; the compact pill will attach the native left wing\""
        );
        let start = Instant::now();
        let mut ready = stats();
        while start.elapsed() < Duration::from_secs(120) {
            ready = stats();
            if ready.compact && ready.visible && ready.synth_animating == 3 {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        if !(ready.compact && ready.visible && ready.synth_animating == 3) {
            println!(
                "COMPACT_LIVE_PROBE result ok=false reason=no_compact_playback compact={} visible={} synth_bars={} waited_s={:.1}",
                ready.compact,
                ready.visible,
                ready.synth_animating,
                start.elapsed().as_secs_f64()
            );
            return;
        }
        println!(
            "COMPACT_LIVE_PROBE ready=1 wait_ms={:.0} elapsed_ms={} synth_bars={}",
            start.elapsed().as_secs_f64() * 1000.0,
            ready.last_elapsed_ms,
            ready.synth_animating
        );

        // Let the pill settle after attaching, then measure a clean idle window.
        std::thread::sleep(Duration::from_millis(1500));
        let s0 = overlay.surface_stats().totals;
        let n0 = stats();
        let p0 = snap();
        let measured = Instant::now();
        std::thread::sleep(Duration::from_secs(5));
        let seconds = measured.elapsed().as_secs_f64();
        let p1 = snap();
        let n1 = stats();
        let s1 = overlay.surface_stats().totals;

        let presents = s1.presents.saturating_sub(s0.presents);
        let redraws = s1.redraws.saturating_sub(s0.redraws);
        let wakes = s1.wakes.saturating_sub(s0.wakes);
        let updates = n1.updates.saturating_sub(n0.updates);
        let idle_cpu_pct = if seconds > 0.0 {
            ((p1.cpu_s - p0.cpu_s).max(0.0) / seconds) * 100.0
        } else {
            0.0
        };
        let elapsed_advanced = n1.last_elapsed_ms > n0.last_elapsed_ms;
        let footprint_mb = mb(p1.footprint);
        let peak_mb = mb(p1.footprint_peak);
        let ok = n1.compact
            && n1.visible
            && n1.synth_animating == 3
            && presents == 0
            && wakes <= seconds.ceil() as u64 + 2
            && updates >= (seconds.floor() as u64).saturating_sub(1)
            && elapsed_advanced;
        println!(
            "COMPACT_LIVE_PROBE result ok={ok} compact={} visible={} synth_bars={} updates={updates} elapsed_advanced={elapsed_advanced} presents={presents} redraws={redraws} wakes={wakes} seconds={seconds:.2} idle_cpu_pct={idle_cpu_pct:.4} footprint_mb={footprint_mb:.2} peak_mb={peak_mb:.2}",
            n1.compact, n1.visible, n1.synth_animating
        );
        println!(
            "COMPACT_LIVE_PROBE checks left_wing_presents={} wakes_per_second={:.2} idle_cpu_under_0_05={} compact_under_30mb={}",
            presents == 0,
            wakes as f64 / seconds.max(1e-9),
            idle_cpu_pct < 0.05,
            footprint_mb < 30.0
        );
    })
{
    eprintln!("failed to spawn compact live probe thread: {err}");
}
}

/// Hidden proof for ticket #154 (`GLANCE_COMPACT_TIME_PROBE=1`).
///
/// The app is launched by `vsessionctl` in the hidden tier with
/// `GLANCE_MEDIAREMOTE_ADAPTER_DIR` pointing at a stub adapter that reports a short track, then
/// (after `GLANCE_COMPACT_TIME_ADVANCE` exists) an hour-long one. The probe captures the native
/// compact time row at both durations, proves the pill stayed compact across the change, and
/// asserts the slash layer sits between the two values on one baseline, both geometrically and
/// in the captured pixels. It never touches the user's players, cursor or front app.
pub(crate) fn spawn_compact_time_probe(ctx: HostContext) {
    use std::path::PathBuf;
    let overlay = ctx.overlay();
    let app_handle = ctx.app_handle();

    if let Err(err) = std::thread::Builder::new()
    .name("glance-compact-time-probe".into())
    .spawn(move || {
        let stats = || glance_macos::media_time::media_time_overlay_stats();
        let out_dir = std::env::var_os("GLANCE_COMPACT_TIME_OUT")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("glance-compact-time-probe"));
        if let Err(err) = std::fs::create_dir_all(&out_dir) {
            println!("COMPACT_TIME_PROBE result ok=false reason=out_dir {err}");
            app_handle.quit();
            return;
        }
        let advance = std::env::var_os("GLANCE_COMPACT_TIME_ADVANCE").map(PathBuf::from);

        // The hidden session never receives a real CoreAudio start. Ask the product's
        // system-media supervisor for the same bounded now-playing probe a notch wake
        // sends; the stub adapter answers it.
        ctx.probe_media_now_playing();

        let wait_start = Instant::now();
        while wait_start.elapsed() < Duration::from_secs(30) {
            if stats().compact {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if !stats().compact {
            println!(
                "COMPACT_TIME_PROBE result ok=false reason=no_compact_pill compact={} visible={}",
                stats().compact,
                stats().visible
            );
            app_handle.quit();
            return;
        }

        let short_path = out_dir.join("compact-time-short.png");
        let long_path = out_dir.join("compact-time-long.png");
        let Some(short) = wait_for_compact_shot(
            &overlay,
            &short_path,
            "4:09",
            Duration::from_secs(20),
        ) else {
            println!("COMPACT_TIME_PROBE result ok=false reason=short_shot");
            app_handle.quit();
            return;
        };
        println!("{}", compact_shot_line("short", &short));

        // Flip the stub to the hour-long track only after the short capture is complete.
        if let Some(advance) = advance
            && let Err(err) = std::fs::write(&advance, b"long\n")
        {
            println!("COMPACT_TIME_PROBE result ok=false reason=advance_write {err}");
            app_handle.quit();
            return;
        }
        let Some(long) = wait_for_compact_shot(
            &overlay,
            &long_path,
            "1:00:09",
            Duration::from_secs(30),
        ) else {
            println!("COMPACT_TIME_PROBE result ok=false reason=long_shot");
            app_handle.quit();
            return;
        };
        println!("{}", compact_shot_line("long", &long));

        let (short_ok, short_reason) = compact_shot_check(&short);
        let (long_ok, long_reason) = compact_shot_check(&long);
        let stayed_compact = short.snapshot.compact && long.snapshot.compact;
        let ok = short_ok && long_ok && stayed_compact;
        let reason = [short_reason, long_reason]
            .into_iter()
            .filter(|reason| !reason.is_empty())
            .collect::<Vec<_>>()
            .join(";");
        println!(
            "COMPACT_TIME_PROBE result ok={ok} compact_short={} compact_long={} \
             short_duration={} long_duration={} short_font={:.2} long_font={:.2} \
             short_png={} long_png={} reason={reason}",
            short.snapshot.compact,
            long.snapshot.compact,
            short.snapshot.duration,
            long.snapshot.duration,
            short.snapshot.font_size,
            long.snapshot.font_size,
            short_path.display(),
            long_path.display(),
        );
        app_handle.quit();
    })
{
    eprintln!("failed to spawn compact time probe thread: {err}");
}
}

/// One native compact-row capture plus the ink boxes of its three text pieces.
struct CompactTimeProbeShot {
    snapshot: glance_macos::media_time::MediaTimeOverlaySnapshot,
    view_size: [f32; 2],
    elapsed_ink: Option<[u32; 4]>,
    slash_ink: Option<[u32; 4]>,
    duration_ink: Option<[u32; 4]>,
    /// Ink box of the elapsed label's first `':'` cell only (digit-contextual colon check).
    elapsed_colon_ink: Option<[u32; 4]>,
    /// Ink box of the duration label's first `':'` cell only.
    duration_colon_ink: Option<[u32; 4]>,
}

/// Captures and ink-analyses the native compact row on the AppKit main thread.
fn compact_time_probe_shot(
    overlay: &OverlayHandle<NotchShellState>,
    path: &std::path::Path,
) -> Option<CompactTimeProbeShot> {
    let slot = Arc::new(Mutex::new(None));
    let write = Arc::clone(&slot);
    let path = path.to_path_buf();
    overlay.update_if(move |_state, _tx| {
        let snapshot = glance_macos::media_time::media_time_overlay_snapshot();
        let view = glance_macos::media_time::media_time_overlay_frame();
        let captured = glance_macos::media_time::capture_media_time_overlay_png(
            path.to_str().unwrap_or_default(),
        );
        let rgba = glance_macos::media_time::capture_media_time_overlay_rgba();
        let shot = match (snapshot, view, captured, rgba) {
            (Some(snapshot), Some(view), true, Some(rgba)) => {
                let view_size = [view.size.width as f32, view.size.height as f32];
                let elapsed_ink = compact_probe_ink(&rgba, view_size, snapshot.elapsed_frame);
                let slash_ink = compact_probe_ink(&rgba, view_size, snapshot.slash_frame);
                let duration_ink = compact_probe_ink(&rgba, view_size, snapshot.duration_frame);
                // Colon-only ink: clip each label to its first ':' cell (elapsed glyph slots
                // are right-aligned in the reserved box; the live duration layer is
                // left-aligned) so the probe can compare the two colon centres directly.
                let elapsed_colon_ink = compact_first_colon_cell(
                    &snapshot.elapsed,
                    snapshot.font_size,
                    snapshot.elapsed_frame,
                    true,
                )
                .and_then(|range| {
                    compact_probe_ink_in_x_range(&rgba, view_size, snapshot.elapsed_frame, range)
                });
                let duration_colon_ink = compact_first_colon_cell(
                    &snapshot.duration,
                    snapshot.font_size,
                    snapshot.duration_frame,
                    false,
                )
                .and_then(|range| {
                    compact_probe_ink_in_x_range(&rgba, view_size, snapshot.duration_frame, range)
                });
                Some(CompactTimeProbeShot {
                    snapshot,
                    view_size,
                    elapsed_ink,
                    slash_ink,
                    duration_ink,
                    elapsed_colon_ink,
                    duration_colon_ink,
                })
            }
            _ => None,
        };
        if let Ok(mut guard) = write.lock() {
            *guard = shot;
        }
        false
    });
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(1) {
        if let Ok(guard) = slot.lock()
            && let Some(shot) = guard.as_ref()
        {
            return Some(CompactTimeProbeShot {
                snapshot: shot.snapshot.clone(),
                view_size: shot.view_size,
                elapsed_ink: shot.elapsed_ink,
                slash_ink: shot.slash_ink,
                duration_ink: shot.duration_ink,
                elapsed_colon_ink: shot.elapsed_colon_ink,
                duration_colon_ink: shot.duration_colon_ink,
            });
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    None
}

/// Waits for a compact capture whose duration label already matches and whose ink check passes.
fn wait_for_compact_shot(
    overlay: &OverlayHandle<NotchShellState>,
    path: &std::path::Path,
    duration: &str,
    timeout: Duration,
) -> Option<CompactTimeProbeShot> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(shot) = compact_time_probe_shot(overlay, path)
            && shot.snapshot.duration == duration
        {
            let (ok, _) = compact_shot_check(&shot);
            if ok {
                return Some(shot);
            }
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    // Keep the last matching frame for diagnostics even if the pixel check never settled.
    compact_time_probe_shot(overlay, path).filter(|shot| shot.snapshot.duration == duration)
}

/// First `':'` cell of one compact label, in view points, via the core advance model.
fn compact_first_colon_cell(
    text: &str,
    font_size: f32,
    frame: [f32; 4],
    right_aligned: bool,
) -> Option<(f32, f32)> {
    glance_core::media_time::compact_first_colon_cell(
        text,
        font_size,
        frame[0],
        frame[2],
        right_aligned,
    )
}

/// Ink box `[x0, y0, x1, y1]` inside one native layer box, in captured pixels.
fn compact_probe_ink(
    rgba: &(u32, u32, Vec<u8>),
    view_size: [f32; 2],
    frame: [f32; 4],
) -> Option<[u32; 4]> {
    compact_probe_ink_in_x_range(rgba, view_size, frame, (frame[0], frame[0] + frame[2]))
}

/// Ink box inside one native layer box, clipped horizontally to `x_range` (view points).
/// Used to isolate a label's first `':'` cell from its digits.
fn compact_probe_ink_in_x_range(
    rgba: &(u32, u32, Vec<u8>),
    view_size: [f32; 2],
    frame: [f32; 4],
    x_range: (f32, f32),
) -> Option<[u32; 4]> {
    let (width, height, data) = rgba;
    let (width, height) = (*width, *height);
    if data.len() < width as usize * height as usize * 4 {
        return None;
    }
    let scale = width as f32 / view_size[0].max(1.0);
    let x0 = (x_range.0.max(frame[0]) * scale).floor().max(0.0) as u32;
    let x1 = ((x_range.1.min(frame[0] + frame[2])) * scale)
        .ceil()
        .min(width as f32) as u32;
    if x1 <= x0 {
        return None;
    }
    let top = view_size[1] - frame[1] - frame[3];
    let y0 = (top * scale).floor().max(0.0) as u32;
    let y1 = ((top + frame[3]) * scale).ceil().min(height as f32) as u32;
    let mut bbox: Option<[u32; 4]> = None;
    for y in y0..y1 {
        for x in x0..x1 {
            let offset = (y as usize * width as usize + x as usize) * 4;
            let pixel = &data[offset..offset + 4];
            let ink = pixel[3] > 16 && pixel[0].max(pixel[1]).max(pixel[2]) > 8;
            if !ink {
                continue;
            }
            bbox = Some(match bbox {
                None => [x, y, x, y],
                Some([ax, ay, bx, by]) => [ax.min(x), ay.min(y), bx.max(x), by.max(y)],
            });
        }
    }
    bbox
}

/// The #154 rule, checked in layer geometry and in the captured pixels.
fn compact_shot_check(shot: &CompactTimeProbeShot) -> (bool, String) {
    let snapshot = &shot.snapshot;
    let mut failures: Vec<String> = Vec::new();
    if !snapshot.visible || snapshot.hidden || !snapshot.compact {
        failures.push(String::from("pill_not_native_compact"));
    }
    if snapshot.slash_hidden {
        failures.push(String::from("slash_hidden"));
    }
    if snapshot.slash_string != "/" {
        failures.push(format!("slash_string={:?}", snapshot.slash_string));
    }
    let elapsed = snapshot.elapsed_frame;
    let slash = snapshot.slash_frame;
    let duration = snapshot.duration_frame;
    if slash[0] < elapsed[0] + elapsed[2] - 0.01 {
        failures.push(String::from("slash_before_elapsed_end"));
    }
    if slash[0] + slash[2] > duration[0] + 0.01 {
        failures.push(String::from("slash_after_duration_start"));
    }
    if (slash[1] - duration[1]).abs() > 0.01 || (slash[3] - duration[3]).abs() > 0.01 {
        failures.push(String::from("slash_off_baseline"));
    }
    let (Some(elapsed_ink), Some(slash_ink), Some(duration_ink)) =
        (shot.elapsed_ink, shot.slash_ink, shot.duration_ink)
    else {
        failures.push(String::from("missing_ink"));
        return (false, failures.join(","));
    };
    if elapsed_ink[2] >= slash_ink[0] {
        failures.push(String::from("ink_slash_not_after_elapsed"));
    }
    if slash_ink[2] >= duration_ink[0] {
        failures.push(String::from("ink_slash_after_duration"));
    }
    let overlap = |a: [u32; 4], b: [u32; 4]| a[1] <= b[3] && b[1] <= a[3];
    if !overlap(slash_ink, elapsed_ink) || !overlap(slash_ink, duration_ink) {
        failures.push(String::from("ink_second_line"));
    }
    let top_delta = elapsed_ink[1].abs_diff(duration_ink[1]);
    let bottom_delta = elapsed_ink[3].abs_diff(duration_ink[3]);
    if top_delta > 1 || bottom_delta > 1 {
        failures.push(format!(
            "ink_vertical_misaligned(top={top_delta},bottom={bottom_delta})"
        ));
    }
    // Colon-only centres: the whole-label boxes above are digit-dominated, so a mis-elevated
    // elapsed ':' (the pre-fix capture sat 1.5 px below the duration ':') passed them. Compare
    // the first-colon cells' own ink centres within 1.0 px (doubled-centre delta <= 2).
    if snapshot.elapsed.contains(':') && snapshot.duration.contains(':') {
        match (shot.elapsed_colon_ink, shot.duration_colon_ink) {
            (Some(elapsed_colon), Some(duration_colon)) => {
                let centre2_delta = (elapsed_colon[1] + elapsed_colon[3])
                    .abs_diff(duration_colon[1] + duration_colon[3]);
                if centre2_delta > 2 {
                    failures.push(format!(
                        "ink_colon_vertical_misaligned(centre2_delta={centre2_delta})"
                    ));
                }
            }
            _ => failures.push(String::from("missing_colon_ink")),
        }
    }
    (failures.is_empty(), failures.join(","))
}

fn compact_shot_line(label: &str, shot: &CompactTimeProbeShot) -> String {
    let snapshot = &shot.snapshot;
    format!(
        "COMPACT_TIME_PROBE shot={label} compact={} visible={} duration={} elapsed={} \
     font={:.2} view={:?} elapsed_frame={:?} slash_frame={:?} duration_frame={:?} \
     elapsed_ink={:?} slash_ink={:?} duration_ink={:?} \
     elapsed_colon_ink={:?} duration_colon_ink={:?}",
        snapshot.compact,
        snapshot.visible,
        snapshot.duration,
        snapshot.elapsed,
        snapshot.font_size,
        shot.view_size,
        snapshot.elapsed_frame,
        snapshot.slash_frame,
        snapshot.duration_frame,
        shot.elapsed_ink,
        shot.slash_ink,
        shot.duration_ink,
        shot.elapsed_colon_ink,
        shot.duration_colon_ink,
    )
}

/// Targeted live probe for ticket #30 (`GLANCE_MEDIA_TIME_PROBE=1`).
///
/// Expands the Home media card with a deterministic playing track, then measures for 20 s:
/// native 1 Hz label accuracy, expanded footprint/peak, Rune presents/redraws (must stay flat),
/// pause/seek resync, tab-switch/collapse hide, and FD stability. Never runs the release gate.
pub(crate) fn spawn_media_time_probe(
    overlay: OverlayHandle<NotchShellState>,
    app_handle: AppHandle<()>,
) {
    if let Err(err) = std::thread::Builder::new()
    .name("glance-media-time-probe".into())
    .spawn(move || {
        let mb = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
        let stats = || glance_macos::media_time::media_time_overlay_stats();
        let snap = || procwatch::snapshot().unwrap_or_default();

        // Settle startup past Metal shader-cache init and any lazy media-monitor pages, then
        // clear any host full-screen state so the expanded media card is the only draw.
        std::thread::sleep(Duration::from_millis(10_000));
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::FullscreenStateChanged(Vec::new()), tx);
        });

        overlay.update(|state, tx| {
            let now = tx.clock();
            let mut track = crate::scenes::sample_playing_track();
            track.receipt_at(now, 0.0);
            let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(track), tx);
            let _ = state.dispatch(PlatformEvent::ToggleNotch, tx);
            let _ = state.dispatch(PlatformEvent::SelectTab(NotchTab::Home), tx);
        });

        let ready_start = Instant::now();
        while ready_start.elapsed() < Duration::from_secs(4) {
            let s = stats();
            if s.installed && s.visible {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let ready = stats();
        println!(
            "MEDIA_TIME_PROBE ready installed={} visible={} ready_ms={:.1} updates={}",
            ready.installed,
            ready.visible,
            ready_start.elapsed().as_secs_f64() * 1000.0,
            ready.updates
        );
        if !(ready.installed && ready.visible) {
            println!("MEDIA_TIME_PROBE failed=no_native_layer");
            app_handle.quit();
            return;
        }
        println!(
            "MEDIA_TIME_PROBE native_placement row_top={:.2} parent_height={:.2} flipped={} actual_y={:.2} expected_y={:.2} matches={}",
            ready.row_top,
            ready.parent_height,
            ready.parent_flipped,
            ready.view_frame_y,
            ready.expected_view_y,
            (ready.view_frame_y - ready.expected_view_y).abs() < 0.5,
        );

        // Let the mount spring and first paint settle, then take the expanded baseline.
        std::thread::sleep(Duration::from_millis(2000));
        let base_snap = snap();
        let base_stats = overlay.surface_stats().totals;
        let baseline_mb = mb(base_snap.footprint);
        let fds_before = i64::from(base_snap.fds);

        let mut max_footprint = base_snap.footprint;
        let mut max_delta_ms = 0i64;
        let mut updates_seen = stats().updates;
        let mut first_elapsed_ms: Option<(u64, Instant)> = None;
        let mut last_elapsed_ms = 0u64;
        let started = Instant::now();
        let mut next_snap = Instant::now();
        while started.elapsed() < Duration::from_secs(20) {
            let s = stats();
            if s.updates != updates_seen {
                updates_seen = s.updates;
                if s.last_elapsed_ms != last_elapsed_ms {
                    last_elapsed_ms = s.last_elapsed_ms;
                    let host = Instant::now();
                    let (first_elapsed, first_host) =
                        *first_elapsed_ms.get_or_insert((s.last_elapsed_ms, host));
                    let expected_ms = i64::try_from(first_elapsed)
                        .unwrap_or_default()
                        + i64::try_from(host.duration_since(first_host).as_millis())
                            .unwrap_or_default();
                    let error = (expected_ms - i64::try_from(s.last_elapsed_ms).unwrap_or_default())
                        .abs();
                    max_delta_ms = max_delta_ms.max(error);
                }
            }
            if Instant::now() >= next_snap {
                next_snap = Instant::now() + Duration::from_millis(50);
                max_footprint = max_footprint.max(snap().footprint);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let end_stats = overlay.surface_stats().totals;
        let playing_stats = stats();
        let presents_delta = end_stats.presents.saturating_sub(base_stats.presents);
        let redraws_delta = end_stats.redraws.saturating_sub(base_stats.redraws);
        let wakes_delta = end_stats.wakes.saturating_sub(base_stats.wakes);
        let expanded_max_mb = mb(max_footprint);
        let expanded_delta_mb = expanded_max_mb - baseline_mb;

        // Pause the same track: one frozen native frame, then zero updates and zero presents
        // once the card's static rebuild and spring settle.
        overlay.update(|state, tx| {
            let now = tx.clock();
            let mut track = crate::scenes::sample_playing_track();
            track.playback_state = PlaybackState::Paused;
            track.playback_rate = 0.0;
            track.position_secs = 92.0;
            track.receipt_at(now, 0.0);
            let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(track), tx);
        });
        std::thread::sleep(Duration::from_secs(1));
        let paused_updates = stats().updates;
        let pause_presents = overlay.surface_stats().totals.presents;
        std::thread::sleep(Duration::from_millis(1500));
        let pause_idle_updates = stats().updates.saturating_sub(paused_updates);
        let pause_presents_delta = overlay
            .surface_stats()
            .totals
            .presents
            .saturating_sub(pause_presents);

        // Seek while paused resyncs the label immediately (2:00 of a 4:03 track).
        overlay.update(|state, tx| {
            let _ = state.dispatch(
                PlatformEvent::MediaTransport {
                    command: MediaCommand::Seek {
                        position_secs: 120.0,
                    },
                    now_secs: tx.clock(),
                },
                tx,
            );
        });
        std::thread::sleep(Duration::from_millis(300));
        let seek_stats = stats();

        // Tab switch hides the layer and stops native updates.
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf), tx);
        });
        std::thread::sleep(Duration::from_millis(300));
        let shelf_stats = stats();
        let shelf_updates = shelf_stats.updates;
        std::thread::sleep(Duration::from_secs(1));
        let shelf_idle_updates = stats().updates.saturating_sub(shelf_updates);

        // Back to Home shows it again, then collapse hides it for good.
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::SelectTab(NotchTab::Home), tx);
        });
        std::thread::sleep(Duration::from_millis(300));
        let home_stats = stats();
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
        });
        std::thread::sleep(Duration::from_secs(3));
        let collapsed_stats = stats();
        let collapsed_updates = collapsed_stats.updates;
        let collapsed_presents = overlay.surface_stats().totals.presents;
        std::thread::sleep(Duration::from_secs(2));
        let collapsed_idle_updates = stats().updates.saturating_sub(collapsed_updates);
        let collapsed_presents_delta = overlay
            .surface_stats()
            .totals
            .presents
            .saturating_sub(collapsed_presents);
        let final_snap = snap();
        let fds_after = i64::from(final_snap.fds);

        let elapsed_ok = max_delta_ms <= 250;
        let memory_ok = expanded_max_mb <= 46.0 && expanded_delta_mb <= 8.0;
        let presents_ok = presents_delta <= 2;
        let updates_ok = playing_stats.updates.saturating_sub(ready.updates) >= 18;
        let lifecycle_ok = playing_stats.visible
            && pause_idle_updates == 0
            && pause_presents_delta <= 2
            && !shelf_stats.visible
            && shelf_idle_updates == 0
            && home_stats.visible
            && !collapsed_stats.visible
            && collapsed_idle_updates == 0
            && collapsed_presents_delta <= 2;
        let seek_ok = seek_stats.visible
            && seek_stats.last_elapsed_ms == 120_000
            && seek_stats
                .last_progress_bp
                .abs_diff(4938)
                < 5;
        let fd_ok = fds_after <= fds_before;

        println!(
            "MEDIA_TIME_PROBE result elapsed_err_ms={max_delta_ms} expanded_mb={expanded_max_mb:.2} baseline_mb={baseline_mb:.2} delta_mb={expanded_delta_mb:+.2} presents={presents_delta} redraws={redraws_delta} wakes={wakes_delta} updates={} pause_updates={pause_idle_updates} pause_presents={pause_presents_delta} shelf_visible={} shelf_updates={shelf_idle_updates} home_visible={} collapsed_visible={} collapsed_updates={collapsed_idle_updates} collapsed_presents={collapsed_presents_delta} seek_elapsed={:?} seek={:?} fds_before={fds_before} fds_after={fds_after} ok={}",
            playing_stats.updates.saturating_sub(ready.updates),
            shelf_stats.visible,
            home_stats.visible,
            collapsed_stats.visible,
            seek_stats.last_elapsed_ms,
            seek_stats.visible,
            elapsed_ok && memory_ok && presents_ok && updates_ok && lifecycle_ok && seek_ok && fd_ok,
        );
        println!(
            "MEDIA_TIME_PROBE checks elapsed={elapsed_ok} memory={memory_ok} presents={presents_ok} updates={updates_ok} lifecycle={lifecycle_ok} seek={seek_ok} fds={fd_ok}"
        );

        std::thread::sleep(Duration::from_millis(150));
        app_handle.quit();
    })
{
    eprintln!("failed to spawn media time probe thread: {err}");
}
}
