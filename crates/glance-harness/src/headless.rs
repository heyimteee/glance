//! macOS headless, Settings-gate, soak and QA drivers moved out of the shipped app
//! (#123/#124). This module is compiled only for the dev harness binary; the released
//! `glance-app` binary links none of it.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use glance_app::host::{
    CommandDelivery, HostContext, HostHooks, HostOptions, SettingsSlot, close_open_settings,
    settings_displayed_mb, settings_status, settings_visible,
};
use glance_core::background::{BackgroundMode, HoverPasteStageEvidence};
use glance_core::calendar::{CalendarAuthStatus, DAYS_PER_WEEK};
use glance_core::focus::FocusSnapshot;
use glance_core::machine::NotchTab;
use glance_core::media::MediaIdentity;
use glance_core::platform::{PlatformCommand, PlatformEvent, SettingsTab, TrayAction};
use glance_core::settings::SettingsKeyTrigger;
use glance_core::telemetry::{
    GATE_PEAK_CAPTURE_MB, GATE_PEAK_SAMPLE_MS, GATE_SETTLE_MIN_MS, GATE_SETTLE_STEP_MS, GateMode,
    PeakSample, ReleaseGateMetrics, SettleSample, StagePeak, StageSettlement, artwork_rgba_bytes,
    shelf_thumbnail_bytes,
};
use glance_ui::notch_shell::NotchShellState;
use rune::OverlayHandle;

use crate::probes::{latency_percentile, latest_wake_sample};
use crate::scenes::{
    SCENE_NOW_UTC, sample_amber_artwork, sample_calendar_scene_for_week, sample_horizon_artwork,
    sample_paused_track, sample_playing_track, sample_populated_shelf_scene, sample_soak_artwork,
    sample_soak_shelf_scene,
};

static FORWARDED_KEY_REQUESTS: AtomicU64 = AtomicU64::new(0);
static SUPPRESSED_KEY_REQUESTS: AtomicU64 = AtomicU64::new(0);
static FORWARDED_PASTE_SHORTCUTS: AtomicU64 = AtomicU64::new(0);
static SUPPRESSED_PASTE_SHORTCUTS: AtomicU64 = AtomicU64::new(0);

#[cfg(target_os = "macos")]
static SHADOW_WINDOW_LEVEL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
#[cfg(target_os = "macos")]
static SHADOW_MODE_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Publishes the resolved shadow below-wallpaper level for window configuration hooks.
#[cfg(target_os = "macos")]
pub(crate) fn set_shadow_window_level(level: i32) {
    SHADOW_WINDOW_LEVEL.store(level, Ordering::SeqCst);
    SHADOW_MODE_ACTIVE.store(true, Ordering::SeqCst);
}

/// Applies the shadow window policy to the live overlay window (main queue), when active.
#[cfg(target_os = "macos")]
fn configure_shadow_overlay(ctx: &HostContext) {
    if !SHADOW_MODE_ACTIVE.load(Ordering::SeqCst) {
        return;
    }
    let Some(window_number) = ctx.overlay().window_number() else {
        return;
    };
    let level = SHADOW_WINDOW_LEVEL.load(Ordering::SeqCst);
    glance_macos::settings_window::qa_schedule_main(move || {
        if !glance_macos::shadow_host::configure_shadow_window_by_number(Some(window_number), level)
        {
            eprintln!("shadow.window_unconfigured window_number={window_number}");
        }
    });
}

fn harness_active(name: &str) -> bool {
    std::env::args().any(|arg| arg == format!("--glance-harness={name}"))
}

fn harness_name() -> Option<String> {
    std::env::args().find_map(|arg| {
        arg.strip_prefix("--glance-harness=")
            .filter(|name| !name.is_empty())
            .map(str::to_string)
    })
}

fn pacing_probe_enabled() -> bool {
    harness_active("pacing") && std::env::var_os("GLANCE_PACING_PROBE").is_some()
}

fn background_mode_from_env() -> BackgroundMode {
    let qa_background = std::env::args().any(|arg| arg == "--settings-qa-background");
    BackgroundMode::from_signals(
        std::env::var_os("GLANCE_BACKGROUND").is_some() || qa_background,
        (harness_active("release-gate")
            && (std::env::var_os("GLANCE_RELEASE_GATE").is_some()
                || std::env::var_os("GLANCE_GATE_MODE").is_some()))
            || (harness_active("soak") && std::env::var_os("GLANCE_SOAK").is_some()),
    )
}

fn enforce_harness_data_isolation(name: &str) {
    let configured =
        std::env::var_os(glance_core::data_root::DATA_DIR_ENV).filter(|value| !value.is_empty());
    if configured.is_none() {
        eprintln!(
            "glance: refusing to run harness {name}: {} is unset; harnesses need a fresh \
             temporary data root",
            glance_core::data_root::DATA_DIR_ENV
        );
        std::process::exit(64);
    }
    match glance_core::data_root::DataRoot::resolve() {
        Ok(root) if !root.is_production() => {
            eprintln!(
                "glance: harness {name} data_root={} isolated=true",
                root.root().display()
            );
        }
        Ok(root) => {
            eprintln!(
                "glance: refusing to run harness {name} against the production data root {}",
                root.root().display()
            );
            std::process::exit(64);
        }
        Err(err) => {
            eprintln!("glance: refusing to run harness {name}: {err}");
            std::process::exit(64);
        }
    }
}

fn gate_peer_bundle() -> String {
    std::env::var("GLANCE_GATE_PEER_BUNDLE")
        .unwrap_or_else(|_| String::from("com.heyimteee.glance.dev.peer"))
}

fn unix_ms_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn gate_heap_bytes() -> u64 {
    glance_core::alloc_gate::gated_heap_live_bytes().unwrap_or_else(|| {
        glance_macos::memory::malloc_zone_samples()
            .default_zone
            .size_in_use
    })
}

fn open_settings_menu_on_main(ctx: &HostContext, timeout: Duration) -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    let ctx = ctx.clone();
    glance_macos::settings_window::qa_schedule_main(move || {
        let _sent = tx.send(ctx.open_settings_menu());
    });
    rx.recv_timeout(timeout).unwrap_or(false)
}

fn parse_settings_qa_tab() -> Option<SettingsTab> {
    let state = std::env::args()
        .position(|arg| arg == "--settings-qa-state")
        .and_then(|index| std::env::args().nth(index + 1))?;
    Some(if state.contains("-focus-") {
        if state.contains("primary-memory") {
            SettingsTab::MemoryAndPerformance
        } else {
            SettingsTab::General
        }
    } else if state.starts_with("evidence-memory") {
        SettingsTab::MemoryAndPerformance
    } else {
        match state.split('-').nth(1).unwrap_or("general") {
            "media" => SettingsTab::MediaAndCalendar,
            "memory" => SettingsTab::MemoryAndPerformance,
            _ => SettingsTab::General,
        }
    })
}

fn parse_settings_qa_appearance() -> Option<bool> {
    let index = std::env::args().position(|arg| arg == "--settings-qa-appearance")?;
    let value = std::env::args().nth(index + 1)?;
    Some(value == "dark")
}

fn parse_env_ms(name: &str) -> Option<Duration> {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .map(Duration::from_millis)
}

struct HarnessHooks;

impl HostHooks for HarnessHooks {
    fn scenes(&self) -> &'static [glance_app::host::SceneFixture] {
        crate::scenes::scene_table()
    }

    fn on_start(&self) {
        if harness_active("release-gate") && std::env::var_os("GLANCE_RELEASE_GATE").is_some() {
            spawn_startup_peak_sampler();
        }
    }

    fn on_overlay_attached(&self, ctx: HostContext) {
        #[cfg(target_os = "macos")]
        configure_shadow_overlay(&ctx);
        if std::env::args().any(|arg| arg == "--open-settings") {
            spawn_open_settings(ctx.clone());
        }
        if harness_active("real-input") {
            spawn_real_input(ctx.clone());
        }
        if harness_active("gate-settings") {
            spawn_gate_settings_harness(ctx.clone());
        }
        if harness_active("close-memory") {
            spawn_close_memory_harness(ctx.clone());
        }
        if harness_active("shell-probe") {
            spawn_shell_probe(ctx.clone());
        }
        if harness_active("focus-ab") {
            spawn_focus_ab_harness(ctx.clone());
        }
        if harness_active("cold-open") {
            spawn_cold_open(ctx.clone());
        }
        if harness_active("settings-soak") {
            spawn_settings_soak(ctx.clone());
        }
        if harness_active("settings-qa") {
            spawn_settings_qa(ctx);
        }
    }

    fn on_started(&self, ctx: HostContext) {
        #[cfg(target_os = "macos")]
        configure_shadow_overlay(&ctx);
        crate::live_e2e::maybe_spawn(&ctx.overlay(), ctx.app_handle());
        if harness_active("release-gate") && std::env::var_os("GLANCE_RELEASE_GATE").is_some() {
            spawn_release_gate(ctx);
        } else if harness_active("soak") && std::env::var_os("GLANCE_SOAK").is_some() {
            spawn_soak(ctx);
        } else if pacing_probe_enabled() {
            crate::probes::spawn_pacing_probe(ctx.overlay(), ctx.app_handle());
        } else if harness_active("compact-live")
            && std::env::var_os("GLANCE_COMPACT_LIVE_PROBE").is_some()
        {
            crate::probes::spawn_compact_live_probe(ctx.overlay());
        } else if harness_active("compact-time")
            && std::env::var_os("GLANCE_COMPACT_TIME_PROBE").is_some()
        {
            crate::probes::spawn_compact_time_probe(ctx);
        } else if harness_active("media-time")
            && std::env::var_os("GLANCE_MEDIA_TIME_PROBE").is_some()
        {
            crate::probes::spawn_media_time_probe(ctx.overlay(), ctx.app_handle());
        } else if harness_active("dormant") && std::env::var_os("GLANCE_DORMANT_PROBE").is_some() {
            crate::probes::spawn_dormant_probe(ctx.overlay(), ctx.app_handle());
        } else if harness_active("wake-autopilot")
            && let Some(trials) = crate::probes::wake_autopilot_trials()
        {
            crate::probes::spawn_wake_autopilot(ctx.overlay(), ctx.app_handle(), trials);
        }
    }

    fn record_command(&self, command: &PlatformCommand, delivery: CommandDelivery) {
        crate::live_e2e::record_action(command);
        match delivery {
            CommandDelivery::SuppressedPasteShortcut => {
                SUPPRESSED_PASTE_SHORTCUTS.fetch_add(1, Ordering::Relaxed);
            }
            CommandDelivery::SuppressedKeyRequest => {
                SUPPRESSED_KEY_REQUESTS.fetch_add(1, Ordering::Relaxed);
            }
            CommandDelivery::Forwarded => {
                if matches!(command, PlatformCommand::RequestOverlayKeys) {
                    FORWARDED_KEY_REQUESTS.fetch_add(1, Ordering::Relaxed);
                }
                if matches!(
                    command,
                    PlatformCommand::SetShelfPasteShortcut { enabled: true }
                ) {
                    FORWARDED_PASTE_SHORTCUTS.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    fn defer_quit(&self) -> bool {
        crate::live_e2e::defer_quit()
    }
}

pub(crate) fn run() {
    if let Some(name) = harness_name() {
        enforce_harness_data_isolation(&name);
    }
    let live_e2e = std::env::var_os("GLANCE_LIVE_E2E").is_some();
    let quiet_probe = pacing_probe_enabled() || live_e2e;
    let bottom_left_settings = harness_active("release-gate")
        || harness_active("settings-soak")
        || harness_active("cold-open")
        || harness_active("gate-settings")
        || harness_active("harness")
        || harness_active("close-memory")
        || std::env::var_os("GLANCE_SETTINGS_QA_DIR").is_some()
        || std::env::var_os("GLANCE_RELEASE_GATE").is_some()
        || std::env::var_os("GLANCE_GATE_MODE").is_some();
    let options = HostOptions {
        background: background_mode_from_env(),
        quiet_probe,
        quiet_services: live_e2e,
        live_edge_monitor: std::env::var("GLANCE_LIVE_EDGE_MONITOR").ok().as_deref() == Some("1"),
        host_label: harness_name(),
        bottom_left_settings,
        native_settings_panel: std::env::var("GLANCE_NATIVE_SETTINGS").ok().as_deref() == Some("1"),
        settings_open_tab: parse_settings_qa_tab(),
        appearance_dark: parse_settings_qa_appearance(),
        deep_dormant_timeout: parse_env_ms("GLANCE_DEEP_DORMANT_MS"),
        hover_delay: parse_env_ms("GLANCE_HOVER_DELAY_MS"),
        hooks: Some(Arc::new(HarnessHooks)),
    };
    glance_app::run_with(options);
}

/// Sanitised host label for the release-gate baseline evidence (`unknown` when unavailable).
///
/// The gate is the only caller; the one-shot `hostname` process is reaped before sampling and
/// never runs in the product path.
fn gate_host_label() -> String {
    std::process::Command::new("hostname")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .map(|name| {
            name.chars()
                .map(|ch| {
                    if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                        ch
                    } else {
                        '_'
                    }
                })
                .collect()
        })
        .unwrap_or_else(|| String::from("unknown"))
}

/// Wall-clock epoch milliseconds for gate evidence lines (cross-reference with
/// `Glance.log` timestamps in the settled-window diagnosis).
fn gate_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// Captures focus evidence on the Rune UI (AppKit main) thread and waits briefly for it.
///
/// The gate itself runs on a worker thread, where AppKit's key-window/active reads are not
/// valid. One queued update per checkpoint keeps the read on the main thread without a new
/// timer, thread, or idle wake in the product. The closure returns `false`: reading focus
/// changes nothing the view reads, so `update_if` runs it without drawing or refreshing the
/// overlay. A read-only observer must not present a frame inside the settled measurement
/// window (#152): that frame allocates a full Metal frame and its driver pool is still
/// resident at the 14 s/16 s plateau.
fn capture_focus_on_ui_thread(overlay: &OverlayHandle<NotchShellState>) -> Option<FocusSnapshot> {
    let presents_before = overlay.surface_stats().totals.presents;
    let slot = Arc::new(Mutex::new(None::<FocusSnapshot>));
    let write = Arc::clone(&slot);
    overlay.update_if(move |_state, _tx| {
        if let Ok(mut guard) = write.lock() {
            *guard = Some(glance_macos::focus::capture_focus_snapshot());
        }
        false
    });
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(1) {
        if let Ok(guard) = slot.lock()
            && let Some(snapshot) = guard.as_ref()
        {
            let snapshot = snapshot.clone();
            drop(guard);
            let presents_after = overlay.surface_stats().totals.presents;
            if presents_after != presents_before {
                println!(
                    "GATE_FOCUS_PRESENT epoch_ms={} presents_before={presents_before} presents_after={presents_after} presents_delta={} changed=true",
                    gate_epoch_ms(),
                    presents_after.saturating_sub(presents_before),
                );
            }
            return Some(snapshot);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    None
}

fn gate_key_label(key_window: Option<u32>) -> String {
    key_window.map_or_else(|| String::from("none"), |number| number.to_string())
}

/// Records `GATE_FOCUS`/`GATE_CURSOR` before and after every programmatic gate stage.
///
/// A stage boundary is the previous checkpoint's after-state; the first is captured when the
/// gate starts. Any frontmost-app, key-window, cursor, or activation change fails the run, and
/// Glance being active at any checkpoint is itself a violation.
struct GateFocusProbe {
    capture: Box<dyn Fn() -> Option<FocusSnapshot> + Send>,
    last: FocusSnapshot,
    stages: u32,
    failures: u32,
}

impl GateFocusProbe {
    fn new(capture: Box<dyn Fn() -> Option<FocusSnapshot> + Send>) -> Self {
        let mut probe = Self {
            capture,
            last: FocusSnapshot::default(),
            stages: 0,
            failures: 0,
        };
        match (probe.capture)() {
            Some(snapshot) => {
                let active_ok = !snapshot.glance_active;
                println!(
                    "GATE_FOCUS stage=start frontmost={} key={} active={} unchanged={active_ok}",
                    snapshot.frontmost_label(),
                    gate_key_label(snapshot.key_window),
                    snapshot.glance_active
                );
                println!(
                    "GATE_CURSOR stage=start position={} unchanged=true",
                    snapshot.cursor_label()
                );
                if !active_ok {
                    probe.failures = probe.failures.saturating_add(1);
                    glance_app::host::request_exit_failure();
                }
                probe.last = snapshot;
            }
            None => {
                println!("GATE_FOCUS stage=start capture=timeout unchanged=false");
                println!("GATE_CURSOR stage=start capture=timeout unchanged=false");
                probe.failures = probe.failures.saturating_add(1);
                glance_app::host::request_exit_failure();
            }
        }
        probe
    }

    fn check(&mut self, stage: &str) {
        let before = self.last.clone();
        let Some(after) = (self.capture)() else {
            println!("GATE_FOCUS stage={stage} capture=timeout unchanged=false");
            println!("GATE_CURSOR stage={stage} capture=timeout unchanged=false");
            self.failures = self.failures.saturating_add(1);
            glance_app::host::request_exit_failure();
            return;
        };
        self.stages = self.stages.saturating_add(1);
        let change = after.changed_from(&before);
        let focus_unchanged = !change.frontmost_app && !change.key_window && !after.glance_active;
        let cursor_unchanged = !change.cursor;
        let unchanged = focus_unchanged && cursor_unchanged;
        println!(
            "GATE_FOCUS stage={stage} frontmost_before={} key_before={} frontmost_after={} key_after={} active={} unchanged={focus_unchanged}",
            before.frontmost_label(),
            gate_key_label(before.key_window),
            after.frontmost_label(),
            gate_key_label(after.key_window),
            after.glance_active,
        );
        println!(
            "GATE_CURSOR stage={stage} before={} after={} unchanged={cursor_unchanged}",
            before.cursor_label(),
            after.cursor_label(),
        );
        if !unchanged {
            self.failures = self.failures.saturating_add(1);
            glance_app::host::request_exit_failure();
        }
        self.last = after;
    }

    fn unchanged(&self) -> bool {
        self.failures == 0
    }

    fn finish(&self) {
        println!(
            "GATE_FOCUS_SUMMARY unchanged={} stages={} failures={}",
            self.unchanged(),
            self.stages,
            self.failures
        );
    }
}

/// Samples `procwatch` footprint every [`GATE_PEAK_SAMPLE_MS`] for one stage transition and
/// prints the advisory `GATE_PEAK` line once the stage's settled plateau is known.
///
/// The sampler also prints `GATE_PEAK_ALERT` at the first sample above its pre-transition
/// baseline + [`GATE_PEAK_CAPTURE_MB`]; the outer script runs `/usr/bin/footprint --pid` at that
/// moment so the transient has a category breakdown, not just a number.
struct StagePeakSampler {
    stop: Arc<AtomicBool>,
    samples: Arc<Mutex<Vec<PeakSample>>>,
    stage: String,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl StagePeakSampler {
    fn start(stage: impl Into<String>) -> Self {
        let stage = stage.into();
        let stop = Arc::new(AtomicBool::new(false));
        let samples = Arc::new(Mutex::new(Vec::new()));
        let baseline_mb = procwatch::usage()
            .footprint
            .map_or(0.0, |bytes| bytes as f64 / (1024.0 * 1024.0));
        let threshold_mb = baseline_mb + GATE_PEAK_CAPTURE_MB;
        let thread_stage = stage.clone();
        let thread_stop = Arc::clone(&stop);
        let thread_samples = Arc::clone(&samples);
        let handle = std::thread::Builder::new()
        .name("glance-stage-peak".into())
        .spawn(move || {
            let started = Instant::now();
            let mut alerted = false;
            while !thread_stop.load(Ordering::Relaxed) {
                let elapsed_ms = started.elapsed().as_millis() as u64;
                let footprint_mb = procwatch::usage()
                    .footprint
                    .map_or(0.0, |bytes| bytes as f64 / (1024.0 * 1024.0));
                if !alerted && footprint_mb > threshold_mb {
                    alerted = true;
                    println!(
                        "GATE_PEAK_ALERT stage={thread_stage} t_ms={elapsed_ms} footprint_mb={footprint_mb:.2} threshold_mb={threshold_mb:.2} baseline_mb={baseline_mb:.2}"
                    );
                }
                if let Ok(mut samples) = thread_samples.lock() {
                    samples.push(PeakSample {
                        elapsed_ms,
                        footprint_mb,
                    });
                }
                std::thread::sleep(Duration::from_millis(GATE_PEAK_SAMPLE_MS));
            }
        })
        .ok();
        Self {
            stop,
            samples,
            stage,
            handle,
        }
    }

    /// Stops the sampler, computes the transient against `settled_mb`, and prints `GATE_PEAK`.
    fn finish(self, settled_mb: f64) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle {
            drop(handle.join());
        }
        let samples = self
            .samples
            .lock()
            .map(|samples| samples.clone())
            .unwrap_or_default();
        let peak = StagePeak::from_samples(&samples, settled_mb);
        println!("{}", peak.gate_line(&self.stage));
    }
}

/// Reports the one-time startup transient separately from interaction stages: the first Metal
/// device/pipeline/surface pool is paid once at launch and must never be read as compact or
/// expanded retention.
fn spawn_startup_peak_sampler() {
    if let Err(err) = std::thread::Builder::new()
    .name("glance-startup-peak".into())
    .spawn(|| {
        let window = Duration::from_millis(6200);
        let started = Instant::now();
        let mut samples = Vec::new();
        while started.elapsed() < window {
            if let Some(footprint) = procwatch::usage().footprint {
                samples.push(PeakSample {
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    footprint_mb: footprint as f64 / (1024.0 * 1024.0),
                });
            }
            std::thread::sleep(Duration::from_millis(GATE_PEAK_SAMPLE_MS));
        }
        let settled_mb = samples
            .last()
            .map_or(0.0, |sample| sample.footprint_mb);
        let peak = StagePeak::from_samples(&samples, settled_mb);
        println!(
            "GATE_STARTUP_PEAK peak_mb={:.2} t_peak_ms={} settled_mb={:.2} transient_mb={:.2} window_ms={} samples={} advisory=true",
            peak.peak_mb,
            peak.t_peak_ms,
            peak.settled_mb,
            peak.transient_mb,
            window.as_millis(),
            peak.samples,
        );
    })
{
    eprintln!("failed to spawn startup peak sampler: {err}");
}
}

/// Long-session allocator soak (#64): env-gated `GLANCE_SOAK=1` run that replays the user's
/// hover/tab/calendar/media/Settings pattern for a bounded duration and prints one
/// `SOAK_CYCLE` line per cycle with the process footprint and live `malloc_zone_statistics`.
///
/// Advisory evidence only: it never asserts a ceiling and never runs together with the release
/// gate. Background mode is implied, so no stage takes the keyboard or moves the cursor, and
/// the overlay is collapsed for the last few seconds of every cycle so #63's GPU release runs.
fn spawn_soak(ctx: HostContext) {
    let overlay = ctx.overlay();
    let app_handle = ctx.app_handle();
    let settings_slot = ctx.settings_slot();
    let thread_app = app_handle.clone();
    if let Err(err) = std::thread::Builder::new()
    .name("glance-soak".into())
    .spawn(move || {
        let minutes = std::env::var("GLANCE_SOAK_MINUTES")
            .ok()
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(20.0)
            .clamp(1.0, 180.0);
        let cycle_ms = std::env::var("GLANCE_SOAK_CYCLE_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(24_000)
            .clamp(5_000, 300_000);
        let parked_ms = std::env::var("GLANCE_SOAK_PARKED_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(10_000)
            .clamp(3_000, 120_000);
        let cycles = ((minutes * 60_000.0) / cycle_ms as f64).ceil().max(1.0) as u64;
        let pid = std::process::id();
        let mb = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
        let zone_mb = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);

        // Let the one-time startup pools (Metal, AppKit, shader cache) settle before cycle 0,
        // so the sweep measures interaction churn rather than launch transients.
        std::thread::sleep(Duration::from_secs(8));
        let started = Instant::now();
        println!(
            "SOAK_START pid={pid} minutes={minutes} cycle_ms={cycle_ms} cycles={cycles} allocator=system background=true"
        );

        let mut footprints = Vec::new();
        let mut prev_cpu = procwatch::snapshot().map_or(0.0, |snap| snap.cpu_s);
        let mut prev_t = Instant::now();

        for cycle in 0..cycles {
            let cycle_start = Instant::now();
            let use_hover = cycle % 2 == 0;

            // Hover-expand (even) / menu-bar toggle (odd), matching the user's reveal paths.
            overlay.update(move |state, tx| {
                let event = if use_hover {
                    PlatformEvent::PointerEnteredNotch
                } else {
                    PlatformEvent::ToggleNotch
                };
                let _ = state.dispatch(event, tx);
            });
            std::thread::sleep(Duration::from_millis(900));

            // Calendar: a new week snapshot on a week change (every third cycle, as a user
            // browsing weeks would), otherwise just a day selection that reuses the loaded
            // snapshot exactly like `SelectCalendarDay` does in the product.
            if std::env::var_os("GLANCE_SOAK_NO_CALENDAR").is_none() {
                let selected_day = (cycle as usize) % DAYS_PER_WEEK;
                let refresh = cycle == 0 || cycle % 3 == 0;
                overlay.update(move |state, tx| {
                    if refresh {
                        let week_offset = ((cycle / 3) % 2) as i32;
                        state.set_calendar_scene(
                            CalendarAuthStatus::Authorized,
                            Some(sample_calendar_scene_for_week(week_offset)),
                            SCENE_NOW_UTC,
                        );
                        state.set_calendar_selected_day_scene(selected_day);
                    } else {
                        let _ = state.dispatch(
                            PlatformEvent::SelectCalendarDay {
                                index: selected_day,
                            },
                            tx,
                        );
                    }
                    let _ = state.dispatch(PlatformEvent::SelectTab(NotchTab::Home), tx);
                });
                std::thread::sleep(Duration::from_millis(450));
            }

            // Now/Shelf tab switches. The Shelf scene is populated once and re-populated
            // every fifth cycle, not on every tab switch.
            if std::env::var_os("GLANCE_SOAK_NO_SHELF").is_none() {
                let refresh = cycle % 5 == 0;
                let (shelf_items, shelf_thumbs) = sample_soak_shelf_scene();
                overlay.update(move |state, tx| {
                    if refresh {
                        state.set_shelf_scene(shelf_items, shelf_thumbs);
                    }
                    let _ = state.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf), tx);
                });
                std::thread::sleep(Duration::from_millis(400));
            }
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::SelectTab(NotchTab::Home), tx);
            });
            std::thread::sleep(Duration::from_millis(300));

            // Media snapshot + a fresh 512x512 cover (alternating playing/paused).
            let playing = cycle % 2 == 0;
            let track = if playing {
                sample_playing_track()
            } else {
                sample_paused_track()
            };
            let artwork_owner = MediaIdentity::from_track(&track);
            overlay.update(move |state, tx| {
                let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(track), tx);
            });
            std::thread::sleep(Duration::from_millis(1000));
            if std::env::var_os("GLANCE_SOAK_NO_ARTWORK").is_none() && (cycle % 2 == 0 || cycle < 2)
            {
                let artwork = std::env::var("GLANCE_SOAK_ARTWORK")
                    .ok()
                    .and_then(|spec| {
                        let paths = spec.split(':').collect::<Vec<_>>();
                        let path = paths[(cycle as usize) % paths.len()];
                        let encoded = std::fs::read(path).ok()?;
                        glance_macos::artwork::decode_and_bound_artwork(&encoded).ok()
                    })
                    .or_else(|| sample_soak_artwork(176, cycle as u32 * 7));
                if let Some(artwork) = artwork {
                    overlay.update(move |state, tx| {
                        let _ = state.set_artwork(artwork_owner, artwork, tx);
                    });
                }
                std::thread::sleep(Duration::from_millis(450));
            }
            if cycle % 5 == 4 {
                overlay.update(|state, tx| {
                    let _ = state.dispatch(PlatformEvent::MediaPlaybackCleared, tx);
                });
                std::thread::sleep(Duration::from_millis(300));
            }

            // Settings open -> every pane -> close, every fifth cycle (a few times a session).
            let settings_every = std::env::var("GLANCE_SOAK_SETTINGS_EVERY")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(5)
                .clamp(1, 1000);
            if cycle % settings_every == 0 {
                overlay.update(|state, tx| {
                    let _ = state
                        .dispatch(PlatformEvent::TrayAction(TrayAction::OpenSettings), tx);
                });
                let open_start = Instant::now();
                while open_start.elapsed() < Duration::from_secs(2) {
                    if settings_status(&settings_slot).is_some_and(|status| status.is_ready()) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                std::thread::sleep(Duration::from_millis(900));
                for pane in 0..3usize {
                    overlay.update(move |_state, _tx| {
                        glance_macos::settings_window::qa_select_pane(pane);
                    });
                    std::thread::sleep(Duration::from_millis(450));
                }
                close_open_settings(&settings_slot);
                let close_start = Instant::now();
                while close_start.elapsed() < Duration::from_secs(4) {
                    if ctx.settings_host_closed()
                        && !settings_status(&settings_slot)
                            .is_some_and(|status| status.is_open())
                    {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                std::thread::sleep(Duration::from_millis(500));
            }

            // Collapse and hold parked long enough for #63's 3 s overlay-device release.
            overlay.update(move |state, tx| {
                let event = if use_hover {
                    PlatformEvent::PointerLeftNotch
                } else {
                    PlatformEvent::ToggleNotch
                };
                let _ = state.dispatch(event, tx);
            });
            let parked_ms = if cycle % 4 == 0 { parked_ms + 4_000 } else { parked_ms };
            std::thread::sleep(Duration::from_millis(parked_ms));

            let now = Instant::now();
            let snap = procwatch::snapshot().unwrap_or_default();
            let dt = now.duration_since(prev_t).as_secs_f64();
            let cpu_pct = if dt > 0.0 {
                ((snap.cpu_s - prev_cpu).max(0.0) / dt) * 100.0
            } else {
                0.0
            };
            prev_cpu = snap.cpu_s;
            prev_t = now;
            let zones = glance_macos::memory::malloc_zone_samples();
            let stats = overlay.surface_stats();
            let footprint_mb = mb(snap.footprint);
            footprints.push(footprint_mb);
            println!(
                "SOAK_CYCLE cycle={cycle} t_s={:.1} cycle_ms={} footprint_mb={footprint_mb:.2} peak_mb={:.2} cpu_pct={cpu_pct:.3} threads={} fds={} heap_mb={:.2} default_inuse_mb={:.2} default_alloc_mb={:.2} default_frag_pct={:.1} all_inuse_mb={:.2} all_alloc_mb={:.2} all_frag_pct={:.1} blocks={} presents={} wakes={} ov_win={:?}",
                started.elapsed().as_secs_f64(),
                cycle_start.elapsed().as_millis(),
                mb(snap.footprint_peak),
                snap.threads.len(),
                snap.fds,
                mb(gate_heap_bytes()),
                zone_mb(zones.default_zone.size_in_use),
                zone_mb(zones.default_zone.size_allocated),
                zones.default_zone.frag_pct(),
                zone_mb(zones.all_zones.size_in_use),
                zone_mb(zones.all_zones.size_allocated),
                zones.all_zones.frag_pct(),
                zones.all_zones.blocks_in_use,
                stats.totals.presents,
                stats.totals.wakes,
                overlay.window_number(),
            );

            // Pad the cycle to its nominal length so the sweep covers a fixed wall-clock span.
            let elapsed_ms = cycle_start.elapsed().as_millis() as u64;
            if elapsed_ms < cycle_ms {
                std::thread::sleep(Duration::from_millis(cycle_ms - elapsed_ms));
            }
        }

        // Final quiet settle: stop interacting and let #63's GPU release and the collapsed
        // overlay's malloc pressure relief finish, then take the acceptance reading.
        let final_ms = std::env::var("GLANCE_SOAK_FINAL_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(20_000)
            .clamp(5_000, 120_000);
        std::thread::sleep(Duration::from_millis(final_ms));
        let settled_snap = procwatch::snapshot().unwrap_or_default();
        let settled_zones = glance_macos::memory::malloc_zone_samples();
        let settled_mb = mb(settled_snap.footprint);
        println!(
            "SOAK_SETTLED settle_ms={final_ms} footprint_mb={settled_mb:.2} peak_mb={:.2} heap_mb={:.2} default_inuse_mb={:.2} default_alloc_mb={:.2} default_frag_pct={:.1} all_inuse_mb={:.2} all_alloc_mb={:.2} all_frag_pct={:.1} blocks={} ov_win={:?}",
            mb(settled_snap.footprint_peak),
            mb(gate_heap_bytes()),
            zone_mb(settled_zones.default_zone.size_in_use),
            zone_mb(settled_zones.default_zone.size_allocated),
            settled_zones.default_zone.frag_pct(),
            zone_mb(settled_zones.all_zones.size_in_use),
            zone_mb(settled_zones.all_zones.size_allocated),
            settled_zones.all_zones.frag_pct(),
            settled_zones.all_zones.blocks_in_use,
            overlay.window_number(),
        );

        let median = |values: &mut [f64]| -> f64 {
            if values.is_empty() {
                return 0.0;
            }
            values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            values[values.len() / 2]
        };
        let mut first = footprints.iter().take(5).copied().collect::<Vec<_>>();
        let first_mb = median(&mut first);
        let max_mb = footprints.iter().copied().fold(0.0, f64::max);
        let zones = glance_macos::memory::malloc_zone_samples();
        println!(
            "SOAK_DONE cycles={} seconds={:.1} first_mb={first_mb:.2} settled_mb={settled_mb:.2} drift_mb={:.2} max_mb={max_mb:.2} default_inuse_mb={:.2} default_alloc_mb={:.2} default_frag_pct={:.1} all_inuse_mb={:.2} all_alloc_mb={:.2} all_frag_pct={:.1}",
            footprints.len(),
            started.elapsed().as_secs_f64(),
            settled_mb - first_mb,
            zone_mb(zones.default_zone.size_in_use),
            zone_mb(zones.default_zone.size_allocated),
            zones.default_zone.frag_pct(),
            zone_mb(zones.all_zones.size_in_use),
            zone_mb(zones.all_zones.size_allocated),
            zones.all_zones.frag_pct(),
        );
        std::thread::sleep(Duration::from_millis(150));
        thread_app.quit();
    })
{
    eprintln!("failed to spawn malloc soak: {err}");
    app_handle.quit();
}
}

/// Automated Apple M4 v1.0.0 footprint, idle CPU, Settings GPU release, and 10-cycle churn
/// release-gate driver (`GLANCE_RELEASE_GATE=1`).
///
/// Prints machine-readable `GATE_STAGE` checkpoint lines (allowing an outer script to cross-check
/// with `/usr/bin/footprint --pid <pid>`) and exits non-zero if any hard v1 ceiling fails.
fn spawn_release_gate(ctx: HostContext) {
    let overlay = ctx.overlay();
    let app_handle = ctx.app_handle();
    let settings_slot = ctx.settings_slot();
    let thread_app = app_handle.clone();
    if let Err(err) = std::thread::Builder::new()
    .name("glance-release-gate".into())
    .spawn(move || {
        let pid = std::process::id();
        let hold_ms = std::env::var("GLANCE_GATE_HOLD_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        let mb = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
        let snap_now = || procwatch::snapshot().unwrap_or_default();
        let host = gate_host_label();
        let gate_mode =
            GateMode::from_env_value(std::env::var("GLANCE_GATE_MODE").ok().as_deref());
        println!(
            "GATE_MODE mode={} certified={}",
            gate_mode.label(),
            gate_mode.certifies_memory()
        );
        let focus_overlay = overlay.clone();
        let mut focus_probe = GateFocusProbe::new(Box::new(move || {
            capture_focus_on_ui_thread(&focus_overlay)
        }));

        let checkpoint = |stage: &str, snap: &procwatch::Snapshot| {
            let ov_win = overlay.window_number();
            let ov_surf = overlay.surface_description().is_some();
            let stats = overlay.surface_stats();
            let set_win = settings_visible(&settings_slot);
            println!(
                "GATE_STAGE stage={stage} epoch_ms={} pid={pid} footprint_mb={:.2} peak_mb={:.2} resident_mb={:.2} fds={} heap_mb={:.2} art_b={} shelf_b={} ov_win={ov_win:?} ov_surf={ov_surf} set_win={set_win:?} pres={} redr={} wakes={} pace={}",
                gate_epoch_ms(),
                mb(snap.footprint),
                mb(snap.footprint_peak),
                mb(snap.resident),
                snap.fds,
                mb(gate_heap_bytes()),
                artwork_rgba_bytes(),
                shelf_thumbnail_bytes(),
                stats.totals.presents,
                stats.totals.redraws,
                stats.totals.wakes,
                stats.pacing,
            );
            if hold_ms > 0 {
                std::thread::sleep(Duration::from_millis(hold_ms));
            }
        };

        // Settled-sample contract: a stage is only measured after its first-paint
        // graphics pool releases. `early` is the legacy sample (for example 6 s) kept as
        // diagnostic evidence; the measured reading is the late plateau, accepted only
        // when two readings at/after GATE_SETTLE_MIN_MS agree within tolerance **and the
        // notch presented no frame between the early reading and the plateau**. The early
        // present count opens the window, so the checkpoint hold and the read-only focus
        // probe after it are both inside the measured window.
        let sample_settled = |stage: &str, early: SettleSample, stage_start: Instant| {
            // Instrumentation only (Wave 3B settle diagnosis): poll surface stats
            // every 50 ms instead of sleeping blind, printing a tick only when the
            // counters change. Timing targets and every assertion are unchanged.
            let seeded = overlay.surface_stats().totals;
            let mut last_tick = Some((seeded.presents, seeded.redraws, seeded.wakes));
            let check_tick = |last_tick: &mut Option<(u64, u64, u64)>| {
                let totals = overlay.surface_stats().totals;
                let current = (totals.presents, totals.redraws, totals.wakes);
                if *last_tick != Some(current) {
                    println!(
                        "GATE_SETTLE_TICK stage={stage} epoch_ms={} elapsed_ms={} presents={} redraws={} wakes={}",
                        gate_epoch_ms(),
                        stage_start.elapsed().as_millis() as u64,
                        totals.presents,
                        totals.redraws,
                        totals.wakes,
                    );
                    *last_tick = Some(current);
                }
            };
            while (stage_start.elapsed().as_millis() as u64) < GATE_SETTLE_MIN_MS {
                check_tick(&mut last_tick);
                let remaining_ms = GATE_SETTLE_MIN_MS
                    .saturating_sub(stage_start.elapsed().as_millis() as u64);
                std::thread::sleep(Duration::from_millis(remaining_ms.min(50)));
            }
            check_tick(&mut last_tick);
            let first = snap_now();
            let first_presents = overlay.surface_stats().totals.presents;
            let first_ms = stage_start.elapsed().as_millis() as u64;
            let second_target_ms = first_ms + GATE_SETTLE_STEP_MS;
            while (stage_start.elapsed().as_millis() as u64) < second_target_ms {
                check_tick(&mut last_tick);
                let remaining_ms =
                    second_target_ms.saturating_sub(stage_start.elapsed().as_millis() as u64);
                std::thread::sleep(Duration::from_millis(remaining_ms.min(50)));
            }
            check_tick(&mut last_tick);
            let second = snap_now();
            let second_presents = overlay.surface_stats().totals.presents;
            let second_ms = stage_start.elapsed().as_millis() as u64;
            let settlement = StageSettlement::from_samples(
                Some(early),
                &[
                    SettleSample {
                        elapsed_ms: first_ms,
                        footprint_mb: mb(first.footprint),
                        presents: first_presents,
                    },
                    SettleSample {
                        elapsed_ms: second_ms,
                        footprint_mb: mb(second.footprint),
                        presents: second_presents,
                    },
                ],
            );
            println!(
                "GATE_SETTLE stage={stage} epoch_ms={} early_mb={:.2} early_presents={} first_ms={first_ms} first_mb={:.2} first_presents={first_presents} second_ms={second_ms} second_mb={:.2} second_presents={second_presents} presents={} spread_mb={} settled={} transient_release_mb={:.2} footprint_mb={:.2} resident_mb={:.2} heap_mb={:.2} fds={}",
                gate_epoch_ms(),
                early.footprint_mb,
                early.presents,
                mb(first.footprint),
                mb(second.footprint),
                settlement.presented_frames,
                settlement
                    .spread_mb
                    .map_or_else(|| String::from("n/a"), |spread| format!("{spread:.2}")),
                settlement.settled,
                settlement.transient_release_mb(),
                mb(second.footprint),
                mb(second.resident),
                mb(gate_heap_bytes()),
                second.fds,
            );
            (second, settlement)
        };

        let wait_for_overlay_parked = |ov: &OverlayHandle<NotchShellState>| {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(5) {
                if ov.window_number().is_none() && ov.surface_description().is_none() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        };

        #[derive(Default)]
        struct SettingsOpenTiming {
            first_frame_ms: Option<u64>,
            displayed_ms: Option<u64>,
            generation: u64,
        }

        let settings_ready = |slot: &SettingsSlot| {
            settings_status(slot).is_some_and(|status| status.is_ready())
        };

        let wait_for_settings_ready =
            |slot: &SettingsSlot, start: Instant, timeout: Duration| {
                while start.elapsed() < timeout {
                    if settings_ready(slot) {
                        return Some(start.elapsed().as_millis() as u64);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                None
            };

        let wait_for_settings_generation_ready =
            |slot: &SettingsSlot,
             start: Instant,
             generation: u64,
             timeout: Duration| {
                while start.elapsed() < timeout {
                    if ctx.settings_window_generation() >= generation
                        && settings_ready(slot)
                    {
                        return Some(start.elapsed().as_millis() as u64);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                None
            };

        let wait_for_settings_open =
            |slot: &SettingsSlot, start: Instant, timeout: Duration| {
                let mut timing = SettingsOpenTiming {
                    generation: ctx.settings_window_generation(),
                    ..Default::default()
                };
                while start.elapsed() < timeout {
                    if timing.first_frame_ms.is_none() && settings_ready(slot) {
                        timing.first_frame_ms = Some(start.elapsed().as_millis() as u64);
                        timing.generation = ctx.settings_window_generation();
                    }
                    if timing.displayed_ms.is_none() && settings_displayed_mb(slot).is_some() {
                        timing.displayed_ms = Some(start.elapsed().as_millis() as u64);
                    }
                    if timing.first_frame_ms.is_some() && timing.displayed_ms.is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                timing
            };

        let settings_slot_open = |slot: &SettingsSlot| {
            settings_status(slot).is_some_and(|status| status.is_open())
        };

        let last_settings_close_count =
            std::cell::Cell::new(ctx.settings_close_count());

        let wait_for_settings_closed = |slot: &SettingsSlot, stage: &str| {
            let start = Instant::now();
            let mut closed_ms = None;
            while start.elapsed() < Duration::from_secs(4) {
                if ctx.settings_host_closed() && !settings_slot_open(slot) {
                    closed_ms = Some(start.elapsed().as_millis() as u64);
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let close_count = ctx.settings_close_count();
            let close_delta = close_count.saturating_sub(last_settings_close_count.get());
            last_settings_close_count.set(close_count);
            println!(
                "GATE_SETTINGS_HOST stage={stage} closed={} close_count={close_count} close_delta={close_delta} slot_open={} visible={} generation={} closed_ms={}",
                ctx.settings_host_closed(),
                settings_slot_open(slot),
                settings_visible(slot),
                ctx.settings_window_generation(),
                closed_ms.map_or_else(|| String::from("timeout"), |ms| ms.to_string()),
            );
        };

        // 1. Clear host full-screen state transiently inside the gate so CompactPill always
        //    renders live on Metal regardless of what full-screen app is open on the test Mac,
        //    then settle startup WarmDormant past macOS's Metal shader cache init and sample
        //    a clean 2.0s steady-state idle CPU window.
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::FullscreenStateChanged(Vec::new()), tx);
        });
        std::thread::sleep(Duration::from_millis(10500));
        let w0 = snap_now();
        let wt0 = Instant::now();
        std::thread::sleep(Duration::from_millis(2000));
        let wdt = wt0.elapsed().as_secs_f64();
        let w1 = snap_now();
        let warm_dormant_mb = mb(w1.footprint);
        let warm_idle_cpu_pct = ((w1.cpu_s - w0.cpu_s).max(0.0) / wdt) * 100.0;
        checkpoint("warm_dormant", &w1);
        focus_probe.check("warm_dormant");

        // 2. Park into DeepDormant, verify zero Metal panel/surface, sample 2.0s idle CPU.
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
        });
        wait_for_overlay_parked(&overlay);
        std::thread::sleep(Duration::from_millis(1800));
        // Match the pre-settings/post-churn parked checkpoints: run the product's one-shot
        // malloc-zone trim before sampling, so the deep reading is not racing allocator
        // free pages left by the surface teardown.
        glance_macos::memory::trim_malloc_zones();
        std::thread::sleep(Duration::from_millis(400));
        let d0 = snap_now();
        let dt0 = Instant::now();
        std::thread::sleep(Duration::from_millis(2000));
        let ddt = dt0.elapsed().as_secs_f64();
        let d1 = snap_now();
        let deep_dormant_initial_mb = mb(d1.footprint);
        let deep_idle_cpu_pct = ((d1.cpu_s - d0.cpu_s).max(0.0) / ddt) * 100.0;
        checkpoint("deep_dormant", &d1);
        focus_probe.check("deep_dormant");
        println!(
            "GATE_HOST_BASELINE host={host} warm_mb={warm_dormant_mb:.2} deep_mb={deep_dormant_initial_mb:.2} warm_limit_mb={:.1} deep_limit_mb={:.1}",
            glance_core::telemetry::V1MemoryCeilings::WARM_DORMANT_MB,
            glance_core::telemetry::V1MemoryCeilings::DEEP_DORMANT_MB,
        );

        // 3. Compact Live Music with bounded 176x176 artwork. The compact reveal pays the
        //    same first-surface graphics pool as Settings (43–82 MB transient vs the
        //    23.6–27.8 MB clean plateau), so the early 6 s reading is diagnostic only and
        //    the measured compact stage is the late settled plateau.
        let compact_start = Instant::now();
        let compact_peak = StagePeakSampler::start("compact_music");
        let mut artwork_peak = 0u64;
        let track = sample_playing_track();
        let artwork_owner = MediaIdentity::from_track(&track);
        overlay.update(move |state, tx| {
            let _ = state.dispatch(PlatformEvent::FullscreenStateChanged(Vec::new()), tx);
            let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(track), tx);
            if let Some(art) = sample_horizon_artwork() {
                let _ = state.set_artwork(artwork_owner, art, tx);
            }
        });
        std::thread::sleep(Duration::from_millis(6000));
        artwork_peak = artwork_peak.max(artwork_rgba_bytes());
        let compact_early = snap_now();
        let compact_early_mb = mb(compact_early.footprint);
        let compact_early_sample = SettleSample {
            elapsed_ms: compact_start.elapsed().as_millis() as u64,
            footprint_mb: compact_early_mb,
            presents: overlay.surface_stats().totals.presents,
        };
        checkpoint("compact_music_early", &compact_early);
        focus_probe.check("compact_music_early");
        let (cm, compact_music_settlement) =
            sample_settled("compact_music", compact_early_sample, compact_start);
        let compact_music_mb = mb(cm.footprint);
        compact_peak.finish(compact_music_mb);
        checkpoint("compact_music", &cm);
        focus_probe.check("compact_music");

        // 3b. Compact-playing live-media stage (#54): the native left wing must do all the
        //     work. A settled compact pill with a playing track may arm at most one app wake
        //     per displayed second, must present zero Rune/Metal frames, and must keep its
        //     three synth bars in the window server. CPU is measured over the same window;
        //     the outer gate applies the <0.05% ceiling on a quiet host.
        std::thread::sleep(Duration::from_millis(1200));
        let compact_play_s0 = overlay.surface_stats().totals;
        let compact_play_n0 = glance_macos::media_time::media_time_overlay_stats();
        let compact_play_p0 = snap_now();
        let compact_play_started = Instant::now();
        std::thread::sleep(Duration::from_secs(3));
        let compact_play_seconds = compact_play_started.elapsed().as_secs_f64();
        let compact_play_p1 = snap_now();
        let compact_play_n1 = glance_macos::media_time::media_time_overlay_stats();
        let compact_play_s1 = overlay.surface_stats().totals;
        let compact_playing = snap_now();
        checkpoint("compact_playing", &compact_playing);
        focus_probe.check("compact_playing");
        let compact_play_presents = compact_play_s1.presents.saturating_sub(compact_play_s0.presents);
        let compact_play_redraws = compact_play_s1.redraws.saturating_sub(compact_play_s0.redraws);
        let compact_play_wakes = compact_play_s1.wakes.saturating_sub(compact_play_s0.wakes);
        let compact_play_updates = compact_play_n1.updates.saturating_sub(compact_play_n0.updates);
        let compact_play_cpu_pct = if compact_play_seconds > 0.0 {
            ((compact_play_p1.cpu_s - compact_play_p0.cpu_s).max(0.0) / compact_play_seconds)
                * 100.0
        } else {
            0.0
        };
        let compact_play_timer = glance_macos::media_time::compact_timer_armed();
        let compact_play_ok = compact_play_n1.compact
            && compact_play_n1.visible
            && compact_play_n1.synth_animating == 3
            && compact_play_presents == 0
            && compact_play_wakes <= compact_play_seconds.ceil() as u64 + 2
            && compact_play_updates + 1 >= compact_play_seconds.floor() as u64
            && compact_play_timer;
        println!(
            "GATE_COMPACT_PLAYING stage=compact_playing seconds={compact_play_seconds:.2} presents={compact_play_presents} redraws={compact_play_redraws} wakes={compact_play_wakes} updates={compact_play_updates} timer={compact_play_timer} synth_bars={} compact={} visible={} idle_cpu_pct={compact_play_cpu_pct:.4} footprint_mb={:.2} ok={compact_play_ok}",
            compact_play_n1.synth_animating,
            compact_play_n1.compact,
            compact_play_n1.visible,
            mb(compact_playing.footprint),
        );

        // 4. Expanded Notch with Home + Shelf populated thumbnails. The expanded reveal pays
        //    its own first-surface graphics pool; keep the legacy 9.4 s reading as evidence
        //    and measure the late plateau (>= 14 s, two readings within 1 MB) so the host
        //    pool is not reported as expanded retention. The expanded card is static while a
        //    track plays (the native 1 Hz media-time layer adds no Rune frames), so the
        //    scene stays valid through the late sample without pausing it.
        let expanded_start = Instant::now();
        let expanded_peak = StagePeakSampler::start("expanded");
        let mut shelf_peak = 0u64;
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::ToggleNotch, tx);
            let _ = state.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf), tx);
            let (items, thumbs) = sample_populated_shelf_scene();
            state.set_shelf_scene(items, thumbs);
        });
        std::thread::sleep(Duration::from_millis(900));
        shelf_peak = shelf_peak.max(shelf_thumbnail_bytes());
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::SelectTab(NotchTab::Home), tx);
        });
        std::thread::sleep(Duration::from_millis(8500));
        let expanded_early = snap_now();
        let expanded_early_mb = mb(expanded_early.footprint);
        let expanded_early_sample = SettleSample {
            elapsed_ms: expanded_start.elapsed().as_millis() as u64,
            footprint_mb: expanded_early_mb,
            presents: overlay.surface_stats().totals.presents,
        };
        checkpoint("expanded_early", &expanded_early);
        focus_probe.check("expanded_early");
        let (ex, expanded_settlement) =
            sample_settled("expanded", expanded_early_sample, expanded_start);
        let expanded_mb = mb(ex.footprint);
        expanded_peak.finish(expanded_mb);
        checkpoint("expanded", &ex);
        focus_probe.check("expanded");

        // 4b. Hover-scoped Cmd+V proof (#60). The expanded reveal above came from
        //     ToggleNotch, whose pointer is elsewhere, so it never claimed the shortcut.
        //     A synthetic pointer entry on the already-expanded notch must now run the
        //     hover registration path: background mode drops the registration (never the
        //     user's chord), no native grab survives, and no overlay keys are requested.
        //     Leaving releases it exactly once; the hover evidence is asserted per stage
        //     and again in GATE_HOTKEYS.
        let hover_suppressed_before = SUPPRESSED_PASTE_SHORTCUTS.load(Ordering::Relaxed);
        let hover_forwarded_before = FORWARDED_PASTE_SHORTCUTS.load(Ordering::Relaxed);
        let hover_keys_before = FORWARDED_KEY_REQUESTS.load(Ordering::Relaxed);
        let hover_peak = StagePeakSampler::start("hover");
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
        });
        let hover_enter_wait = Instant::now();
        while hover_enter_wait.elapsed() < Duration::from_millis(600)
            && SUPPRESSED_PASTE_SHORTCUTS.load(Ordering::Relaxed) == hover_suppressed_before
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::PointerLeftNotch, tx);
        });
        // Give the UI thread a beat to apply the release before sampling the mirror.
        std::thread::sleep(Duration::from_millis(160));
        let hover_evidence = HoverPasteStageEvidence {
            suppressed: SUPPRESSED_PASTE_SHORTCUTS
                .load(Ordering::Relaxed)
                .saturating_sub(hover_suppressed_before),
            forwarded: FORWARDED_PASTE_SHORTCUTS
                .load(Ordering::Relaxed)
                .saturating_sub(hover_forwarded_before),
            registered: ctx.shelf_paste_shortcut_registered(),
        };
        let hover_keys_forwarded = FORWARDED_KEY_REQUESTS
            .load(Ordering::Relaxed)
            .saturating_sub(hover_keys_before);
        let hover_paste_ok = hover_evidence.passed() && hover_keys_forwarded == 0;
        println!(
            "GATE_HOVER_PASTE stage=hover_paste suppressed={} forwarded={} registered={} keys_forwarded={hover_keys_forwarded} passed={hover_paste_ok}",
            hover_evidence.suppressed, hover_evidence.forwarded, hover_evidence.registered,
        );
        checkpoint("hover_paste", &snap_now());
        focus_probe.check("hover_paste");
        hover_peak.finish(procwatch::usage().footprint.map_or(0.0, mb));
        if !hover_paste_ok {
            glance_app::host::request_exit_failure();
        }

        // 5. Collapse to WarmDormant briefly so the 680x220 surface drops cleanly, then park
        //    into DeepDormant, open lazy frameless Settings on Memory tab, close it, and
        //    verify full GPU + Host drop!
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::MediaPlaybackCleared, tx);
            let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
        });
        std::thread::sleep(Duration::from_millis(120));
        println!(
            "GATE_COMPACT_TIMER stage=compact_cleared armed={}",
            glance_macos::media_time::compact_timer_armed()
        );
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
        });
        wait_for_overlay_parked(&overlay);
        std::thread::sleep(Duration::from_millis(3200));
        glance_macos::memory::trim_malloc_zones();
        std::thread::sleep(Duration::from_millis(400));
        let before_settings = snap_now();
        checkpoint("deep_dormant_pre_settings", &before_settings);
        println!(
            "GATE_COMPACT_TIMER stage=deep_dormant_pre_settings armed={}",
            glance_macos::media_time::compact_timer_armed()
        );
        focus_probe.check("deep_dormant_pre_settings");

        let settings_open_start = Instant::now();
        focus_probe.check("settings_open_request");
        let settings_open_peak = StagePeakSampler::start("settings_open");
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::TrayAction(TrayAction::OpenMemoryMonitor), tx);
        });
        // The immediate sample lands at open and is withheld from the UI while measuring;
        // the one-shot 2.5 s settle sample publishes the settled current footprint and
        // dirties the compositor pool. The 6 s reading is kept only as transient evidence:
        // the owned graphics/IOAccelerator pool releases by 10–14 s, so the measured value
        // is the late plateau (>= 14 s, two readings within 1 MB).
        let settings_open_timing =
            wait_for_settings_open(&settings_slot, settings_open_start, Duration::from_millis(6000));
        println!(
            "GATE_SETTINGS_REOPEN stage=settings_open first_frame_ms={} displayed_ms={} generation={} host_closed={}",
            settings_open_timing
                .first_frame_ms
                .map_or_else(|| String::from("timeout"), |ms| ms.to_string()),
            settings_open_timing
                .displayed_ms
                .map_or_else(|| String::from("timeout"), |ms| ms.to_string()),
            settings_open_timing.generation,
            ctx.settings_host_closed(),
        );
        let remaining_ms =
            6000u64.saturating_sub(settings_open_start.elapsed().as_millis() as u64);
        if remaining_ms > 0 {
            std::thread::sleep(Duration::from_millis(remaining_ms));
        }
        let settings_early = snap_now();
        let settings_early_mb = mb(settings_early.footprint);
        let settings_early_sample = SettleSample {
            elapsed_ms: settings_open_start.elapsed().as_millis() as u64,
            footprint_mb: settings_early_mb,
            presents: overlay.surface_stats().totals.presents,
        };
        focus_probe.check("settings_open_shown");
        checkpoint("settings_open_early", &settings_early);
        focus_probe.check("settings_open_early");
        let (during_settings, settings_open_settlement) =
            sample_settled("settings_open", settings_early_sample, settings_open_start);
        let settings_open_mb = mb(during_settings.footprint);
        settings_open_peak.finish(settings_open_mb);
        let settings_displayed_mb = settings_displayed_mb(&settings_slot);
        let settings_idle_no_timer = settings_status(&settings_slot)
            .is_some_and(|status| !status.has_pending_timer());
        let settings_cpu_t0 = snap_now();
        let settings_cpu_clock = Instant::now();
        std::thread::sleep(Duration::from_millis(1000));
        let settings_cpu_t1 = snap_now();
        let settings_idle_cpu_pct = ((settings_cpu_t1.cpu_s - settings_cpu_t0.cpu_s).max(0.0)
            / settings_cpu_clock.elapsed().as_secs_f64())
            * 100.0;
        checkpoint("settings_open", &during_settings);
        focus_probe.check("settings_open");
        println!(
            "GATE_SETTINGS_SETTLED settled_mb={:.2} pending_timer={} idle_cpu_pct={:.4}",
            settings_open_mb, !settings_idle_no_timer, settings_idle_cpu_pct
        );
        match settings_displayed_mb {
            Some(mb) => println!("GATE_SETTINGS_DISPLAY displayed_mb={mb:.2}"),
            None => println!("GATE_SETTINGS_DISPLAY displayed_mb=measuring"),
        }

        let settings_close_peak = StagePeakSampler::start("settings_close");
        close_open_settings(&settings_slot);
        wait_for_settings_closed(&settings_slot, "settings_closed");
        focus_probe.check("settings_closed_hook");
        std::thread::sleep(Duration::from_millis(3200));
        glance_macos::memory::trim_malloc_zones();
        std::thread::sleep(Duration::from_millis(500));
        let after_settings = snap_now();
        settings_close_peak.finish(mb(after_settings.footprint));
        let settings_first_delta_mb =
            mb(after_settings.footprint) - mb(before_settings.footprint);
        checkpoint("settings_closed", &after_settings);
        println!(
            "GATE_COMPACT_TIMER stage=settings_closed armed={}",
            glance_macos::media_time::compact_timer_armed()
        );
        focus_probe.check("settings_closed");

        // Second open of the native Settings window. The window, its AppKit views and its
        // observers are recreated lazily, so this is the warm refill path; measure its
        // reopen latency and the same late settled plateau as the first open.
        let settings_warm_start = Instant::now();
        focus_probe.check("settings_open_warm_request");
        let settings_open_warm_peak = StagePeakSampler::start("settings_open_warm");
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::TrayAction(TrayAction::OpenMemoryMonitor), tx);
        });
        // The warm reopen pays the same first-paint graphics pool; measure the late plateau
        // so the repeat reading is comparable to the first settled open.
        let settings_warm_timing =
            wait_for_settings_open(&settings_slot, settings_warm_start, Duration::from_millis(6000));
        println!(
            "GATE_SETTINGS_REOPEN stage=settings_open_warm first_frame_ms={} displayed_ms={} generation={} host_closed={}",
            settings_warm_timing
                .first_frame_ms
                .map_or_else(|| String::from("timeout"), |ms| ms.to_string()),
            settings_warm_timing
                .displayed_ms
                .map_or_else(|| String::from("timeout"), |ms| ms.to_string()),
            settings_warm_timing.generation,
            ctx.settings_host_closed(),
        );
        let remaining_ms =
            6000u64.saturating_sub(settings_warm_start.elapsed().as_millis() as u64);
        if remaining_ms > 0 {
            std::thread::sleep(Duration::from_millis(remaining_ms));
        }
        let settings_warm_early = snap_now();
        let settings_warm_early_mb = mb(settings_warm_early.footprint);
        let settings_warm_early_sample = SettleSample {
            elapsed_ms: settings_warm_start.elapsed().as_millis() as u64,
            footprint_mb: settings_warm_early_mb,
            presents: overlay.surface_stats().totals.presents,
        };
        focus_probe.check("settings_open_warm_shown");
        checkpoint("settings_open_warm_early", &settings_warm_early);
        focus_probe.check("settings_open_warm_early");
        let (during_settings_warm, settings_open_warm_settlement) =
            sample_settled("settings_open_warm", settings_warm_early_sample, settings_warm_start);
        let settings_open_warm_mb = mb(during_settings_warm.footprint);
        settings_open_warm_peak.finish(settings_open_warm_mb);
        checkpoint("settings_open_warm", &during_settings_warm);
        focus_probe.check("settings_open_warm");
        let settings_close_warm_peak = StagePeakSampler::start("settings_closed_warm");
        close_open_settings(&settings_slot);
        wait_for_settings_closed(&settings_slot, "settings_closed_warm");
        focus_probe.check("settings_closed_warm_hook");
        std::thread::sleep(Duration::from_millis(2200));
        glance_macos::memory::trim_malloc_zones();
        std::thread::sleep(Duration::from_millis(400));
        let after_settings_warm = snap_now();
        settings_close_warm_peak.finish(mb(after_settings_warm.footprint));
        let settings_closed_delta_mb =
            mb(after_settings_warm.footprint) - mb(after_settings.footprint);
        checkpoint("settings_closed_warm", &after_settings_warm);
        focus_probe.check("settings_closed_warm");

        // Post-warmup baseline for the 10-cycle leak measurement: one full cycle has already
        // paid every one-time allocation (Metal pools, AppKit/WindowServer caches).
        let mut churn_baseline_mb = mb(after_settings_warm.footprint);
        let mut churn_baseline_fds = i64::from(after_settings_warm.fds);

        // 6. 10-cycle churn: expand + artwork + shelf thumbnails + Settings open/close + DeepDormant!
        for cycle in 0..10u32 {
            let churn_peak = StagePeakSampler::start(format!("churn_{cycle}"));
            let track = if cycle % 2 == 0 {
                sample_playing_track()
            } else {
                sample_paused_track()
            };
            let artwork_owner = MediaIdentity::from_track(&track);
            overlay.update(move |state, tx| {
                let _ = state.dispatch(PlatformEvent::ToggleNotch, tx);
                let _ =
                    state.dispatch(PlatformEvent::MediaPlaybackUpdated(track), tx);
                let art = if cycle % 2 == 0 {
                    sample_horizon_artwork()
                } else {
                    sample_amber_artwork()
                };
                if let Some(a) = art {
                    let _ = state.set_artwork(artwork_owner, a, tx);
                }
                let (items, thumbs) = sample_populated_shelf_scene();
                state.set_shelf_scene(items, thumbs);
            });
            std::thread::sleep(Duration::from_millis(520));
            artwork_peak = artwork_peak.max(artwork_rgba_bytes());
            shelf_peak = shelf_peak.max(shelf_thumbnail_bytes());

            if cycle % 3 == 0 {
                overlay.update(|state, tx| {
                    let _ =
                        state.dispatch(PlatformEvent::TrayAction(TrayAction::OpenSettings), tx);
                });
                let open_wait = Instant::now();
                while open_wait.elapsed() < Duration::from_secs(2) {
                    let ready = settings_visible(&settings_slot);
                    if ready {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                std::thread::sleep(Duration::from_millis(220));
                focus_probe.check("churn_settings_open");
                close_open_settings(&settings_slot);
                wait_for_settings_closed(&settings_slot, "churn_cycle");
                focus_probe.check("churn_settings_closed");
                std::thread::sleep(Duration::from_millis(160));
            }

            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::MediaPlaybackCleared, tx);
                let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
            });
            std::thread::sleep(Duration::from_millis(240));
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
            });
            wait_for_overlay_parked(&overlay);
            std::thread::sleep(Duration::from_millis(300));
            if cycle == 0 {
                // Let the first cycle's one-time Settings/runtime pages settle before the
                // leak baseline, so the 10-cycle delta reports steady-state growth only.
                std::thread::sleep(Duration::from_millis(1400));
                glance_macos::memory::trim_malloc_zones();
                std::thread::sleep(Duration::from_millis(400));
                let baseline = snap_now();
                churn_baseline_mb = mb(baseline.footprint);
                churn_baseline_fds = i64::from(baseline.fds);
            }
            let cyc_snap = snap_now();
            churn_peak.finish(mb(cyc_snap.footprint));
            let cyc_stats = overlay.surface_stats();
            println!(
                "GATE_CYCLE cycle={cycle} had_settings={} footprint_mb={:.2} heap_mb={:.2} fds={} ov_win={:?} set_win={:?} pres={} pace={}",
                cycle % 3 == 0,
                mb(cyc_snap.footprint),
                mb(gate_heap_bytes()),
                cyc_snap.fds,
                overlay.window_number(),
                settings_visible(&settings_slot),
                cyc_stats.totals.presents,
                cyc_stats.pacing,
            );
            focus_probe.check(&format!("churn_cycle_{cycle}"));
        }

        // Settle final DeepDormant past Apple Silicon AGX pool reclaim & measure leak/churn delta.
        wait_for_overlay_parked(&overlay);
        // A real host media update can re-show the compact pill during the settle. The
        // post-churn stage is defined as the parked overlay, so re-park as soon as it
        // reappears and let the rest of the settle release its surface pool rather than
        // measuring the overlay's graphics memory as Settings/churn retention.
        let final_settle_start = Instant::now();
        let mut re_parks = 0u32;
        while final_settle_start.elapsed() < Duration::from_millis(6500) {
            if overlay.window_number().is_some() || overlay.surface_description().is_some() {
                re_parks += 1;
                overlay.update(|state, tx| {
                    let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
                });
                wait_for_overlay_parked(&overlay);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if re_parks > 0 {
            println!(
                "GATE_POST_CHURN_REPARK count={re_parks} parked={}",
                overlay.window_number().is_none() && overlay.surface_description().is_none()
            );
        }
        glance_macos::memory::trim_malloc_zones();
        std::thread::sleep(Duration::from_millis(800));
        let final_snap = snap_now();
        checkpoint("post_churn_deep_dormant", &final_snap);
        println!(
            "GATE_COMPACT_TIMER stage=post_churn_deep_dormant armed={}",
            glance_macos::media_time::compact_timer_armed()
        );
        focus_probe.check("post_churn_deep_dormant");

        let deep_dormant_final_mb = mb(final_snap.footprint);
        let deep_dormant_mb = deep_dormant_initial_mb;
        let post_churn_delta_mb = deep_dormant_final_mb - churn_baseline_mb;
        let fd_delta = i64::from(final_snap.fds) - churn_baseline_fds;
        let settings_host_released_after_churn = ctx.settings_host_closed();

        // 6b. Fast churn: ten reveal + Settings cycles inside ten seconds, with no 10 s rest
        //     between them, so the driver pool's reclaim window cannot hide steady-state
        //     growth. The outer gate captures `/usr/bin/footprint` at each cycle line and
        //     reports Malloc Small deltas as advisory evidence (no new ceiling is enforced).
        let fast_churn_start = Instant::now();
        let fast_churn_baseline = snap_now();
        println!(
            "GATE_CHURN_FAST_BASELINE footprint_mb={:.2} fds={}",
            mb(fast_churn_baseline.footprint),
            fast_churn_baseline.fds,
        );
        for cycle in 0..10u32 {
            let cycle_start = Instant::now();
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::ToggleNotch, tx);
            });
            std::thread::sleep(Duration::from_millis(120));
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::TrayAction(TrayAction::OpenSettings), tx);
            });
            let open_wait = Instant::now();
            while open_wait.elapsed() < Duration::from_millis(900) {
                if settings_ready(&settings_slot) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(60));
            close_open_settings(&settings_slot);
            let close_wait = Instant::now();
            while close_wait.elapsed() < Duration::from_millis(900) {
                if ctx.settings_host_closed()
                    && !settings_slot_open(&settings_slot)
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::MediaPlaybackCleared, tx);
                let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
                let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
            });
            wait_for_overlay_parked(&overlay);
            let cycle_snap = snap_now();
            println!(
                "GATE_CHURN_FAST cycle={cycle} elapsed_ms={} footprint_mb={:.2} heap_mb={:.2} fds={} set_win={} ov_win={:?}",
                cycle_start.elapsed().as_millis(),
                mb(cycle_snap.footprint),
                mb(gate_heap_bytes()),
                cycle_snap.fds,
                settings_visible(&settings_slot),
                overlay.window_number(),
            );
        }
        let fast_churn_seconds = fast_churn_start.elapsed().as_secs_f64();
        let fast_churn_end = snap_now();
        println!(
            "GATE_CHURN_FAST_SUMMARY cycles=10 seconds={fast_churn_seconds:.3} within_10s={} footprint_mb={:.2}",
            fast_churn_seconds < 10.0,
            mb(fast_churn_end.footprint),
        );
        std::thread::sleep(Duration::from_secs(10));
        let fast_churn_rest = snap_now();
        println!(
            "GATE_CHURN_FAST_REST footprint_mb={:.2} fds={}",
            mb(fast_churn_rest.footprint),
            fast_churn_rest.fds,
        );
        last_settings_close_count.set(ctx.settings_close_count());

        // 7. Same-turn close→reopen proof. The close request is dispatched to the main
        //    thread and the reopen is queued as soon as the close callback releases the slot,
        //    without the multi-second gate wait. The generation-qualified status must let
        //    the new native window start immediately and reach its first frame.
        let rapid_first_start = Instant::now();
        focus_probe.check("rapid_open_request");
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::TrayAction(TrayAction::OpenMemoryMonitor), tx);
        });
        let rapid_first_ready =
            wait_for_settings_ready(&settings_slot, rapid_first_start, Duration::from_secs(5));
        focus_probe.check("rapid_open_ready");
        let rapid_generation_before = ctx.settings_window_generation();
        let rapid_close_count_before = ctx.settings_close_count();
        close_open_settings(&settings_slot);
        let rapid_closed_start = Instant::now();
        let mut rapid_closed = false;
        while rapid_closed_start.elapsed() < Duration::from_secs(2) {
            if ctx.settings_host_closed() && !settings_slot_open(&settings_slot)
            {
                rapid_closed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        focus_probe.check("rapid_close");
        let rapid_reopen_start = Instant::now();
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::TrayAction(TrayAction::OpenMemoryMonitor), tx);
        });
        let rapid_reopen_generation = rapid_generation_before + 1;
        let rapid_reopen_ready = wait_for_settings_generation_ready(
            &settings_slot,
            rapid_reopen_start,
            rapid_reopen_generation,
            Duration::from_secs(5),
        );
        let rapid_generation_after = ctx.settings_window_generation();
        focus_probe.check("rapid_reopen_ready");
        let rapid_close_delta =
            ctx.settings_close_count() - rapid_close_count_before;
        let rapid_reopen_passed = rapid_first_ready.is_some()
            && rapid_closed
            && rapid_reopen_ready.is_some()
            && rapid_generation_after == rapid_reopen_generation
            && rapid_close_delta == 1
            && !ctx.settings_host_closed();
        println!(
            "GATE_SETTINGS_RAPID_REOPEN passed={rapid_reopen_passed} first_ready_ms={} closed={rapid_closed} reopen_ready_ms={} generation_before={rapid_generation_before} generation_after={rapid_generation_after} close_delta={rapid_close_delta} host_open={}",
            rapid_first_ready.map_or_else(|| String::from("timeout"), |ms| ms.to_string()),
            rapid_reopen_ready.map_or_else(|| String::from("timeout"), |ms| ms.to_string()),
            !ctx.settings_host_closed(),
        );
        if !rapid_reopen_passed {
            glance_app::host::request_exit_failure();
        }
        last_settings_close_count.set(ctx.settings_close_count());
        close_open_settings(&settings_slot);
        wait_for_settings_closed(&settings_slot, "rapid_reopen_closed");
        focus_probe.check("rapid_reopen_closed");

        // 8. Advisory reveal latency (#63): synthetic hover → first grow frame with the
        //    retained warm surface, then after the product's own short GPU release. The
        //    wake trace timestamps are the product's, so no cursor is moved and no extra
        //    thread or timer is involved. This is evidence only; it never fails the gate.
        const REVEAL_TRIALS: usize = 5;
        focus_probe.check("reveal_latency_start");
        let mut warm_latency_ms = Vec::with_capacity(REVEAL_TRIALS);
        let mut release_latency_ms = Vec::with_capacity(REVEAL_TRIALS);
        let mut release_parked = 0usize;
        overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::MediaPlaybackCleared, tx);
            let _ = state.dispatch(PlatformEvent::PointerLeftNotch, tx);
            let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
        });
        std::thread::sleep(Duration::from_millis(1000));
        // A DeepDormant gate may have parked the surface before this stage; wake once and
        // collapse to the retained WarmDormant shell the warm trials measure.
        if overlay.window_number().is_none() {
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::ToggleNotch, tx);
            });
            std::thread::sleep(Duration::from_millis(700));
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
                let _ = state.dispatch(PlatformEvent::PointerLeftNotch, tx);
            });
            std::thread::sleep(Duration::from_millis(350));
        }

        for _ in 0..REVEAL_TRIALS {
            // Warm path: the release deadline is three seconds, so a one-second quiet
            // window keeps the retained device.
            let before = latest_wake_sample(&overlay).map(|sample| sample.entered_at);
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
            });
            let started = Instant::now();
            let mut sample = None;
            while started.elapsed() < Duration::from_millis(1200) {
                if let Some(candidate) = latest_wake_sample(&overlay)
                    && before != Some(candidate.entered_at)
                    && candidate.first_frame_at.is_some()
                {
                    sample = Some(candidate);
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if let Some(sample) = sample
                && let Some(first_frame) = sample.first_frame_at
            {
                warm_latency_ms.push((first_frame - sample.entered_at) * 1000.0);
            }
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
                let _ = state.dispatch(PlatformEvent::PointerLeftNotch, tx);
            });
            std::thread::sleep(Duration::from_millis(1100));
        }

        for _ in 0..REVEAL_TRIALS {
            // Release path: collapse, let the product's short timer hide and drop the
            // device, then hover exactly as a user would after the idle window.
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
                let _ = state.dispatch(PlatformEvent::PointerLeftNotch, tx);
            });
            let wait = Instant::now();
            while wait.elapsed() < Duration::from_secs(5) && overlay.window_number().is_some() {
                std::thread::sleep(Duration::from_millis(10));
            }
            if overlay.window_number().is_none() {
                release_parked += 1;
            }
            let before = latest_wake_sample(&overlay).map(|sample| sample.entered_at);
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
            });
            let started = Instant::now();
            let mut sample = None;
            while started.elapsed() < Duration::from_millis(1500) {
                if let Some(candidate) = latest_wake_sample(&overlay)
                    && before != Some(candidate.entered_at)
                    && candidate.first_frame_at.is_some()
                {
                    sample = Some(candidate);
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if let Some(sample) = sample
                && let Some(first_frame) = sample.first_frame_at
            {
                release_latency_ms.push((first_frame - sample.entered_at) * 1000.0);
            }
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
                let _ = state.dispatch(PlatformEvent::PointerLeftNotch, tx);
            });
            std::thread::sleep(Duration::from_millis(350));
        }
        let warm_p50 = latency_percentile(warm_latency_ms.clone(), 50.0);
        let warm_p95 = latency_percentile(warm_latency_ms.clone(), 95.0);
        let release_p50 = latency_percentile(release_latency_ms.clone(), 50.0);
        let release_p95 = latency_percentile(release_latency_ms.clone(), 95.0);
        let extra_p95 = release_p95 - warm_p95;
        println!(
            "GATE_REVEAL_LATENCY warm_p50_ms={warm_p50:.2} warm_p95_ms={warm_p95:.2} release_p50_ms={release_p50:.2} release_p95_ms={release_p95:.2} extra_p95_ms={extra_p95:.2} warm_trials={} release_trials={} release_parked={release_parked}/{REVEAL_TRIALS} advisory=true",
            warm_latency_ms.len(),
            release_latency_ms.len(),
        );
        focus_probe.check("reveal_latency_end");
        focus_probe.finish();

        let metrics = ReleaseGateMetrics {
            deep_dormant_mb,
            deep_dormant_warmed_mb: deep_dormant_final_mb,
            warm_dormant_mb,
            compact_music_mb,
            compact_music_settlement,
            expanded_mb,
            expanded_settlement,
            settings_open_mb,
            settings_open_settlement,
            settings_displayed_mb,
            settings_open_warm_mb,
            settings_open_warm_settlement,
            settings_idle_no_timer,
            settings_host_released: settings_host_released_after_churn,
            settings_idle_cpu_pct,
            deep_idle_cpu_pct,
            warm_idle_cpu_pct,
            post_churn_delta_mb,
            fd_delta,
            settings_closed_delta_mb: Some(settings_closed_delta_mb),
            artwork_peak_bytes: artwork_peak,
            shelf_thumbnails_peak_bytes: shelf_peak,
        };
        let result = metrics.evaluate();
        let forwarded_key_requests = FORWARDED_KEY_REQUESTS.load(Ordering::Relaxed);
        let suppressed_key_requests = SUPPRESSED_KEY_REQUESTS.load(Ordering::Relaxed);
        let key_requests_ok = forwarded_key_requests == 0 && suppressed_key_requests > 0;
        println!(
            "GATE_KEYS forwarded={forwarded_key_requests} suppressed={suppressed_key_requests} unchanged={key_requests_ok}"
        );
        let forwarded_paste_shortcuts = FORWARDED_PASTE_SHORTCUTS.load(Ordering::Relaxed);
        let suppressed_paste_shortcuts = SUPPRESSED_PASTE_SHORTCUTS.load(Ordering::Relaxed);
        let paste_shortcut_registered = ctx.shelf_paste_shortcut_registered();
        let paste_shortcuts_ok = forwarded_paste_shortcuts == 0
            && suppressed_paste_shortcuts > 0
            && !paste_shortcut_registered;
        println!(
            "GATE_HOTKEYS forwarded={forwarded_paste_shortcuts} suppressed={suppressed_paste_shortcuts} registered={paste_shortcut_registered} unchanged={paste_shortcuts_ok}"
        );
        let memory_passed = result.passed_for(gate_mode);
        let focus_ok = focus_probe.unchanged();
        let passed = memory_passed && focus_ok && key_requests_ok && paste_shortcuts_ok;
        let certified = gate_mode.certifies_memory() && passed;
        let settings_displayed_label = metrics
            .settings_displayed_mb
            .map_or_else(|| String::from("measuring"), |mb| format!("{mb:.2}"));
        println!("\n{}", result.to_markdown_table_for(gate_mode));
        for line in result.range_lines() {
            println!("{line}");
        }
        println!(
            "GATE_SUMMARY passed={passed} certified={certified} mode={} deep_mb={:.2} deep_init_mb={:.2} deep_final_mb={:.2} warm_mb={:.2} compact_mb={:.2} expanded_mb={:.2} settings_open_mb={:.2} settings_displayed_mb={} settings_open_warm_mb={:.2} settings_pending_timer={} settings_host_released={} settings_close_count={} settings_generation={} settings_cpu={:.4} deep_cpu={:.4} warm_cpu={:.4} churn_delta_mb={:+.2} settings_first_delta_mb={:+.2} settings_delta_mb={:+.2} fd_delta={:+} art_peak_b={} shelf_peak_b={} focus_unchanged={} key_requests_ok={}",
            gate_mode.label(),
            metrics.deep_dormant_mb,
            deep_dormant_initial_mb,
            deep_dormant_final_mb,
            metrics.warm_dormant_mb,
            metrics.compact_music_mb,
            metrics.expanded_mb,
            metrics.settings_open_mb,
            settings_displayed_label,
            metrics.settings_open_warm_mb,
            !metrics.settings_idle_no_timer,
            metrics.settings_host_released,
            ctx.settings_close_count(),
            ctx.settings_window_generation(),
            metrics.settings_idle_cpu_pct,
            metrics.deep_idle_cpu_pct,
            metrics.warm_idle_cpu_pct,
            metrics.post_churn_delta_mb,
            settings_first_delta_mb,
            settings_closed_delta_mb,
            metrics.fd_delta,
            metrics.artwork_peak_bytes,
            metrics.shelf_thumbnails_peak_bytes,
            focus_ok,
            key_requests_ok,
        );
        println!(
            "GATE_SETTLE_SUMMARY host={host} deep_mb={deep_dormant_initial_mb:.2} warm_mb={warm_dormant_mb:.2} settings_early_mb={:.2} settings_settled={} settings_spread_mb={} settings_presents={} settings_warm_early_mb={:.2} settings_warm_settled={} settings_warm_spread_mb={} settings_warm_presents={} compact_early_mb={:.2} compact_settled={} compact_spread_mb={} compact_presents={} expanded_early_mb={:.2} expanded_settled={} expanded_spread_mb={} expanded_presents={}",
            metrics
                .settings_open_settlement
                .early_mb
                .unwrap_or_default(),
            metrics.settings_open_settlement.settled,
            metrics
                .settings_open_settlement
                .spread_mb
                .map_or_else(|| String::from("n/a"), |spread| format!("{spread:.2}")),
            metrics.settings_open_settlement.presented_frames,
            metrics
                .settings_open_warm_settlement
                .early_mb
                .unwrap_or_default(),
            metrics.settings_open_warm_settlement.settled,
            metrics
                .settings_open_warm_settlement
                .spread_mb
                .map_or_else(|| String::from("n/a"), |spread| format!("{spread:.2}")),
            metrics.settings_open_warm_settlement.presented_frames,
            metrics.compact_music_settlement.early_mb.unwrap_or_default(),
            metrics.compact_music_settlement.settled,
            metrics
                .compact_music_settlement
                .spread_mb
                .map_or_else(|| String::from("n/a"), |spread| format!("{spread:.2}")),
            metrics.compact_music_settlement.presented_frames,
            metrics.expanded_settlement.early_mb.unwrap_or_default(),
            metrics.expanded_settlement.settled,
            metrics
                .expanded_settlement
                .spread_mb
                .map_or_else(|| String::from("n/a"), |spread| format!("{spread:.2}")),
            metrics.expanded_settlement.presented_frames,
        );
        // Final range block: every row above its floor is listed with its number. Above the
        // floor is reported, not failed; below the floor is the development goal.
        let above_floor = result.above_floor_rows();
        println!(
            "GATE_RANGE_SUMMARY rows={} above_floor={}",
            result.ranges.len(),
            above_floor.len()
        );
        for evidence in above_floor {
            println!("{}", evidence.gate_line());
        }

        if !passed {
            glance_app::host::request_exit_failure();
        }
        std::thread::sleep(Duration::from_millis(150));
        thread_app.quit();
    })
{
    eprintln!("failed to spawn release gate thread: {err}");
    glance_app::host::request_exit_failure();
    app_handle.quit();
}
}

/// Reads the `owned unmapped (graphics)` virtual size from a `vmmap -summary` file, in MB.
#[cfg(target_os = "macos")]
fn vmmap_graphics_mb(path: &str) -> Option<f64> {
    let text = std::fs::read_to_string(path).ok()?;
    let line = text
        .lines()
        .find(|line| line.contains("owned unmapped (graphics)"))?;
    for token in line.split_whitespace() {
        let (number, scale) = match token.strip_suffix('K') {
            Some(value) => (value, 1.0 / 1024.0),
            None => match token.strip_suffix('M') {
                Some(value) => (value, 1.0),
                None => match token.strip_suffix('G') {
                    Some(value) => (value, 1024.0),
                    None => continue,
                },
            },
        };
        if let Ok(value) = number.parse::<f64>() {
            return Some(value * scale);
        }
    }
    None
}

/// Settings gate harness (#84). Writes `GATE ...` lines to `--gate-out` (or
/// Measurement-only close-memory probe: one cold open through the real status menu, close,
/// 30 s settle, then footprint/resident. Launched once per process by a shell loop so the
/// distribution is across fresh launches, matching the gate's `after_mb`.
#[cfg(target_os = "macos")]
#[allow(clippy::let_underscore_must_use)]
fn spawn_close_memory_harness(ctx: HostContext) {
    use std::io::Write;
    use std::sync::mpsc;
    use std::time::Duration;
    let app = ctx.app_handle();

    let path =
        std::env::var("GLANCE_GATE_OUT").unwrap_or_else(|_| harness_tmp("glance-close-memory.log"));
    let log = move |line: String| {
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(file, "{line}");
        }
    };
    let log = std::sync::Arc::new(log);
    let spawned = std::thread::Builder::new()
        .name("glance-close-memory".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            let opened = open_settings_menu_on_main(&ctx, Duration::from_secs(10));
            let wait = std::time::Instant::now();
            while !glance_macos::settings_window::is_open()
                && wait.elapsed() < Duration::from_secs(6)
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_secs(1));
            // Visit every pane, as real use does before the close-memory ceiling applies.
            for tab in [1usize, 2, 0] {
                let (tx, rx) = mpsc::channel();
                glance_macos::settings_window::qa_schedule_main(move || {
                    let _ = glance_macos::settings_window::gate::click_sidebar(tab);
                    tx.send(()).ok();
                });
                let _ = rx.recv_timeout(Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(600));
            }
            std::thread::sleep(Duration::from_secs(1));
            let close = |f: Box<dyn FnOnce() + Send>| {
                let (tx, rx) = mpsc::channel();
                glance_macos::settings_window::qa_schedule_main(move || {
                    f();
                    tx.send(()).ok();
                });
                let _ = rx.recv_timeout(Duration::from_secs(10));
            };
            close(Box::new(glance_macos::settings_window::close_active));
            let wait = std::time::Instant::now();
            while glance_macos::settings_window::is_open()
                && wait.elapsed() < Duration::from_secs(5)
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            glance_macos::memory::request_malloc_trim(0);
            std::thread::sleep(Duration::from_secs(30));
            let metrics = glance_macos::memory::current_process_metrics();
            let mb = metrics
                .as_ref()
                .map(|m| m.phys_footprint_bytes as f64 / 1_048_576.0)
                .unwrap_or(0.0);
            let resident = metrics
                .as_ref()
                .map(|m| m.resident_bytes as f64 / 1_048_576.0)
                .unwrap_or(0.0);
            log(format!(
                "CLOSE_MEM opened={opened} mb={mb:.2} resident_mb={resident:.2}"
            ));
            app.quit();
        });
    if let Err(err) = spawned {
        eprintln!("glance: close-memory probe thread failed: {err}");
    }
}

/// Measurement-only shell probe: creates the empty Settings panel shell on an idle turn and
/// records footprint/resident at baseline, right after creation, and 30 s later.
#[cfg(target_os = "macos")]
#[allow(clippy::let_underscore_must_use)]
fn spawn_shell_probe(ctx: HostContext) {
    use std::io::Write;
    use std::sync::mpsc;
    use std::time::Duration;
    let app = ctx.app_handle();

    let path =
        std::env::var("GLANCE_GATE_OUT").unwrap_or_else(|_| harness_tmp("glance-shell-probe.log"));
    let log = move |tag: &str| {
        let metrics = glance_macos::memory::current_process_metrics();
        let mb = metrics
            .as_ref()
            .map(|m| m.phys_footprint_bytes as f64 / 1_048_576.0)
            .unwrap_or(0.0);
        let resident = metrics
            .as_ref()
            .map(|m| m.resident_bytes as f64 / 1_048_576.0)
            .unwrap_or(0.0);
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(file, "SHELL {tag} mb={mb:.2} resident_mb={resident:.2}");
        }
    };
    let log = std::sync::Arc::new(log);
    let spawned = std::thread::Builder::new()
        .name("glance-shell-probe".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            log("baseline");
            let (tx, rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                glance_macos::settings_window::precreate_shell_forced();
                tx.send(()).ok();
            });
            let _ = rx.recv_timeout(Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(100));
            log("created");
            std::thread::sleep(Duration::from_secs(30));
            log("after30");
            app.quit();
        });
    if let Err(err) = spawned {
        eprintln!("glance: shell probe thread failed: {err}");
    }
}

/// `/tmp/glance-gate-settings.log`) and exits the app when done.
#[cfg(target_os = "macos")]
#[allow(clippy::let_underscore_must_use)]
fn spawn_gate_settings_harness(ctx: HostContext) {
    use std::io::Write;
    use std::sync::mpsc;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    let overlay = ctx.overlay();
    let settings_slot = ctx.settings_slot();
    let app = ctx.app_handle();
    let ctx_for_thread = ctx.clone();

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    let args: Vec<String> = std::env::args().collect();
    let path = args
        .iter()
        .position(|arg| arg == "--gate-out")
        .and_then(|index| args.get(index + 1))
        .cloned()
        .unwrap_or_else(|| harness_tmp("glance-gate-settings.log"));
    if let Ok(mut file) = std::fs::File::create(&path) {
        let _ = writeln!(file, "GATE start pid={}", std::process::id());
    }
    let log = move |line: String| {
        if let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(&path) {
            let _ = writeln!(file, "{line}");
        }
        eprintln!("{line}");
    };
    let log = Arc::new(log);

    let spawned = std::thread::Builder::new()
    .name("glance-gate-settings".into())
    .spawn(move || {
        let ctx = ctx_for_thread;
        let main = |f: Box<dyn FnOnce() + Send>| {
            let (tx, rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                f();
                tx.send(()).ok();
            });
            let _ = rx.recv_timeout(Duration::from_secs(30));
        };
        let active_tab = || {
            let (tx, rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                let _ = tx.send(glance_macos::settings_window::qa_active_tab());
            });
            rx.recv_timeout(Duration::from_secs(10)).ok().flatten()
        };
        let footprint_mb = || {
            glance_macos::memory::current_process_metrics()
                .map(|m| m.phys_footprint_bytes as f64 / 1_048_576.0)
        };
        let resident_mb = || {
            glance_macos::memory::current_process_metrics()
                .map(|m| m.resident_bytes as f64 / 1_048_576.0)
        };
        let cpu_seconds =
            || glance_macos::memory::current_process_metrics().map(|m| m.cpu_seconds);
        let thread_cpu = glance_macos::memory::per_thread_cpu;
        // Notch presents/redraws at each Settings stage: a non-key open must not wake the
        // overlay, and becoming key must not present a frame (#155 attribution).
        let notch_stats = |tag: &str| {
            let stats = overlay.surface_stats();
            log(format!(
                "GATE notch tag={tag} presents={} redraws={} wakes={} pace={}",
                stats.totals.presents,
                stats.totals.redraws,
                stats.totals.wakes,
                stats.pacing
            ));
        };
        let thread_delta = |before: &[glance_macos::memory::ThreadCpu],
                            after: &[glance_macos::memory::ThreadCpu]|
         -> Vec<(String, f64)> {
            let mut out: Vec<(String, f64)> = after
                .iter()
                .filter_map(|thread| {
                    let previous = before.iter().find(|item| item.id == thread.id)?;
                    let name = if thread.name.is_empty() {
                        format!("thread{}", thread.id)
                    } else {
                        thread.name.clone()
                    };
                    Some((name, (thread.cpu_seconds - previous.cpu_seconds).max(0.0)))
                })
                .collect();
            out.sort_by(|a, b| b.1.total_cmp(&a.1));
            out
        };

        // release.toml is the single authority (ADR 0006); it is compiled into this binary
        // by glance-core. A final run may not be talked out of a ceiling by the environment.
        let ceilings = glance_core::ceilings::COMMITTED;
        let final_run =
            GateMode::from_env_value(std::env::var("GLANCE_GATE_MODE").ok().as_deref())
                == GateMode::Final;
        let memory_ceilings = glance_core::ceilings::settings_memory_for_run(
            final_run,
            std::env::var("GLANCE_GATE_OPEN_MB").ok().as_deref(),
            std::env::var("GLANCE_GATE_CLOSE_MB").ok().as_deref(),
        );

        std::thread::sleep(Duration::from_secs(6));
        let fast = std::env::var_os("GLANCE_GATE_FAST").is_some();
        // Paired A/B quick mode (ADR 0014): primary metrics only, no ceilings.
        let ab = std::env::var("GLANCE_GATE_AB").ok().as_deref() == Some("1");
        let wait_secs = |secs: u64| if fast { secs.min(2) } else { secs };
        let hidden = std::env::var("GLANCE_VHIDDEN").ok().as_deref() == Some("1")
            || std::env::var("GLANCE_GATE_HIDDEN").ok().as_deref() == Some("1");
        let peer_bundle = gate_peer_bundle();
        let activate_peer = peer_bundle.clone();
        if hidden {
            // Hidden mode never activates another app for real. Force this app's virtual
            // focus active, then model the peer handoff so target 1 measures virtual focus
            // instead of the user's real frontmost app.
            main(Box::new(|| {
                let _ = glance_macos::focus::activate_settings_app();
            }));
            std::thread::sleep(Duration::from_millis(150));
        }
        let (peer_tx, peer_rx) = mpsc::channel();
        main(Box::new(move || {
            let _ = peer_tx.send(glance_macos::focus::activate_bundle(&activate_peer));
        }));
        let peer_activated = peer_rx.recv_timeout(Duration::from_secs(5)).unwrap_or(false);
        std::thread::sleep(Duration::from_millis(400));
        let (front_tx, front_rx) = mpsc::channel();
        glance_macos::settings_window::qa_schedule_main(move || {
            let snapshot = glance_macos::focus::capture_focus_snapshot();
            let _ = front_tx.send((snapshot.frontmost_label(), snapshot.glance_active));
        });
        let (frontmost, active) = front_rx
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_default();
        log(format!(
            "GATE frontmost={frontmost} active={active} peer={peer_bundle} hidden={hidden} peer_activated={peer_activated}"
        ));
        let frontmost_ok = if hidden {
            peer_activated
        } else {
            frontmost.contains(&peer_bundle)
        };
        if hidden {
            log(String::from(
                "GATE load=hidden virtual_focus=true real_activation=false",
            ));
        }
        if !frontmost_ok {
            log(String::from(
                "GATE warn=frontmost-is-not-peer; activation is measured against whatever is frontmost",
            ));
        }

        let baseline = footprint_mb().unwrap_or(0.0);
        let baseline_resident = resident_mb().unwrap_or(0.0);
        let baseline_cpu = cpu_seconds().unwrap_or(0.0);
        log(format!(
            "GATE baseline_mb={baseline:.2} baseline_resident_mb={baseline_resident:.2}"
        ));

        main(Box::new(|| {
            glance_macos::settings_window::gate::reset_build_stages();
            glance_macos::settings_window::gate::arm();
            glance_macos::settings_window::gate::trace_reset();
        }));
        if std::env::args().any(|arg| arg == "--gate-shell=hover")
            || std::env::var("GLANCE_SETTINGS_SHELL").ok().as_deref() == Some("hover")
        {
            main(Box::new(glance_macos::settings_window::precreate_shell));
        }
        let menu_start_ms = unix_ms_now();
        let click_menu = Instant::now();
        let (menu_tx, menu_rx) = mpsc::channel();
        let menu_ctx = ctx.clone();
        glance_macos::settings_window::qa_schedule_main(move || {
            let opened = menu_ctx.open_settings_menu();
            let _ = menu_tx.send(opened);
        });
        let opened = menu_rx.recv_timeout(Duration::from_secs(20)).unwrap_or(false);
        let menu_ms = click_menu.elapsed().as_millis() as u64;
        let menu_end_ms = unix_ms_now();
        let request_at = ctx.settings_request_ms();
        log(format!(
            "GATE menu={opened} menu_ms={menu_ms} menu_start={menu_start_ms} menu_end={menu_end_ms} request_ms={request_at}"
        ));

        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            if settings_status(&settings_slot).is_some_and(|status| status.is_ready()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let wait_first = Instant::now();
        while glance_macos::settings_window::gate::first_frame_ms() == 0
            && wait_first.elapsed() < Duration::from_secs(5)
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        let shown = glance_macos::settings_window::gate::shown_ms();
        let first = glance_macos::settings_window::gate::first_frame_ms();
        let work_at = glance_macos::settings_window::SETTINGS_WORK_MS.load(Ordering::Relaxed);
        let shown_at = glance_macos::settings_window::gate::shown_ms();
        log(format!(
            "GATE timeline request={request_at} work={work_at} shown={shown_at} first={first} request_to_work={} work_to_shown={} shown_to_first={} request_to_first={}",
            work_at.saturating_sub(request_at),
            shown_at.saturating_sub(work_at),
            first.saturating_sub(shown_at),
            first.saturating_sub(request_at)
        ));
        if std::env::var_os("GLANCE_FOCUS_PROBE").is_some() {
            let dir = std::env::var("GLANCE_FOCUS_CAPTURE_DIR").ok();
            for (kind, pane) in [("switch", 0usize), ("preview", 0), ("primary", 2)] {
                main(Box::new(move || {
                    glance_macos::settings_window::qa_select_pane(pane);
                }));
                std::thread::sleep(Duration::from_millis(250));
                if let Some(dir) = dir.as_ref() {
                    let path = format!("{dir}/hidden-{kind}-before.png");
                    main(Box::new(move || {
                        let _ = glance_macos::settings_window::qa_capture(&path);
                    }));
                }
                main(Box::new(move || {
                    glance_macos::settings_window::qa_focus(kind);
                }));
                std::thread::sleep(Duration::from_millis(350));
                if let Some(dir) = dir.as_ref() {
                    let path = format!("{dir}/hidden-{kind}.png");
                    main(Box::new(move || {
                        let _ = glance_macos::settings_window::qa_capture(&path);
                    }));
                }
            }
        }
        let (state_tx, state_rx) = mpsc::channel();
        glance_macos::settings_window::qa_schedule_main(move || {
            let _ = state_tx.send(glance_macos::settings_window::gate::stats());
        });
        let open_stats = state_rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
        notch_stats("open_ready");
        std::thread::sleep(Duration::from_millis(300));
        notch_stats("open_settled");
        let mut active_after = false;
        let mut key_after = false;
        let (state_tx, state_rx) = mpsc::channel();
        glance_macos::settings_window::qa_schedule_main(move || {
            let _ = state_tx.send(glance_macos::settings_window::gate::active_key());
        });
        if let Ok((a, k)) = state_rx.recv_timeout(Duration::from_secs(5)) {
            active_after = a;
            key_after = k;
        }
        // Target 1 starts at the user's request, not at the first build stage. Measuring
        // from `SETTINGS_WORK_MS` excluded the queued-open latency before the staged build
        // began, which is exactly the part the user waits through.
        let latency_origin = if request_at != 0 {
            request_at
        } else {
            glance_macos::settings_window::SETTINGS_WORK_MS.load(Ordering::Relaxed)
        };
        let frames = {
            let (tx, rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                let _ = tx.send(glance_macos::settings_window::gate_frame_report());
            });
            rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default()
        };
        log(format!("GATE frames={frames}"));
        let ca_report = |tag: &'static str| -> String {
            let (tx, rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                let _ = tx.send(glance_macos::settings_window::qa_ca_report(tag));
            });
            rx.recv_timeout(Duration::from_secs(5))
                .unwrap_or_else(|_| String::from("timeout"))
        };
        let trace_dump = |tag: &'static str| {
            let (tx, rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                let _ = tx.send((
                    glance_macos::settings_window::gate::trace_marks(),
                    glance_macos::settings_window::gate::tick_events(),
                ));
            });
            let (marks, ticks) = rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
            let text: Vec<String> = marks
                .iter()
                .map(|(name, us)| format!("{name}@{us}"))
                .collect();
            log(format!("GATE trace {tag} {}", text.join(",")));
            let gaps: Vec<String> = ticks
                .iter()
                .map(|(gap, us)| format!("{gap}ms@{us}"))
                .collect();
            log(format!("GATE ticks {tag} {}", gaps.join(",")));
            marks
        };
        if glance_macos::settings_window::ca_trace::enabled() {
            log(format!("GATE ca_open {}", ca_report("open")));
        }
        let vmmap = |tag: &str| {
            let path = harness_tmp(&format!("glance-vmmap-{tag}.txt"));
            if let Ok(file) = std::fs::File::create(&path) {
                let _ = std::process::Command::new("/usr/bin/vmmap")
                    .arg(std::process::id().to_string())
                    .arg("-summary")
                    .stdout(file)
                    .status();
            }
            path
        };
        if !ab {
            let baseline_vmmap = vmmap("baseline");
            log(format!("GATE vmmap tag=baseline path={baseline_vmmap}"));
        }
        let graphics_mb = |path: &str| vmmap_graphics_mb(path).unwrap_or(0.0);
        let mut graphics_checks: Vec<(String, f64)> = Vec::new();
        let mut failures: Vec<String> = Vec::new();
        #[cfg(feature = "harness")]
        macro_rules! harness_step {
            ($tag:expr) => {{
                let tag = $tag.to_string();
                let (tx, rx) = mpsc::channel();
                glance_macos::settings_window::qa_schedule_main(move || {
                    if tx
                        .send(glance_macos::settings_window::harness::snapshot())
                        .is_err()
                    {
                        // The gate thread is gone; nothing to report.
                    }
                });
                match rx.recv_timeout(Duration::from_secs(5)) {
                    Ok(snapshot) if snapshot.is_ok() => {
                        log(format!("HARNESS_STEP step={tag} ok=true violations=none"));
                    }
                    Ok(snapshot) => {
                        let summary = snapshot.summary();
                        log(format!("HARNESS_STEP step={tag} ok=false violations={summary}"));
                        failures.push(format!("target9 step={tag} violations={summary}"));
                    }
                    Err(_) => {
                        log(format!(
                            "HARNESS_STEP step={tag} ok=false violations=snapshot-timeout"
                        ));
                        failures
                            .push(format!("target9 step={tag} violations=snapshot-timeout"));
                    }
                }
            }};
        }
        #[cfg(not(feature = "harness"))]
        macro_rules! harness_step {
            ($tag:expr) => {};
        }
        // Live layout audit against the audited v1.3.2 titlebar band. Runs on the real panel
        // after it has been displayed; the capture is the window's own theme frame with the
        // traffic lights, no other app's pixels. Captures go to this account's own temp dir:
        // a fixed /tmp path is owned by whichever account wrote it first, and a Stage test
        // account could not overwrite one left by a console run.
        let layout_capture = |name: &str| -> String {
            std::env::temp_dir().join(name).to_string_lossy().into_owned()
        };
        let layout_audit = |tag: &'static str,
                            capture: Option<String>|
         -> glance_macos::settings_window::GateLayoutAudit {
            let (layout_tx, layout_rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                let _ = layout_tx.send(glance_macos::settings_window::gate_layout_audit(
                    tag,
                    capture.as_deref(),
                ));
            });
            layout_rx
                .recv_timeout(Duration::from_secs(20))
                .unwrap_or_else(|_| glance_macos::settings_window::GateLayoutAudit {
                    failures: vec![format!("target8 layout={tag} audit_timeout")],
                    report: format!("tag={tag} audit_timeout"),
                })
        };
        if !ab {
            let audit = layout_audit(
                "open",
                Some(layout_capture("glance-settings-layout-open.png")),
            );
            log(format!("GATE layout {}", audit.report));
            failures.extend(audit.failures);
            harness_step!("open");
        }
        // Staged chrome build: every stage must be a bounded unit (<= 4 ms), and the
        // 8 ms tick detector above covers the gap between stages.
        let (stages_tx, stages_rx) = mpsc::channel();
        glance_macos::settings_window::qa_schedule_main(move || {
            let _ = stages_tx.send(glance_macos::settings_window::gate::build_stages());
        });
        let stages = stages_rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
        log(format!("GATE build_stages={stages:?}"));
        // Main-thread CPU per stage (same order): wall >> CPU means the stage waited
        // (presentation, WindowServer), CPU ~ wall means it computed.
        let (cpu_tx, cpu_rx) = mpsc::channel();
        glance_macos::settings_window::qa_schedule_main(move || {
            let _ = cpu_tx.send(glance_macos::settings_window::gate::build_stage_cpu());
        });
        let stage_cpu = cpu_rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
        log(format!("GATE build_stages_cpu={stage_cpu:?}"));
        for (name, us) in &stages {
            // Chrome construction is a <=4 ms unit. Window/pane realization, first display
            // and layout phases run in their own turns and are held to the <=8 ms
            // interaction target; the window stage is reported separately (shell decision).
            let ceiling = match *name {
                // Accepted platform floor: NSPanel/WindowServer realization happens before
                // there is anything to click. Measured 14.3-25.5 ms (quiet 14.3-18.3, load
                // spike 25.5); capped at 26 ms.
                "window" => 26_000,
                "initial_pane" => 28_000,
                // `pane_raster` is the one viewport-bounded page draw in a post-show build
                // turn (REG-T146-1); it keeps the glyph raster out of the switch commit.
                "present" | "pane_build" | "pane_raster" | "pane_layout" | "pane_doc"
                | "pane_settle" | "predisplay_card" | "table_rows" | "table_layout"
                | "make_key" => 8_000,
                _ => 4_000,
            };
            if *us > ceiling {
                failures.push(format!(
                    "target3 stage={name} us={us} ceiling={ceiling}"
                ));
            }
        }
        if !stages.iter().any(|(name, _)| *name == "order_front") {
            failures.push(String::from("target3 order_front_stage_missing"));
        }
        if let Some((_, us)) = stages.iter().find(|(name, _)| *name == "window") {
            log(format!(
                "GATE accepted=window_realization us={us} ceiling=26000"
            ));
        }
        if let Some((_, us)) = stages.iter().find(|(name, _)| *name == "initial_pane") {
            log(format!(
                "GATE accepted=pre_show_initial_pane us={us} ceiling=28000"
            ));
        }
        let moves = glance_macos::settings_window::gate::move_samples();
        log(format!(
            "GATE prebuilds={} move_samples={moves:?}",
            glance_macos::settings_window::PANE_PREBUILDS.load(Ordering::Relaxed)
        ));
        let open_first_mb = footprint_mb().unwrap_or(0.0);
        log(format!(
            "GATE open_first_mb={open_first_mb:.2} open_first_resident_mb={:.2}",
            resident_mb().unwrap_or(0.0)
        ));
        let open_ms = shown.saturating_sub(latency_origin);
        let first_ms = first.saturating_sub(latency_origin);
        log(format!(
            "GATE open_ms={open_ms} first_frame_ms={first_ms} latency_origin=request active={active_after} key={key_after} frame_gaps={} max_frame_gap_ms={}",
            open_stats.frame_gaps, open_stats.max_frame_gap_ms
        ));
        trace_dump("open");
        let _pane_sample = if std::env::var_os("GLANCE_GATE_PANE_SAMPLE").is_some() {
            let pane_sample_path = harness_tmp("glance-pane-sample.txt");
            let child = std::process::Command::new("/usr/bin/sample")
                .arg(std::process::id().to_string())
                .args(["3", "1", "-file", pane_sample_path.as_str()])
                .spawn()
                .ok();
            log(format!("GATE pane_sample={pane_sample_path}"));
            child
        } else {
            None
        };
        // Keep the main queue awake and measure its responsiveness across the post-open
        // window. The 1 ms NSTimer coalesces to the next wake when the accessory app is
        // idle, which looked like a 35-39 ms "flush" but had no main-thread work in it.
        let probe_start = Instant::now();
        let mut probe_max_ms = 0u64;
        while probe_start.elapsed() < Duration::from_millis(400) {
            let t0 = Instant::now();
            let (probe_tx, probe_rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                let _ = probe_tx.send(());
            });
            if probe_rx.recv_timeout(Duration::from_millis(50)).is_ok() {
                probe_max_ms = probe_max_ms.max(t0.elapsed().as_millis() as u64);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        log(format!("GATE main_probe max_ms={probe_max_ms}"));
        trace_dump("prebuild");
        let (after_tx, after_rx) = mpsc::channel();
        glance_macos::settings_window::qa_schedule_main(move || {
            let _ = after_tx.send(glance_macos::settings_window::gate::stats());
        });
        let after_open_stats = after_rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
        log(format!(
            "GATE after_open frame_gaps={} max_frame_gap_ms={} main_block_ms={probe_max_ms}",
            after_open_stats.frame_gaps, after_open_stats.max_frame_gap_ms
        ));
        // The after-open window is idle: the 1 ms timer coalesces to the next wake, so
        // the queue round-trip is the main-thread-block metric here.
        if probe_max_ms > 8 {
            failures.push(format!(
                "target3 after_open main_probe_ms={probe_max_ms} tick_max={} gaps={}",
                after_open_stats.max_tick_gap_ms, after_open_stats.tick_gaps
            ));
        }
        // vmmap inspects the process and can briefly stall it, so take the first-frame
        // graphics sample after the after-open gap window has been read.
        let mut open_first_graphics: f64 = 0.0;
        if !ab {
            let open_first_vmmap = vmmap("open-first");
            open_first_graphics = graphics_mb(&open_first_vmmap);
            log(format!(
                "GATE open_first_graphics_mb={open_first_graphics:.2} vmmap={open_first_vmmap}"
            ));
        }

        // vmmap suspends the task; let the main queue drain before measuring a click,
        // otherwise the first switch inherits a 10 ms pre-handler stall that is not ours.
        std::thread::sleep(Duration::from_millis(1000));
        // target4: a non-key open is a normal-level window. The harness calibration keeps
        // its floating+1 override in every state.
        let open_level = {
            let (tx, rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                let _ = tx.send(glance_macos::settings_window::gate::current_level());
            });
            rx.recv_timeout(Duration::from_secs(5)).unwrap_or(None)
        };
        let expected_open_level = if std::env::var_os("GLANCE_SETTINGS_ABOVE_DISCORD").is_some() {
            4
        } else {
            0
        };
        log(format!(
            "GATE level_open level={open_level:?} expected={expected_open_level}"
        ));
        if open_level != Some(expected_open_level) {
            failures.push(format!(
                "target4 level_open={open_level:?} expected={expected_open_level}"
            ));
        }
        notch_stats("idle_before_switch");
        let idle_notch_presents = overlay.surface_stats().totals.presents;
        let mut switches: Vec<(usize, u64, u64, u64, u64)> = Vec::new();
        let mut ab_switch_visible: Option<u64> = None;
        let mut ab_switch_commit: Option<u64> = None;
        let mut ab_switch_changed: Option<u64> = None;
        if let Some(ms) = std::env::var("GLANCE_GATE_SWITCH_DELAY_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
        {
            std::thread::sleep(Duration::from_millis(ms));
        }
        for tab in [1usize, 2, 0] {
            let switch_sample_path = (tab == 1
                && std::env::var_os("GLANCE_GATE_SWITCH_SAMPLE").is_some())
            .then(|| harness_tmp("glance-switch-sample.txt"));
            let switch_sample = switch_sample_path.as_ref().and_then(|path| {
                let child = std::process::Command::new("/usr/bin/sample")
                    .arg(std::process::id().to_string())
                    .args(["2", "1", "-file", path.as_str()])
                    .spawn()
                    .ok();
                std::thread::sleep(Duration::from_millis(60));
                child
            });
            let click_at = Instant::now();
            // Reset and click in the same main-queue block: a display-link frame between
            // them used to seed LAST_FRAME_AT_MS and make the first post-click interval
            // look like a dropped frame.
            main(Box::new(move || {
                glance_macos::settings_window::gate::reset_frame_window();
                glance_macos::settings_window::gate::reset_tick_window();
                glance_macos::settings_window::gate::trace_reset();
                let _ = glance_macos::settings_window::gate::click_sidebar(tab);
            }));
            let seq_before = 0u64;
            let mut changed_at = None;
            while click_at.elapsed() < Duration::from_secs(3) {
                if active_tab() == Some(tab) {
                    changed_at = Some(click_at.elapsed().as_millis() as u64);
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            while glance_macos::settings_window::gate::frame_seq() <= seq_before
                && click_at.elapsed() < Duration::from_secs(3)
            {
                std::thread::sleep(Duration::from_millis(1));
            }
            let frame_at = glance_macos::settings_window::gate::last_frame_ms();
            std::thread::sleep(Duration::from_millis(80));
            let (stats_tx, stats_rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                let _ = stats_tx.send(glance_macos::settings_window::gate::stats());
            });
            let stats = stats_rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
            // Real main-thread block: round-trip a block through the main queue for 80 ms
            // after the switch frame. This replaces the old 1 ms NSTimer phase artefact.
            let probe_start = Instant::now();
            let mut main_block_ms = 0u64;
            while probe_start.elapsed() < Duration::from_millis(80) {
                let t0 = Instant::now();
                let (ptx, prx) = mpsc::channel();
                glance_macos::settings_window::qa_schedule_main(move || {
                    let _ = ptx.send(());
                });
                if prx.recv_timeout(Duration::from_millis(50)).is_ok() {
                    main_block_ms = main_block_ms.max(t0.elapsed().as_millis() as u64);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let (up_post, send_start, send_end, select_ms, handler_us) =
                glance_macos::settings_window::gate::click_timing();
            let visible = if frame_at == 0 || send_start == 0 {
                9999
            } else {
                frame_at.saturating_sub(send_start)
            };
            let commit = frame_at.saturating_sub(send_end);
            if tab == 1 {
                ab_switch_visible = Some(visible);
                ab_switch_commit = Some(commit);
                ab_switch_changed = changed_at;
            }
            // USER-ACCEPTED EXCEPTION (v1.3.3 review P2-6): the first Media switch is the
            // window's first non-General unhide (compositor + first-click dispatch), ~1-2
            // frames. The user accepted 17 ms / 1 dropped frame for tab 1 and that ceiling
            // lives in release.toml; do not tighten it here. Everything else keeps the
            // standard switch budget from the same file.
            // REG-147: see docs/regressions.md
            let (commit_limit, visible_limit, dropped_limit) = if tab == 1 {
                (
                    ceilings.settings_first_switch_commit_ms,
                    ceilings.settings_first_switch_ms,
                    ceilings.settings_first_switch_drops,
                )
            } else {
                (
                    ceilings.standard_switch_commit_ms,
                    ceilings.standard_switch_ms,
                    ceilings.standard_switch_drops,
                )
            };
            if tab == 1 {
                log(format!(
                    "GATE accepted=target2_media_first_switch visible_ms={visible} commit_ms={commit} dropped_frames={} ceilings={visible_limit}/{dropped_limit}",
                    stats.frame_gaps
                ));
            }
            if commit > commit_limit {
                failures.push(format!(
                    "target2 tab={tab} commit_ms={commit} ceiling={commit_limit}"
                ));
            }
            log(format!(
                "GATE switch tab={tab} changed_ms={:?} visible_ms={visible} dropped_frames={} max_drop_ms={} main_block_ms={main_block_ms} up_gap_ms={} send_ms={} appkit_ms={} handler_ms={} select_ms={} commit_ms={}",
                changed_at,
                stats.frame_gaps,
                stats.max_frame_gap_ms,
                send_start.saturating_sub(up_post),
                send_end.saturating_sub(send_start),
                send_end
                    .saturating_sub(send_start)
                    .saturating_sub(handler_us / 1000),
                handler_us / 1000,
                select_ms.saturating_sub(send_start),
                frame_at.saturating_sub(send_end)
            ));
            let switch_marks = trace_dump(match tab {
                1 => "switch1",
                2 => "switch2",
                _ => "switch0",
            });
            if tab == 1 {
                // Load-independent order: the transaction commit must precede the key
                // handover. A display tick before the commit is not a presentation boundary.
                let commit = switch_marks
                    .iter()
                    .position(|(name, _)| *name == "ho_commit");
                let key = switch_marks
                    .iter()
                    .position(|(name, _)| *name == "ho_key_begin");
                let ordered = commit.is_some() && key.is_some() && commit < key;
                log(format!(
                    "GATE handover_order commit={commit:?} key={key:?} ok={ordered}"
                ));
                if !ordered {
                    failures.push(format!(
                        "target2 handover_order commit={commit:?} key={key:?}"
                    ));
                }
            }
            notch_stats(match tab {
                1 => "switch1",
                2 => "switch2",
                _ => "switch0",
            });
            if tab == 1 {
                // REG-T155-2: the first click must not present a notch frame.
                let switch_notch_presents = overlay.surface_stats().totals.presents;
                log(format!(
                    "GATE notch_first_click before={idle_notch_presents} after={switch_notch_presents} delta={}",
                    switch_notch_presents.saturating_sub(idle_notch_presents)
                ));
                if switch_notch_presents != idle_notch_presents {
                    failures.push(format!(
                        "target2 notch_presents before={idle_notch_presents} after={switch_notch_presents}"
                    ));
                }
            }
            if let Some(mut child) = switch_sample {
                let _ = child.wait();
                if let Some(path) = switch_sample_path {
                    log(format!("GATE switch_sample={path}"));
                }
            }
            let pane_mb = footprint_mb().unwrap_or(0.0);
            if ab {
                log(format!("GATE pane_mb tab={tab} mb={pane_mb:.2}"));
            } else {
                let pane_vmmap = vmmap(&format!("open-tab{tab}"));
                let pane_graphics = graphics_mb(&pane_vmmap);
                graphics_checks.push((format!("open-tab{tab}"), pane_graphics));
                log(format!(
                    "GATE pane_mb tab={tab} mb={pane_mb:.2} graphics_mb={pane_graphics:.2}"
                ));
                log(format!("GATE vmmap tag=open-tab{tab} path={pane_vmmap}"));
            }
            switches.push((
                tab,
                visible,
                stats.frame_gaps,
                stats.max_frame_gap_ms,
                main_block_ms,
            ));
            harness_step!(format!("switch-{tab}"));
            std::thread::sleep(Duration::from_millis(120));
            if ab {
                break;
            }
        }

        // Toggle: the motion preview on General is visible and does not persist config.
        let _ = active_tab();
        main(Box::new(|| {
            let _ = glance_macos::settings_window::gate::click_sidebar(0);
        }));
        std::thread::sleep(Duration::from_millis(150));
        main(Box::new(|| {
            glance_macos::settings_window::gate::reset_frame_window();
        }));
        let (enabled_tx, enabled_rx) = mpsc::channel();
        glance_macos::settings_window::qa_schedule_main(move || {
            let _ = enabled_tx
                .send(glance_macos::settings_window::gate::control_enabled("motion-preview"));
        });
        let preview_enabled = enabled_rx.recv_timeout(Duration::from_secs(5)).unwrap_or(false);
        main(Box::new(|| {
            glance_macos::settings_window::qa_scroll(true);
        }));
        std::thread::sleep(Duration::from_millis(120));
        if !ab {
            let audit = layout_audit("scrolled", None);
            log(format!("GATE layout {}", audit.report));
            failures.extend(audit.failures);
        }
        main(Box::new(|| {
            let _ = glance_macos::settings_window::qa_scroll_control_into_view("motion-preview");
        }));
        std::thread::sleep(Duration::from_millis(1000));
        if !ab {
            main(Box::new(move || {
                let _ = if hidden {
                    glance_macos::settings_window::qa_capture_own(&harness_tmp(
                        "glance-toggle.png",
                    ))
                } else {
                    glance_macos::settings_window::qa_capture(&harness_tmp("glance-toggle.png"))
                };
            }));
        }
        let (hit_tx, hit_rx) = mpsc::channel();
        glance_macos::settings_window::qa_schedule_main(move || {
            let _ = hit_tx.send(glance_macos::settings_window::qa_hit_test_control(
                "motion-preview",
            ));
        });
        if let Ok(hit) = hit_rx.recv_timeout(Duration::from_secs(5)) {
            log(format!("GATE toggle_hit {hit}"));
        }
        let toggle_at = Instant::now();
        let toggle_at_ms = now_ms();
        main(Box::new(|| {
            let _ = glance_macos::settings_window::qa_perform_click("motion-preview");
        }));
        let toggle_sent_ms = now_ms();
        let seq_before = glance_macos::settings_window::gate::frame_seq();
        let mut preview = false;
        while toggle_at.elapsed() < Duration::from_secs(2) {
            if glance_macos::settings_window::gate::preview_at_ms() != 0 {
                preview = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        while glance_macos::settings_window::gate::frame_seq() <= seq_before
            && toggle_at.elapsed() < Duration::from_secs(2)
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        let toggle_frame = glance_macos::settings_window::gate::last_frame_ms();
        let (toggle_tx, toggle_rx) = mpsc::channel();
        glance_macos::settings_window::qa_schedule_main(move || {
            let _ = toggle_tx.send(glance_macos::settings_window::gate::stats());
        });
        let toggle_stats = toggle_rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
        let toggle_visible = if toggle_frame == 0 {
            9999
        } else {
            toggle_frame.saturating_sub(toggle_at_ms)
        };
        log(format!(
            "GATE toggle preview={preview} enabled={preview_enabled} visible_ms={toggle_visible} send_ms={} commit_ms={} frame_gaps={} max_frame_gap_ms={}",
            toggle_sent_ms.saturating_sub(toggle_at_ms),
            toggle_frame.saturating_sub(toggle_sent_ms),
            toggle_stats.frame_gaps, toggle_stats.max_frame_gap_ms
        ));
        // Let the preview animation finish before measuring idle CPU. AB mode
        // measures no idle CPU, so it does not pay this settle.
        if !ab {
            std::thread::sleep(Duration::from_millis(1200));
        }

        // Paired A/B quick finish (ADR 0014): the three primary measurements are
        // done (open stages above, first switch, Preview toggle). Emit them as one
        // machine-readable line, close Settings the normal way, and quit through
        // the same `GATE done` marker the scripts wait for. No ceiling/GATE fail
        // lines are emitted in this mode; a structurally broken run is reported
        // as GATE_AB_INVALID so the driver discards the repetition.
        if ab {
            let mut invalid: Vec<&str> = Vec::new();
            if !opened || first == 0 || shown == 0 || stages.is_empty() {
                invalid.push("settings_did_not_open");
            }
            if ab_switch_visible.is_none()
                || ab_switch_visible == Some(9999)
                || ab_switch_changed.is_none()
            {
                invalid.push("switch_timeout");
            }
            if preview_enabled && (!preview || toggle_visible == 9999) {
                invalid.push("preview_toggle_timeout");
            }
            if invalid.is_empty() {
                let stage_max = |entries: &[(&'static str, u64)], name: &str| -> Option<u64> {
                    entries
                        .iter()
                        .filter(|(entry_name, _)| *entry_name == name)
                        .map(|(_, us)| *us)
                        .max()
                };
                let mut object = serde_json::Map::new();
                for (key, stage) in [
                    ("pane_raster_us", "pane_raster"),
                    ("pane_layout_us", "pane_layout"),
                    ("pane_build_us", "pane_build"),
                ] {
                    if let Some(us) = stage_max(&stages, stage) {
                        let _ = object.insert(String::from(key), serde_json::Value::from(us));
                    }
                }
                for (key, stage) in [
                    ("pane_raster_cpu_us", "pane_raster"),
                    ("pane_layout_cpu_us", "pane_layout"),
                    ("pane_build_cpu_us", "pane_build"),
                ] {
                    if let Some(us) = stage_max(&stage_cpu, stage) {
                        let _ = object.insert(String::from(key), serde_json::Value::from(us));
                    }
                }
                if let Some(visible) = ab_switch_visible {
                    let _ = object.insert(
                        String::from("switch_visible_ms"),
                        serde_json::Value::from(visible),
                    );
                }
                if let Some(commit) = ab_switch_commit {
                    let _ = object.insert(
                        String::from("switch_commit_ms"),
                        serde_json::Value::from(commit),
                    );
                }
                if preview_enabled && toggle_visible != 9999 {
                    let _ = object.insert(
                        String::from("preview_visible_ms"),
                        serde_json::Value::from(toggle_visible),
                    );
                }
                if open_first_mb > 0.0 {
                    let _ = object.insert(
                        String::from("open_first_mb"),
                        serde_json::Value::from(open_first_mb),
                    );
                }
                // Close-cycle growth (ADR 0014 amendment 1): close, then four reopen/close
                // cycles through the full gate's own calls with the same short settle in both
                // A/B arms. The leak signal is the live Rust heap (the counting allocator),
                // measured from the close after cycle 1 (one-time warm caches excluded) to the
                // close after cycle 4; the footprint, which lazy release and compression move by
                // megabytes, is reported beside it. A cycle that does not open leaves both out.
                let close_settled = || -> (f64, i64) {
                    let close_at = Instant::now();
                    main(Box::new(glance_macos::settings_window::close_active));
                    while close_at.elapsed() < Duration::from_secs(5) {
                        if !glance_macos::settings_window::is_open() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    glance_macos::memory::request_malloc_trim(0);
                    std::thread::sleep(Duration::from_millis(2000));
                    (
                        footprint_mb().unwrap_or(0.0),
                        procwatch::alloc::heap().map_or(-1, |heap| heap.live),
                    )
                };
                let first_close = close_settled();
                let mut closes = vec![first_close];
                let mut cycles_ok = first_close.0 > 0.0;
                for _cycle in 1..=4 {
                    if !cycles_ok {
                        break;
                    }
                    let cycle_peer = peer_bundle.clone();
                    main(Box::new(move || {
                        glance_macos::focus::activate_bundle(&cycle_peer);
                    }));
                    std::thread::sleep(Duration::from_millis(200));
                    let opened = open_settings_menu_on_main(&ctx, Duration::from_secs(20));
                    let wait_cycle = Instant::now();
                    let mut ready =
                        settings_status(&settings_slot).is_some_and(|s| s.is_ready());
                    while !ready && wait_cycle.elapsed() < Duration::from_secs(6) {
                        ready = settings_status(&settings_slot).is_some_and(|s| s.is_ready());
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    std::thread::sleep(Duration::from_millis(400));
                    if !opened || !ready {
                        cycles_ok = false;
                        break;
                    }
                    let closed = close_settled();
                    cycles_ok = closed.0 > 0.0 && closed.1 >= 0;
                    closes.push(closed);
                }
                if first_close.0 > 0.0 {
                    let _ = object.insert(
                        String::from("close_first_mb"),
                        serde_json::Value::from(first_close.0),
                    );
                }
                if cycles_ok && closes.len() == 5 {
                    let (warm, last) = (closes[1], closes[4]);
                    let _ = object.insert(
                        String::from("close_growth_mb"),
                        serde_json::Value::from(last.0 - warm.0),
                    );
                    let _ = object.insert(
                        String::from("close_heap_growth_kb"),
                        serde_json::Value::from((last.1 - warm.1) as f64 / 1024.0),
                    );
                }
                let _ = object.insert(
                    String::from("controllers_after_close"),
                    serde_json::Value::from(glance_macos::settings_window::live_controllers()),
                );
                let _ = object.insert(
                    String::from("telemetry_workers_after_close"),
                    serde_json::Value::from(
                        glance_macos::settings_window::live_telemetry_workers(),
                    ),
                );
                let json = serde_json::to_string(&serde_json::Value::Object(object))
                    .unwrap_or_else(|_| String::from("{}"));
                log(format!("GATE_AB {json}"));
            } else {
                log(format!("GATE_AB_INVALID reason={}", invalid.join(",")));
                let close_at = Instant::now();
                main(Box::new(glance_macos::settings_window::close_active));
                while close_at.elapsed() < Duration::from_secs(5) {
                    if !glance_macos::settings_window::is_open() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            log(String::from("GATE done"));
            app.quit();
            return;
        }

        let (level_tx, level_rx) = mpsc::channel();
        glance_macos::settings_window::qa_schedule_main(move || {
            let _ = level_tx.send(glance_macos::settings_window::gate::level_transition_check());
        });
        let level = level_rx.recv_timeout(Duration::from_secs(5)).unwrap_or(None);
        log(format!("GATE level_check={level:?}"));

        // Idle CPU per pane, instruments stopped so the measurement is the product's own.
        main(Box::new(glance_macos::settings_window::gate::stop_instruments));
        let mut idle: Vec<(usize, f64)> = Vec::new();
        let idle_secs: u64 = if fast { 2 } else { 30 };
        for pane in [0usize, 1, 2] {
            main(Box::new(move || {
                let _ = glance_macos::settings_window::gate::click_sidebar(pane);
            }));
            // Let the pane switch's compositor/scroll transient end before measuring the
            // product's steady state.
            std::thread::sleep(Duration::from_secs(3));
            main(Box::new(glance_macos::settings_window::qa_ca_reset_draws));
            let (pointer_tx, pointer_rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                let _ = pointer_tx
                    .send(glance_macos::settings_window::gate::pointer_inside_window());
            });
            let inside = pointer_rx.recv_timeout(Duration::from_secs(5)).unwrap_or(true);
            let threads0 = thread_cpu();
            let cpu0 = cpu_seconds().unwrap_or(0.0);
            std::thread::sleep(Duration::from_secs(idle_secs));
            let cpu1 = cpu_seconds().unwrap_or(0.0);
            let threads1 = thread_cpu();
            let pct = (cpu1 - cpu0) / idle_secs as f64 * 100.0;
            let threads = thread_delta(&threads0, &threads1);
            let thread_log: Vec<String> = threads
                .iter()
                .filter(|(_, seconds)| *seconds > 0.000_01)
                .take(6)
                .map(|(name, seconds)| {
                    format!("{name}={:.3}%", seconds / idle_secs as f64 * 100.0)
                })
                .collect();
            log(format!(
                "GATE idle pane={pane} cpu_pct={pct:.3} seconds={idle_secs} pointer_inside={inside} threads=[{}]",
                thread_log.join(" ")
            ));
            if glance_macos::settings_window::ca_trace::enabled() {
                let tag = match pane {
                    0 => "idle0",
                    1 => "idle1",
                    _ => "idle2",
                };
                log(format!(
                    "GATE ca_idle pane={pane} cpu_pct={pct:.3} {}",
                    ca_report(tag)
                ));
            }
            idle.push((pane, pct));
        }
        // The sample must have run on the serial queue, not on main.
        let telemetry_log = glance_core::data_root::DataRoot::resolve()
            .ok()
            .and_then(|root| std::fs::read_to_string(root.log_file("Glance.log")).ok())
            .unwrap_or_default();
        let telemetry_off_main = telemetry_log.lines().any(|line| {
            line.contains("code=settings.telemetry") && line.contains("main=false")
        });
        log(format!("GATE telemetry_off_main={telemetry_off_main}"));
        if !telemetry_off_main {
            failures.push(String::from("target5 telemetry_sample_not_on_worker"));
        }
        // Record the Memory pane's worst case, then settle on General. The layer-only
        // drawing keeps the accelerated-CG pool at zero in both states.
        let memory_pane_vmmap = vmmap("open-memory-pane");
        let memory_pane_graphics_mb = graphics_mb(&memory_pane_vmmap);
        graphics_checks.push((String::from("open-memory-pane"), memory_pane_graphics_mb));
        main(Box::new(|| {
            let _ = glance_macos::settings_window::gate::click_sidebar(0);
        }));
        std::thread::sleep(Duration::from_secs(wait_secs(10)));
        let path = harness_tmp("glance-general-idle.txt");
        let _ = std::process::Command::new("/usr/bin/sample")
            .arg(std::process::id().to_string())
            .arg("3")
            .arg("1")
            .arg("-file")
            .arg(&path)
            .status();
        log(format!("GATE idle_sample path={path}"));
        // Settled open: the layer-only build never acquires the accelerated-CG renderer, so
        // the pool is asserted here and at every other post-first-frame sample; the
        // first-frame peak is reported as evidence only.
        let open_vmmap = vmmap("open-settled");
        let open_graphics_mb = graphics_mb(&open_vmmap);
        graphics_checks.push((String::from("open-settled"), open_graphics_mb));
        let open_mb = footprint_mb().unwrap_or(0.0);
        log(format!(
            "GATE memory_open_mb={open_mb:.2} memory_open_resident_mb={:.2} open_graphics_mb={open_graphics_mb:.2} memory_pane_graphics_mb={memory_pane_graphics_mb:.2} vmmap={open_vmmap}",
            resident_mb().unwrap_or(0.0)
        ));

        // Resize proof: the band is re-read from contentLayoutRect, not cached at build.
        main(Box::new(|| {
            glance_macos::settings_window::qa_scroll(false);
        }));
        std::thread::sleep(Duration::from_millis(120));
        main(Box::new(|| {
            glance_macos::settings_window::qa_resize(860.0, 620.0);
        }));
        std::thread::sleep(Duration::from_millis(400));
        let audit = layout_audit(
            "resized-860x620",
            Some(layout_capture("glance-settings-layout-resized.png")),
        );
        log(format!("GATE layout {}", audit.report));
        failures.extend(audit.failures);
        harness_step!("resize-860x620");
        main(Box::new(|| {
            glance_macos::settings_window::qa_resize(720.0, 500.0);
        }));
        std::thread::sleep(Duration::from_millis(400));
        let audit = layout_audit("resized-back-720x500", None);
        log(format!("GATE layout {}", audit.report));
        failures.extend(audit.failures);
        harness_step!("resize-720x500");

        let close_at = Instant::now();
        main(Box::new(glance_macos::settings_window::close_active));
        let mut closed = false;
        while close_at.elapsed() < Duration::from_secs(5) {
            if !glance_macos::settings_window::is_open() {
                closed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        harness_step!("close");
        glance_macos::memory::request_malloc_trim(0);
        std::thread::sleep(Duration::from_millis(2000));
        let close2s_vmmap = vmmap("close2s");
        let close2s_graphics = graphics_mb(&close2s_vmmap);
        graphics_checks.push((String::from("close2s"), close2s_graphics));
        log(format!(
            "GATE vmmap tag=close2s path={close2s_vmmap} graphics_mb={close2s_graphics:.2}"
        ));
        let heap_path = harness_tmp("glance-heap-close2s.txt");
        if let Ok(file) = std::fs::File::create(&heap_path) {
            let _ = std::process::Command::new("/usr/bin/heap")
                .arg(std::process::id().to_string())
                .arg("-sortBySize")
                .stdout(file)
                .stderr(std::process::Stdio::null())
                .status();
        }
        log(format!("GATE heap_close2s path={heap_path}"));
        std::thread::sleep(Duration::from_secs(wait_secs(8)));
        let close10s_vmmap = vmmap("close10s");
        let close10s_graphics = graphics_mb(&close10s_vmmap);
        graphics_checks.push((String::from("close10s"), close10s_graphics));
        log(format!(
            "GATE close10_mb={:.2} graphics_mb={close10s_graphics:.2} vmmap={close10s_vmmap}",
            footprint_mb().unwrap_or(0.0)
        ));
        std::thread::sleep(Duration::from_secs(wait_secs(20)));
        let close30s_vmmap = vmmap("close30s");
        let close30s_graphics = graphics_mb(&close30s_vmmap);
        graphics_checks.push((String::from("close30s"), close30s_graphics));
        log(format!(
            "GATE close30_mb={:.2} close30_resident_mb={:.2} graphics_mb={close30s_graphics:.2} vmmap={close30s_vmmap}",
            footprint_mb().unwrap_or(0.0),
            resident_mb().unwrap_or(0.0)
        ));
        let after_mb = footprint_mb().unwrap_or(0.0);
        // Everything of ours must be gone: the window, controller, panes, observers and
        // the joined telemetry worker. AppKit's first-window caches are not ours.
        std::thread::sleep(Duration::from_millis(500));
        let controllers_after = glance_macos::settings_window::live_controllers();
        let telemetry_after = glance_macos::settings_window::live_telemetry_workers();
        log(format!(
            "GATE close_retained controllers={controllers_after} telemetry_workers={telemetry_after}"
        ));

        // Two more open/close cycles. Once warm, every further cycle must settle within
        // +1 MB of the first close (the one-time AppKit warm happens in cycle 1).
        let mut cycle_closed: Vec<f64> = Vec::new();
        for cycle in 2..=3 {
            let cycle_peer = peer_bundle.clone();
            main(Box::new(move || {
                glance_macos::focus::activate_bundle(&cycle_peer);
            }));
            std::thread::sleep(Duration::from_millis(200));
            let opened = open_settings_menu_on_main(&ctx, Duration::from_secs(20));
            let wait_cycle = Instant::now();
            let mut ready = settings_status(&settings_slot).is_some_and(|s| s.is_ready());
            while !ready && wait_cycle.elapsed() < Duration::from_secs(6) {
                ready = settings_status(&settings_slot).is_some_and(|s| s.is_ready());
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(400));
            harness_step!(format!("reopen-{cycle}"));
            main(Box::new(glance_macos::settings_window::close_active));
            std::thread::sleep(Duration::from_secs(wait_secs(12)));
            glance_macos::memory::request_malloc_trim(0);
            std::thread::sleep(Duration::from_millis(500));
            let closed_mb = footprint_mb().unwrap_or(0.0);
            let closed_vmmap = vmmap(&format!("cycle{cycle}"));
            let closed_graphics_mb = graphics_mb(&closed_vmmap);
            graphics_checks.push((format!("cycle{cycle}"), closed_graphics_mb));
            cycle_closed.push(closed_mb);
            log(format!(
                "GATE cycle={cycle} opened={opened} ready={ready} closed_mb={closed_mb:.2} closed_graphics_mb={closed_graphics_mb:.2} controllers={} telemetry_workers={}",
                glance_macos::settings_window::live_controllers(),
                glance_macos::settings_window::live_telemetry_workers()
            ));
        }
        let cpu_total = cpu_seconds().unwrap_or(0.0) - baseline_cpu;
        log(format!(
            "GATE memory_close closed={closed} close_ms={} after_mb={after_mb:.2} cpu_total_s={cpu_total:.3}",
            close_at.elapsed().as_millis()
        ));
        let rechecks = ctx.calendar_rechecks();
        log(format!("GATE calendar_rechecks={rechecks}"));

        // Verdict ---------------------------------------------------------------------------
        if !(first_ms > 0 && first_ms < 150) {
            failures.push(format!("target1 first_frame_ms={first_ms}"));
        }
        // REG-T155-1: see docs/regressions.md
        // The one focus rule: with another app frontmost, opening Settings must not make the
        // non-activating panel key (the user's keystrokes would land in Settings). When the
        // test app is active, keeping the panel key on open is the delivered behaviour.
        // This is the real hidden gate path: the peer owns virtual frontmost focus when the
        // status-menu open runs, so the old unconditional makeKeyWindow showed up here as
        // key=true while active=false.
        let keys_expected = glance_core::settings::settings_may_take_keys(
            ctx.settings_open_mode(),
            SettingsKeyTrigger::Open,
            active_after,
        );
        log(format!(
            "GATE open_keys expected={keys_expected} key={key_after} active={active_after} mode={:?}",
            ctx.settings_open_mode()
        ));
        if key_after != keys_expected {
            failures.push(format!(
                "target1 key={key_after} expected={keys_expected} active={active_after}"
            ));
        }
        if !frontmost_ok {
            failures.push(String::from("target1 frontmost-not-peer"));
        }
        for (tab, visible, dropped, max_drop, main_block) in &switches {
            let (_, visible_limit, dropped_limit) = if *tab == 1 {
                (
                    ceilings.settings_first_switch_commit_ms,
                    ceilings.settings_first_switch_ms,
                    ceilings.settings_first_switch_drops,
                )
            } else {
                (
                    ceilings.standard_switch_commit_ms,
                    ceilings.standard_switch_ms,
                    ceilings.standard_switch_drops,
                )
            };
            if *visible > visible_limit {
                failures.push(format!(
                    "target2 tab={tab} visible_ms={visible} ceiling={visible_limit}"
                ));
            }
            if *main_block > 0 {
                failures.push(format!(
                    "target3 tab={tab} main_block_ms={main_block} hard-ceiling=0"
                ));
            }
            if *dropped > dropped_limit {
                failures.push(format!(
                    "target3 tab={tab} dropped_frames={dropped} max_drop={max_drop} ceiling={dropped_limit}"
                ));
            }
        }
        // Preview is a window-server CA animation commit. Its ceiling lives in
        // release.toml; re-check on a quiet machine during final certification. The record
        // names the measured verdict, so it can never read as a pass when the ceiling is
        // missed.
        if preview_enabled {
            let preview_pass = toggle_visible <= ceilings.settings_preview_ms
                && toggle_stats.frame_gaps <= ceilings.settings_preview_drops;
            log(format!(
                "GATE preview_ca_commit result={} visible_ms={toggle_visible} gaps={} max_gap_ms={} ceiling_ms={} ceiling_gaps={}",
                if preview_pass { "pass" } else { "fail" },
                toggle_stats.frame_gaps,
                toggle_stats.max_frame_gap_ms,
                ceilings.settings_preview_ms,
                ceilings.settings_preview_drops
            ));
            if !preview_pass {
                failures.push(format!(
                    "target2 preview visible_ms={toggle_visible} gaps={} ceilings={}/{}",
                    toggle_stats.frame_gaps,
                    ceilings.settings_preview_ms,
                    ceilings.settings_preview_drops
                ));
            }
        }

        let expected_key_level = if std::env::var_os("GLANCE_SETTINGS_ABOVE_DISCORD").is_some() {
            4
        } else {
            3
        };
        if let Some((initial, normal, restored)) = level
            && (initial != expected_key_level
                || normal != 0
                || restored != expected_key_level)
        {
            failures.push(format!(
                "target4 level_initial={initial} normal={normal} restored={restored} expected={expected_key_level}/0/{expected_key_level}"
            ));
        }
        let moves = toggle_stats.window_moves;
        if moves > 0 {
            failures.push(format!("target4 window_moves={moves}"));
        }
        for (pane, pct) in &idle {
            if *pct > 0.1 {
                failures.push(format!("target5 pane={pane} cpu_pct={pct:.3}"));
            }
        }
        // The accelerated-CG pool must be gone on every post-first-frame sample: open
        // settles, every pane switch, the live Memory pane, close, and warm cycles.
        // `open_first_graphics_mb` is the one-time first-frame peak (reported, not gated).
        for (tag, mb) in &graphics_checks {
            if *mb > ceilings.settings_graphics_mb {
                failures.push(format!(
                    "target7 graphics tag={tag} mb={mb:.2} ceiling={:.2}",
                    ceilings.settings_graphics_mb
                ));
            }
        }
        let graphics_max = graphics_checks
            .iter()
            .map(|(_, mb)| *mb)
            .fold(0.0_f64, f64::max);
        log(format!(
            "GATE graphics_max_mb={graphics_max:.2} samples={graphics_checks:?} open_first_graphics_mb={open_first_graphics:.2}"
        ));
        if rechecks == 0 {
            failures.push(String::from("target6 calendar_rechecks=0"));
        }
        // Memory ranges. The first native window permanently warms ~11 MB of AppKit /
        // SwiftUI / CoreUI caches in any app on macOS 27 (measured with an empty window
        // and a plain Swift probe); that is the platform floor, not Glance state. The
        // settled open range covers the retained panes; the graphics limit is the
        // residual Core Animation pool (a Rune device would be ~50 MB). Both come from
        // release.toml; a final run refuses to read them from the environment. The floor
        // is the development goal; only a reading above the maximum fails.
        let (open_range, close_range) = match &memory_ceilings {
            Ok(memory) => (memory.open_range(), memory.closed_range()),
            Err(error) => {
                failures.push(format!("target7 {error}"));
                (
                    glance_core::ceilings::MemoryRange::new(
                        ceilings.settings_open_floor_mb,
                        ceilings.settings_open_mb,
                    ),
                    glance_core::ceilings::MemoryRange::new(
                        ceilings.settings_closed_floor_mb,
                        ceilings.settings_closed_mb,
                    ),
                )
            }
        };
        let mut range_lines = Vec::new();
        let mut above_floor_lines = Vec::new();
        for (name, range, measured) in [
            ("settings_open_mb", open_range, open_mb),
            ("settings_closed_mb", close_range, after_mb),
        ] {
            let verdict = range.classify(measured);
            let line = range.gate_line(name, measured);
            if verdict == glance_core::ceilings::MemoryVerdict::AboveFloor {
                above_floor_lines.push(line.clone());
            }
            range_lines.push(line);
        }
        if !open_range.classify(open_mb).passed() {
            failures.push(format!(
                "target7 open_mb={open_mb:.2} ceiling={:.2}",
                open_range.max_mb
            ));
        }
        if open_graphics_mb > ceilings.settings_graphics_mb {
            failures.push(format!(
                "target7 open_graphics_mb={open_graphics_mb:.2} ceiling={:.2}",
                ceilings.settings_graphics_mb
            ));
        }
        if !close_range.classify(after_mb).passed() {
            failures.push(format!(
                "target7 after_mb={after_mb:.2} ceiling={:.2} baseline={baseline:.2}",
                close_range.max_mb
            ));
        }
        for line in &range_lines {
            log(line.clone());
        }
        if controllers_after != 0 {
            failures.push(format!("target7 controllers_after_close={controllers_after}"));
        }
        if telemetry_after != 0 {
            failures.push(format!(
                "target7 telemetry_workers_after_close={telemetry_after}"
            ));
        }
        for (index, closed_mb) in cycle_closed.iter().enumerate() {
            let cycle = index + 2;
            if *closed_mb > after_mb + 1.0 {
                failures.push(format!(
                    "target7 cycle={cycle} closed_mb={closed_mb:.2} first_close={after_mb:.2}"
                ));
            }
        }
        if let (Some(_first), Some(last)) = (cycle_closed.first(), cycle_closed.last())
            && *last > after_mb + 2.0
        {
            failures.push(format!(
                "target7 three_cycle_growth={:.2} first_close={after_mb:.2} last={last:.2}",
                last - after_mb
            ));
        }
        for failure in &failures {
            log(format!("GATE fail={failure}"));
        }
        if failures.is_empty() {
            log(String::from("GATE PASS"));
        } else {
            log(format!("GATE FAIL count={}", failures.len()));
        }
        // Final range block: every row above its floor is listed with its number. Above the
        // floor is reported, not failed; below the floor is the development goal.
        log(format!(
            "GATE_RANGE_SUMMARY rows={} above_floor={}",
            range_lines.len(),
            above_floor_lines.len()
        ));
        for line in &above_floor_lines {
            log(line.clone());
        }
        log(String::from("GATE done"));
        app.quit();
    });
    if let Err(err) = spawned {
        eprintln!("glance: gate-settings harness thread failed: {err}");
    }
}

/// Focus A/B harness: 20 cold opens per mode, real status menu, repo peer frontmost.
#[cfg(target_os = "macos")]
#[allow(clippy::let_underscore_must_use)]
fn spawn_focus_ab_harness(ctx: HostContext) {
    use std::io::Write;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    let settings_slot = ctx.settings_slot();
    let app = ctx.app_handle();
    let ctx_for_thread = ctx.clone();

    let args: Vec<String> = std::env::args().collect();
    let arg = |key: &str| {
        let prefix = format!("{key}=");
        args.iter()
            .find_map(|value| value.strip_prefix(&prefix).map(str::to_owned))
            .or_else(|| {
                args.iter()
                    .position(|value| value == key)
                    .and_then(|index| args.get(index + 1))
                    .cloned()
            })
    };
    let mode = arg("--ab-mode").unwrap_or_else(|| String::from("after-menu"));
    let runs: usize = arg("--ab-runs")
        .and_then(|value| value.parse().ok())
        .unwrap_or(20);
    let path = arg("--ab-out").unwrap_or_else(|| harness_tmp("glance-focus-ab.log"));
    if let Ok(mut file) = std::fs::File::create(&path) {
        let _ = writeln!(
            file,
            "AB start mode={mode} runs={runs} pid={}",
            std::process::id()
        );
    }
    let log = Arc::new(move |line: String| {
        if let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(&path) {
            let _ = writeln!(file, "{line}");
        }
        eprintln!("{line}");
    });

    let spawned = std::thread::Builder::new()
    .name("glance-focus-ab".into())
    .spawn(move || {
        let ctx = ctx_for_thread;
        let main = |f: Box<dyn FnOnce() + Send>| {
            let (tx, rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                f();
                tx.send(()).ok();
            });
            let _ = rx.recv_timeout(Duration::from_secs(30));
        };
        let collect = |slot: &SettingsSlot| {
            let slot = Arc::clone(slot);
            let (tx, rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                let (active, key) = glance_macos::settings_window::gate::active_key();
                let slider = glance_macos::settings_window::gate::slider_value("hover-slider");
                let responder = glance_macos::settings_window::gate::first_responder_class();
                let front = glance_macos::settings_window::gate::frontmost_bundle();
                let lights = glance_macos::settings_window::gate::traffic_lights();
                let popup = glance_macos::settings_window::gate::control_enabled("display");
                let _ = slot;
                let _ = tx.send((active, key, slider, responder, front, lights, popup));
            });
            rx.recv_timeout(Duration::from_secs(10)).unwrap_or_default()
        };
        let tab = || {
            let (tx, rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                let _ = tx.send(glance_macos::settings_window::qa_active_tab());
            });
            rx.recv_timeout(Duration::from_secs(10)).ok().flatten()
        };
        let wait_ready = |slot: &SettingsSlot| {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(6) {
                if settings_status(slot).is_some_and(|status| status.is_ready()) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(4));
            }
            false
        };
        let open_menu = || open_settings_menu_on_main(&ctx, Duration::from_secs(15));
        let close = || {
            main(Box::new(glance_macos::settings_window::close_active));
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(4) {
                if !glance_macos::settings_window::is_open() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            false
        };

        let activation = match mode.as_str() {
            "b" | "panel" => glance_macos::settings_window::ActivationMode::NonactivatingPanel,
            "a" | "after-menu" => glance_macos::settings_window::ActivationMode::AfterMenu,
            _ => glance_macos::settings_window::ActivationMode::Immediate,
        };
        glance_macos::settings_window::set_activation_mode(activation);
        // Repo peer frontmost.
        let peer_bundle = gate_peer_bundle();
        let initial_peer = peer_bundle.clone();
        main(Box::new(move || {
            glance_macos::focus::activate_bundle(&initial_peer);
        }));
        std::thread::sleep(Duration::from_millis(500));

        let mut pass_active = 0;
        let mut pass_key = 0;
        let mut pass_click = 0;
        let mut pass_keyboard = 0;
        let mut pass_arrow = 0;
        let mut pass_esc = 0;
        let mut pass_cmdw = 0;
        let mut pass_front = 0;
        let mut pass_lights = 0;
        for run in 0..runs {
            if glance_macos::settings_window::is_open() {
                let _ = close();
                std::thread::sleep(Duration::from_millis(1000));
            }
            let run_peer = peer_bundle.clone();
            main(Box::new(move || {
                glance_macos::focus::activate_bundle(&run_peer);
            }));
            std::thread::sleep(Duration::from_millis(1000));
            let opened = open_menu();
            let ready = opened && wait_ready(&settings_slot);
            std::thread::sleep(Duration::from_millis(400));
            let (active, key, _slider_before, responder_before, front, lights, popup) =
                collect(&settings_slot);
            main(Box::new(|| {
                let _ = glance_macos::settings_window::gate::click_sidebar(1);
            }));
            std::thread::sleep(Duration::from_millis(80));
            let clicked_tab = tab();
            let keyboard = false;
            let arrow = false;
            let responder_after = responder_before.clone();
            main(Box::new(|| {
                let _ = glance_macos::settings_window::gate::key_escape();
            }));
            std::thread::sleep(Duration::from_millis(1000));
            let closed_esc = !glance_macos::settings_window::is_open();
            let mut closed_cmdw = false;
            if closed_esc {
                std::thread::sleep(Duration::from_millis(200));
                let _ = open_menu();
                let _ = wait_ready(&settings_slot);
                std::thread::sleep(Duration::from_millis(300));
                main(Box::new(|| {
                    let _ = glance_macos::settings_window::gate::key_cmd_w();
                }));
                std::thread::sleep(Duration::from_millis(1000));
                closed_cmdw = !glance_macos::settings_window::is_open();
            }
            let slider_changed = false;
            let front_stable = front.as_deref() != Some(settings_bundle_id());
            pass_active += u8::from(active) as usize;
            pass_key += u8::from(key) as usize;
            pass_click += u8::from(clicked_tab == Some(1)) as usize;
            pass_keyboard += u8::from(keyboard) as usize;
            pass_arrow += u8::from(arrow) as usize;
            pass_esc += u8::from(closed_esc) as usize;
            pass_cmdw += u8::from(closed_cmdw) as usize;
            pass_front += u8::from(front_stable) as usize;
            pass_lights += u8::from(lights) as usize;
            log(format!(
                "AB run={run} mode={mode} opened={opened} ready={ready} active={active} key={key} click_tab={clicked_tab:?} tab_key={keyboard} arrow={arrow} slider_changed={slider_changed} popup_enabled={popup} lights={lights} esc={closed_esc} cmdw={closed_cmdw} front={front:?} responder={responder_before:?}->{responder_after:?}"
            ));
        }
        log(format!(
            "AB_SUMMARY mode={mode} runs={runs} active={pass_active} key={pass_key} click={pass_click} tab_key={pass_keyboard} arrow={pass_arrow} esc={pass_esc} cmdw={pass_cmdw} front_stable={pass_front} lights={pass_lights}"
        ));
        app.quit();
    });
    if let Err(err) = spawned {
        eprintln!("glance: focus-ab harness thread failed: {err}");
    }
}

#[cfg(target_os = "macos")]
fn settings_bundle_id() -> &'static str {
    "com.heyimteee.glance.dev.gate"
}

pub(crate) fn spawn_open_settings(ctx: HostContext) {
    let overlay = ctx.overlay();
    let settings_slot = ctx.settings_slot();
    // Manual live check: `--open-settings memory|general` opens the real Settings window
    // without any capture/QA instrumentation, so footprint and CPU can be measured externally.
    if let Some(index) = std::env::args().position(|arg| arg == "--open-settings") {
        let tab = std::env::args()
            .nth(index + 1)
            .unwrap_or_else(|| String::from("general"));
        let capture_path = std::env::args()
            .position(|arg| arg == "--open-settings-capture")
            .and_then(|index| std::env::args().nth(index + 1));
        let open_overlay = overlay.clone();
        let open_slot = Arc::clone(&settings_slot);
        if let Err(err) = std::thread::Builder::new()
            .name("glance-open-settings".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(2000));
                open_overlay.update(move |state, tx| {
                    let action = if tab == "memory" {
                        TrayAction::OpenMemoryMonitor
                    } else {
                        TrayAction::OpenSettings
                    };
                    let _ = state.dispatch(PlatformEvent::TrayAction(action), tx);
                });
                if let Some(path) = capture_path {
                    std::thread::sleep(Duration::from_secs(7));
                    eprintln!(
                        "OPEN_SETTINGS status={:?}",
                        settings_status(&open_slot).map(|status| (
                            status.is_open(),
                            status.is_visible(),
                            status.is_ready()
                        ))
                    );
                    open_overlay.update(move |_state, _tx| {
                        let _captured = glance_macos::settings_window::qa_capture(&path);
                    });
                }
            })
        {
            eprintln!("glance: failed to spawn open-settings thread: {err}");
        }
    }
}

// Real-input certification (opt-in): the app waits for real HID events from the driver.
pub(crate) fn spawn_real_input(ctx: HostContext) {
    glance_macos::settings_window::set_real_input(true);
    let real_ctx = ctx;
    let real_app = real_ctx.app_handle();
    std::thread::Builder::new()
        .name("glance-real-input".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            let (tx, rx) = std::sync::mpsc::channel();
            let rect_ctx = real_ctx.clone();
            glance_macos::settings_window::qa_schedule_main(move || {
                glance_macos::settings_window::gate::arm();
                glance_macos::settings_window::gate::install_mouse_monitor();
                glance_macos::settings_window::gate::install_key_monitor();
                let rect = rect_ctx.status_item_rect();
                if let Some(rect) = rect
                    && let Ok(root) = glance_core::data_root::DataRoot::resolve()
                {
                    std::fs::create_dir_all(root.logs_dir()).ok();
                    let path = root.log_file("GlanceDev-targets.log");
                    let text = format!(
                        "status x={:.1} y={:.1} w={:.1} h={:.1}\n",
                        rect[0], rect[1], rect[2], rect[3]
                    );
                    std::fs::write(path, text).ok();
                }
                tx.send(()).ok();
            });
            rx.recv_timeout(Duration::from_secs(10)).ok();
            let _ = real_app;
        })
        .ok();
}

// Cold first-open harness: simulates choosing "Settings…" from the status-item menu while
// menu tracking is active, then probes the first Settings window with real clicks. The menu
// is opened from the main queue, not from inside a Rune/winit event callback.
pub(crate) fn spawn_cold_open(ctx: HostContext) {
    let cold_slot = ctx.settings_slot();
    let cold_app = ctx.app_handle();
    let menu_ctx = ctx.clone();
    if let Err(err) = std::thread::Builder::new()
        .name("glance-cold-open".into())
        .spawn(move || {
            use std::sync::mpsc;
            std::thread::sleep(Duration::from_secs(8));
            let active_path = std::env::var_os("GLANCE_COLD_ACTIVE").is_some();
            let (opened_tx, opened_rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                if active_path {
                    glance_macos::settings_window::qa_activate_app();
                    std::thread::sleep(Duration::from_millis(400));
                }
                let opened = menu_ctx.open_settings_menu();
                let _sent = opened_tx.send(opened);
            });
            println!(
                "COLD_OPEN_MENU opened={:?}",
                opened_rx.recv_timeout(Duration::from_secs(10))
            );
            let ready_start = Instant::now();
            while ready_start.elapsed() < Duration::from_secs(10) {
                if settings_status(&cold_slot).is_some_and(|status| status.is_ready()) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            std::thread::sleep(Duration::from_secs(3));
            let (probe_tx, probe_rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                let state = glance_macos::settings_window::qa_cold_state();
                let clicks = glance_macos::settings_window::qa_cold_click_probe();
                let preview = glance_macos::settings_window::qa_cold_preview_probe();
                let _sent = probe_tx.send((state, clicks, preview));
            });
            let probe = probe_rx.recv_timeout(Duration::from_secs(10));
            println!("COLD_OPEN_PROBE {probe:?}");
            // The real-notch Preview keeps running after the probe returns; wait past its
            // 0.6 s default collapse, then read the footer label the user sees.
            std::thread::sleep(Duration::from_secs(2));
            let (phase_tx, phase_rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                let _sent = phase_tx.send(glance_macos::settings_window::qa_phase_label());
            });
            let phase = phase_rx.recv_timeout(Duration::from_secs(5));
            println!("COLD_OPEN_PHASE {phase:?}");
            let pass = probe
                .as_ref()
                .is_ok_and(|(state, clicks, preview)| state.0 && clicks.0 && clicks.1 && *preview)
                && phase
                    .as_ref()
                    .is_ok_and(|label| label.as_deref() == Some("Warm Dormant"));
            println!("COLD_OPEN_PASS {pass}");
            if !pass {
                cold_app.quit();
                std::process::exit(3);
            }
            let (close_tx, close_rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                glance_macos::settings_window::close_active();
                let _sent = close_tx.send(());
            });
            std::thread::sleep(Duration::from_secs(2));
            let _closed = close_rx.recv_timeout(Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(800));
            println!("COLD_OPEN_DONE");
            cold_app.quit();
        })
    {
        eprintln!("glance: cold-open thread failed: {err}");
    }
}

// Real-app Settings soak: `--glance-harness=settings-soak` opens Settings through the normal
// tray command, drives the real window with synthesized events, closes and reopens it, and
// logs the app footprint each cycle. Background mode keeps it focus-free.
pub(crate) fn spawn_settings_soak(ctx: HostContext) {
    let total_secs = std::env::var("GLANCE_SETTINGS_SOAK_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(600);
    let soak_overlay = ctx.overlay();
    let soak_slot = ctx.settings_slot();
    let soak_app = ctx.app_handle();
    if let Err(err) = std::thread::Builder::new()
    .name("glance-settings-soak".into())
    .spawn(move || {
        std::thread::sleep(Duration::from_secs(8));
        if let Some(metrics) = glance_macos::memory::current_process_metrics() {
            println!(
                "APP_SOAK_BASE footprint_mb={:.1}",
                metrics.phys_footprint_bytes as f64 / (1024.0 * 1024.0)
            );
        }
        // Match the release gate's warm path: park the overlay GPU/caches before opening
        // Settings, as a user's idle Glance has done by the time they open Settings.
        soak_overlay.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
        });
        std::thread::sleep(Duration::from_secs(4));
        if let Some(metrics) = glance_macos::memory::current_process_metrics() {
            println!(
                "APP_SOAK_PARKED footprint_mb={:.1}",
                metrics.phys_footprint_bytes as f64 / (1024.0 * 1024.0)
            );
        }
        let cycles = std::env::var("GLANCE_SETTINGS_SOAK_CYCLES")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(6)
            .max(1);
        let gap_secs = std::env::var("GLANCE_SETTINGS_SOAK_GAP_SECS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(5);
        let segment_secs = std::env::var("GLANCE_SETTINGS_SOAK_SEGMENT_SECS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or_else(|| {
                total_secs
                    .saturating_sub(cycles * gap_secs)
                    .max(cycles * 30)
                    / cycles
            });
        for cycle in 0..cycles {
            soak_overlay.update(|state, tx| {
                let _ = state.dispatch(
                    PlatformEvent::TrayAction(TrayAction::OpenSettings),
                    tx,
                );
            });
            let ready_start = Instant::now();
            while ready_start.elapsed() < Duration::from_secs(10) {
                if settings_status(&soak_slot).is_some_and(|status| status.is_ready()) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let opened = settings_status(&soak_slot).is_some_and(|status| status.is_ready());
            std::thread::sleep(Duration::from_secs(2));
            let open_mb = glance_macos::memory::current_process_metrics()
                .map_or(0.0, |metrics| {
                    metrics.phys_footprint_bytes as f64 / (1024.0 * 1024.0)
                });
            println!("APP_SOAK_OPEN cycle={cycle} ready={opened} footprint_mb={open_mb:.1}");
            let skip_stress =
                std::env::var_os("GLANCE_SETTINGS_SOAK_SKIP_STRESS").is_some();
            if opened && !skip_stress {
                soak_overlay.update(move |_state, _tx| {
                    let started = glance_macos::settings_window::qa_stress_start(
                        segment_secs as f64,
                    );
                    println!("APP_SOAK_SEGMENT_START cycle={cycle} started={started}");
                });
                // Let the queued start closure install its timer before waiting.
                std::thread::sleep(Duration::from_millis(500));
                match glance_macos::settings_window::qa_stress_wait(
                    segment_secs as f64 + 60.0,
                ) {
                    Some((actions, panes, panics, peak_mb, final_mb)) => println!(
                        "APP_SOAK_SEGMENT cycle={cycle} seconds={segment_secs} actions={actions} panes={panes} panics={panics} peak_mb={peak_mb:.1} final_mb={final_mb:.1}"
                    ),
                    None => println!(
                        "APP_SOAK_SEGMENT cycle={cycle} timed out after {segment_secs}s"
                    ),
                }
            }
            soak_overlay.update(|_state, _tx| {
                glance_macos::settings_window::close_active();
            });
            std::thread::sleep(Duration::from_secs(gap_secs));
            // Match the release gate's settled measurement: release free malloc pages
            // before reading the closed footprint.
            glance_macos::memory::trim_malloc_zones();
            std::thread::sleep(Duration::from_secs(1));
            if let Some(metrics) = glance_macos::memory::current_process_metrics() {
                println!(
                    "APP_SOAK_CLOSED cycle={cycle} footprint_mb={:.1} open={} window={:?}",
                    metrics.phys_footprint_bytes as f64 / (1024.0 * 1024.0),
                    glance_macos::settings_window::is_open(),
                    glance_macos::settings_window::window_number()
                );
            }
        }
        println!("APP_SOAK_DONE cycles={cycles}");
        soak_app.quit();
    })
{
    eprintln!("glance: settings soak thread failed: {err}");
}
}

// Test-only native Settings QA: `GLANCE_SETTINGS_QA_DIR` opens the real window, captures
// the audited light/dark pane set at 720 and 1100 pt, closes it, and quits. Never enabled in
// normal runs.
pub(crate) fn spawn_settings_qa(ctx: HostContext) {
    let settings_qa = harness_active("settings-qa");
    let qa_dir = settings_qa
        .then(|| {
            std::env::var("GLANCE_SETTINGS_QA_DIR").ok().or_else(|| {
                let args: Vec<String> = std::env::args().collect();
                args.iter()
                    .position(|arg| arg == "--settings-qa-dir")
                    .and_then(|index| args.get(index + 1).cloned())
            })
        })
        .flatten();
    let measure_settings = settings_qa && std::env::var_os("GLANCE_SETTINGS_MEASURE").is_some();
    let qa_state = settings_qa
        .then(|| {
            std::env::var("GLANCE_SETTINGS_QA_STATE").ok().or_else(|| {
                let args: Vec<String> = std::env::args().collect();
                args.iter()
                    .position(|arg| arg == "--settings-qa-state")
                    .and_then(|index| args.get(index + 1).cloned())
            })
        })
        .flatten();
    if let Some(dir) = qa_dir {
        let qa_overlay = ctx.overlay();
        let qa_slot = ctx.settings_slot();
        let qa_app = ctx.app_handle();
        if let Err(err) = std::thread::Builder::new()
    .name("glance-settings-qa".into())
    .spawn(move || {
        if std::env::var_os("GLANCE_SETTINGS_QA_SEQUENCE").is_some() {
            // One process, one window: 10 s launch settle, then a 60 s idle/pane walk.
            std::thread::sleep(Duration::from_secs(10));
            qa_overlay.update(|state, tx| {
                let _ = state.dispatch(
                    PlatformEvent::TrayAction(TrayAction::OpenSettings),
                    tx,
                );
            });
            let ready_start = Instant::now();
            while ready_start.elapsed() < Duration::from_secs(5) {
                if settings_status(&qa_slot).is_some_and(|status| status.is_ready()) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            qa_overlay.update(|_state, _tx| {
                glance_macos::settings_window::qa_activate_app();
            });
            std::thread::sleep(Duration::from_secs(1));
            let steps = [
                ("general-open", 0usize, 15u64),
                ("media", 1, 15),
                ("memory", 2, 20),
                ("general-return", 0, 10),
            ];
            let mut previous_cpu: Option<(f64, Instant)> = None;
            for (name, pane, seconds) in steps {
                qa_overlay.update(move |_state, _tx| {
                    glance_macos::settings_window::qa_select_pane(pane);
                });
                std::thread::sleep(Duration::from_millis(500));
                qa_overlay.update(|_state, _tx| {
                    glance_macos::settings_window::qa_activate_app();
                });
                let mut peak = 0u64;
                let mut settled = 0u64;
                let mut cpu_pct = 0.0f64;
                for tick in 0..(seconds * 10) {
                    if let Some(metrics) =
                        glance_macos::memory::current_process_metrics()
                    {
                        peak = peak.max(metrics.phys_footprint_bytes);
                        settled = metrics.phys_footprint_bytes;
                        println!(
                            "SEQ_SAMPLE step={name} t_ms={} footprint_mb={:.1}",
                            tick * 100,
                            metrics.phys_footprint_bytes as f64 / (1024.0 * 1024.0)
                        );
                        if tick % 10 == 0 {
                            let now = Instant::now();
                            if let Some((previous, at)) = previous_cpu {
                                let elapsed = now.duration_since(at).as_secs_f64();
                                if elapsed > 0.0 {
                                    cpu_pct = ((metrics.cpu_seconds - previous).max(0.0)
                                        / elapsed)
                                        * 100.0;
                                }
                            }
                            previous_cpu = Some((metrics.cpu_seconds, now));
                            println!(
                                "SEQ_CPU step={name} t_ms={} cpu_pct={cpu_pct:.4}",
                                tick * 100
                            );
                        }
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                println!(
                    "SEQ_STEP step={name} seconds={seconds} peak_mb={:.1} settled_mb={:.1} cpu_pct={cpu_pct:.4}",
                    peak as f64 / (1024.0 * 1024.0),
                    settled as f64 / (1024.0 * 1024.0)
                );
            }
            qa_overlay.update(|_state, _tx| {
                glance_macos::settings_window::close_active();
            });
            std::thread::sleep(Duration::from_millis(600));
            println!("SEQ_DONE");
            qa_app.quit();
            return;
        }
        // QA children open after the notch overlay's one-time launch drawable has
        // unmapped, so the session's open-time sample is Settings memory, not launch
        // graphics. The parent/measure paths keep their short startup delay.
        let opening_delay = if qa_state.is_some() {
            Duration::from_secs(10)
        } else {
            Duration::from_millis(1500)
        };
        std::thread::sleep(opening_delay);
        if qa_state.is_none() && !measure_settings {
            // One fresh process per state: repeated in-process captures retain
            // WindowServer/bitmap caches and make the process look like a leak. The
            // parent only drives the audited, real-app child launches.
            let exe = std::env::current_exe().ok();
            let bundle = exe
                .as_ref()
                .and_then(|exe| exe.ancestors().nth(3))
                .map(std::path::Path::to_path_buf);
            if let Some(bundle) = bundle {
                let mut states = Vec::new();
                for (appearance, _dark) in [("light", false), ("dark", true)] {
                    for pane in ["general", "media", "memory"] {
                        for size in ["720x500", "1100x760"] {
                            for scroll in ["top", "bottom"] {
                                states.push(format!("{appearance}-{pane}-{size}-{scroll}"));
                            }
                        }
                    }
                }
                states.push(String::from("evidence-memory-overbudget-720"));
                states.push(String::from("display-menu-720"));
                for (appearance, _dark) in [("light", false), ("dark", true)] {
                    for focus in ["switch", "preview", "primary-memory"] {
                        states.push(format!("{appearance}-focus-{focus}-720"));
                    }
                }
                for state in states {
                    println!("GLANCE_SETTINGS_QA child={state}");
                    let opened = std::process::Command::new("/usr/bin/open")
                        .args(["-W", "-n"])
                        .arg(&bundle)
                        .arg("--args")
                        .arg("--settings-qa-state")
                        .arg(&state)
                        .arg("--settings-qa-appearance")
                        .arg(if state.starts_with("dark") {
                            "dark"
                        } else {
                            "light"
                        })
                        .arg("--settings-qa-dir")
                        .arg(&dir)
                        .status();
                    if let Err(err) = opened {
                        eprintln!("glance: QA child launch failed: {err}");
                    }
                }
                qa_app.quit();
                return;
            }
        }
        if measure_settings {
            // Warm the notch's Metal path once, then park it, matching a live session
            // that has used the overlay before opening Settings.
            qa_overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::ToggleNotch, tx);
            });
            std::thread::sleep(Duration::from_secs(2));
            qa_overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
            });
            let park_start = Instant::now();
            while park_start.elapsed() < Duration::from_secs(5) {
                if qa_overlay.window_number().is_none()
                    && qa_overlay.surface_description().is_none()
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            std::thread::sleep(Duration::from_millis(3200));
            glance_macos::memory::trim_malloc_zones();
            std::thread::sleep(Duration::from_millis(400));
        }
        qa_overlay.update(|state, tx| {
            let _ = state
                .dispatch(PlatformEvent::TrayAction(TrayAction::OpenMemoryMonitor), tx);
        });
        let ready_start = Instant::now();
        while ready_start.elapsed() < Duration::from_secs(4) {
            if settings_status(&qa_slot).is_some_and(|status| status.is_ready()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if let Some(state) = qa_state {
            let mut appearance = String::from("light");
            let pane;
            let mut width = 720.0;
            let mut height = 500.0;
            let mut bottom = false;
            let mut focus: Option<String> = None;
            let mut over_budget = false;
            let mut display_menu = false;
            if state.contains("-focus-") {
                let (appearance_part, rest) =
                    state.split_once("-focus-").unwrap_or(("light", "switch"));
                appearance = appearance_part.to_string();
                let kind = rest.split('-').next().unwrap_or("switch");
                focus = Some(kind.to_string());
                pane = if kind == "primary" { 2 } else { 0 };
            } else if state.starts_with("evidence-memory-overbudget") {
                over_budget = true;
                pane = 2;
            } else if state.starts_with("display-menu") {
                display_menu = true;
                pane = 0;
            } else {
                let parts: Vec<&str> = state.split('-').collect();
                appearance = parts.first().copied().unwrap_or("light").to_string();
                pane = match parts.get(1).copied().unwrap_or("general") {
                    "media" => 1,
                    "memory" => 2,
                    _ => 0,
                };
                if parts.get(2).copied() == Some("1100x760") {
                    width = 1100.0;
                    height = 760.0;
                }
                bottom = parts.get(3).copied() == Some("bottom");
            }
            let dark = appearance == "dark";
            eprintln!(
                "GLANCE_SETTINGS_QA_STATE active_before={:?} target={pane}",
                glance_macos::settings_window::qa_active_tab()
            );
            qa_overlay.update(move |_state, _tx| {
                glance_macos::settings_window::qa_activate_app();
                glance_macos::settings_window::qa_set_appearance(dark);
                glance_macos::settings_window::qa_select_pane(pane);
                glance_macos::settings_window::qa_resize(width, height);
                glance_macos::settings_window::qa_scroll(bottom);
            });
            std::thread::sleep(Duration::from_millis(1200));
            qa_overlay.update(|_state, _tx| {
                glance_macos::settings_window::qa_activate_app();
            });
            std::thread::sleep(Duration::from_millis(3000));
            if let Some(kind) = focus {
                qa_overlay.update(move |_state, _tx| {
                    glance_macos::settings_window::qa_focus(&kind);
                });
                std::thread::sleep(Duration::from_millis(2000));
            }
            let path = std::path::PathBuf::from(&dir).join(format!("{state}.png"));
            if display_menu {
                qa_overlay.update(move |_state, _tx| {
                    let _ = glance_macos::settings_window::qa_open_display_menu_and_capture(
                        &path.to_string_lossy(),
                    );
                });
                std::thread::sleep(Duration::from_millis(2500));
                println!("GLANCE_SETTINGS_QA_STATE done={state}");
                // Dismissing an NSMenu and immediately tearing down its window can
                // dealloc AppKit's menu window inside the tracking callout; this QA
                // child has already written its artifact, so exit cleanly instead.
                std::process::exit(0);
            } else {
                if over_budget {
                    qa_overlay.update(|_state, _tx| {
                        glance_macos::settings_window::qa_inject_memory_mb(173.0);
                    });
                    std::thread::sleep(Duration::from_millis(1000));
                } else {
                    glance_macos::memory::trim_malloc_zones();
                    std::thread::sleep(Duration::from_millis(1000));
                    qa_overlay.update(|_state, _tx| {
                        glance_macos::settings_window::qa_sample_memory_now();
                    });
                    std::thread::sleep(Duration::from_millis(150));
                }
                qa_overlay.update(move |_state, _tx| {
                    let _captured =
                        glance_macos::settings_window::qa_capture(&path.to_string_lossy());
                });
                std::thread::sleep(Duration::from_millis(1000));
            }
            qa_overlay.update(|_state, _tx| {
                glance_macos::settings_window::close_active();
            });
            std::thread::sleep(Duration::from_millis(500));
            println!("GLANCE_SETTINGS_QA_STATE done={state}");
            qa_app.quit();
            return;
        }
        if let Ok(once_path) = std::env::var("GLANCE_SETTINGS_CAPTURE_ONCE") {
            std::thread::sleep(Duration::from_secs(8));
            println!("GLANCE_CAPTURE_ONCE before");
            let _ = glance_macos::settings_window::qa_capture(&once_path);
            println!("GLANCE_CAPTURE_ONCE after");
            std::thread::sleep(Duration::from_secs(10));
            return;
        }
        if measure_settings {
            println!("GLANCE_SETTINGS_MEASURE READY pid={}", std::process::id());
            std::thread::sleep(Duration::from_secs(10));
            println!("GLANCE_SETTINGS_MEASURE redraw");
            qa_overlay.update(|_state, _tx| {
                glance_macos::settings_window::qa_redraw();
            });
            std::thread::sleep(Duration::from_secs(1));
            println!("GLANCE_SETTINGS_MEASURE pane=general");
            qa_overlay.update(|_state, _tx| {
                glance_macos::settings_window::qa_select_pane(0);
            });
            std::thread::sleep(Duration::from_secs(1));
            println!("GLANCE_SETTINGS_MEASURE pane=media");
            qa_overlay.update(|_state, _tx| {
                glance_macos::settings_window::qa_select_pane(1);
            });
            std::thread::sleep(Duration::from_secs(1));
            println!("GLANCE_SETTINGS_MEASURE pane=memory");
            qa_overlay.update(|_state, _tx| {
                glance_macos::settings_window::qa_select_pane(2);
            });
            std::thread::sleep(Duration::from_secs(10));
            println!(
                "GLANCE_SETTINGS_MEASURE SETTLED status={:?}",
                settings_status(&qa_slot).map(|status| status.displayed_mb())
            );
            return;
        }
        let root = std::path::PathBuf::from(dir);
        drop(std::fs::create_dir_all(&root));
        println!(
            "GLANCE_SETTINGS_QA displays={:?}",
            glance_macos::settings_window::qa_display_titles()
        );
        let wait_ready = || {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(4) {
                if settings_status(&qa_slot).is_some_and(|status| status.is_ready()) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let open_settings = || {
            qa_overlay.update(|state, tx| {
                let _ = state
                    .dispatch(PlatformEvent::TrayAction(TrayAction::OpenMemoryMonitor), tx);
            });
            wait_ready();
        };
        let close_settings = || {
            qa_overlay.update(|_state, _tx| {
                glance_macos::settings_window::close_active();
            });
            std::thread::sleep(Duration::from_millis(1200));
        };
        let mut first_state = true;
        let panes = ["general", "media", "memory"];
        for (appearance, dark) in [("light", false), ("dark", true)] {
            for (index, pane) in panes.iter().enumerate() {
                for (size, width, height) in
                    [("720x500", 720.0, 500.0), ("1100x760", 1100.0, 760.0)]
                {
                    if !first_state {
                        open_settings();
                    }
                    first_state = false;
                    let name = format!("{appearance}-{pane}-{size}");
                    // Set up the state, then let the one-time AppKit compositor pool
                    // reclaim before capturing. Without this settle, rapid QA captures
                    // accumulate the pool/bitmaps and make the process look like a leak.
                    qa_overlay.update(move |_state, _tx| {
                        glance_macos::settings_window::qa_set_appearance(dark);
                        glance_macos::settings_window::qa_select_pane(index);
                        glance_macos::settings_window::qa_resize(width, height);
                        glance_macos::settings_window::qa_scroll(false);
                    });
                    std::thread::sleep(Duration::from_millis(4600));
                    let top = root.join(format!("{name}-top.png"));
                    qa_overlay.update(move |_state, _tx| {
                        let _captured = glance_macos::settings_window::qa_capture(
                            &top.to_string_lossy(),
                        );
                        glance_macos::settings_window::qa_scroll(true);
                    });
                    std::thread::sleep(Duration::from_millis(4600));
                    let bottom = root.join(format!("{name}-bottom.png"));
                    qa_overlay.update(move |_state, _tx| {
                        let _captured = glance_macos::settings_window::qa_capture(
                            &bottom.to_string_lossy(),
                        );
                    });
                    std::thread::sleep(Duration::from_millis(1000));
                    close_settings();
                }
            }
        }
        // Synthetic over-budget evidence: the normal process now settles at ~40 MB,
        // so inject one 173 MB sample to prove the clay budget state renders.
        open_settings();
        std::thread::sleep(Duration::from_millis(4600));
        qa_overlay.update(|_state, _tx| {
            glance_macos::settings_window::qa_set_appearance(false);
            glance_macos::settings_window::qa_select_pane(2);
            glance_macos::settings_window::qa_resize(720.0, 500.0);
            glance_macos::settings_window::qa_inject_memory_mb(173.0);
        });
        std::thread::sleep(Duration::from_millis(350));
        let over_path = root.join("evidence-memory-overbudget-720.png");
        qa_overlay.update(move |_state, _tx| {
            let _captured =
                glance_macos::settings_window::qa_capture(&over_path.to_string_lossy());
        });
        close_settings();

        // Six focus states in both appearances.
        for (appearance, dark) in [("light", false), ("dark", true)] {
            open_settings();
            qa_overlay.update(move |_state, _tx| {
                glance_macos::settings_window::qa_set_appearance(dark);
                glance_macos::settings_window::qa_select_pane(0);
                glance_macos::settings_window::qa_resize(720.0, 500.0);
                glance_macos::settings_window::qa_focus("switch");
            });
            std::thread::sleep(Duration::from_millis(500));
            let switch_path = root.join(format!("{appearance}-focus-switch-720.png"));
            qa_overlay.update(move |_state, _tx| {
                let _captured = glance_macos::settings_window::qa_capture(
                    &switch_path.to_string_lossy(),
                );
                glance_macos::settings_window::qa_focus("preview");
            });
            std::thread::sleep(Duration::from_millis(400));
            let preview_path = root.join(format!("{appearance}-focus-preview-720.png"));
            qa_overlay.update(move |_state, _tx| {
                let _captured = glance_macos::settings_window::qa_capture(
                    &preview_path.to_string_lossy(),
                );
                glance_macos::settings_window::qa_select_pane(2);
                glance_macos::settings_window::qa_focus("primary");
            });
            std::thread::sleep(Duration::from_millis(400));
            let primary_path =
                root.join(format!("{appearance}-focus-primary-memory-720.png"));
            qa_overlay.update(move |_state, _tx| {
                let _captured = glance_macos::settings_window::qa_capture(
                    &primary_path.to_string_lossy(),
                );
            });
            close_settings();
        }
        std::thread::sleep(Duration::from_millis(700));
        eprintln!("glance: Settings QA captures written to {}", root.display());
        qa_app.quit();
    })
{
    eprintln!("glance: failed to spawn Settings QA thread: {err}");
}
    }
}

/// Harness scratch files go to this account's own temp dir (`TMPDIR` is per user on macOS):
/// a fixed `/tmp` path is owned by whichever account wrote it first, so a Stage test
/// account could not overwrite one left by a console run.
#[cfg(target_os = "macos")]
fn harness_tmp(name: &str) -> String {
    std::env::temp_dir()
        .join(name)
        .to_string_lossy()
        .into_owned()
}
