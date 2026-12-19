#![forbid(unsafe_code)]
// REG-070, REG-072, REG-078, REG-079, REG-095, REG-136, REG-138, REG-T155-1: see
// docs/regressions.md. The guarded composition-root code moved here from src/main.rs.
// REG-T120-1: counting is conditional (#120) - OFF by default with zero per-allocation
// atomic RMWs, ON only while Settings shows Memory & Performance (see
// `glance_core::alloc_gate` for the session-delta design).

//! Glance app composition root and production platform-effect executor.
//!
//! The binary (`src/main.rs`) is a thin entry point calling [`run`]. All product
//! assembly, host adapters and effect execution live here so tests and the production
//! runtime can share the same [`ProductionExecutor`] seam.

pub mod executor;
pub use executor::{AppPorts, ProductionExecutor};

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOC: glance_macos::alloc_gate::GatedCountingAlloc =
    glance_macos::alloc_gate::GatedCountingAlloc::system();

#[cfg(all(target_os = "macos", feature = "harness"))]
mod harness_socket;
// The hidden-gate guard's live consumer is `glance-macos/tests/settings_interaction_live.rs`.
#[cfg(target_os = "macos")]
#[allow(dead_code)]
mod hidden_gate;
#[cfg(target_os = "macos")]
mod live_e2e;

#[cfg(target_os = "macos")]
mod runtime {
    #[cfg(feature = "harness")]
    use crate::harness_socket;
    use crate::live_e2e;

    fn gate_heap_bytes() -> u64 {
        glance_core::alloc_gate::gated_heap_live_bytes().unwrap_or_else(|| {
            glance_macos::memory::malloc_zone_samples()
                .default_zone
                .size_in_use
        })
    }

    use std::cell::RefCell;
    use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    static RELEASE_GATE_FAILED: AtomicBool = AtomicBool::new(false);

    static ARTWORK_RGBA_GAUGE: procwatch::Gauge =
        procwatch::Gauge::new(glance_core::telemetry::GAUGE_ARTWORK_RGBA);
    static SHELF_THUMBNAILS_GAUGE: procwatch::Gauge =
        procwatch::Gauge::new(glance_core::telemetry::GAUGE_SHELF_THUMBNAILS);

    /// Mirrors the pure `glance-core` cache gauges into `procwatch` for the Settings telemetry view.
    fn forward_gauge_to_procwatch(name: &'static str, bytes: usize) {
        match name {
            glance_core::telemetry::GAUGE_ARTWORK_RGBA => ARTWORK_RGBA_GAUGE.set(bytes),
            glance_core::telemetry::GAUGE_SHELF_THUMBNAILS => SHELF_THUMBNAILS_GAUGE.set(bytes),
            _ => {}
        }
    }

    /// Explicit key requests that reached the native overlay. The background gate requires zero.
    static FORWARDED_KEY_REQUESTS: AtomicU64 = AtomicU64::new(0);

    /// Explicit key requests dropped by `BackgroundMode`. The gate requires at least one, proving
    /// the suppression path was actually exercised by the Shelf stage.
    static SUPPRESSED_KEY_REQUESTS: AtomicU64 = AtomicU64::new(0);

    /// Hover-scoped `Cmd+V` registrations that reached the platform. The background gate requires
    /// zero: automated runs must never grab the user's paste chord.
    static FORWARDED_PASTE_SHORTCUTS: AtomicU64 = AtomicU64::new(0);

    /// Hover-scoped `Cmd+V` registrations dropped by `BackgroundMode`; the gate requires at least
    /// one, proving the hover register path was exercised and suppressed.
    static SUPPRESSED_PASTE_SHORTCUTS: AtomicU64 = AtomicU64::new(0);

    /// Cross-thread mirror of the native scoped shortcut registration (false = free).
    static SHELF_PASTE_SHORTCUT_REGISTERED: AtomicBool = AtomicBool::new(false);

    use crate::executor::{AppPorts, ProductionExecutor};
    use glance_core::background::{BackgroundMode, HoverPasteStageEvidence};
    use glance_core::battery::{BatteryAlertKind, BatterySnapshot};
    use glance_core::calendar::{
        CalendarAuthStatus, CalendarColor, CalendarDayBounds, CalendarItem, CalendarItemKind,
        CalendarWeekRequest, CalendarWeekSnapshot, DAYS_PER_WEEK, MAX_ITEMS_PER_DAY,
    };
    use glance_core::config::{AppConfig, ConfigLoadStatus, ConfigSaver, ConfigStore};
    use glance_core::diag::{self, Level};
    use glance_core::display::{
        DisplayFullscreenState, DisplayGeometry, NotchDimensions, NotchGeometry, Rect,
        resolve_target_display,
    };
    use glance_core::drop::{DropTarget, DropZone};
    use glance_core::effect::Attempt;
    use glance_core::focus::FocusSnapshot;
    use glance_core::health::{self, SubsystemKind, SubsystemStatus};
    #[cfg(target_os = "macos")]
    use glance_core::hotkey::{ShelfPasteShortcut, ShelfPasteShortcutChange};
    use glance_core::machine::{NotchConfig, NotchMachine, NotchPhase, NotchTab};
    use glance_core::media::{
        DecodedArtwork, MediaCommand, MediaIdentity, MediaProvider, MediaTrack, PlaybackState,
        RepeatMode, bound_rgba_and_extract_accent,
    };
    use glance_core::platform::{
        OverlayInputMode, PlatformBridge, PlatformCommand, PlatformEvent, SettingsTab,
        ShelfClipboardItem, TimerKind, TrayAction, launch_lazy_gpu,
    };
    use glance_core::settings::{SettingsAction, SettingsKeyTrigger, SettingsOpenMode};
    use glance_core::share::{ActiveShareSession, ShareFileSpec, ShareTarget};
    #[cfg(target_os = "macos")]
    use glance_core::shelf::decode_base64;
    use glance_core::shelf::{
        LoadedShelf, ShelfEntry, ShelfLoadStatus, ShelfStore, ThumbnailImage,
    };
    use glance_core::telemetry::{
        GATE_PEAK_CAPTURE_MB, GATE_PEAK_SAMPLE_MS, GATE_SETTLE_MIN_MS, GATE_SETTLE_STEP_MS,
        GateMode, PeakSample, ReleaseGateMetrics, SettleSample, StagePeak, StageSettlement,
        artwork_rgba_bytes, shelf_thumbnail_bytes,
    };
    use glance_ui::notch_shell::{self, NotchShellState};
    use rune::{
        Align, AnyWindowSpec, App, AppHandle, AppSpec, Availability, DisplayTarget, GpuBackend,
        KeyPolicy, NativeDisplayId, OverlayHandle, OverlayInput, OverlayLevel, OverlayOptions,
        OverlayPlacement, OverlaySpec, RunOptions, ScreenEdge, Tx, WindowOptions, WindowSpec,
    };

    #[derive(Clone)]
    struct OpenSettingsWindow {
        status: glance_macos::settings_window::SettingsWindowStatus,
    }

    type SettingsWindowSlot = Arc<Mutex<Option<OpenSettingsWindow>>>;

    fn settings_visible(settings_slot: &SettingsWindowSlot) -> bool {
        settings_slot
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|open| open.status.is_visible()))
            .unwrap_or(false)
    }

    fn settings_status(
        settings_slot: &SettingsWindowSlot,
    ) -> Option<glance_macos::settings_window::SettingsWindowStatus> {
        settings_slot
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|open| open.status.clone()))
    }

    fn settings_displayed_mb(settings_slot: &SettingsWindowSlot) -> Option<f64> {
        settings_status(settings_slot).and_then(|status| status.displayed_mb())
    }

    /// Cross-thread mirror of whether the native Settings window exists. `true` until a window is
    /// created, set `true` by the close callback, and set `false` on the next lazy open.
    static SETTINGS_HOST_CLOSED: AtomicBool = AtomicBool::new(true);

    /// Monotonic count of completed Settings close callbacks.
    static SETTINGS_HOST_CLOSE_COUNT: AtomicU64 = AtomicU64::new(0);

    /// Monotonic identity of each lazily created Settings window.
    static SETTINGS_WINDOW_GENERATION: AtomicU64 = AtomicU64::new(0);

    /// Monotonic count of Calendar authorization re-reads requested by the app (gate evidence).
    static CALENDAR_RECHECKS: AtomicU64 = AtomicU64::new(0);

    /// Coalesced off-main-thread config writer drained synchronously in `on_quit`.
    static CONFIG_SAVER: Mutex<Option<Arc<ConfigSaver>>> = Mutex::new(None);

    /// Clone of the overlay handle for the availability health callback (#119). Rune's
    /// `on_availability` hook is a plain `fn` that receives no handle, so the startup path
    /// publishes the handle here and the callback reads `failure()` from it.
    static OVERLAY_HEALTH_HANDLE: Mutex<Option<OverlayHandle<NotchShellState>>> = Mutex::new(None);

    /// Unix ms when the Settings open request was built (gate evidence).
    static SETTINGS_REQUEST_MS: AtomicU64 = AtomicU64::new(0);

    /// The repo-owned "other app" the gate activates. The peer lives on feat/85-vsession
    /// (`tools/vsession/peer`); the script sets this env from its Info.plist.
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

    #[cfg(target_os = "macos")]
    type CalendarSlot = Arc<Mutex<Option<glance_macos::calendar::LazyEventKitAdapter>>>;
    #[cfg(target_os = "macos")]
    type ShelfSlot = Arc<Mutex<Option<glance_macos::shelf::ShelfAdapter>>>;

    #[cfg(target_os = "macos")]
    thread_local! {
        static DISPLAY_OBSERVER: RefCell<Option<glance_macos::display::DisplayObserver>> =
            const { RefCell::new(None) };
        static FULLSCREEN_MONITOR: RefCell<Option<glance_macos::fullscreen::FullscreenMonitor>> =
            const { RefCell::new(None) };
        static POWER_OBSERVER: RefCell<Option<glance_macos::power::PowerObserver>> =
            const { RefCell::new(None) };
        static EDGE_MONITOR: RefCell<Option<glance_macos::hover::GlobalEdgeMonitor>> =
            const { RefCell::new(None) };
        static STATUS_ITEM: RefCell<Option<glance_macos::tray::StatusItemController>> =
            const { RefCell::new(None) };
        static CALENDAR_ADAPTER: RefCell<Option<CalendarSlot>> =
            const { RefCell::new(None) };
        static SHELF_ADAPTER: RefCell<Option<ShelfSlot>> =
            const { RefCell::new(None) };
        static AIRDROP_CONTROLLER: RefCell<Option<glance_macos::airdrop::LazyShareController>> =
            const { RefCell::new(None) };
        static MEDIA_MONITOR: RefCell<Option<glance_macos::media::MediaMonitor>> =
            const { RefCell::new(None) };
        static BATTERY_MONITOR: RefCell<Option<glance_macos::battery::BatteryMonitor>> =
            const { RefCell::new(None) };
    }

    fn notch_config_with_env_overrides(app_config: &AppConfig) -> NotchConfig {
        let mut cfg = app_config.notch_config();
        if let Some(ms) = std::env::var("GLANCE_DEEP_DORMANT_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
        {
            cfg.deep_dormant_timeout = Duration::from_millis(ms);
        }
        if let Some(ms) = std::env::var("GLANCE_HOVER_DELAY_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
        {
            cfg.hover_delay = Duration::from_millis(ms);
        }
        cfg
    }

    // Deterministic scene timestamp: 2026-11-24 10:15:00 UTC (Tuesday of the week starting
    // Monday 2026-11-23 00:00 UTC).
    const SCENE_DAY_START_UTC: i64 = 1_795_478_400;
    const SCENE_WEEK_START_UTC: i64 = SCENE_DAY_START_UTC - 24 * 3_600;
    const SCENE_NOW_UTC: i64 = SCENE_DAY_START_UTC + 10 * 3_600 + 15 * 60;

    fn scene_week_bounds() -> Vec<CalendarDayBounds> {
        const LABELS: [(&str, &str); DAYS_PER_WEEK] = [
            ("MON", "23"),
            ("TUE", "24"),
            ("WED", "25"),
            ("THU", "26"),
            ("FRI", "27"),
            ("SAT", "28"),
            ("SUN", "29"),
        ];
        LABELS
            .into_iter()
            .enumerate()
            .map(|(index, (weekday, date))| CalendarDayBounds {
                start_epoch_secs: SCENE_WEEK_START_UTC + index as i64 * 24 * 3_600,
                end_epoch_secs: SCENE_WEEK_START_UTC + (index as i64 + 1) * 24 * 3_600,
                utc_offset_secs: 0,
                weekday_label: weekday.into(),
                date_label: date.into(),
            })
            .collect()
    }

    fn sample_calendar_scene_snapshot() -> CalendarWeekSnapshot {
        CalendarWeekSnapshot::new(
            0,
            SCENE_DAY_START_UTC + 24 * 3_600,
            scene_week_bounds(),
            vec![
                CalendarItem {
                    id: "ev-standup".into(),
                    calendar_id: "cal-work".into(),
                    title: "Engineering Standup".into(),
                    color: CalendarColor::DEFAULT_BLUE,
                    start_epoch_secs: SCENE_DAY_START_UTC + 10 * 3_600,
                    end_epoch_secs: SCENE_DAY_START_UTC + 10 * 3_600 + 30 * 60,
                    is_all_day: false,
                    utc_offset_secs: None,
                    kind: CalendarItemKind::Event,
                },
                CalendarItem {
                    id: "ev-design".into(),
                    calendar_id: "cal-design".into(),
                    title: "Notch Motion Review".into(),
                    color: CalendarColor::DEFAULT_PURPLE,
                    start_epoch_secs: SCENE_DAY_START_UTC + 11 * 3_600,
                    end_epoch_secs: SCENE_DAY_START_UTC + 12 * 3_600,
                    is_all_day: false,
                    utc_offset_secs: None,
                    kind: CalendarItemKind::Event,
                },
                CalendarItem {
                    id: "rem-pr".into(),
                    calendar_id: "rem-work".into(),
                    title: "Ship EventKit Calendar PR".into(),
                    color: CalendarColor::DEFAULT_ORANGE,
                    start_epoch_secs: SCENE_DAY_START_UTC + 14 * 3_600,
                    end_epoch_secs: SCENE_DAY_START_UTC + 14 * 3_600,
                    is_all_day: false,
                    utc_offset_secs: None,
                    kind: CalendarItemKind::Reminder { completed: false },
                },
                CalendarItem {
                    id: "ev-late".into(),
                    calendar_id: "cal-work".into(),
                    title: "Release Readiness Sync".into(),
                    color: CalendarColor::DEFAULT_GREEN,
                    start_epoch_secs: SCENE_DAY_START_UTC + 16 * 3_600,
                    end_epoch_secs: SCENE_DAY_START_UTC + 17 * 3_600,
                    is_all_day: false,
                    utc_offset_secs: None,
                    kind: CalendarItemKind::Event,
                },
                CalendarItem {
                    id: "ev-planning".into(),
                    calendar_id: "cal-work".into(),
                    title: "Friday Planning".into(),
                    color: CalendarColor::DEFAULT_PURPLE,
                    start_epoch_secs: SCENE_WEEK_START_UTC + 4 * 24 * 3_600 + 15 * 3_600,
                    end_epoch_secs: SCENE_WEEK_START_UTC + 4 * 24 * 3_600 + 16 * 3_600,
                    is_all_day: false,
                    utc_offset_secs: None,
                    kind: CalendarItemKind::Event,
                },
            ],
            SCENE_NOW_UTC,
        )
    }

    fn sample_busy_calendar_scene_snapshot() -> CalendarWeekSnapshot {
        let tuesday = SCENE_DAY_START_UTC;
        let items = (0..14)
            .map(|index| CalendarItem {
                id: format!("ev-busy-{index}"),
                calendar_id: "cal-work".into(),
                title: format!("Deep Work Block {index}"),
                color: CalendarColor::DEFAULT_BLUE,
                start_epoch_secs: tuesday + (8 + index / 2) * 3_600 + (index % 2) * 30 * 60,
                end_epoch_secs: tuesday + (8 + index / 2) * 3_600 + (index % 2) * 30 * 60 + 20 * 60,
                is_all_day: false,
                utc_offset_secs: None,
                kind: CalendarItemKind::Event,
            })
            .collect();
        CalendarWeekSnapshot::new(
            0,
            SCENE_DAY_START_UTC + 24 * 3_600,
            scene_week_bounds(),
            items,
            SCENE_NOW_UTC,
        )
    }

    fn sample_truncated_calendar_scene_snapshot() -> CalendarWeekSnapshot {
        let tuesday = SCENE_DAY_START_UTC;
        let friday = SCENE_WEEK_START_UTC + 4 * 24 * 3_600;
        let mut items: Vec<CalendarItem> = (0..MAX_ITEMS_PER_DAY + 4)
            .map(|index| CalendarItem {
                id: format!("ev-truncated-{index}"),
                calendar_id: "cal-work".into(),
                title: format!("Deep Work Block {index}"),
                color: CalendarColor::DEFAULT_BLUE,
                start_epoch_secs: tuesday + 7 * 3_600 + index as i64 * 10 * 60,
                end_epoch_secs: tuesday + 7 * 3_600 + index as i64 * 10 * 60 + 8 * 60,
                is_all_day: false,
                utc_offset_secs: None,
                kind: CalendarItemKind::Event,
            })
            .collect();
        items.push(CalendarItem {
            id: "ev-friday-retro".into(),
            calendar_id: "cal-work".into(),
            title: "Friday Retro".into(),
            color: CalendarColor::DEFAULT_GREEN,
            start_epoch_secs: friday + 15 * 3_600,
            end_epoch_secs: friday + 16 * 3_600,
            is_all_day: false,
            utc_offset_secs: None,
            kind: CalendarItemKind::Event,
        });
        CalendarWeekSnapshot::new(
            0,
            SCENE_DAY_START_UTC + 24 * 3_600,
            scene_week_bounds(),
            items,
            SCENE_NOW_UTC,
        )
    }

    fn sample_empty_calendar_scene_snapshot() -> CalendarWeekSnapshot {
        CalendarWeekSnapshot::new(
            0,
            SCENE_DAY_START_UTC + 24 * 3_600,
            scene_week_bounds(),
            Vec::new(),
            SCENE_NOW_UTC,
        )
    }

    fn sample_shelf_photo_thumbnail() -> Option<ThumbnailImage> {
        const DIM: u32 = 96;
        const RADIUS: f32 = 14.0;
        let mut rgba = vec![0u8; (DIM * DIM * 4) as usize];
        for y in 0..DIM {
            let ny = y as f32 / (DIM - 1) as f32;
            for x in 0..DIM {
                let nx = x as f32 / (DIM - 1) as f32;
                let alpha = rounded_rect_alpha(x as f32 + 0.5, y as f32 + 0.5, DIM as f32, RADIUS);
                if alpha == 0 {
                    continue;
                }
                let sun_dx = nx - 0.66;
                let sun_dy = ny - 0.34;
                let sun_d = (sun_dx * sun_dx + sun_dy * sun_dy).sqrt();
                let hill_a = 0.68 + 0.09 * (nx * 4.2).sin();
                let hill_b = 0.78 + 0.06 * (nx * 5.6 + 1.4).cos();

                let (r, g, b) = if ny > hill_b {
                    (28.0, 31.0, 38.0)
                } else if ny > hill_a {
                    (44.0, 48.0, 58.0)
                } else if sun_d < 0.16 {
                    (226.0, 198.0, 152.0)
                } else {
                    let sky_t = ny.clamp(0.0, 1.0);
                    (
                        (58.0 + 112.0 * sky_t * sky_t).min(255.0),
                        (74.0 + 72.0 * sky_t).min(255.0),
                        (104.0 + 18.0 * (1.0 - sky_t)).max(0.0),
                    )
                };
                let idx = ((y * DIM + x) * 4) as usize;
                rgba[idx] = r as u8;
                rgba[idx + 1] = g as u8;
                rgba[idx + 2] = b as u8;
                rgba[idx + 3] = alpha;
            }
        }
        ThumbnailImage::try_new(DIM, DIM, rgba)
    }

    fn sample_shelf_pdf_thumbnail() -> Option<ThumbnailImage> {
        const DIM: u32 = 96;
        const RADIUS: f32 = 12.0;
        let mut rgba = vec![0u8; (DIM * DIM * 4) as usize];
        for y in 0..DIM {
            for x in 0..DIM {
                // Document page inset cleanly inside 96x96 icon canvas.
                if !(12..=83).contains(&x) || !(6..=89).contains(&y) {
                    continue;
                }
                let lx = (x - 12) as f32 + 0.5;
                let ly = (y - 6) as f32 + 0.5;
                let alpha = rounded_box_alpha(lx, ly, 72.0, 84.0, RADIUS);
                if alpha == 0 {
                    continue;
                }
                let (r, g, b) = if y < 24 {
                    // Muted terracotta PDF header band.
                    (196, 120, 110)
                } else if (32..=36).contains(&y) && (22..=68).contains(&x) {
                    (54, 54, 60)
                } else if ((44..=47).contains(&y) && (22..=72).contains(&x))
                    || ((54..=57).contains(&y) && (22..=64).contains(&x))
                    || ((64..=67).contains(&y) && (22..=70).contains(&x))
                    || ((74..=77).contains(&y) && (22..=52).contains(&x))
                {
                    (148, 146, 142)
                } else {
                    (243, 242, 238)
                };
                let idx = ((y * DIM + x) * 4) as usize;
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = alpha;
            }
        }
        ThumbnailImage::try_new(DIM, DIM, rgba)
    }

    fn rounded_rect_alpha(x: f32, y: f32, side: f32, r: f32) -> u8 {
        rounded_box_alpha(x, y, side, side, r)
    }

    fn rounded_box_alpha(x: f32, y: f32, w: f32, h: f32, r: f32) -> u8 {
        let qx = (x - w * 0.5).abs() - (w * 0.5 - r);
        let qy = (y - h * 0.5).abs() - (h * 0.5 - r);
        let dist = (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - r;
        let coverage = (0.5 - dist).clamp(0.0, 1.0);
        (coverage * 255.0).round() as u8
    }

    fn sample_populated_shelf_scene() -> (Vec<ShelfEntry>, Vec<(String, ThumbnailImage)>) {
        let photo = ShelfEntry::from_path_with_meta(
            "/Users/tester/Pictures/Sunset-Coast.png",
            2_450_000,
            false,
            None,
        );
        let pdf = ShelfEntry::from_path_with_meta(
            "/Users/tester/Documents/Q4-Roadmap.pdf",
            842_000,
            false,
            None,
        );
        let code =
            ShelfEntry::from_path_with_meta("/Users/tester/Code/shelf.rs", 14_200, false, None);
        let folder =
            ShelfEntry::from_path_with_meta("/Users/tester/Projects/Design-Assets", 0, true, None);
        let note = ShelfEntry::text("Remember to ship the v1.2 Shelf\nText snippets stay bounded")
            .expect("sample text shelf entry");

        let mut thumbs = Vec::new();
        if let Some(img) = sample_shelf_photo_thumbnail() {
            thumbs.push((photo.id().to_owned(), img));
        }
        if let Some(img) = sample_shelf_pdf_thumbnail() {
            thumbs.push((pdf.id().to_owned(), img));
        }

        (vec![note, photo, pdf, code, folder], thumbs)
    }

    /// Minimalist fine-art dusk horizon album cover: warm sandstone/terracotta sun disc suspended
    /// over layered muted slate silhouettes (zero neon hues or cyber grids).
    fn sample_horizon_artwork() -> Option<DecodedArtwork> {
        const DIM: u32 = 176;
        let mut rgba = vec![0u8; (DIM * DIM * 4) as usize];
        for y in 0..DIM {
            let ny = y as f32 / (DIM - 1) as f32;
            for x in 0..DIM {
                let nx = x as f32 / (DIM - 1) as f32;
                let dx = nx - 0.50;
                let dy = ny - 0.42;
                let dist = (dx * dx + dy * dy).sqrt();

                // Layered minimal organic ridges across the lower third.
                let ridge_far = 0.62 + 0.032 * (nx * 4.4 + 0.6).sin();
                let ridge_mid = 0.72 + 0.028 * (nx * 5.2 + 2.3).cos();
                let ridge_near = 0.83 + 0.022 * (nx * 3.8 + 1.1).sin();

                let (r, g, b) = if ny >= ridge_near {
                    (24.0, 25.0, 29.0)
                } else if ny >= ridge_mid {
                    (38.0, 41.0, 48.0)
                } else if ny >= ridge_far {
                    (58.0, 62.0, 72.0)
                } else if dist < 0.22 {
                    // Soft sandstone-to-terracotta dusk disc.
                    let t = ((ny - 0.20) / 0.44).clamp(0.0, 1.0);
                    (
                        220.0 * (1.0 - t) + 188.0 * t,
                        184.0 * (1.0 - t) + 132.0 * t,
                        146.0 * (1.0 - t) + 104.0 * t,
                    )
                } else {
                    // Quiet charcoal-slate sky warming subtly toward the horizon.
                    let horizon_t = (ny / ridge_far).clamp(0.0, 1.0);
                    let glow = (1.0 - (dist / 0.55).clamp(0.0, 1.0)).powi(2);
                    let sky_r = 34.0 + 88.0 * horizon_t * horizon_t + 36.0 * glow;
                    let sky_g = 36.0 + 68.0 * horizon_t * horizon_t + 26.0 * glow;
                    let sky_b = 44.0 + 52.0 * horizon_t + 16.0 * glow;
                    (sky_r, sky_g, sky_b)
                };

                let idx = ((y * DIM + x) * 4) as usize;
                rgba[idx] = r.clamp(0.0, 255.0) as u8;
                rgba[idx + 1] = g.clamp(0.0, 255.0) as u8;
                rgba[idx + 2] = b.clamp(0.0, 255.0) as u8;
                rgba[idx + 3] = 255;
            }
        }
        bound_rgba_and_extract_accent(&rgba, DIM, DIM).ok()
    }

    fn sample_amber_artwork() -> Option<DecodedArtwork> {
        const DIM: u32 = 176;
        let mut rgba = vec![0u8; (DIM * DIM * 4) as usize];
        for y in 0..DIM {
            let ny = y as f32 / (DIM - 1) as f32;
            for x in 0..DIM {
                let nx = x as f32 / (DIM - 1) as f32;
                let dx = nx - 0.5;
                let dy = ny - 0.5;
                let r_dist = (dx * dx + dy * dy).sqrt();
                let ring =
                    (r_dist > 0.16 && r_dist < 0.40) && ((r_dist * 45.0) as u32).is_multiple_of(3);
                let (r, g, b) = if r_dist < 0.14 {
                    (206.0, 174.0, 124.0)
                } else if ring {
                    (156.0, 132.0, 98.0)
                } else {
                    (
                        30.0 + 78.0 * (1.0 - ny) * (0.4 + 0.6 * nx),
                        28.0 + 54.0 * (1.0 - ny),
                        26.0 + 28.0 * nx,
                    )
                };
                let idx = ((y * DIM + x) * 4) as usize;
                rgba[idx] = r.clamp(0.0, 255.0) as u8;
                rgba[idx + 1] = g.clamp(0.0, 255.0) as u8;
                rgba[idx + 2] = b.clamp(0.0, 255.0) as u8;
                rgba[idx + 3] = 255;
            }
        }
        bound_rgba_and_extract_accent(&rgba, DIM, DIM).ok()
    }

    /// Per-cycle cover art for the soak. When the gate passes `GLANCE_SOAK_ARTWORK`, the real
    /// ImageIO decode path runs on a PNG; otherwise this synthetic 176 px cover matches the
    /// product's `ARTWORK_MAX_DIM` bound.
    fn sample_soak_artwork(dim: u32, phase: u32) -> Option<DecodedArtwork> {
        let mut rgba = vec![0u8; (dim * dim * 4) as usize];
        for y in 0..dim {
            let ny = y as f32 / (dim - 1) as f32;
            for x in 0..dim {
                let nx = x as f32 / (dim - 1) as f32;
                let dx = nx - 0.5;
                let dy = ny - 0.46;
                let dist = (dx * dx + dy * dy).sqrt();
                let ring = (dist * 90.0) as u32;
                let (r, g, b) = if dist < 0.24 {
                    let t = (ny * 1.6).clamp(0.0, 1.0);
                    (236.0 - 46.0 * t, 206.0 - 72.0 * t, 168.0 - 58.0 * t)
                } else if (ring + phase).is_multiple_of(11) {
                    (198.0, 176.0, 146.0)
                } else {
                    let glow = (1.0 - dist).clamp(0.0, 1.0).powi(2);
                    (
                        26.0 + 92.0 * (1.0 - ny) + 34.0 * glow,
                        27.0 + 70.0 * (1.0 - ny) + 24.0 * glow,
                        31.0 + 48.0 * (1.0 - ny) + 18.0 * glow,
                    )
                };
                let idx = ((y * dim + x) * 4) as usize;
                rgba[idx] = r.clamp(0.0, 255.0) as u8;
                rgba[idx + 1] = g.clamp(0.0, 255.0) as u8;
                rgba[idx + 2] = b.clamp(0.0, 255.0) as u8;
                rgba[idx + 3] = 255;
            }
        }
        bound_rgba_and_extract_accent(&rgba, dim, dim).ok()
    }

    /// Three 96 px Shelf thumbnails, matching `THUMBNAIL_MAX_DIMENSION`.
    fn sample_soak_shelf_scene() -> (Vec<ShelfEntry>, Vec<(String, ThumbnailImage)>) {
        const DIM: u32 = 96;
        let entries = [
            (
                "/Users/tester/Pictures/Soak-Coast.png",
                "photo",
                (52.0, 84.0, 120.0),
            ),
            (
                "/Users/tester/Documents/Soak-Plan.pdf",
                "pdf",
                (176.0, 64.0, 58.0),
            ),
            ("/Users/tester/Code/soak.rs", "code", (74.0, 132.0, 96.0)),
        ];
        let mut items = Vec::new();
        let mut thumbs = Vec::new();
        for (path, tone, base) in entries {
            let entry = ShelfEntry::from_path_with_meta(path, 2_450_000, false, None);
            let id = entry.id().to_owned();
            let mut rgba = vec![0u8; (DIM * DIM * 4) as usize];
            for y in 0..DIM {
                let ny = y as f32 / (DIM - 1) as f32;
                for x in 0..DIM {
                    let nx = x as f32 / (DIM - 1) as f32;
                    let band = ((nx * 7.0 + ny * 3.0) as u32).is_multiple_of(3);
                    let weight = if band { 1.18 } else { 0.82 };
                    let idx = ((y * DIM + x) * 4) as usize;
                    rgba[idx] = (base.0 * weight + 24.0 * nx).clamp(0.0, 255.0) as u8;
                    rgba[idx + 1] = (base.1 * weight + 18.0 * ny).clamp(0.0, 255.0) as u8;
                    rgba[idx + 2] = (base.2 * weight + 30.0 * (1.0 - ny)).clamp(0.0, 255.0) as u8;
                    rgba[idx + 3] = 255;
                }
            }
            if let Some(thumb) = ThumbnailImage::try_new(DIM, DIM, rgba) {
                thumbs.push((id, thumb));
            }
            let _ = tone;
            items.push(entry);
        }
        if let Some(note) = ShelfEntry::text("Soak note: buffers and layouts stay bounded") {
            items.push(note);
        }
        (items, thumbs)
    }

    fn sample_playing_track() -> MediaTrack {
        MediaTrack {
            provider: MediaProvider::Spotify,
            source_bundle_id: Some("com.spotify.client".into()),
            source_label: "Spotify".into(),
            track_id: "spotify:track:midnight-city".into(),
            title: "Midnight City".into(),
            artist: "M83".into(),
            album: "Hurry Up, We're Dreaming".into(),
            duration_secs: 243.0,
            position_secs: 92.0,
            position_timestamp_secs: 0.0,
            position_known: true,
            playback_rate: 1.0,
            playback_state: PlaybackState::Playing,
            shuffle: Some(false),
            repeat: Some(RepeatMode::Off),
            artwork_key: Some("scene:midnight-city".into()),
        }
    }

    fn sample_paused_track() -> MediaTrack {
        MediaTrack {
            provider: MediaProvider::AppleMusic,
            source_bundle_id: Some("com.apple.Music".into()),
            source_label: "Apple Music".into(),
            track_id: "am:instant-crush".into(),
            title: "Instant Crush (feat. Julian Casablancas)".into(),
            artist: "Daft Punk".into(),
            album: "Random Access Memories".into(),
            duration_secs: 337.0,
            position_secs: 184.0,
            position_timestamp_secs: 0.0,
            position_known: true,
            playback_rate: 1.0,
            playback_state: PlaybackState::Paused,
            shuffle: Some(true),
            repeat: Some(RepeatMode::One),
            artwork_key: Some("scene:instant-crush".into()),
        }
    }

    fn sample_system_track() -> MediaTrack {
        MediaTrack {
            provider: MediaProvider::MediaRemote,
            source_bundle_id: Some("net.imput.helium".into()),
            source_label: "Helium".into(),
            track_id: "system:helium:lofi".into(),
            title: "Lofi Beats to Relax To".into(),
            artist: "Chill Channel".into(),
            album: "YouTube".into(),
            duration_secs: 3_600.0,
            position_secs: 1_200.0,
            position_timestamp_secs: 0.0,
            position_known: true,
            playback_rate: 1.0,
            playback_state: PlaybackState::Playing,
            // Browser sessions do not report shuffle/repeat (spec #88 US25): unknown.
            shuffle: None,
            repeat: None,
            artwork_key: Some("scene:horizon".into()),
        }
    }

    fn sample_unknown_system_track() -> MediaTrack {
        MediaTrack {
            provider: MediaProvider::MediaRemote,
            source_bundle_id: None,
            source_label: String::new(),
            track_id: "system:unknown:browser".into(),
            title: "Now Playing Video".into(),
            artist: "Some Channel".into(),
            album: String::new(),
            duration_secs: 0.0,
            position_secs: 0.0,
            position_timestamp_secs: 0.0,
            position_known: true,
            playback_rate: 1.0,
            playback_state: PlaybackState::Playing,
            shuffle: None,
            repeat: None,
            artwork_key: None,
        }
    }

    fn notch_app_spec() -> AppSpec<NotchShellState> {
        AppSpec {
            title: "Glance",
            size: NotchDimensions::overlay_canvas_size(),
            min_size: Some((0.0, 0.0)),
            init: || {
                NotchShellState::new(NotchConfig::default(), NotchGeometry::macbook_pro_default())
            },
            view: notch_shell::view,
            scenes: &[
                ("warm-dormant", |s| {
                    s.set_scene_phase(NotchPhase::WarmDormant);
                }),
                ("deep-dormant", |s| {
                    s.set_scene_phase(NotchPhase::DeepDormant);
                }),
                ("compact-pill", |s| {
                    s.set_scene_phase(NotchPhase::CompactPill);
                }),
                ("wake-priming", |s| {
                    s.set_scene_wake_priming();
                }),
                ("wake-collapsing", |s| {
                    s.set_scene_wake_collapsing();
                }),
                ("compact-music", |s| {
                    s.set_scene_phase(NotchPhase::CompactPill);
                    s.set_music_scene(Some(sample_playing_track()), sample_horizon_artwork(), 0.42);
                }),
                ("compact-music-system", |s| {
                    s.set_scene_phase(NotchPhase::CompactPill);
                    s.set_music_scene(Some(sample_system_track()), sample_horizon_artwork(), 0.42);
                }),
                ("expanded", |s| {
                    s.set_scene_tab(NotchTab::Home);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                }),
                ("expanded-music", |s| {
                    s.set_scene_tab(NotchTab::Home);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_music_scene(Some(sample_playing_track()), sample_horizon_artwork(), 0.42);
                    s.set_calendar_scene(
                        CalendarAuthStatus::Authorized,
                        Some(sample_calendar_scene_snapshot()),
                        SCENE_NOW_UTC,
                    );
                }),
                ("expanded-music-empty", |s| {
                    s.set_scene_tab(NotchTab::Home);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_calendar_scene(
                        CalendarAuthStatus::Authorized,
                        Some(sample_calendar_scene_snapshot()),
                        SCENE_NOW_UTC,
                    );
                }),
                ("expanded-music-paused", |s| {
                    s.set_scene_tab(NotchTab::Home);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_music_scene(Some(sample_paused_track()), sample_amber_artwork(), 0.0);
                    s.set_calendar_scene(
                        CalendarAuthStatus::Authorized,
                        Some(sample_calendar_scene_snapshot()),
                        SCENE_NOW_UTC,
                    );
                }),
                ("expanded-music-system", |s| {
                    s.set_scene_tab(NotchTab::Home);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_music_scene(Some(sample_system_track()), sample_horizon_artwork(), 0.42);
                    s.set_calendar_scene(
                        CalendarAuthStatus::Authorized,
                        Some(sample_calendar_scene_snapshot()),
                        SCENE_NOW_UTC,
                    );
                }),
                ("expanded-music-unknown", |s| {
                    s.set_scene_tab(NotchTab::Home);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_music_scene(Some(sample_unknown_system_track()), None, 0.0);
                    s.set_calendar_scene(
                        CalendarAuthStatus::Authorized,
                        Some(sample_calendar_scene_snapshot()),
                        SCENE_NOW_UTC,
                    );
                }),
                ("expanded-shelf", |s| {
                    s.set_scene_tab(NotchTab::Shelf);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                }),
                ("expanded-shelf-empty", |s| {
                    s.set_scene_tab(NotchTab::Shelf);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_shelf_scene(Vec::new(), Vec::new());
                }),
                ("expanded-shelf-drop-ready", |s| {
                    s.set_scene_tab(NotchTab::Shelf);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_shelf_scene(Vec::new(), Vec::new());
                    s.set_drop_scene(DropTarget {
                        active: true,
                        zone: None,
                    });
                }),
                ("expanded-shelf-hover", |s| {
                    s.set_scene_tab(NotchTab::Shelf);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_shelf_scene(Vec::new(), Vec::new());
                    s.set_drop_scene(DropTarget {
                        active: true,
                        zone: Some(DropZone::Shelf),
                    });
                }),
                ("expanded-shelf-populated", |s| {
                    s.set_scene_tab(NotchTab::Shelf);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    let (items, thumbs) = sample_populated_shelf_scene();
                    s.set_shelf_scene(items, thumbs);
                }),
                ("expanded-shelf-text", |s| {
                    s.set_scene_tab(NotchTab::Shelf);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    let items: Vec<ShelfEntry> = [
                        "Ship the v1.3 Shelf\nwith four text tiles per page",
                        "First line only\nSecond line never renders",
                        "Cmd+V works while hovering\nthe notch stays unfocused",
                        "Four pages hold all sixteen items",
                    ]
                    .into_iter()
                    .map(|text| ShelfEntry::text(text).expect("sample text shelf entry"))
                    .collect();
                    s.set_shelf_scene(items, Vec::new());
                }),
                ("expanded-shelf-airdrop-hover", |s| {
                    s.set_scene_tab(NotchTab::Shelf);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_shelf_scene(Vec::new(), Vec::new());
                    s.set_drop_scene(DropTarget {
                        active: true,
                        zone: Some(DropZone::AirDrop),
                    });
                }),
                ("expanded-shelf-drop-error", |s| {
                    s.set_scene_tab(NotchTab::Shelf);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_shelf_scene(Vec::new(), Vec::new());
                    s.set_drop_rejection_scene(DropZone::Shelf, "Payload too large (max 64.0 MB)");
                }),
                ("expanded-shelf-airdrop-drop-error", |s| {
                    s.set_scene_tab(NotchTab::Shelf);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_shelf_scene(Vec::new(), Vec::new());
                    s.set_drop_rejection_scene(
                        DropZone::AirDrop,
                        "That image can’t be dropped (unknown image format)",
                    );
                }),
                ("expanded-shelf-sharing", |s| {
                    s.set_scene_tab(NotchTab::Shelf);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    let (items, thumbs) = sample_populated_shelf_scene();
                    s.set_shelf_scene(items, thumbs);
                    s.set_share_scene(
                        Some(ActiveShareSession {
                            session_id: 1,
                            target: ShareTarget::AirDrop,
                            item_count: 2,
                        }),
                        None,
                    );
                }),
                ("expanded-calendar", |s| {
                    s.set_scene_tab(NotchTab::Home);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_calendar_scene(
                        CalendarAuthStatus::Authorized,
                        Some(sample_calendar_scene_snapshot()),
                        SCENE_NOW_UTC,
                    );
                }),
                ("expanded-calendar-request", |s| {
                    s.set_scene_tab(NotchTab::Home);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_calendar_scene(CalendarAuthStatus::NotDetermined, None, SCENE_NOW_UTC);
                }),
                ("expanded-calendar-denied", |s| {
                    s.set_scene_tab(NotchTab::Home);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_calendar_scene(CalendarAuthStatus::Denied, None, SCENE_NOW_UTC);
                }),
                ("expanded-calendar-empty", |s| {
                    s.set_scene_tab(NotchTab::Home);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_calendar_scene(
                        CalendarAuthStatus::Authorized,
                        Some(sample_empty_calendar_scene_snapshot()),
                        SCENE_NOW_UTC,
                    );
                }),
                ("expanded-calendar-busy", |s| {
                    s.set_scene_tab(NotchTab::Home);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_calendar_scene(
                        CalendarAuthStatus::Authorized,
                        Some(sample_busy_calendar_scene_snapshot()),
                        SCENE_NOW_UTC,
                    );
                }),
                ("expanded-calendar-truncated", |s| {
                    s.set_scene_tab(NotchTab::Home);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_calendar_scene(
                        CalendarAuthStatus::Authorized,
                        Some(sample_truncated_calendar_scene_snapshot()),
                        SCENE_NOW_UTC,
                    );
                }),
                ("expanded-calendar-truncated-complete", |s| {
                    s.set_scene_tab(NotchTab::Home);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_calendar_scene(
                        CalendarAuthStatus::Authorized,
                        Some(sample_truncated_calendar_scene_snapshot()),
                        SCENE_NOW_UTC,
                    );
                    // Friday is complete in the same truncated week: it must not show "+N".
                    s.set_calendar_selected_day_scene(4);
                }),
                ("compact-non-notched", |s| {
                    *s.machine_mut() = NotchMachine::with_geometry(
                        NotchConfig::default(),
                        NotchGeometry::fallback(),
                    );
                    s.set_scene_phase(NotchPhase::CompactPill);
                }),
                ("fullscreen-auto-hidden", |s| {
                    let display = DisplayGeometry {
                        uuid: "SCENE-MACBOOK-UUID".into(),
                        display_id: 1,
                        name: Some("Built-in Retina Display".into()),
                        frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
                        visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
                        scale: 2.0,
                        safe_area_top: 38.0,
                        aux_top_left_width: 646.0,
                        aux_top_right_width: 646.0,
                        is_primary: true,
                    };
                    let _ = s
                        .machine_mut()
                        .handle(PlatformEvent::DisplaysChanged(vec![display]));
                    let _ = s
                        .machine_mut()
                        .handle(PlatformEvent::MediaPlaybackUpdated(sample_playing_track()));
                    let _ = s
                        .machine_mut()
                        .handle(PlatformEvent::FullscreenStateChanged(vec![
                            DisplayFullscreenState {
                                display_uuid: "SCENE-MACBOOK-UUID".into(),
                                is_fullscreen: true,
                                app_bundle_ids: vec!["com.apple.Safari".into()],
                            },
                        ]));
                }),
                ("compact-battery-charging", |s| {
                    s.set_scene_phase(NotchPhase::CompactPill);
                    s.set_battery_scene(
                        Some(BatterySnapshot::new(82, true, true, false, Some(42))),
                        Some(BatteryAlertKind::PluggedIn),
                    );
                }),
                ("compact-battery-plugged", |s| {
                    s.set_scene_phase(NotchPhase::CompactPill);
                    s.set_battery_scene(
                        Some(BatterySnapshot::new(80, true, false, false, None)),
                        Some(BatteryAlertKind::PluggedIn),
                    );
                }),
                ("compact-battery-unplugged", |s| {
                    s.set_scene_phase(NotchPhase::CompactPill);
                    s.set_battery_scene(
                        Some(BatterySnapshot::new(74, false, false, false, None)),
                        Some(BatteryAlertKind::Unplugged),
                    );
                }),
                ("compact-battery-low", |s| {
                    s.set_scene_phase(NotchPhase::CompactPill);
                    s.set_battery_scene(
                        Some(BatterySnapshot::new(18, false, false, false, None)),
                        Some(BatteryAlertKind::LowBattery),
                    );
                }),
                ("expanded-battery", |s| {
                    s.set_scene_tab(NotchTab::Home);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_calendar_scene(
                        CalendarAuthStatus::Authorized,
                        Some(sample_calendar_scene_snapshot()),
                        SCENE_NOW_UTC,
                    );
                    s.set_battery_scene(
                        Some(BatterySnapshot::new(82, true, true, false, Some(42))),
                        None,
                    );
                }),
                ("expanded-battery-plugged", |s| {
                    s.set_scene_tab(NotchTab::Home);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_battery_scene(
                        Some(BatterySnapshot::new(80, true, false, false, None)),
                        None,
                    );
                }),
                ("expanded-battery-low-power", |s| {
                    s.set_scene_tab(NotchTab::Home);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_battery_scene(
                        Some(BatterySnapshot::new(54, false, false, true, None)),
                        None,
                    );
                }),
                ("expanded-battery-low", |s| {
                    s.set_scene_tab(NotchTab::Home);
                    s.set_scene_phase(NotchPhase::ExpandedNotch);
                    s.set_battery_scene(
                        Some(BatterySnapshot::new(15, false, false, false, None)),
                        None,
                    );
                }),
            ],
            fonts: &[],
            families: (
                "-apple-system, BlinkMacSystemFont, sans-serif",
                "SF Mono, Menlo, monospace",
            ),
            setup: None,
            poll: Some(notch_shell::poll),
            on_key: Some(notch_shell::on_key),
        }
    }

    const fn encode_phase(phase: NotchPhase) -> u8 {
        match phase {
            NotchPhase::WarmDormant => 0,
            NotchPhase::DeepDormant => 1,
            NotchPhase::CompactPill => 2,
            NotchPhase::ExpandedNotch => 3,
        }
    }

    const fn decode_phase(code: u8) -> NotchPhase {
        match code {
            1 => NotchPhase::DeepDormant,
            2 => NotchPhase::CompactPill,
            3 => NotchPhase::ExpandedNotch,
            _ => NotchPhase::WarmDormant,
        }
    }

    fn load_runtime_config() -> (Option<Arc<ConfigSaver>>, AppConfig) {
        match ConfigStore::default_location() {
            Ok(store) => {
                let loaded = store.load_or_default();
                match loaded.status {
                    ConfigLoadStatus::Loaded | ConfigLoadStatus::Missing => {}
                    ConfigLoadStatus::RecoveredFromBackup { reason } => {
                        let mut event = diag::event(Level::Warn, "config.recovered_backup")
                            .private("path", store.path().display().to_string());
                        if let Some(reason) = reason {
                            event = event.error(&reason);
                        }
                        event.emit();
                    }
                    ConfigLoadStatus::RecoveredFromCorrupt { reason } => {
                        diag::event(Level::Warn, "config.recovered_default")
                            .error(&reason)
                            .private("path", store.path().display().to_string())
                            .emit();
                    }
                }
                match store.saver() {
                    Ok(saver) => {
                        let saver = Arc::new(saver);
                        if let Ok(mut slot) = CONFIG_SAVER.lock() {
                            *slot = Some(Arc::clone(&saver));
                        }
                        (Some(saver), loaded.config)
                    }
                    Err(err) => {
                        diag::event(Level::Error, "config.saver_spawn_failed")
                            .error(&err)
                            .emit();
                        (None, loaded.config)
                    }
                }
            }
            Err(err) => {
                diag::event(Level::Error, "config.persistence_disabled")
                    .error(&err)
                    .emit();
                (None, AppConfig::default())
            }
        }
    }

    fn resolve_initial_display_target(
        displays: &[DisplayGeometry],
        config: &AppConfig,
        active_display_uuid: Option<&str>,
    ) -> (DisplayTarget, Option<u32>, NotchGeometry, bool) {
        let selection = resolve_target_display(
            displays,
            config.preferred_display_uuid.as_deref(),
            config.auto_switch_display,
            active_display_uuid,
        );
        match selection.display() {
            Some(display) => (
                DisplayTarget::Native(NativeDisplayId::MacOS(display.display_id)),
                Some(display.display_id),
                NotchGeometry::from_display(display),
                false,
            ),
            None => (
                DisplayTarget::Primary,
                None,
                NotchGeometry::fallback(),
                selection.is_suspended(),
            ),
        }
    }

    fn native_root_app_spec() -> AppSpec<()> {
        AppSpec {
            title: "Glance",
            size: (0.0, 0.0),
            min_size: Some((0.0, 0.0)),
            init: || (),
            view: |_, _| rune::row(),
            scenes: &[],
            fonts: &[],
            families: ("", ""),
            setup: None,
            poll: None,
            on_key: None,
        }
    }

    fn trim_ephemeral_caches() {
        // Off the main thread and coalesced: drops the freed artwork/decode pages, and any pages
        // Rune releases on its next event-loop turn, without a main-queue timer or idle wake.
        glance_macos::memory::request_malloc_trim(200);
    }

    fn close_open_settings(settings_slot: &SettingsWindowSlot) {
        if settings_status(settings_slot).is_some() {
            glance_macos::settings_window::close_active();
        }
    }

    fn sync_open_settings_from_overlay(
        overlay: &OverlayHandle<NotchShellState>,
        settings_slot: &SettingsWindowSlot,
    ) {
        if settings_status(settings_slot).is_none() {
            return;
        }
        overlay.update(move |state, _tx| {
            let machine = state.machine();
            let surface = machine.surface_state();
            glance_macos::settings_window::sync_with_surface(
                glance_macos::settings_window::SettingsSync {
                    config: machine.app_config().clone(),
                    displays: machine.connected_displays().to_vec(),
                    calendar_auth: machine.calendar().auth_status(),
                    phase: machine.phase(),
                    media_helper: machine.media().helper_info().clone(),
                },
                surface,
            );
        });
    }

    /// Harness entry is explicit: `--glance-harness=<name>` must be on the command line before
    /// its env trigger can start anything. A stray environment variable can never turn the
    /// shipped app into a gate, soak or QA harness.
    fn harness_active(name: &str) -> bool {
        std::env::args().any(|arg| arg == format!("--glance-harness={name}"))
    }

    /// The requested harness name, if this process was launched as one.
    fn harness_name() -> Option<String> {
        std::env::args().find_map(|arg| {
            arg.strip_prefix("--glance-harness=")
                .filter(|name| !name.is_empty())
                .map(str::to_string)
        })
    }

    /// Harnesses, gates and live tests must run against a fresh temporary data root.
    ///
    /// This is the last-line process guard: if the launcher forgot `GLANCE_DATA_DIR`, or pointed it
    /// at the user's production directory, the run refuses to start instead of reading or writing
    /// the real config/shelf/cache. The shell harnesses assert the same contract before launching.
    fn enforce_harness_data_isolation(name: &str) {
        let configured = std::env::var_os(glance_core::data_root::DATA_DIR_ENV)
            .filter(|value| !value.is_empty());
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

    /// The process-wide background/gate policy (#48).
    ///
    /// `GLANCE_BACKGROUND` covers live harnesses. The release gate implies background mode too, so
    /// a gate launched with only `GLANCE_RELEASE_GATE` / `GLANCE_GATE_MODE` is still show-only and
    /// key-free. A foreground user run leaves both signals unset.
    fn pacing_probe_enabled() -> bool {
        harness_active("pacing") && std::env::var_os("GLANCE_PACING_PROBE").is_some()
    }

    fn background_mode() -> BackgroundMode {
        let qa_background = std::env::args().any(|arg| arg == "--settings-qa-background");
        BackgroundMode::from_signals(
            std::env::var_os("GLANCE_BACKGROUND").is_some() || qa_background,
            (harness_active("release-gate")
                && (std::env::var_os("GLANCE_RELEASE_GATE").is_some()
                    || std::env::var_os("GLANCE_GATE_MODE").is_some()))
                || (harness_active("soak") && std::env::var_os("GLANCE_SOAK").is_some()),
        )
    }

    fn settings_open_mode() -> SettingsOpenMode {
        background_mode().settings_open_mode()
    }

    fn open_or_focus_settings_from_overlay(
        overlay: &OverlayHandle<NotchShellState>,
        settings_slot: &SettingsWindowSlot,
        calendar_slot: &CalendarSlot,
        live_phase: &Arc<AtomicU8>,
        tab: SettingsTab,
    ) {
        // QA-only: open directly on the captured pane so a screenshot child never pays a runtime
        // pane switch before its first sample.
        let tab = std::env::args()
            .position(|arg| arg == "--settings-qa-state")
            .and_then(|index| std::env::args().nth(index + 1))
            .map_or(tab, |state| {
                if state.contains("-focus-") {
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
                }
            });
        let recheck_slot = Arc::clone(calendar_slot);
        let on_recheck_calendar: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            glance_macos::settings_window::gate::trace_mark("cal_begin");
            CALENDAR_RECHECKS.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut guard) = recheck_slot.lock()
                && let Some(adapter) = guard.as_mut()
            {
                adapter.recheck_auth();
            }
            glance_macos::settings_window::gate::trace_mark("cal_end");
        });
        let slot = Arc::clone(settings_slot);
        let slot_for_close = Arc::clone(settings_slot);
        let phase_atomic = Arc::clone(live_phase);
        let action_overlay = overlay.clone();
        let close_overlay: OverlayHandle<NotchShellState> = overlay.clone();
        let focus_overlay: OverlayHandle<NotchShellState> = overlay.clone();
        let open_fail_overlay: OverlayHandle<NotchShellState> = overlay.clone();
        let open_mode = settings_open_mode();
        overlay.update(move |state, _tx| {
            glance_core::diag::event(glance_core::diag::Level::Debug, "settings.request")
                .field("stage", "overlay_update")
                .emit();
            if SETTINGS_REQUEST_MS.load(Ordering::Relaxed) == 0 {
                SETTINGS_REQUEST_MS.store(unix_ms_now(), Ordering::Relaxed);
            }
            glance_macos::settings_window::gate::reset_tick_window_if_armed();
            let machine = state.machine();
            let cfg = machine.app_config().clone();
            let displays = machine.connected_displays().to_vec();
            let cal_auth = machine.calendar().auth_status();
            let phase = machine.phase();
            let surface = machine.surface_state();
            let media_helper = machine.media().helper_info().clone();

            let sink_overlay = action_overlay.clone();
            let action_sink: glance_core::settings::SettingsActionSink =
                Arc::new(move |action: SettingsAction| match action {
                    SettingsAction::ConfigChanged(cfg) => {
                        sink_overlay.update(move |state, tx| {
                            let _ = state.dispatch(PlatformEvent::ConfigUpdated(cfg), tx);
                        });
                    }
                    SettingsAction::RequestCalendarAccess => {
                        sink_overlay.update(|state, tx| {
                            let _ = state.dispatch(PlatformEvent::CalendarAccessRequested, tx);
                        });
                    }
                    SettingsAction::ForceDeepDormant => {
                        sink_overlay.update(|state, tx| {
                            let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
                        });
                    }
                    SettingsAction::PreviewNotch { duration_ms } => {
                        // The machine owns the reveal and its one-shot collapse, so a hover/toggle
                        // or Settings close cancels the timer; never a sleeping thread holding the
                        // app alive and toggling it later.
                        let duration_ms = u32::try_from(duration_ms).unwrap_or(u32::MAX);
                        sink_overlay.update(move |state, tx| {
                            let _ = state.dispatch(PlatformEvent::PreviewNotch { duration_ms }, tx);
                        });
                    }
                });

            let sampler_start = Instant::now();
            let prev_cpu: Arc<Mutex<Option<(f64, f64)>>> = Arc::new(Mutex::new(None));
            let sampler_phase = Arc::clone(&phase_atomic);
            let telemetry_sampler: glance_core::settings::SettingsTelemetrySampler = {
                let prev_cpu = Arc::clone(&prev_cpu);
                Arc::new(move |_fallback_phase: NotchPhase, seq: u64| {
                    let live = decode_phase(sampler_phase.load(Ordering::Relaxed));
                    let now_secs = sampler_start.elapsed().as_secs_f64();
                    let prev = prev_cpu.lock().ok().and_then(|guard| *guard);
                    let (sample, next_prev) =
                        glance_macos::memory::sample_procwatch_telemetry(prev, now_secs, live, seq);
                    if let Ok(mut cpu_guard) = prev_cpu.lock() {
                        *cpu_guard = Some(next_prev);
                    }
                    sample
                })
            };
            let light_sampler: glance_core::settings::SettingsLightSampler = {
                let prev_cpu = Arc::clone(&prev_cpu);
                Arc::new(move || {
                    let now_secs = sampler_start.elapsed().as_secs_f64();
                    let usage = procwatch::usage();
                    let metrics = glance_macos::memory::current_process_metrics();
                    let cpu_pct = match (
                        prev_cpu.lock().ok().and_then(|guard| *guard),
                        metrics.map(|metrics| metrics.cpu_seconds),
                    ) {
                        (Some((prev_cpu_s, prev_time_s)), Some(cpu_s))
                            if now_secs > prev_time_s =>
                        {
                            ((cpu_s - prev_cpu_s).max(0.0) / (now_secs - prev_time_s)) * 100.0
                        }
                        _ => 0.0,
                    };
                    if let Some(metrics) = metrics
                        && let Ok(mut guard) = prev_cpu.lock()
                    {
                        *guard = Some((metrics.cpu_seconds, now_secs));
                    }
                    glance_core::settings::SettingsLightUsage {
                        footprint_bytes: usage.footprint.unwrap_or(0),
                        footprint_peak_bytes: usage.footprint_peak.unwrap_or(0),
                        resident_bytes: usage.resident.unwrap_or(0),
                        cpu_pct,
                        open_fds: usage.fds.unwrap_or(0),
                    }
                })
            };

            let close_slot = Arc::clone(&slot_for_close);
            let close_overlay = close_overlay.clone();
            let close_handler: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                // Settings is a non-activating panel with no focus restore: closing it leaves the
                // user's frontmost app exactly where it is.
                SETTINGS_HOST_CLOSED.store(true, Ordering::Relaxed);
                SETTINGS_REQUEST_MS.store(0, Ordering::Relaxed);
                SETTINGS_HOST_CLOSE_COUNT.fetch_add(1, Ordering::Relaxed);
                if let Ok(mut guard) = close_slot.lock() {
                    *guard = None;
                }
                // Re-arm the notch hover wake; the device was released on open.
                close_overlay.update(|state, tx| {
                    let _ = state.dispatch(PlatformEvent::SettingsClosed, tx);
                });
                glance_macos::memory::request_malloc_trim(200);
            });

            let focus_handler: Arc<dyn Fn(bool) + Send + Sync> =
                Arc::new(move |frontmost: bool| {
                    // Frontmost-modal is the hover invariant: keyed Settings suspends the notch wake;
                    // losing key (another app, the menu bar, a sheet closing) re-arms it without
                    // waiting for the window to close.
                    glance_macos::settings_window::gate::trace_mark("notch_focus_enter");
                    focus_overlay.update(move |state, tx| {
                        glance_macos::settings_window::gate::trace_mark("notch_focus_dispatch");
                        let event = if frontmost {
                            PlatformEvent::SettingsOpened
                        } else {
                            PlatformEvent::SettingsClosed
                        };
                        let _ = state.dispatch(event, tx);
                        glance_macos::settings_window::gate::trace_mark("notch_focus_dispatched");
                    });
                    glance_macos::settings_window::gate::trace_mark("notch_focus_exit");
                });

            let is_new_window = settings_status(&slot).is_none();
            if is_new_window {
                SETTINGS_WINDOW_GENERATION.fetch_add(1, Ordering::Relaxed);
                SETTINGS_HOST_CLOSED.store(false, Ordering::Relaxed);
            }
            let request = glance_macos::settings_window::SettingsRequest {
                config: cfg,
                displays,
                calendar_auth: cal_auth,
                phase,
                media_helper,
                tab,
                action_sink,
                telemetry_sampler,
                light_sampler,
                on_close: close_handler,
                on_focus_change: focus_handler,
                on_recheck_calendar: Arc::clone(&on_recheck_calendar),
            };
            match glance_macos::settings_window::open_or_focus_with_surface(
                request,
                surface,
                open_mode.should_focus(),
                glance_macos::settings_window::last_position(),
            ) {
                Ok(status) => {
                    SETTINGS_HOST_CLOSED.store(false, Ordering::Relaxed);
                    if let Ok(mut guard) = slot.lock() {
                        *guard = Some(OpenSettingsWindow { status });
                    }
                }
                Err(err) => {
                    diag::event(Level::Error, "settings.open_failed")
                        .field("error", err)
                        .emit();
                    SETTINGS_HOST_CLOSED.store(true, Ordering::Relaxed);
                    if let Ok(mut guard) = slot.lock() {
                        *guard = None;
                    }
                    // The machine was told Settings opened before the window existed. A failed open
                    // has no window and therefore no close notification: release the suspension now
                    // so hover is not stranded behind a Settings window that never appeared.
                    open_fail_overlay.update(|state, tx| {
                        let _ = state.dispatch(PlatformEvent::SettingsClosed, tx);
                    });
                }
            }
        });
    }

    fn load_runtime_shelf_store() -> (Option<Arc<ShelfStore>>, Option<LoadedShelf>) {
        match ShelfStore::default_location() {
            Ok(store) => {
                // Read (and quarantine a corrupt file) synchronously, before any drop can ask for a
                // save. The async startup thread only validates bookmarks; it never writes. The
                // ShelfAdapter worker is the one writer for the rest of the process.
                let loaded = store.load_or_empty();
                #[cfg(target_os = "macos")]
                match glance_macos::drop::cache_payload_files() {
                    Some(paths) => {
                        store.record_preexisting_payloads(paths.iter().cloned());
                        // Adopt the previous session's payloads now, while the loaded Shelf and the
                        // load status are known. Only a session that loaded a valid shelf.json may
                        // let the bound move an unreferenced pre-session payload to the Trash; every
                        // other session passes its pre-session payloads as protected.
                        let clean = matches!(loaded.status, ShelfLoadStatus::Loaded);
                        let keep: Vec<std::path::PathBuf> = loaded
                            .items
                            .iter()
                            .filter_map(|item| item.path().map(|path| path.to_path_buf()))
                            .collect();
                        let protected: &[std::path::PathBuf] = if clean { &[] } else { &paths };
                        glance_macos::drop::adopt_preexisting_payloads(&keep, protected);
                    }
                    None => {
                        diag::event(Level::Warn, "shelf.cache_snapshot_failed").emit();
                        store.hold_all_collection();
                    }
                }
                (Some(Arc::new(store)), Some(loaded))
            }
            Err(err) => {
                diag::event(Level::Error, "shelf.persistence_disabled")
                    .error(&err)
                    .emit();
                (None, None)
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn spawn_startup_shelf_loader(
        store: Arc<ShelfStore>,
        loaded: LoadedShelf,
        overlay: OverlayHandle<NotchShellState>,
    ) {
        if loaded.items.is_empty() {
            return;
        }
        let fallback_store = Arc::clone(&store);
        // One-shot managed worker (#116) with no owner to stop it: forget the handle
        // so dropping it cannot cancel the load; the inner catch_unwind below keeps
        // the validation-failure marking exactly as before.
        match glance_core::worker::WorkerHandle::spawn(
            glance_core::worker::WorkerConfig::new("glance-shelf-init"),
            move |_token| {
                let validated = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    store.validate_loaded(loaded, glance_macos::shelf::validate_shelf_item)
                }));
                let validated = match validated {
                    Ok(validated) => validated,
                    Err(_) => {
                        store.mark_validation_failed();
                        store.mark_startup_applied();
                        diag::event(Level::Error, "shelf.validation_failed")
                            .field("reason", "panic")
                            .emit();
                        return;
                    }
                };
                if !validated.items.is_empty() {
                    let applied_store = Arc::clone(&store);
                    overlay.update(move |state, tx| {
                        // `dispatch` is synchronous, so the machine holds the startup items before
                        // the fence is released. A save that raced ahead of this remains held.
                        let _ =
                            state.dispatch(PlatformEvent::ShelfItemsLoaded(validated.items), tx);
                        applied_store.mark_startup_applied();
                    });
                }
            },
        ) {
            Ok(handle) => std::mem::forget(handle),
            Err(err) => {
                // No startup snapshot will ever reach the machine. Release the fence so the session can
                // collect its own new payloads, but mark validation as failed so the payloads that
                // predate the session stay protected.
                fallback_store.mark_validation_failed();
                fallback_store.mark_startup_applied();
                diag::event(Level::Error, "shelf.loader_spawn_failed")
                    .error(&err)
                    .emit();
            }
        }
    }

    struct StartupEnvironment {
        config_saver: Option<Arc<ConfigSaver>>,
        shelf_store: Option<Arc<ShelfStore>>,
        initial_displays: Vec<DisplayGeometry>,
        initial_active_display_uuid: Option<String>,
        initial_fullscreen_states: Vec<DisplayFullscreenState>,
    }

    /// macOS production ports behind [`ProductionExecutor`].
    ///
    /// Replaces the old `raw_sink` closure: every field is an owned adapter handle rather than
    /// a free variable of a 574-line closure, and every effect is a method called from
    /// [`ProductionExecutor::execute`].
    struct MacPorts {
        overlay: OverlayHandle<NotchShellState>,
        app_handle: AppHandle<()>,
        settings_slot: SettingsWindowSlot,
        live_phase: Arc<AtomicU8>,
        config_saver: Option<Arc<ConfigSaver>>,
        shelf_store: Option<Arc<ShelfStore>>,
        calendar_slot: CalendarSlot,
        shelf_slot: ShelfSlot,
        shelf_paste_shortcut:
            Arc<Mutex<ShelfPasteShortcut<glance_ui::hotkey::RuneShelfPasteShortcut>>>,
        pending_timers: Vec<(TimerKind, Attempt, Duration)>,
    }

    impl AppPorts for MacPorts {
        fn displays(&self) -> Vec<DisplayGeometry> {
            glance_macos::display::current_displays()
        }

        fn set_overlay_display(&mut self, display_id: Option<u32>) {
            let target = display_id.map_or(DisplayTarget::Primary, |id| {
                DisplayTarget::Native(NativeDisplayId::MacOS(id))
            });
            self.overlay.set_display(target);
            EDGE_MONITOR.with(|slot| {
                if let Ok(guard) = slot.try_borrow()
                    && let Some(monitor) = guard.as_ref()
                {
                    monitor.set_target_display(display_id);
                }
            });
            sync_open_settings_from_overlay(&self.overlay, &self.settings_slot);
        }

        fn reconcile_displays(&mut self) {
            if let Some(snapshot) = glance_macos::power::current_display_snapshot() {
                let updated_displays = snapshot.displays;
                let active_uuid = snapshot.active_display_uuid;
                let fullscreen_states = snapshot.fullscreen_states;
                EDGE_MONITOR.with(|slot| {
                    if let Ok(guard) = slot.try_borrow()
                        && let Some(monitor) = guard.as_ref()
                    {
                        monitor.set_displays(updated_displays.clone());
                    }
                });
                let overlay = self.overlay.clone();
                overlay.update(move |state, tx| {
                    let _ = state.dispatch(
                        PlatformEvent::ActiveDisplayChanged {
                            display_uuid: active_uuid,
                        },
                        tx,
                    );
                    let _ = state
                        .dispatch(PlatformEvent::FullscreenStateChanged(fullscreen_states), tx);
                    let _ = state.set_displays(updated_displays, tx);
                });
            }
        }

        fn resize_overlay(&mut self, width: f32, height: f32) {
            self.overlay.resize((width, height));
        }

        fn set_overlay_input(&mut self, mode: OverlayInputMode) {
            let input = match mode {
                OverlayInputMode::None => OverlayInput::None,
                OverlayInputMode::Regions => OverlayInput::Regions,
            };
            self.overlay.set_input(input);
        }

        fn prewarm_overlay(&mut self) {
            // Create/warm the panel, GPU surface and renderer during the hover delay without
            // marking the overlay shown. The later ShowOverlay is then a real reveal: AppKit
            // primes its occlusion state and the first grow frames draw instead of backing off
            // as an alpha-zero prewarmed panel (the released-open stall). On the dormant
            // launch (#120) no GPU device exists yet; this prewarm is what makes it, through
            // Rune's reattach path, instead of at startup.
            self.overlay.prewarm();
        }

        fn show_overlay(&mut self) {
            self.live_phase
                .store(encode_phase(NotchPhase::CompactPill), Ordering::Relaxed);
            self.overlay.show();
            // Settings stays open while the real notch expands/collapses (including Preview);
            // relay the new phase so its status label follows the real notch on every change.
            sync_open_settings_from_overlay(&self.overlay, &self.settings_slot);
        }

        fn enter_warm_dormant(&mut self) {
            self.live_phase
                .store(encode_phase(NotchPhase::WarmDormant), Ordering::Relaxed);
            // In WarmDormant, `view()` renders an empty transparent root with `OverlayInput::None`
            // at the fixed 680x44 canvas: resign key status immediately, stop CVDisplayLink &
            // pointer polling after 1 clear frame, and purge free malloc magazines while keeping
            // the Metal surface warm for sub-5 ms reveal without burning CPU.
            glance_macos::hover::resign_key_window();
            if self.overlay.window_number().is_none() {
                self.overlay.show();
            }
            glance_macos::memory::request_malloc_trim(200);
            sync_open_settings_from_overlay(&self.overlay, &self.settings_slot);
        }

        fn park_gpu_surface(&mut self) {
            self.live_phase
                .store(encode_phase(NotchPhase::DeepDormant), Ordering::Relaxed);
            // Configured with `release_gpu_when_hidden()`: hiding immediately drops the Metal
            // surface, CAMetalLayer drawables, NSPanel, Gpu, and Renderer on macOS. The native
            // elapsed/seek view is retained only until the panel's next recreation installs a
            // fresh one; it holds no window and no backing store while hidden.
            self.overlay.hide();
            // Return pages freed by the dropped surface/renderer to XNU promptly.
            glance_macos::memory::request_malloc_trim(200);
            sync_open_settings_from_overlay(&self.overlay, &self.settings_slot);
        }

        fn release_gpu_surface(&mut self) {
            // Same park path as Deep Dormant without changing the live phase: the machine is
            // still WarmDormant and keeps its caches. The next reveal's prewarm recreates the
            // panel, surface, renderer and device during the hover delay. Hiding a still
            // deferred overlay that was never prewarmed is a clean no-op in Rune: it parks
            // with no live surface or device to drop (#120).
            self.overlay.hide();
            glance_macos::memory::request_malloc_trim(200);
        }

        fn trim_ephemeral_caches(&mut self) {
            if let Ok(mut guard) = self.shelf_slot.lock()
                && let Some(adapter) = guard.as_mut()
            {
                adapter.shutdown();
            }
            AIRDROP_CONTROLLER.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && guard.as_ref().is_some_and(|c| !c.has_active_session())
                {
                    let _ = guard.take();
                }
            });
            trim_ephemeral_caches();
        }

        fn set_passive_edge_monitor(&mut self, enabled: bool) {
            EDGE_MONITOR.with(|slot| {
                if let Ok(guard) = slot.try_borrow()
                    && let Some(monitor) = guard.as_ref()
                {
                    monitor.set_enabled(enabled);
                }
            });
        }

        fn set_passive_edge_focus(&mut self, focus: Option<Rect>) {
            EDGE_MONITOR.with(|slot| {
                if let Ok(guard) = slot.try_borrow()
                    && let Some(monitor) = guard.as_ref()
                {
                    monitor.set_focus_rect(focus);
                }
            });
        }

        fn request_overlay_keys(&mut self) {
            self.live_phase
                .store(encode_phase(NotchPhase::ExpandedNotch), Ordering::Relaxed);
            self.overlay.request_keys();
            sync_open_settings_from_overlay(&self.overlay, &self.settings_slot);
        }

        fn release_overlay_keys(&mut self) {
            // Rune resigns the nonactivating panel key on macOS and drops layer-shell keyboard
            // interactivity on Wayland. The previous app was never activated and keeps running.
            glance_macos::quicklook::close_preview();
            self.overlay.release_keys();
            sync_open_settings_from_overlay(&self.overlay, &self.settings_slot);
        }

        fn resync_overlay_pointer(&mut self) {
            if self.live_phase.load(Ordering::Relaxed) == encode_phase(NotchPhase::ExpandedNotch) {
                let phase = Arc::clone(&self.live_phase);
                glance_macos::window::schedule_resync_overlay_pointer(
                    self.overlay.window_number(),
                    move || {
                        phase.load(Ordering::Relaxed) == encode_phase(NotchPhase::ExpandedNotch)
                    },
                );
            }
        }

        fn set_shelf_paste_shortcut(&mut self, enabled: bool) {
            let change = self
                .shelf_paste_shortcut
                .lock()
                .map(|mut shortcut| shortcut.set_enabled(enabled));
            match change {
                Ok(ShelfPasteShortcutChange::Registered) => {
                    SHELF_PASTE_SHORTCUT_REGISTERED.store(true, Ordering::Relaxed);
                }
                Ok(ShelfPasteShortcutChange::Unregistered) => {
                    SHELF_PASTE_SHORTCUT_REGISTERED.store(false, Ordering::Relaxed);
                }
                Ok(ShelfPasteShortcutChange::Failed(error)) => {
                    // There is no focus fallback: clicking the Shelf tab still pastes.
                    diag::event(Level::Warn, "shelf.hover_paste_unavailable")
                        .field("error", error)
                        .emit();
                    // Refresh the stored hotkey health silently (#119): the startup
                    // `subsystem.health` line already recorded Healthy for the
                    // constructed controller and is not repeated.
                    health::record(
                        SubsystemKind::Hotkey,
                        SubsystemStatus::Degraded {
                            reason: "register_failed".to_owned(),
                        },
                    );
                }
                Ok(ShelfPasteShortcutChange::Unchanged) => {}
                Err(_) => {
                    SHELF_PASTE_SHORTCUT_REGISTERED.store(false, Ordering::Relaxed);
                }
            }
        }

        fn schedule_timer(&mut self, kind: TimerKind, attempt: Attempt, delay: Duration) {
            // Previously silently swallowed by raw_sink. Keep the same replacement semantics
            // as FakePlatform: one pending attempt per TimerKind, newest wins.
            self.pending_timers
                .retain(|(pending_kind, _, _)| *pending_kind != kind);
            self.pending_timers.push((kind, attempt, delay));
        }

        fn cancel_timer(&mut self, kind: TimerKind) {
            self.pending_timers
                .retain(|(pending_kind, _, _)| *pending_kind != kind);
        }

        fn set_exclude_from_capture(&mut self, excluded: bool) {
            self.overlay.set_exclude_from_capture(excluded);
            STATUS_ITEM.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(tray) = guard.as_mut()
                {
                    tray.set_exclude_from_capture(excluded);
                }
            });
        }

        fn set_menu_bar_icon_visible(&mut self, visible: bool) {
            STATUS_ITEM.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(tray) = guard.as_mut()
                {
                    tray.set_visible(visible);
                }
            });
        }

        fn save_config(&mut self, cfg: Box<AppConfig>) {
            if let Some(saver) = &self.config_saver {
                saver.enqueue(*cfg);
            }
            sync_open_settings_from_overlay(&self.overlay, &self.settings_slot);
        }

        fn open_settings(&mut self, tab: SettingsTab) {
            // The notch is not in use while Settings is open. Suspend its hover wake and
            // release the Rune device (a live compact pill keeps drawing); the next reveal
            // recreates it. `SettingsOpened` also brings the machine out of an expanded state,
            // so no stale phase can re-show the notch behind Settings.
            self.overlay.hide();
            let overlay = self.overlay.clone();
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::SettingsOpened, tx);
            });
            open_or_focus_settings_from_overlay(
                &self.overlay,
                &self.settings_slot,
                &self.calendar_slot,
                &self.live_phase,
                tab,
            );
        }

        fn quit_app(&mut self) {
            glance_macos::quicklook::close_preview();
            // Live E2E defers the product quit until the final teardown observation is flushed.
            if !crate::live_e2e::defer_quit() {
                self.app_handle.quit();
            }
        }

        fn init_calendar(&mut self) {
            with_lazy_calendar(&self.calendar_slot, &self.overlay, |adapter| adapter.init());
        }

        fn request_calendar_access(&mut self) {
            with_lazy_calendar(&self.calendar_slot, &self.overlay, |adapter| {
                adapter.request_access();
            });
        }

        fn refresh_calendar(&mut self, week: CalendarWeekRequest) {
            with_lazy_calendar(&self.calendar_slot, &self.overlay, |adapter| {
                adapter.refresh(week);
            });
        }

        fn recheck_calendar_auth(&mut self) {
            CALENDAR_RECHECKS.fetch_add(1, Ordering::Relaxed);
            with_lazy_calendar(&self.calendar_slot, &self.overlay, |adapter| {
                adapter.recheck_auth();
            });
        }

        fn set_reminder_completed(&mut self, id: String, completed: bool) {
            with_lazy_calendar(&self.calendar_slot, &self.overlay, |adapter| {
                adapter.set_reminder_completed(id, completed);
            });
        }

        fn shutdown_calendar(&mut self) {
            if let Ok(mut guard) = self.calendar_slot.lock() {
                let _ = guard.take();
            }
        }

        fn save_shelf(&mut self, entries: Vec<ShelfEntry>) {
            // Persistence and cache collection are one operation on the Shelf worker. The
            // collector runs only after the save is durable, never here on the main thread and
            // never before the save (05-F1/F3, 12-F7).
            with_lazy_shelf(
                &self.shelf_slot,
                &self.shelf_store,
                &self.overlay,
                |adapter| {
                    adapter.save_items(entries);
                },
            );
        }

        fn revalidate_shelf_items(&mut self, entries: Vec<ShelfEntry>) {
            // The worker owns stat/bookmark resolution off the main thread; a returned volume
            // answers with ShelfItemPrepared and clears the offline badge.
            with_lazy_shelf(
                &self.shelf_slot,
                &self.shelf_store,
                &self.overlay,
                |adapter| {
                    adapter.revalidate_items(entries);
                },
            );
        }

        fn read_shelf_pasteboard(&mut self) {
            // Cmd+V completed in the Shelf's explicit key mode: read the general pasteboard
            // synchronously on the UI thread in priority order (file URLs, then PNG/TIFF image
            // data, then text). Image bytes are size-checked and header-probed by the reader,
            // then materialized off the main thread through the same bounded, content-addressed
            // drop cache a dropped image uses. Every result feeds the existing
            // ShelfFilesPasted / ShelfTextsPasted / DropPayloadRejected flows through the
            // overlay on its next update. File and text pastes create no thread, timer, FD, or
            // pasteboard cache.
            let overlay = self.overlay.clone();
            match glance_macos::pasteboard::read_general_clipboard() {
                Ok(Some(glance_macos::pasteboard::ClipboardPayload::Files(files))) => {
                    overlay.update(move |state, tx| {
                        let _ =
                            state.dispatch(PlatformEvent::ShelfFilesPasted { paths: files }, tx);
                    });
                }
                Ok(Some(glance_macos::pasteboard::ClipboardPayload::Image {
                    data,
                    display_name,
                    ..
                })) => {
                    let sink: Arc<dyn Fn(PlatformEvent) + Send + Sync> = Arc::new(move |event| {
                        overlay.update(move |state, tx| {
                            let _ = state.dispatch(event, tx);
                        });
                    });
                    glance_macos::drop::materialize_pasted_image(data, display_name, sink);
                }
                Ok(Some(glance_macos::pasteboard::ClipboardPayload::Text(text))) => {
                    overlay.update(move |state, tx| {
                        let _ = state
                            .dispatch(PlatformEvent::ShelfTextsPasted { texts: vec![text] }, tx);
                    });
                }
                Ok(None) => {}
                Err(error) => {
                    overlay.update(move |state, tx| {
                        let _ = state.dispatch(
                            PlatformEvent::DropPayloadRejected {
                                zone: DropZone::Shelf,
                                message: error.message(),
                            },
                            tx,
                        );
                    });
                }
            }
        }

        fn write_pasteboard_selection(&mut self, items: Vec<ShelfClipboardItem>) {
            // Cmd+C copies the whole Shelf selection in one pasteboard write: real file URLs
            // (with bookmarks) plus exact text snippets. Originals are only referenced.
            let _ = glance_macos::pasteboard::write_general_selection(&items);
        }

        fn preview_shelf_items(&mut self, entries: Vec<ShelfEntry>) {
            // Space in the Shelf's explicit keyboard mode previews the whole selection in one
            // native panel. The controller is alive only while it is open; on close it releases
            // every temp file and scope, then asks the core whether the Shelf may take its keys
            // back.
            let overlay = self.overlay.clone();
            let _ = glance_macos::quicklook::preview_shelf_entries(
                &entries,
                Box::new(move |resume_keys| {
                    overlay.update(move |state, tx| {
                        let _ =
                            state.dispatch(PlatformEvent::ShelfQuickLookClosed { resume_keys }, tx);
                    });
                }),
            );
        }

        fn prepare_shelf_item(
            &mut self,
            id: String,
            path: std::path::PathBuf,
            epoch: u64,
            export_name: Option<String>,
        ) {
            with_lazy_shelf(
                &self.shelf_slot,
                &self.shelf_store,
                &self.overlay,
                |adapter| {
                    adapter.prepare_item(id, path, epoch, export_name);
                },
            );
        }

        fn request_shelf_thumbnail(
            &mut self,
            id: String,
            path: std::path::PathBuf,
            bookmark_b64: Option<String>,
            epoch: u64,
        ) {
            with_lazy_shelf(
                &self.shelf_slot,
                &self.shelf_store,
                &self.overlay,
                |adapter| {
                    adapter.request_thumbnail(id, path, bookmark_b64, epoch);
                },
            );
        }

        fn reveal_shelf_item(&mut self, path: std::path::PathBuf, bookmark_b64: Option<String>) {
            let bm_bytes = bookmark_b64.as_deref().and_then(decode_base64);
            let _ = glance_macos::shelf::reveal_in_finder(&path, bm_bytes.as_deref());
        }

        fn share_items(
            &mut self,
            session_id: u64,
            target: ShareTarget,
            items: Vec<ShareFileSpec>,
            anchor: Option<glance_core::share::ShareAnchor>,
        ) {
            let shared_paths: Vec<std::path::PathBuf> =
                items.iter().map(|item| item.path.clone()).collect();
            glance_macos::drop::mark_share_pending(&shared_paths);
            SHARE_HELPER_CURRENT_SESSION.store(session_id, Ordering::SeqCst);
            // #184: prefer the ephemeral helper process; fall back in-process only when spawning
            // it fails (logged in `try_spawn_share_helper`).
            let request = glance_core::share_helper::ShareHelperRequest::from_share_items(
                session_id, target, &items, anchor,
            );
            if !try_spawn_share_helper(&self.overlay, request) {
                let overlay = self.overlay.clone();
                with_lazy_airdrop(&overlay, |controller| {
                    controller.share_items(
                        session_id,
                        target,
                        &items,
                        anchor,
                        overlay.window_number(),
                    );
                });
            }
        }

        fn cancel_share(&mut self, session_id: u64) {
            // #184: a matched helper cancel kills the child from its worker; pending staged
            // files stay protected until that worker's terminal event releases them, exactly
            // like a completion. Only the in-process fallback releases synchronously here.
            if !cancel_share_helper_if_active(session_id) {
                AIRDROP_CONTROLLER.with(|slot| {
                    if let Ok(mut guard) = slot.try_borrow_mut()
                        && let Some(controller) = guard.as_mut()
                    {
                        controller.cancel_session(Some(session_id));
                    }
                });
                glance_macos::drop::release_share_pending();
            }
        }

        fn send_media_command(&mut self, provider: MediaProvider, command: MediaCommand) {
            MEDIA_MONITOR.with(|slot| {
                if let Ok(guard) = slot.try_borrow()
                    && let Some(monitor) = guard.as_ref()
                {
                    monitor.send_command(provider, command);
                }
            });
        }

        fn set_universal_media_remote(&mut self, enabled: bool) {
            MEDIA_MONITOR.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(monitor) = guard.as_mut()
                {
                    monitor.set_universal_media_remote(enabled);
                }
            });
        }

        fn probe_media_now_playing(&mut self) {
            MEDIA_MONITOR.with(|slot| {
                if let Ok(guard) = slot.try_borrow()
                    && let Some(monitor) = guard.as_ref()
                {
                    monitor.probe_now_playing();
                }
            });
        }

        fn hover_trace(
            &mut self,
            source: &'static str,
            decision: &'static str,
            reason: &'static str,
        ) {
            diag::event(Level::Info, "hover.decision")
                .field("source", source)
                .field("decision", decision)
                .field("reason", reason)
                .emit();
        }
    }

    fn wire_overlay_command_sink(
        overlay: &OverlayHandle<NotchShellState>,
        app_handle: AppHandle<()>,
        settings_slot: SettingsWindowSlot,
        live_phase: Arc<AtomicU8>,
        startup: StartupEnvironment,
    ) {
        let StartupEnvironment {
            config_saver,
            shelf_store,
            initial_displays,
            initial_active_display_uuid,
            initial_fullscreen_states,
        } = startup;
        let calendar_slot: CalendarSlot = Arc::new(Mutex::new(None));
        let shelf_slot: ShelfSlot = Arc::new(Mutex::new(None));
        {
            let quit_slot = Arc::clone(&calendar_slot);
            CALENDAR_ADAPTER.with(|slot| {
                *slot.borrow_mut() = Some(quit_slot);
            });
            let quit_shelf = Arc::clone(&shelf_slot);
            SHELF_ADAPTER.with(|slot| {
                *slot.borrow_mut() = Some(quit_shelf);
            });
        }

        // #60: the only Cmd+V the app ever claims, and only while the pointer holds the notch
        // open. The command sink below owns the lifecycle; background mode drops the register
        // command before it can reach this controller.
        let shelf_paste_shortcut = {
            let press_overlay = overlay.clone();
            let backend =
                glance_ui::hotkey::RuneShelfPasteShortcut::new(app_handle.clone(), move || {
                    press_overlay.update(|state, tx| {
                        let _ = state.dispatch(PlatformEvent::ShelfPasteHotkeyPressed, tx);
                    });
                });
            Arc::new(Mutex::new(ShelfPasteShortcut::new(backend)))
        };
        health::record(SubsystemKind::Hotkey, SubsystemStatus::Healthy);

        let ports = MacPorts {
            overlay: overlay.clone(),
            app_handle,
            settings_slot,
            live_phase,
            config_saver,
            shelf_store,
            calendar_slot,
            shelf_slot,
            shelf_paste_shortcut,
            pending_timers: Vec::new(),
        };
        let executor = Arc::new(Mutex::new(ProductionExecutor::new(ports)));

        // #48 background mode: drop every explicit key request before it reaches the native
        // overlay. The gate asserts forwarded=0 and suppressed>=1 (the Shelf stage requests keys).
        // #60 also drops the hover-scoped Cmd+V registration: a gate or live harness must never
        // grab the user's paste chord. The executor owns the effect arms; this closure is only
        // the background policy gate and evidence counters.
        let background = background_mode();
        let sink = Arc::new(move |cmd: PlatformCommand| {
            // Live E2E evidence: record the logical action before BackgroundMode suppression.
            crate::live_e2e::record_action(&cmd);
            if !background.forwards_command(&cmd) {
                if matches!(
                    cmd,
                    PlatformCommand::SetShelfPasteShortcut { enabled: true }
                ) {
                    SUPPRESSED_PASTE_SHORTCUTS.fetch_add(1, Ordering::Relaxed);
                } else {
                    SUPPRESSED_KEY_REQUESTS.fetch_add(1, Ordering::Relaxed);
                }
                return;
            }
            if matches!(cmd, PlatformCommand::RequestOverlayKeys) {
                FORWARDED_KEY_REQUESTS.fetch_add(1, Ordering::Relaxed);
            }
            if matches!(
                cmd,
                PlatformCommand::SetShelfPasteShortcut { enabled: true }
            ) {
                FORWARDED_PASTE_SHORTCUTS.fetch_add(1, Ordering::Relaxed);
            }
            let mut guard = match executor.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            PlatformBridge::execute(&mut *guard, cmd);
        });

        overlay.update(move |state, tx| {
            state.set_command_sink(sink);
            if initial_active_display_uuid.is_some() {
                let _ = state.dispatch(
                    PlatformEvent::ActiveDisplayChanged {
                        display_uuid: initial_active_display_uuid,
                    },
                    tx,
                );
            }
            if !initial_fullscreen_states.is_empty() {
                let _ = state.dispatch(
                    PlatformEvent::FullscreenStateChanged(initial_fullscreen_states),
                    tx,
                );
            }
            let _ = state.set_displays(initial_displays, tx);
            let _ = state.start_dormant(tx);
        });
    }

    #[cfg(target_os = "macos")]
    fn with_lazy_calendar(
        slot: &CalendarSlot,
        overlay: &OverlayHandle<NotchShellState>,
        f: impl FnOnce(&mut glance_macos::calendar::LazyEventKitAdapter),
    ) {
        if let Ok(mut guard) = slot.lock() {
            let adapter = guard.get_or_insert_with(|| {
                // First real calendar use (#119): refreshes the startup `Disabled{lazy}` entry
                // to Healthy in the report; the one startup `subsystem.health` line already
                // recorded at attach is not repeated.
                health::record(SubsystemKind::Calendar, SubsystemStatus::Healthy);
                let cb_overlay = overlay.clone();
                glance_macos::calendar::LazyEventKitAdapter::new(Arc::new(
                    move |ev: PlatformEvent| {
                        cb_overlay.update(move |state, tx| {
                            let _ = state.dispatch(ev, tx);
                        });
                    },
                ))
            });
            f(adapter);
        }
    }

    #[cfg(target_os = "macos")]
    fn with_lazy_shelf(
        slot: &ShelfSlot,
        store: &Option<Arc<ShelfStore>>,
        overlay: &OverlayHandle<NotchShellState>,
        f: impl FnOnce(&mut glance_macos::shelf::ShelfAdapter),
    ) {
        if let Ok(mut guard) = slot.lock() {
            let adapter = guard.get_or_insert_with(|| {
                let cb_overlay = overlay.clone();
                glance_macos::shelf::ShelfAdapter::new(
                    store.clone(),
                    Arc::new(move |ev: PlatformEvent| {
                        cb_overlay.update(move |state, tx| {
                            let _ = state.dispatch(ev, tx);
                        });
                    }),
                )
            });
            f(adapter);
        }
    }

    #[cfg(target_os = "macos")]
    fn with_lazy_airdrop(
        overlay: &OverlayHandle<NotchShellState>,
        f: impl FnOnce(&mut glance_macos::airdrop::LazyShareController),
    ) {
        AIRDROP_CONTROLLER.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut() {
                if guard.is_none() {
                    let cb_overlay = overlay.clone();
                    *guard = glance_macos::airdrop::create_lazy_share_controller(Arc::new(
                        move |ev: PlatformEvent| {
                            glance_macos::drop::on_share_event(&ev);
                            cb_overlay.update(move |state, tx| {
                                let _ = state.dispatch(ev, tx);
                            });
                        },
                    ));
                }
                if let Some(controller) = guard.as_mut() {
                    f(controller);
                }
            }
        });
    }

    /// Live-harness seam: the passive monitor's observable state, read without disturbing it.
    #[cfg(target_os = "macos")]
    pub(crate) type EdgeMonitorState = (bool, Option<(f32, f32, f32, f32)>, bool);

    #[cfg(target_os = "macos")]
    pub(crate) fn edge_monitor_state() -> Option<EdgeMonitorState> {
        EDGE_MONITOR.with(|slot| {
            slot.try_borrow().ok().and_then(|guard| {
                guard.as_ref().map(|monitor| {
                    (
                        monitor.is_enabled(),
                        monitor
                            .focus_rect()
                            .map(|rect| (rect.x, rect.y, rect.width, rect.height)),
                        monitor.pointer_inside(),
                    )
                })
            })
        })
    }

    /// Live-harness seam: deliver one pointer sample through the real passive tracker on the main
    /// thread. The monitor methods take `&self` and release their inner borrow before invoking the
    /// callback, so a resulting command can re-enter the shared slot with an immutable borrow.
    #[cfg(target_os = "macos")]
    pub(crate) fn inject_edge_pointer_now(x: f32, y: f32) {
        EDGE_MONITOR.with(|slot| {
            if let Ok(guard) = slot.try_borrow()
                && let Some(monitor) = guard.as_ref()
            {
                monitor.park_test_pointer_top_down(x, y);
                monitor.inject_mouse_moved_top_down(x, y);
            }
        });
    }

    /// Quit hook for the headless notch host, whose state type is not `()`.
    fn on_quit_headless(state: &mut NotchShellState, tx: &mut Tx) {
        let _ = state;
        on_quit(&mut (), tx);
    }

    fn on_quit(_state: &mut (), _tx: &mut Tx) {
        glance_macos::settings_window::close_active();
        #[cfg(target_os = "macos")]
        {
            glance_macos::drop::shutdown_drop_cache();
            EDGE_MONITOR.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    let _ = guard.take();
                }
            });
            STATUS_ITEM.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    let _ = guard.take();
                }
            });
            DISPLAY_OBSERVER.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    let _ = guard.take();
                }
            });
            FULLSCREEN_MONITOR.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    let _ = guard.take();
                }
            });
            POWER_OBSERVER.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    let _ = guard.take();
                }
            });
            CALENDAR_ADAPTER.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(cal_slot) = guard.take()
                    && let Ok(mut adapter_guard) = cal_slot.lock()
                {
                    let _ = adapter_guard.take();
                }
            });
            SHELF_ADAPTER.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(shelf_slot) = guard.take()
                    && let Ok(mut adapter_guard) = shelf_slot.lock()
                {
                    let _ = adapter_guard.take();
                }
            });
            AIRDROP_CONTROLLER.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    let _ = guard.take();
                }
            });
            // #184: a live ephemeral helper must not outlive the main process on quit.
            SHARE_HELPER_SESSION.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    retire_share_helper_session(guard.take());
                }
            });
            MEDIA_MONITOR.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    let _ = guard.take();
                }
            });
            BATTERY_MONITOR.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    let _ = guard.take();
                }
            });
        }
        let saver = CONFIG_SAVER.lock().ok().and_then(|mut slot| slot.take());
        if let Some(saver) = saver
            && !saver.flush(Duration::from_secs(2))
        {
            diag::event(Level::Warn, "config.flush_timeout").emit();
        }
        // The last event of the session; give the writer a bounded chance to reach the file.
        diag::event(Level::Info, "app.exit").emit();
        diag::flush(Duration::from_secs(1));
    }

    #[cfg(target_os = "macos")]
    fn install_overlay_drop_target(
        overlay: &OverlayHandle<NotchShellState>,
        window_number: Option<u32>,
    ) {
        let overlay = overlay.clone();
        let sink: Arc<dyn Fn(PlatformEvent) + Send + Sync> = Arc::new(move |event| {
            overlay.update(move |state, tx| {
                let _ = state.dispatch(event, tx);
            });
        });
        if !glance_macos::drop::install_overlay_drop_view(window_number, sink) {
            diag::event(Level::Error, "shelf.drop_destination_install_failed").emit();
        }
    }

    /// Maps Rune overlay availability to a startup health status (#119, 02-F2). `Unknown` is
    /// only reachable before the first show; Rune fires `on_availability` on transitions to
    /// Available/Unavailable, so the recorded line is the first real outcome.
    fn overlay_health_status(availability: Availability, failure: Option<&str>) -> SubsystemStatus {
        match availability {
            Availability::Available => SubsystemStatus::Healthy,
            Availability::Unavailable => SubsystemStatus::Failed {
                reason: failure
                    .filter(|reason| !reason.is_empty())
                    .unwrap_or("overlay_unavailable")
                    .to_owned(),
            },
            Availability::Unknown => SubsystemStatus::Degraded {
                reason: "availability_unknown_at_startup".to_owned(),
            },
        }
    }

    /// Rune `on_availability` hook: records the overlay's startup health outcome (exactly one
    /// `subsystem.health` line; later transitions refresh the entry silently) and reads the
    /// failure reason from the published handle (#119).
    fn record_overlay_availability(
        _state: &mut NotchShellState,
        availability: Availability,
        _tx: &mut Tx,
    ) {
        let failure = OVERLAY_HEALTH_HANDLE
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().and_then(|handle| handle.failure()));
        health::record(
            SubsystemKind::Overlay,
            overlay_health_status(availability, failure.as_deref()),
        );
    }

    fn attach_native_notch_overlay(app: &mut App<()>, app_handle: AppHandle<()>) {
        #[cfg(target_os = "macos")]
        if let Some(index) = std::env::args().position(|arg| arg == "--settings-qa-appearance")
            && let Some(value) = std::env::args().nth(index + 1)
        {
            glance_macos::settings_window::qa_prepare_appearance(value == "dark");
        }
        let live_phase = Arc::new(AtomicU8::new(encode_phase(NotchPhase::WarmDormant)));
        let settings_slot: SettingsWindowSlot = Arc::new(Mutex::new(None));
        let (config_saver, initial_config) = load_runtime_config();
        let (shelf_store, startup_shelf) = load_runtime_shelf_store();
        // Shelf startup outcome (#119): a missing store disables persistence (the loader has
        // already logged `shelf.persistence_disabled`); a corrupt file recovered to an empty
        // shelf is degraded, not healthy. The specific event stays; this is the one health line.
        health::record(
            SubsystemKind::Shelf,
            match (&shelf_store, &startup_shelf) {
                (None, _) => SubsystemStatus::Failed {
                    reason: "persistence_disabled".to_owned(),
                },
                (Some(_), Some(loaded)) => match loaded.status {
                    ShelfLoadStatus::RecoveredFromCorrupt { .. } => SubsystemStatus::Degraded {
                        reason: "recovered_from_corrupt_shelf".to_owned(),
                    },
                    ShelfLoadStatus::Loaded | ShelfLoadStatus::Missing => SubsystemStatus::Healthy,
                },
                (Some(_), None) => SubsystemStatus::Degraded {
                    reason: "shelf_not_loaded".to_owned(),
                },
            },
        );

        #[cfg(target_os = "macos")]
        let initial_displays = glance_macos::display::current_displays();
        #[cfg(not(target_os = "macos"))]
        let initial_displays = Vec::new();

        #[cfg(target_os = "macos")]
        let mut initial_active_display_uuid = glance_macos::display::current_active_display_uuid();
        #[cfg(not(target_os = "macos"))]
        let initial_active_display_uuid: Option<String> = None;

        let (display_target, initial_target_id, initial_geometry, initially_suspended) =
            resolve_initial_display_target(
                &initial_displays,
                &initial_config,
                initial_active_display_uuid.as_deref(),
            );
        let effective_notch_config = notch_config_with_env_overrides(&initial_config);

        let mut overlay_spec = OverlaySpec::new(
            "Glance Notch",
            NotchDimensions::warm_dormant_canvas_size(),
            notch_shell::view,
        );
        overlay_spec.edge = ScreenEdge::Top;
        overlay_spec.margin = 0.0;
        overlay_spec.align = Align::Center;
        overlay_spec.inset = 0.0;
        overlay_spec.interactive = true;

        #[cfg(target_os = "macos")]
        let drop_overlay_slot: Arc<Mutex<Option<OverlayHandle<NotchShellState>>>> =
            Arc::new(Mutex::new(None));

        let configured = overlay_spec
            .options(OverlayOptions {
                placement: Some(OverlayPlacement::Edge {
                    edge: ScreenEdge::Top,
                    margin: 0.0,
                    align: Align::Center,
                    inset: 0.0,
                }),
                display: display_target,
                follow_pointer: false,
                level: OverlayLevel::AboveOverlays,
                exclude_from_capture: initial_config.exclude_from_capture,
                // Mouse-first: the panel may become key, but only an explicit Shelf gesture
                // asks for the keys. Hover, expand, media and automatic reveals never do.
                keys: KeyPolicy::Explicit,
                input: OverlayInput::None,
                prewarm: !initially_suspended,
                xwayland_input: false,
            })
            .release_gpu_when_hidden()
            .poll(notch_shell::poll)
            .on_key(notch_shell::on_key)
            .on_availability(record_overlay_availability);

        // Glance owns the overlay's macOS drag destination: every panel (including each recreated
        // one) gets a transparent drop view that routes file drags by the shared core layout.
        #[cfg(target_os = "macos")]
        let configured = configured.on_created({
            let slot = Arc::clone(&drop_overlay_slot);
            move |created| {
                let overlay = slot.lock().ok().and_then(|guard| guard.clone());
                if let Some(overlay) = overlay {
                    install_overlay_drop_target(&overlay, created.window_number);
                    // The native surface now exists for a prewarmed or first-shown panel. Feed the
                    // bounded wake trace without redrawing: this is evidence, not view state.
                    overlay.update_if(|state, tx| {
                        state.note_overlay_surface_ready(tx.clock());
                        false
                    });
                    let _ =
                        glance_macos::media_time::install_media_time_overlay(created.window_number);
                    // The first media click must act while Glance is inactive: pin AppKit's
                    // `acceptsFirstMouse` on the overlay view instead of trusting the winit default.
                    let _ = glance_macos::window::pin_overlay_first_mouse(created.window_number);
                    // #184 (REG-T184-2/REG-T184-3): the same pin makes the overlay view's
                    // inputContext return nil, so keying the panel never activates a text
                    // input context (AutoFill spawn) while Shelf keys keep native
                    // first-responder delivery. The panel window's isa is untouched.
                }
            }
        });

        #[cfg(target_os = "macos")]
        let universal_media_remote = initial_config.universal_media_remote;
        #[cfg(target_os = "macos")]
        let tray_config = glance_macos::tray::TrayConfig {
            visible: initial_config.show_menu_bar_icon,
            exclude_from_capture: initial_config.exclude_from_capture,
        };

        let mut initial_state = NotchShellState::from_app_config(initial_config, initial_geometry);
        if effective_notch_config != initial_state.machine().config() {
            initial_state
                .machine_mut()
                .set_config(effective_notch_config);
        }
        let overlay = app.overlay(configured, initial_state);
        // Publish the handle for `record_overlay_availability` (#119): the callback is a plain
        // fn and cannot capture it, but it needs `failure()` when the overlay is unavailable.
        if let Ok(mut guard) = OVERLAY_HEALTH_HANDLE.lock() {
            *guard = Some(overlay.clone());
        }
        #[cfg(target_os = "macos")]
        {
            if let Ok(mut guard) = drop_overlay_slot.lock() {
                *guard = Some(overlay.clone());
            }
            // A prewarmed panel may already exist before the event loop's first `on_created`.
            if let Some(window_number) = overlay.window_number() {
                install_overlay_drop_target(&overlay, Some(window_number));
                let _ = glance_macos::media_time::install_media_time_overlay(Some(window_number));
                let _ = glance_macos::window::pin_overlay_first_mouse(Some(window_number));
            }
            // The native elapsed/seek layer is pure AppKit: the sink captures no Rune handle, so
            // it cannot form a state/overlay reference cycle, and it returns whether the layer
            // accepted the frame (the Rune `Live` preview stays visible when it did not).
            overlay.update(|state, _tx| {
                state.set_native_media_time_sink(std::sync::Arc::new(
                    glance_macos::media_time::apply_media_time_update,
                ));
            });
            // #183: when the compact ticker reaches a known track end, the native
            // layer fires this once (guarded per track in core, after a short
            // settle) instead of ticking past the duration. Probe Now Playing
            // once — the same bounded probe a hover wake sends — so a
            // browser/MediaRemote rollover refreshes without waiting for hover.
            glance_macos::media_time::set_track_end_callback(Some(std::sync::Arc::new(|| {
                diag::event(Level::Info, "media.track_end_probe").emit();
                MEDIA_MONITOR.with(|slot| {
                    if let Ok(guard) = slot.try_borrow()
                        && let Some(monitor) = guard.as_ref()
                    {
                        monitor.probe_now_playing();
                    }
                });
            })));
        }

        // Manual live check: `--open-settings memory|general` opens the real Settings window
        // without any capture/QA instrumentation, so footprint and CPU can be measured externally.
        #[cfg(target_os = "macos")]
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

        // Harness-only placement rule: any Settings window opened by a test/gate/soak harness sits at
        // the screen's bottom-left visible corner. Product runs never enable this.
        #[cfg(target_os = "macos")]
        if harness_active("release-gate")
            || harness_active("settings-soak")
            || harness_active("cold-open")
            || harness_active("gate-settings")
            || harness_active("harness")
            || harness_active("close-memory")
            || std::env::var_os("GLANCE_SETTINGS_QA_DIR").is_some()
            || std::env::var_os("GLANCE_RELEASE_GATE").is_some()
            || std::env::var_os("GLANCE_GATE_MODE").is_some()
        {
            glance_macos::settings_window::qa_set_bottom_left(true);
        }

        // Typed harness endpoint (ADR 0010). Dev/test builds only; inert unless the launcher passes
        // an explicit socket path. The harness drives Settings through snapshot/act/wait and never
        // scrapes logs or calls qa_* for state.
        #[cfg(all(target_os = "macos", feature = "harness"))]
        if harness_active("harness")
            && let Some(path) = harness_socket::requested_path()
        {
            let fault = std::env::args()
                .find_map(|arg| arg.strip_prefix("--harness-fault=").map(str::to_owned));
            glance_macos::settings_window::harness::set_fault(
                glance_macos::settings_window::harness::Fault::parse(fault.as_deref()),
            );
            let open = Arc::new(|| {
                let (tx, rx) = std::sync::mpsc::channel();
                glance_macos::settings_window::qa_schedule_main(move || {
                    let opened = STATUS_ITEM.with(|slot| {
                        slot.borrow()
                            .as_ref()
                            .is_some_and(|controller| controller.qa_open_settings_menu())
                    });
                    if tx.send(opened).is_err() {
                        // The request thread timed out or disconnected; nothing to observe.
                    }
                });
                rx.recv_timeout(Duration::from_secs(10)).unwrap_or(false)
            });
            let wake_overlay = overlay.clone();
            let simulate_wake = Arc::new(move |sleep_ms: u64| {
                let (tx_reply, rx_reply) = std::sync::mpsc::channel();
                let overlay = wake_overlay.clone();
                overlay.update(move |state, tx| {
                    let before = state.machine().wake_resync_count();
                    let now = glance_macos::power::current_continuous_secs();
                    let wall_epoch_secs = glance_macos::power::current_wall_epoch_secs();
                    let sleep_now = (now - (sleep_ms as f64 / 1000.0)).max(0.0);
                    let _ = state.dispatch(PlatformEvent::SystemWillSleep { now: sleep_now }, tx);
                    let _ = state.dispatch(
                        PlatformEvent::SystemDidWake {
                            now,
                            wall_epoch_secs,
                        },
                        tx,
                    );
                    let after = state.machine().wake_resync_count();
                    let overdue = state.overdue_timer_count(tx.clock());
                    let result = if after <= before {
                        Err(String::from(
                            "simulated wake did not complete a wake resync",
                        ))
                    } else if overdue > 0 {
                        Err(format!(
                            "simulated wake left {overdue} overdue timer(s) pending"
                        ))
                    } else {
                        Ok(())
                    };
                    if tx_reply.send(result).is_err() {
                        // The request thread timed out or disconnected; nothing to observe.
                    }
                });
                rx_reply
                    .recv_timeout(Duration::from_secs(10))
                    .map_err(|_| {
                        String::from("overlay thread did not answer simulated wake within 10 s")
                    })?
            });
            harness_socket::spawn(path, open, simulate_wake);
        }

        // Real-input certification (opt-in): the app waits for real HID events from the driver.
        #[cfg(target_os = "macos")]
        if harness_active("real-input") {
            glance_macos::settings_window::set_real_input(true);
            let real_app = app_handle.clone();
            std::thread::Builder::new()
                .name("glance-real-input".into())
                .spawn(move || {
                    std::thread::sleep(Duration::from_secs(3));
                    let (tx, rx) = std::sync::mpsc::channel();
                    glance_macos::settings_window::qa_schedule_main(move || {
                        glance_macos::settings_window::gate::arm();
                        glance_macos::settings_window::gate::install_mouse_monitor();
                        glance_macos::settings_window::gate::install_key_monitor();
                        let rect = STATUS_ITEM.with(|slot| {
                            slot.borrow()
                                .as_ref()
                                .and_then(|controller| controller.qa_button_rect())
                        });
                        if let Some(rect) = rect
                            && let Ok(root) = glance_core::data_root::DataRoot::resolve()
                        {
                            std::fs::create_dir_all(root.logs_dir()).ok();
                            let path = root.log_file("GlanceDev-targets.log");
                            let text = format!(
                                "status x={:.1} y={:.1} w={:.1} h={:.1}\n",
                                rect.origin.x, rect.origin.y, rect.size.width, rect.size.height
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

        // Settings gate harness (#84): measures the real open path, activation, frame cadence,
        // geometry, idle CPU and memory, then asserts every target. Driven by
        // `scripts/gate-settings.sh`; measurement only, no behaviour changes.
        #[cfg(target_os = "macos")]
        if harness_active("gate-settings") {
            spawn_gate_settings_harness(
                overlay.clone(),
                Arc::clone(&settings_slot),
                app_handle.clone(),
            );
        }

        // Measurement-only close-memory probe: one cold open/close per process, 30 s settle.
        #[cfg(target_os = "macos")]
        if harness_active("close-memory") {
            spawn_close_memory_harness(app_handle.clone());
        }

        // Measurement-only shell probe: creates the empty Settings panel shell on an idle turn and
        // records footprint/resident at baseline, right after creation, and 30 s later.
        #[cfg(target_os = "macos")]
        if harness_active("shell-probe") {
            spawn_shell_probe(app_handle.clone());
        }

        // Focus A/B harness: N cold opens per activation mode with the real status menu.
        #[cfg(target_os = "macos")]
        if harness_active("focus-ab") {
            spawn_focus_ab_harness(Arc::clone(&settings_slot), app_handle.clone());
        }

        // Cold first-open harness: simulates choosing "Settings…" from the status-item menu while
        // menu tracking is active, then probes the first Settings window with real clicks. The menu
        // is opened from the main queue, not from inside a Rune/winit event callback.
        #[cfg(target_os = "macos")]
        if harness_active("cold-open") {
            let cold_slot = Arc::clone(&settings_slot);
            let cold_app = app_handle.clone();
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
                        let opened = STATUS_ITEM.with(|slot| {
                            slot.borrow()
                                .as_ref()
                                .is_some_and(|controller| controller.qa_open_settings_menu())
                        });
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
                    let pass = probe.as_ref().is_ok_and(|(state, clicks, preview)| {
                        state.0 && clicks.0 && clicks.1 && *preview
                    }) && phase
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
        #[cfg(target_os = "macos")]
        let settings_soak_secs = if harness_active("settings-soak") {
            Some(
                std::env::var("GLANCE_SETTINGS_SOAK_SECS")
                    .ok()
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(600),
            )
        } else {
            None
        };
        #[cfg(target_os = "macos")]
        if let Some(total_secs) = settings_soak_secs {
            let soak_overlay = overlay.clone();
            let soak_slot = Arc::clone(&settings_slot);
            let soak_app = app_handle.clone();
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
        #[cfg(target_os = "macos")]
        let settings_qa = harness_active("settings-qa");
        #[cfg(target_os = "macos")]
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
        #[cfg(target_os = "macos")]
        let measure_settings = settings_qa && std::env::var_os("GLANCE_SETTINGS_MEASURE").is_some();
        #[cfg(target_os = "macos")]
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
        #[cfg(target_os = "macos")]
        if let Some(dir) = qa_dir {
            let qa_overlay = overlay.clone();
            let qa_slot = Arc::clone(&settings_slot);
            let qa_app = app_handle.clone();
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

        let mut initial_fullscreen_states = Vec::new();

        #[cfg(target_os = "macos")]
        {
            let live_e2e = std::env::var_os("GLANCE_LIVE_E2E").is_some();
            let quiet_probe = pacing_probe_enabled() || live_e2e;
            // The live harness normally skips the global monitor so a real cursor cannot perturb a
            // scenario. Hover scenarios that need the real passive path opt in explicitly.
            let live_edge_monitor =
                std::env::var("GLANCE_LIVE_EDGE_MONITOR").ok().as_deref() == Some("1");
            // Calendar startup outcome (#119): the adapter is lazy (no EventKit store until the
            // first calendar command), so startup records Disabled{lazy}; `with_lazy_calendar`
            // refreshes the stored entry to Healthy on first use without a second health line.
            health::record(
                SubsystemKind::Calendar,
                SubsystemStatus::Disabled {
                    reason: "lazy_until_first_use".to_owned(),
                },
            );
            let edge_overlay = overlay.clone();
            // Edge monitor startup outcome (#119): without it there is no hover wake at all, so
            // a refused install (None) is recorded Failed and logged, and startup continues.
            let edge_install = (!quiet_probe || live_edge_monitor).then(|| {
                glance_macos::hover::install_passive_edge_monitor(
                    initial_displays.clone(),
                    initial_target_id,
                    move |wake_event| {
                        glance_macos::settings_window::precreate_shell_on_hover();
                        edge_overlay.update(move |state, tx| {
                            let _ = state.dispatch(wake_event.into_platform_event(), tx);
                        });
                    },
                )
            });
            match edge_install {
                Some(Some(monitor)) => {
                    health::record(SubsystemKind::EdgeMonitor, SubsystemStatus::Healthy);
                    EDGE_MONITOR.with(|slot| {
                        *slot.borrow_mut() = Some(monitor);
                    });
                }
                Some(None) => {
                    health::record(
                        SubsystemKind::EdgeMonitor,
                        SubsystemStatus::Failed {
                            reason: "install_returned_none".to_owned(),
                        },
                    );
                }
                None => {
                    health::record(
                        SubsystemKind::EdgeMonitor,
                        SubsystemStatus::Disabled {
                            reason: if live_e2e {
                                "live_e2e_disabled".to_owned()
                            } else {
                                "quiet_probe".to_owned()
                            },
                        },
                    );
                }
            }

            let tray_overlay = overlay.clone();
            // Tray startup outcome (#119): without the status item there is no menu, no
            // Settings entry and no Quit, so a refused install is Failed, never silent.
            let tray_install = health::install_option(
                SubsystemKind::Tray,
                glance_macos::tray::install_status_item(tray_config, move |action| {
                    if matches!(
                        action,
                        TrayAction::OpenSettings | TrayAction::OpenMemoryMonitor
                    ) {
                        // The action is the app's request time. Stamping in the overlay update
                        // would add the Rune event-loop hop and, in the QA menu path, the menu
                        // dismissal animation.
                        SETTINGS_REQUEST_MS.store(unix_ms_now(), Ordering::Relaxed);
                    }
                    tray_overlay.update(move |state, tx| {
                        let _ = state.dispatch(PlatformEvent::TrayAction(action), tx);
                    });
                }),
                "install_returned_none",
            );
            if let Some(controller) = tray_install {
                STATUS_ITEM.with(|slot| {
                    *slot.borrow_mut() = Some(controller);
                });
                glance_macos::settings_window::schedule_prewarm();
            }

            let observer_overlay = overlay.clone();
            // Display observer startup outcome (#119): without it multi-display and hot-plug
            // changes are dead, so a refused install is Failed, never silent.
            let display_install = health::install_option(
                SubsystemKind::DisplayObserver,
                glance_macos::display::install_screen_change_observer(move |updated_displays| {
                    let active_uuid = glance_macos::display::current_active_display_uuid();
                    EDGE_MONITOR.with(|slot| {
                        if let Ok(guard) = slot.try_borrow()
                            && let Some(monitor) = guard.as_ref()
                        {
                            monitor.set_displays(updated_displays.clone());
                        }
                    });
                    observer_overlay.update(move |state, tx| {
                        let _ = state.dispatch(
                            PlatformEvent::ActiveDisplayChanged {
                                display_uuid: active_uuid,
                            },
                            tx,
                        );
                        let _ = state.set_displays(updated_displays, tx);
                    });
                }),
                "install_returned_none",
            );
            if let Some(observer) = display_install {
                DISPLAY_OBSERVER.with(|slot| {
                    *slot.borrow_mut() = Some(observer);
                });
            }

            let fullscreen_overlay = overlay.clone();
            // Fullscreen monitor startup outcome (#119): without it full-screen auto-hide is
            // dead, so a refused install is Failed, never silent.
            let fullscreen_install = health::install_option(
                SubsystemKind::FullscreenMonitor,
                glance_macos::fullscreen::install_fullscreen_monitor(move |event| {
                    fullscreen_overlay.update(move |state, tx| {
                        let _ = state.dispatch(event, tx);
                    });
                }),
                "install_returned_none",
            );
            if let Some(monitor) = fullscreen_install {
                initial_fullscreen_states = monitor.initial_fullscreen_states();
                if let Some(active) = monitor.initial_active_display_uuid() {
                    initial_active_display_uuid = Some(active);
                }
                FULLSCREEN_MONITOR.with(|slot| {
                    *slot.borrow_mut() = Some(monitor);
                });
            }

            let power_overlay = overlay.clone();
            // Power observer startup outcome (#119): the health Failed line replaces the old
            // `power.observer_unavailable` warn, so sleep/wake resync loss is one recorded,
            // error-level outcome instead of a second, differently-coded line.
            let power_install = health::install_option(
                SubsystemKind::PowerObserver,
                glance_macos::power::install_power_observer(Arc::new(move |event| {
                    power_overlay.update(move |state, tx| {
                        let _ = state.dispatch(event, tx);
                    });
                })),
                "install_returned_none",
            );
            if let Some(observer) = power_install {
                POWER_OBSERVER.with(|slot| {
                    *slot.borrow_mut() = Some(observer);
                });
            }

            let media_overlay = overlay.clone();
            let settings_slot_for_media = Arc::clone(&settings_slot);
            let media_monitor = (!quiet_probe).then(|| {
                glance_macos::media::MediaMonitor::new(
                    universal_media_remote,
                    Arc::new(move |update| match update {
                        glance_macos::media::MediaUpdate::Playback {
                            mut track,
                            measured_age_secs,
                            receipt_latency_secs,
                        } => {
                            media_overlay.update(move |state, tx| {
                                if let Some(measured_age_secs) = measured_age_secs {
                                    // The adapter timestamp is authoritative; let the clock apply
                                    // the full measurement age with its playing-time rule.
                                    track.position_timestamp_secs = tx.clock();
                                    let _ = state.dispatch(
                                        PlatformEvent::MediaPlaybackObserved {
                                            track,
                                            measured_age_secs,
                                            receipt_latency_secs,
                                        },
                                        tx,
                                    );
                                } else {
                                    // Native AppleScript/notification captures keep receipt-age
                                    // semantics: advance now, then anchor at this receipt instant.
                                    track.receipt_at(tx.clock(), receipt_latency_secs);
                                    let _ = state
                                        .dispatch(PlatformEvent::MediaPlaybackUpdated(track), tx);
                                }
                            });
                        }
                        glance_macos::media::MediaUpdate::Cleared { provider } => {
                            media_overlay.update(move |state, tx| {
                                let _ = state
                                    .dispatch(PlatformEvent::MediaSourceCleared { provider }, tx);
                            });
                        }
                        glance_macos::media::MediaUpdate::Artwork { owner, artwork } => {
                            media_overlay.update(move |state, tx| {
                                let _ = state.set_artwork(owner, artwork, tx);
                            });
                            // The decoded source and the old cover are unreachable once Rune has the new
                            // pixels; give their pages back off the main thread.
                            glance_macos::memory::request_malloc_trim(0);
                        }
                        glance_macos::media::MediaUpdate::HelperStatus(info) => {
                            let status_overlay = media_overlay.clone();
                            media_overlay.update(move |state, tx| {
                                let _ = state
                                    .dispatch(PlatformEvent::MediaHelperStatusChanged(info), tx);
                            });
                            sync_open_settings_from_overlay(
                                &status_overlay,
                                &settings_slot_for_media,
                            );
                        }
                    }),
                )
            });
            // Media startup outcome (#119): constructed means the native observers are
            // registered; a quiet/live-e2e run deliberately skips the monitor (Disabled).
            if let Some(media_monitor) = media_monitor {
                health::record(SubsystemKind::Media, SubsystemStatus::Healthy);
                media_monitor.probe_running_players();
                MEDIA_MONITOR.with(|slot| {
                    *slot.borrow_mut() = Some(media_monitor);
                });
            } else {
                health::record(
                    SubsystemKind::Media,
                    SubsystemStatus::Disabled {
                        reason: if live_e2e {
                            "live_e2e_disabled".to_owned()
                        } else {
                            "quiet_probe".to_owned()
                        },
                    },
                );
            }

            let battery_overlay = overlay.clone();
            // Battery monitor startup outcome (#119): installed, refused (None), or skipped
            // by the live-e2e harness. A refusal is Failed and logged; startup continues.
            let battery_install = (!live_e2e).then(|| {
                glance_macos::battery::install_battery_monitor(move |event| {
                    battery_overlay.update(move |state, tx| {
                        let _ = state.dispatch(event, tx);
                    });
                })
            });
            match battery_install {
                Some(Some(monitor)) => {
                    health::record(SubsystemKind::Battery, SubsystemStatus::Healthy);
                    let initial_battery = monitor.initial_snapshot();
                    BATTERY_MONITOR.with(|slot| {
                        *slot.borrow_mut() = Some(monitor);
                    });
                    overlay.update(move |state, tx| {
                        let _ = state.dispatch(PlatformEvent::BatteryUpdated(initial_battery), tx);
                    });
                }
                Some(None) => {
                    health::record(
                        SubsystemKind::Battery,
                        SubsystemStatus::Failed {
                            reason: "install_returned_none".to_owned(),
                        },
                    );
                }
                None => {
                    health::record(
                        SubsystemKind::Battery,
                        SubsystemStatus::Disabled {
                            reason: "live_e2e_disabled".to_owned(),
                        },
                    );
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = initial_target_id;

        wire_overlay_command_sink(
            &overlay,
            app_handle.clone(),
            Arc::clone(&settings_slot),
            Arc::clone(&live_phase),
            StartupEnvironment {
                config_saver,
                shelf_store: shelf_store.clone(),
                initial_displays,
                initial_active_display_uuid,
                initial_fullscreen_states,
            },
        );

        #[cfg(target_os = "macos")]
        live_e2e::maybe_spawn(&overlay, app_handle.clone());

        #[cfg(target_os = "macos")]
        if std::env::var_os("GLANCE_LIVE_E2E").is_none()
            && let Some(store) = shelf_store
            && let Some(loaded) = startup_shelf
        {
            spawn_startup_shelf_loader(store, loaded, overlay.clone());
        }
        #[cfg(not(target_os = "macos"))]
        let _ = startup_shelf;

        if harness_active("release-gate") && std::env::var_os("GLANCE_RELEASE_GATE").is_some() {
            spawn_release_gate(overlay, app_handle, settings_slot);
        } else if harness_active("soak") && std::env::var_os("GLANCE_SOAK").is_some() {
            spawn_soak(overlay, app_handle, settings_slot);
        } else if pacing_probe_enabled() {
            spawn_pacing_probe(overlay, app_handle);
        } else if harness_active("compact-live")
            && std::env::var_os("GLANCE_COMPACT_LIVE_PROBE").is_some()
        {
            spawn_compact_live_probe(overlay);
        } else if harness_active("compact-time")
            && std::env::var_os("GLANCE_COMPACT_TIME_PROBE").is_some()
        {
            spawn_compact_time_probe(overlay, app_handle);
        } else if harness_active("media-time")
            && std::env::var_os("GLANCE_MEDIA_TIME_PROBE").is_some()
        {
            spawn_media_time_probe(overlay, app_handle);
        } else if harness_active("dormant") && std::env::var_os("GLANCE_DORMANT_PROBE").is_some() {
            spawn_dormant_probe(overlay, app_handle);
        } else if harness_active("wake-autopilot")
            && let Some(trials) = wake_autopilot_trials()
        {
            spawn_wake_autopilot(overlay, app_handle, trials);
        }
    }

    /// Reads the newest product wake-trace sample (dispatch → first grow frame) from the overlay.
    ///
    /// The release gate uses this for its advisory `GATE_REVEAL_LATENCY` line; it is also the
    /// headless-friendly alternative to a real cursor warp for a synthetic hover. This is a
    /// read-only observer: `update_if(.., false)` runs the read on the UI thread without drawing,
    /// so polling it inside the latency window does not add frames to the measurement (#152).
    fn latest_wake_sample(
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

    fn latency_percentile(mut samples: Vec<f64>, p: f64) -> f64 {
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
    fn spawn_pacing_probe(overlay: OverlayHandle<NotchShellState>, app_handle: AppHandle<()>) {
        use std::time::Instant;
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
    fn wake_autopilot_trials() -> Option<usize> {
        std::env::var("GLANCE_WAKE_AUTOPILOT")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|n| *n > 0)
    }

    fn spawn_wake_autopilot(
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
    fn spawn_dormant_probe(overlay: OverlayHandle<NotchShellState>, app_handle: AppHandle<()>) {
        use std::time::Instant;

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
    fn spawn_compact_live_probe(overlay: OverlayHandle<NotchShellState>) {
        use std::time::Instant;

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
    fn spawn_compact_time_probe(
        overlay: OverlayHandle<NotchShellState>,
        app_handle: AppHandle<()>,
    ) {
        use std::path::PathBuf;
        use std::time::Instant;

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
            overlay.update_if(|_state, _tx| {
                #[cfg(target_os = "macos")]
                MEDIA_MONITOR.with(|slot| {
                    if let Ok(guard) = slot.try_borrow()
                        && let Some(monitor) = guard.as_ref()
                    {
                        monitor.probe_now_playing();
                    }
                });
                false
            });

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
                        compact_probe_ink_in_x_range(
                            &rgba,
                            view_size,
                            snapshot.elapsed_frame,
                            range,
                        )
                    });
                    let duration_colon_ink = compact_first_colon_cell(
                        &snapshot.duration,
                        snapshot.font_size,
                        snapshot.duration_frame,
                        false,
                    )
                    .and_then(|range| {
                        compact_probe_ink_in_x_range(
                            &rgba,
                            view_size,
                            snapshot.duration_frame,
                            range,
                        )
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
    fn spawn_media_time_probe(overlay: OverlayHandle<NotchShellState>, app_handle: AppHandle<()>) {
        use std::time::Instant;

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
                let mut track = sample_playing_track();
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
                let mut track = sample_playing_track();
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
    fn capture_focus_on_ui_thread(
        overlay: &OverlayHandle<NotchShellState>,
    ) -> Option<FocusSnapshot> {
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
                        RELEASE_GATE_FAILED.store(true, Ordering::Relaxed);
                    }
                    probe.last = snapshot;
                }
                None => {
                    println!("GATE_FOCUS stage=start capture=timeout unchanged=false");
                    println!("GATE_CURSOR stage=start capture=timeout unchanged=false");
                    probe.failures = probe.failures.saturating_add(1);
                    RELEASE_GATE_FAILED.store(true, Ordering::Relaxed);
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
                RELEASE_GATE_FAILED.store(true, Ordering::Relaxed);
                return;
            };
            self.stages = self.stages.saturating_add(1);
            let change = after.changed_from(&before);
            let focus_unchanged =
                !change.frontmost_app && !change.key_window && !after.glance_active;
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
                RELEASE_GATE_FAILED.store(true, Ordering::Relaxed);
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
    fn spawn_soak(
        overlay: OverlayHandle<NotchShellState>,
        app_handle: AppHandle<()>,
        settings_slot: SettingsWindowSlot,
    ) {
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
                        if SETTINGS_HOST_CLOSED.load(Ordering::Relaxed)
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

    /// The scene calendar shifted by `week_offset` weeks (0 current, 1 next), for soak renders.
    fn sample_calendar_scene_for_week(week_offset: i32) -> CalendarWeekSnapshot {
        let base = sample_calendar_scene_snapshot();
        if week_offset == 0 {
            return base;
        }
        let shift = i64::from(week_offset) * 7 * 24 * 3_600;
        let bounds = base
            .days()
            .iter()
            .map(|day| CalendarDayBounds {
                start_epoch_secs: day.start_epoch_secs() + shift,
                end_epoch_secs: day.end_epoch_secs() + shift,
                utc_offset_secs: day.utc_offset_secs(),
                weekday_label: day.weekday_label().to_owned(),
                date_label: day.date_label().to_owned(),
            })
            .collect::<Vec<_>>();
        let mut items: Vec<CalendarItem> = Vec::new();
        for day in base.days() {
            for item in day.items() {
                if items.iter().any(|seen| seen.id == item.id) {
                    continue;
                }
                items.push(CalendarItem {
                    start_epoch_secs: item.start_epoch_secs + shift,
                    end_epoch_secs: item.end_epoch_secs + shift,
                    ..item.clone()
                });
            }
        }
        let next_midnight = bounds
            .last()
            .map_or(SCENE_DAY_START_UTC + 24 * 3_600 + shift, |day| {
                day.end_epoch_secs
            });
        CalendarWeekSnapshot::new(week_offset, next_midnight, bounds, items, SCENE_NOW_UTC)
    }

    /// Automated Apple M4 v1.0.0 footprint, idle CPU, Settings GPU release, and 10-cycle churn
    /// release-gate driver (`GLANCE_RELEASE_GATE=1`).
    ///
    /// Prints machine-readable `GATE_STAGE` checkpoint lines (allowing an outer script to cross-check
    /// with `/usr/bin/footprint --pid <pid>`) and exits non-zero if any hard v1 ceiling fails.
    fn spawn_release_gate(
        overlay: OverlayHandle<NotchShellState>,
        app_handle: AppHandle<()>,
        settings_slot: SettingsWindowSlot,
    ) {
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

            let settings_ready = |slot: &SettingsWindowSlot| {
                settings_status(slot).is_some_and(|status| status.is_ready())
            };

            let wait_for_settings_ready =
                |slot: &SettingsWindowSlot, start: Instant, timeout: Duration| {
                    while start.elapsed() < timeout {
                        if settings_ready(slot) {
                            return Some(start.elapsed().as_millis() as u64);
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    None
                };

            let wait_for_settings_generation_ready =
                |slot: &SettingsWindowSlot,
                 start: Instant,
                 generation: u64,
                 timeout: Duration| {
                    while start.elapsed() < timeout {
                        if SETTINGS_WINDOW_GENERATION.load(Ordering::Relaxed) >= generation
                            && settings_ready(slot)
                        {
                            return Some(start.elapsed().as_millis() as u64);
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    None
                };

            let wait_for_settings_open =
                |slot: &SettingsWindowSlot, start: Instant, timeout: Duration| {
                    let mut timing = SettingsOpenTiming {
                        generation: SETTINGS_WINDOW_GENERATION.load(Ordering::Relaxed),
                        ..Default::default()
                    };
                    while start.elapsed() < timeout {
                        if timing.first_frame_ms.is_none() && settings_ready(slot) {
                            timing.first_frame_ms = Some(start.elapsed().as_millis() as u64);
                            timing.generation = SETTINGS_WINDOW_GENERATION.load(Ordering::Relaxed);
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

            let settings_slot_open = |slot: &SettingsWindowSlot| {
                settings_status(slot).is_some_and(|status| status.is_open())
            };

            let last_settings_close_count =
                std::cell::Cell::new(SETTINGS_HOST_CLOSE_COUNT.load(Ordering::Relaxed));

            let wait_for_settings_closed = |slot: &SettingsWindowSlot, stage: &str| {
                let start = Instant::now();
                let mut closed_ms = None;
                while start.elapsed() < Duration::from_secs(4) {
                    if SETTINGS_HOST_CLOSED.load(Ordering::Relaxed) && !settings_slot_open(slot) {
                        closed_ms = Some(start.elapsed().as_millis() as u64);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                let close_count = SETTINGS_HOST_CLOSE_COUNT.load(Ordering::Relaxed);
                let close_delta = close_count.saturating_sub(last_settings_close_count.get());
                last_settings_close_count.set(close_count);
                println!(
                    "GATE_SETTINGS_HOST stage={stage} closed={} close_count={close_count} close_delta={close_delta} slot_open={} visible={} generation={} closed_ms={}",
                    SETTINGS_HOST_CLOSED.load(Ordering::Relaxed),
                    settings_slot_open(slot),
                    settings_visible(slot),
                    SETTINGS_WINDOW_GENERATION.load(Ordering::Relaxed),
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
                registered: SHELF_PASTE_SHORTCUT_REGISTERED.load(Ordering::Relaxed),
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
                RELEASE_GATE_FAILED.store(true, Ordering::Relaxed);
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
                SETTINGS_HOST_CLOSED.load(Ordering::Relaxed),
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
                SETTINGS_HOST_CLOSED.load(Ordering::Relaxed),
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
            let settings_host_released_after_churn = SETTINGS_HOST_CLOSED.load(Ordering::Relaxed);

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
                    if SETTINGS_HOST_CLOSED.load(Ordering::Relaxed)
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
            last_settings_close_count.set(SETTINGS_HOST_CLOSE_COUNT.load(Ordering::Relaxed));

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
            let rapid_generation_before = SETTINGS_WINDOW_GENERATION.load(Ordering::Relaxed);
            let rapid_close_count_before = SETTINGS_HOST_CLOSE_COUNT.load(Ordering::Relaxed);
            close_open_settings(&settings_slot);
            let rapid_closed_start = Instant::now();
            let mut rapid_closed = false;
            while rapid_closed_start.elapsed() < Duration::from_secs(2) {
                if SETTINGS_HOST_CLOSED.load(Ordering::Relaxed) && !settings_slot_open(&settings_slot)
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
            let rapid_generation_after = SETTINGS_WINDOW_GENERATION.load(Ordering::Relaxed);
            focus_probe.check("rapid_reopen_ready");
            let rapid_close_delta =
                SETTINGS_HOST_CLOSE_COUNT.load(Ordering::Relaxed) - rapid_close_count_before;
            let rapid_reopen_passed = rapid_first_ready.is_some()
                && rapid_closed
                && rapid_reopen_ready.is_some()
                && rapid_generation_after == rapid_reopen_generation
                && rapid_close_delta == 1
                && !SETTINGS_HOST_CLOSED.load(Ordering::Relaxed);
            println!(
                "GATE_SETTINGS_RAPID_REOPEN passed={rapid_reopen_passed} first_ready_ms={} closed={rapid_closed} reopen_ready_ms={} generation_before={rapid_generation_before} generation_after={rapid_generation_after} close_delta={rapid_close_delta} host_open={}",
                rapid_first_ready.map_or_else(|| String::from("timeout"), |ms| ms.to_string()),
                rapid_reopen_ready.map_or_else(|| String::from("timeout"), |ms| ms.to_string()),
                !SETTINGS_HOST_CLOSED.load(Ordering::Relaxed),
            );
            if !rapid_reopen_passed {
                RELEASE_GATE_FAILED.store(true, Ordering::Relaxed);
            }
            last_settings_close_count.set(SETTINGS_HOST_CLOSE_COUNT.load(Ordering::Relaxed));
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
            let paste_shortcut_registered = SHELF_PASTE_SHORTCUT_REGISTERED.load(Ordering::Relaxed);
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
                SETTINGS_HOST_CLOSE_COUNT.load(Ordering::Relaxed),
                SETTINGS_WINDOW_GENERATION.load(Ordering::Relaxed),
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
                RELEASE_GATE_FAILED.store(true, Ordering::Relaxed);
            }
            std::thread::sleep(Duration::from_millis(150));
            thread_app.quit();
        })
    {
        eprintln!("failed to spawn release gate thread: {err}");
        RELEASE_GATE_FAILED.store(true, Ordering::Relaxed);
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
    fn spawn_close_memory_harness(app: rune::AppHandle<()>) {
        use std::io::Write;
        use std::sync::mpsc;
        use std::time::Duration;

        let path = std::env::var("GLANCE_GATE_OUT")
            .unwrap_or_else(|_| String::from("/tmp/glance-close-memory.log"));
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
                let opened = {
                    let (tx, rx) = mpsc::channel();
                    glance_macos::settings_window::qa_schedule_main(move || {
                        let opened = STATUS_ITEM.with(|slot| {
                            slot.borrow()
                                .as_ref()
                                .is_some_and(|controller| controller.qa_open_settings_menu())
                        });
                        let _ = tx.send(opened);
                    });
                    rx.recv_timeout(Duration::from_secs(10)).unwrap_or(false)
                };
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
    fn spawn_shell_probe(app: rune::AppHandle<()>) {
        use std::io::Write;
        use std::sync::mpsc;
        use std::time::Duration;

        let path = std::env::var("GLANCE_GATE_OUT")
            .unwrap_or_else(|_| String::from("/tmp/glance-shell-probe.log"));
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
    fn spawn_gate_settings_harness(
        overlay: OverlayHandle<NotchShellState>,
        settings_slot: SettingsWindowSlot,
        app: rune::AppHandle<()>,
    ) {
        use std::io::Write;
        use std::sync::mpsc;
        use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
            .unwrap_or_else(|| String::from("/tmp/glance-gate-settings.log"));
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
            glance_macos::settings_window::qa_schedule_main(move || {
                let opened = STATUS_ITEM.with(|slot| {
                    slot.borrow()
                        .as_ref()
                        .is_some_and(|controller| controller.qa_open_settings_menu())
                });
                let _ = menu_tx.send(opened);
            });
            let opened = menu_rx.recv_timeout(Duration::from_secs(20)).unwrap_or(false);
            let menu_ms = click_menu.elapsed().as_millis() as u64;
            let menu_end_ms = unix_ms_now();
            let request_at = SETTINGS_REQUEST_MS.load(Ordering::Relaxed);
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
                let path = format!("/tmp/glance-vmmap-{tag}.txt");
                if let Ok(file) = std::fs::File::create(&path) {
                    let _ = std::process::Command::new("/usr/bin/vmmap")
                        .arg(std::process::id().to_string())
                        .arg("-summary")
                        .stdout(file)
                        .status();
                }
                path
            };
            let baseline_vmmap = vmmap("baseline");
            log(format!("GATE vmmap tag=baseline path={baseline_vmmap}"));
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
            // traffic lights, no other app's pixels.
            let layout_audit = |tag: &'static str,
                                capture: Option<&'static str>|
             -> glance_macos::settings_window::GateLayoutAudit {
                let (layout_tx, layout_rx) = mpsc::channel();
                glance_macos::settings_window::qa_schedule_main(move || {
                    let _ = layout_tx.send(glance_macos::settings_window::gate_layout_audit(
                        tag, capture,
                    ));
                });
                layout_rx
                    .recv_timeout(Duration::from_secs(20))
                    .unwrap_or_else(|_| glance_macos::settings_window::GateLayoutAudit {
                        failures: vec![format!("target8 layout={tag} audit_timeout")],
                        report: format!("tag={tag} audit_timeout"),
                    })
            };
            let audit = layout_audit(
                "open",
                Some("/tmp/glance-settings-layout-open.png"),
            );
            log(format!("GATE layout {}", audit.report));
            failures.extend(audit.failures);
            harness_step!("open");
            // Staged chrome build: every stage must be a bounded unit (<= 4 ms), and the
            // 8 ms tick detector above covers the gap between stages.
            let (stages_tx, stages_rx) = mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                let _ = stages_tx.send(glance_macos::settings_window::gate::build_stages());
            });
            let stages = stages_rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
            log(format!("GATE build_stages={stages:?}"));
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
                let child = std::process::Command::new("/usr/bin/sample")
                    .arg(std::process::id().to_string())
                    .args(["3", "1", "-file", "/tmp/glance-pane-sample.txt"])
                    .spawn()
                    .ok();
                log(String::from("GATE pane_sample=/tmp/glance-pane-sample.txt"));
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
            let open_first_vmmap = vmmap("open-first");
            let open_first_graphics = graphics_mb(&open_first_vmmap);
            log(format!(
                "GATE open_first_graphics_mb={open_first_graphics:.2} vmmap={open_first_vmmap}"
            ));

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
            if let Some(ms) = std::env::var("GLANCE_GATE_SWITCH_DELAY_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
            {
                std::thread::sleep(Duration::from_millis(ms));
            }
            for tab in [1usize, 2, 0] {
                let switch_sample = if tab == 1
                    && std::env::var_os("GLANCE_GATE_SWITCH_SAMPLE").is_some()
                {
                    let path = "/tmp/glance-switch-sample.txt";
                    let child = std::process::Command::new("/usr/bin/sample")
                        .arg(std::process::id().to_string())
                        .args(["2", "1", "-file", path])
                        .spawn()
                        .ok();
                    std::thread::sleep(Duration::from_millis(60));
                    child
                } else {
                    None
                };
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
                    log(String::from("GATE switch_sample=/tmp/glance-switch-sample.txt"));
                }
                let pane_mb = footprint_mb().unwrap_or(0.0);
                let pane_vmmap = vmmap(&format!("open-tab{tab}"));
                let pane_graphics = graphics_mb(&pane_vmmap);
                graphics_checks.push((format!("open-tab{tab}"), pane_graphics));
                log(format!(
                    "GATE pane_mb tab={tab} mb={pane_mb:.2} graphics_mb={pane_graphics:.2}"
                ));
                log(format!("GATE vmmap tag=open-tab{tab} path={pane_vmmap}"));
                switches.push((
                    tab,
                    visible,
                    stats.frame_gaps,
                    stats.max_frame_gap_ms,
                    main_block_ms,
                ));
                harness_step!(format!("switch-{tab}"));
                std::thread::sleep(Duration::from_millis(120));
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
            let audit = layout_audit("scrolled", None);
            log(format!("GATE layout {}", audit.report));
            failures.extend(audit.failures);
            main(Box::new(|| {
                let _ = glance_macos::settings_window::qa_scroll_control_into_view("motion-preview");
            }));
            std::thread::sleep(Duration::from_millis(1000));
            main(Box::new(move || {
                let _ = if hidden {
                    glance_macos::settings_window::qa_capture_own("/tmp/glance-toggle.png")
                } else {
                    glance_macos::settings_window::qa_capture("/tmp/glance-toggle.png")
                };
            }));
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
            // Let the preview animation finish before measuring idle CPU.
            std::thread::sleep(Duration::from_millis(1200));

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
            let path = "/tmp/glance-general-idle.txt";
            let _ = std::process::Command::new("/usr/bin/sample")
                .arg(std::process::id().to_string())
                .arg("3")
                .arg("1")
                .arg("-file")
                .arg(path)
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
                Some("/tmp/glance-settings-layout-resized.png"),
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
            let heap_path = "/tmp/glance-heap-close2s.txt";
            if let Ok(file) = std::fs::File::create(heap_path) {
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
                let opened = {
                    let (tx, rx) = mpsc::channel();
                    glance_macos::settings_window::qa_schedule_main(move || {
                        let opened = STATUS_ITEM.with(|slot| {
                            slot.borrow()
                                .as_ref()
                                .is_some_and(|controller| controller.qa_open_settings_menu())
                        });
                        let _ = tx.send(opened);
                    });
                    rx.recv_timeout(Duration::from_secs(20)).unwrap_or(false)
                };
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
            let rechecks = CALENDAR_RECHECKS.load(Ordering::Relaxed);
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
                settings_open_mode(),
                SettingsKeyTrigger::Open,
                active_after,
            );
            log(format!(
                "GATE open_keys expected={keys_expected} key={key_after} active={active_after} mode={:?}",
                settings_open_mode()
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
    fn spawn_focus_ab_harness(settings_slot: SettingsWindowSlot, app: rune::AppHandle<()>) {
        use std::io::Write;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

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
        let path = arg("--ab-out").unwrap_or_else(|| String::from("/tmp/glance-focus-ab.log"));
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
            let main = |f: Box<dyn FnOnce() + Send>| {
                let (tx, rx) = mpsc::channel();
                glance_macos::settings_window::qa_schedule_main(move || {
                    f();
                    tx.send(()).ok();
                });
                let _ = rx.recv_timeout(Duration::from_secs(30));
            };
            let collect = |slot: &SettingsWindowSlot| {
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
            let wait_ready = |slot: &SettingsWindowSlot| {
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(6) {
                    if settings_status(slot).is_some_and(|status| status.is_ready()) {
                        return true;
                    }
                    std::thread::sleep(Duration::from_millis(4));
                }
                false
            };
            let open_menu = || {
                let (tx, rx) = mpsc::channel();
                glance_macos::settings_window::qa_schedule_main(move || {
                    let opened = STATUS_ITEM.with(|slot| {
                        slot.borrow()
                            .as_ref()
                            .is_some_and(|controller| controller.qa_open_settings_menu())
                    });
                    let _ = tx.send(opened);
                });
                rx.recv_timeout(Duration::from_secs(15)).unwrap_or(false)
            };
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

    // ============================================================================
    // #184 ephemeral share helper — delimited block (keep separate from #116 work)
    // ============================================================================

    /// Ephemeral share-helper mode (#184), entered from the very top of `main` before any
    /// identity, diagnostic-log, Rune, Metal, overlay, tray, media, calendar, or Shelf setup.
    ///
    /// Reads one [`glance_core::share_helper::ShareHelperRequest`] JSON line from stdin, runs
    /// one native share session, writes the [`glance_core::share_helper::ShareHelperOutcome`]
    /// JSON line to stdout, and returns `0` so `main` exits the process immediately;
    /// non-zero is reserved for a dying helper, which the parent maps to `ShareFailed`.
    fn run_share_helper_mode() -> i32 {
        use glance_core::share_helper::ShareHelperOutcome;

        let request = match glance_core::share_helper::read_request(std::io::stdin()) {
            Ok(request) if request.validate().is_ok() => request,
            _ => {
                return write_share_helper_outcome(ShareHelperOutcome::Failed {
                    reason: String::from("invalid share helper request"),
                });
            }
        };

        #[cfg(target_os = "macos")]
        let outcome = glance_macos::airdrop::run_ephemeral_share_request(&request);
        #[cfg(not(target_os = "macos"))]
        let outcome = {
            let _ = &request;
            ShareHelperOutcome::Failed {
                reason: String::from("share helper is unavailable on this platform"),
            }
        };
        write_share_helper_outcome(outcome)
    }

    fn write_share_helper_outcome(outcome: glance_core::share_helper::ShareHelperOutcome) -> i32 {
        use std::io::Write as _;

        let stdout = std::io::stdout();
        let mut lock = stdout.lock();
        drop(glance_core::share_helper::write_outcome(
            &mut lock, &outcome,
        ));
        drop(lock.flush());
        0
    }

    /// Session id of the newest share request. A superseded helper's worker must not release
    /// the *new* session's pending staged files when its own terminal event lands late.
    #[cfg(target_os = "macos")]
    static SHARE_HELPER_CURRENT_SESSION: AtomicU64 = AtomicU64::new(0);

    #[cfg(target_os = "macos")]
    struct ShareHelperSession {
        session_id: u64,
        worker: glance_core::worker::WorkerHandle,
    }

    #[cfg(target_os = "macos")]
    thread_local! {
        static SHARE_HELPER_SESSION: RefCell<Option<ShareHelperSession>> = const { RefCell::new(None) };
    }

    /// Signals a helper worker to stop without waiting on the main thread: the worker observes
    /// its token, kills the child, and still dispatches exactly one terminal event. A finished
    /// worker is joined immediately; a running one is detached (its zero-grace stop is logged
    /// by the worker module) but remains responsible for killing its child.
    #[cfg(target_os = "macos")]
    fn retire_share_helper_session(session: Option<ShareHelperSession>) {
        if let Some(mut session) = session {
            let _ = session.worker.stop(Duration::ZERO);
        }
    }

    /// Cancels the tracked helper iff it belongs to `session_id`. Returns whether one matched;
    /// a matched cancel leaves staged-file release to the worker's terminal event.
    #[cfg(target_os = "macos")]
    fn cancel_share_helper_if_active(session_id: u64) -> bool {
        SHARE_HELPER_SESSION.with(|slot| {
            let matched = slot
                .try_borrow()
                .map(|guard| {
                    guard
                        .as_ref()
                        .is_some_and(|session| session.session_id == session_id)
                })
                .unwrap_or(false);
            if matched && let Ok(mut guard) = slot.try_borrow_mut() {
                retire_share_helper_session(guard.take());
            }
            matched
        })
    }

    /// Spawns the ephemeral helper for one share request (#184).
    ///
    /// The child spawn itself happens synchronously here on the main thread (fast fail): only
    /// a *spawn* failure — `current_exe`, child spawn, request encode, or monitor-thread spawn
    /// — falls back to the in-process controller, and every such failure is logged. Waiting is
    /// never done here: a managed worker thread writes the request, polls the child, maps its
    /// exit through the pure core guard, releases pending staged files for the still-current
    /// session, and dispatches the terminal event. A helper that dies badly after a successful
    /// spawn maps to `ShareFailed` in the parent; there is no second, in-process attempt.
    #[cfg(target_os = "macos")]
    fn try_spawn_share_helper(
        overlay: &OverlayHandle<NotchShellState>,
        request: glance_core::share_helper::ShareHelperRequest,
    ) -> bool {
        use glance_core::share_helper::{ShareHelperExit, ShareHelperGuard};

        let session_id = request.session_id;
        let spawn_failed = |stage: &'static str, kind: Option<std::io::ErrorKind>| {
            let mut event = diag::event(Level::Warn, "share.helper_spawn_failed")
                .field("session", session_id)
                .field("stage", stage);
            if let Some(kind) = kind {
                event = event.field("io_kind", format_args!("{kind:?}"));
            }
            event.emit();
        };

        let encoded = match request.encode() {
            Ok(encoded) => encoded,
            Err(_) => {
                spawn_failed("request-encode", None);
                return false;
            }
        };
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                spawn_failed("current-exe", Some(error.kind()));
                return false;
            }
        };
        let child = match std::process::Command::new(exe)
            .arg(glance_core::share_helper::SHARE_HELPER_FLAG)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(error) => {
                spawn_failed("spawn", Some(error.kind()));
                return false;
            }
        };
        diag::event(Level::Info, "share.helper_spawned")
            .field("session", session_id)
            .field(
                "target",
                match request.target {
                    glance_core::share_helper::ShareHelperTarget::AirDrop => "airdrop",
                    glance_core::share_helper::ShareHelperTarget::SystemPicker => "system-picker",
                },
            )
            .field("items", request.paths.len())
            .emit();

        let mut guard = ShareHelperGuard::begin(&request);
        let cb_overlay = overlay.clone();
        let worker = glance_core::worker::WorkerHandle::spawn(
            glance_core::worker::WorkerConfig::new("glance-share-helper"),
            move |token| {
                use std::io::{Read as _, Write as _};

                let mut child = child;
                if let Some(mut stdin) = child.stdin.take() {
                    drop(stdin.write_all(encoded.as_bytes()));
                    drop(stdin.write_all(b"\n"));
                    drop(stdin.flush());
                    drop(stdin);
                }
                let mut stdout = child.stdout.take();
                let mut cancelled = false;
                let exit = loop {
                    if token.is_cancelled() && !cancelled {
                        cancelled = true;
                        drop(child.kill());
                    }
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            break ShareHelperExit::from_exit_code(status.code());
                        }
                        Ok(None) => {}
                        Err(_) => break ShareHelperExit::Signalled,
                    }
                    if cancelled {
                        std::thread::sleep(Duration::from_millis(2));
                    } else {
                        let _ = token.wait_timeout(Duration::from_millis(20));
                    }
                };
                let mut output = String::new();
                if let Some(mut pipe) = stdout.take() {
                    drop(pipe.read_to_string(&mut output));
                }
                if let Some(finish) = guard.finish_child(&output, exit, cancelled) {
                    let outcome_label = match &finish.outcome {
                        glance_core::share_helper::ShareHelperOutcome::Completed => "completed",
                        glance_core::share_helper::ShareHelperOutcome::Cancelled => "cancelled",
                        glance_core::share_helper::ShareHelperOutcome::Failed { .. } => "failed",
                    };
                    diag::event(Level::Info, "share.helper_finished")
                        .field("session", finish.session_id)
                        .field("outcome", outcome_label)
                        .emit();
                    if SHARE_HELPER_CURRENT_SESSION.load(Ordering::SeqCst) == finish.session_id {
                        glance_macos::drop::on_share_event(&finish.event);
                    }
                    let event = finish.event;
                    cb_overlay.update(move |state, tx| {
                        let _ = state.dispatch(event, tx);
                    });
                }
            },
        );

        match worker {
            Ok(handle) => {
                let previous = SHARE_HELPER_SESSION.with(|slot| {
                    slot.borrow_mut().replace(ShareHelperSession {
                        session_id,
                        worker: handle,
                    })
                });
                retire_share_helper_session(previous);
                true
            }
            Err(error) => {
                // The closure (and its child pipes) was dropped with the failed thread spawn,
                // so the helper sees stdin EOF, fails fast, and exits instead of lingering.
                spawn_failed("worker-spawn", Some(error.kind()));
                false
            }
        }
    }

    pub fn run() {
        glance_core::telemetry::install_gauge_sink(forward_gauge_to_procwatch);
        // #184 delimited: ephemeral share-helper mode first, before identity, the diagnostic
        // log, Rune/Metal, the overlay, tray, media, calendar, or Shelf exist in this process.
        if glance_core::share_helper::args_contain_share_helper(std::env::args_os()) {
            std::process::exit(run_share_helper_mode());
        }
        // #184 Part A: opt the whole app out of heuristic one-time-code AutoFill before
        // AppKit can create any field editor (no Glance form ever needs it; key handling for
        // Cmd+V/C/W/Esc/Tab does not depend on AutoFill and is unchanged).
        glance_macos::autofill::disable_autofill_for_app();
        // Identity first: every data path (config, shelf, Drop Cache, logs) keys off it.
        if let Some(bundle_id) = glance_macos::app_identity::bundle_identifier() {
            let _ = glance_core::data_root::DataRoot::set_process_bundle_id(bundle_id);
        }
        if let Some(name) = harness_name() {
            enforce_harness_data_isolation(&name);
        }
        // The app's one structured diagnostic log. It lives under the resolved data root, so
        // harnesses and dev bundles can never write into the user's log. Personal values (song
        // titles, file names) are hashed unless the user opts in with GLANCE_DIAG_REVEAL_PRIVATE=1.
        match glance_core::data_root::DataRoot::resolve() {
            Ok(root) => {
                let mut config = glance_core::diag::Config::new(root.log_file("Glance.log"));
                config.reveal_private = std::env::var_os("GLANCE_DIAG_REVEAL_PRIVATE")
                    .is_some_and(|value| value == "1");
                if glance_core::diag::start(config) {
                    glance_core::diag::install_panic_hook();
                    glance_core::diag::event(glance_core::diag::Level::Info, "app.start")
                        .field("version", env!("CARGO_PKG_VERSION"))
                        .field("pid", std::process::id())
                        .field("bundle", root.bundle_id().unwrap_or("unbundled"))
                        .field("harness", harness_name().as_deref().unwrap_or("none"))
                        .private("data_root", root.root().display().to_string())
                        .emit();
                } else {
                    eprintln!(
                        "glance: diagnostic log unavailable; continuing without file logging"
                    );
                }
            }
            Err(_) => {
                eprintln!("glance: diagnostic log unavailable; the data root cannot be resolved");
            }
        }
        if harness_active("release-gate") && std::env::var_os("GLANCE_RELEASE_GATE").is_some() {
            spawn_startup_peak_sampler();
        }
        let headless = rune::is_headless();
        // #120: a normal launch is dormant (the overlay stays hidden until hover), so the
        // root app opts into lazy GPU creation and launch makes no Metal device. A headless
        // tooling launch renders an immediate visible scene and stays eager. Rune reads the
        // lazy flag before it runs the window factory (beside AppKit's startup), so the
        // native root app is built here, before the loop starts; attaching the overlay to
        // it still happens in the factory, on the event-loop thread.
        let lazy_gpu = launch_lazy_gpu(headless);
        let mut native_root_app = None;
        if !headless {
            native_root_app = Some(
                App::new(native_root_app_spec())
                    .accessory()
                    .gpu_backend(GpuBackend::Metal)
                    .windowless()
                    .on_quit(on_quit)
                    .lazy_gpu(lazy_gpu),
            );
        }
        rune::run_windows_with(RunOptions { accessory: true }, move |_displays| {
            if headless {
                let app = App::new(notch_app_spec())
                    .accessory()
                    .gpu_backend(GpuBackend::Metal)
                    .windowless()
                    .lazy_gpu(lazy_gpu)
                    .on_quit(on_quit_headless);
                let notch_spec: AnyWindowSpec = WindowSpec::from_app("notch", app)
                    .options(WindowOptions {
                        transparent: true,
                        borderless: true,
                        ..Default::default()
                    })
                    .boxed();
                return vec![notch_spec];
            }

            // Native macOS runtime: ultra-lean windowless root host + notch overlay. Settings is a
            // native AppKit window created lazily by `glance_macos::settings_window`; it never
            // creates a Rune host, Metal device or surface.
            let mut root_app =
                native_root_app.expect("native root app is built for a non-headless launch");
            let root_handle = root_app.handle();

            attach_native_notch_overlay(&mut root_app, root_handle);

            // The windowless root window is not created at launch; `visible: false` is what
            // lets Rune's deferred-at-create check keep the launch prewarm device off (#120).
            // The first hover prewarm (or reveal) makes the device through the overlay path.
            let root_spec: AnyWindowSpec = WindowSpec::from_app("notch", root_app)
                .options(WindowOptions {
                    transparent: true,
                    borderless: true,
                    visible: false,
                    ..Default::default()
                })
                .lazy_gpu(lazy_gpu)
                .boxed();

            vec![root_spec]
        });

        if RELEASE_GATE_FAILED.load(Ordering::Relaxed) {
            std::process::exit(1);
        }
    }
}

#[cfg(target_os = "macos")]
pub use runtime::run;

#[cfg(not(target_os = "macos"))]
pub fn run() {
    eprintln!(
        "glance: the product runtime is macOS-only; on Linux run the library tests \
         (`cargo test -p glance-app --lib --test bridge_conformance`)"
    );
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
pub(crate) use runtime::{edge_monitor_state, inject_edge_pointer_now};
