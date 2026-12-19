//! Live E2E harness: drives the real notch (Rune renderer + AppKit) inside the app process.
//!
//! The test process speaks one JSON command per line over stdin and receives one observation
//! per line over stdout. Commands are executed on the UI thread through the overlay handle, so
//! they see the same `NotchShellState`, `Tx` clock, Rune view and AppKit window the user sees.
//!
//! Safety: the harness runs in Background mode (no key requests, no paste registration), never
//! posts to the global event stream, never moves the cursor and never reads the general
//! pasteboard. Mouse/key events are synthesized `NSEvent`s delivered in process to the overlay
//! content view; paste scenarios use a unique private `NSPasteboard`.

use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};

use glance_core::battery::BatterySnapshot;
use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDayBounds, CalendarItem, CalendarItemKind,
    CalendarWeekRequest, CalendarWeekSnapshot,
};
use glance_core::display::DisplayFullscreenState;
use glance_core::drop::DropZone;
use glance_core::machine::{NotchPhase, NotchTab};
use glance_core::platform::{PlatformCommand, PlatformEvent, TrayAction};
use glance_core::shelf::ShelfEntry;
use glance_ui::notch_shell::NotchShellState;
use rune::{OverlayHandle, Tx};
use serde::{Deserialize, Serialize};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static DEFERRED_QUIT: AtomicBool = AtomicBool::new(false);
static WINDOW: AtomicU32 = AtomicU32::new(0);
static SURFACE_WARM: AtomicBool = AtomicBool::new(false);
static LAST_W: AtomicU32 = AtomicU32::new(0);
static LAST_H: AtomicU32 = AtomicU32::new(0);

#[derive(Default)]
struct LogicalFlags {
    keyboard_owned: bool,
    paste_shortcut: bool,
    passive_monitor: bool,
    overlay_input: String,
    actions: Vec<ActionRecord>,
    surface_warm_logical: bool,
    parked_logical: bool,
}

static FLAGS: OnceLock<Mutex<LogicalFlags>> = OnceLock::new();

fn flags() -> &'static Mutex<LogicalFlags> {
    FLAGS.get_or_init(|| {
        Mutex::new(LogicalFlags {
            overlay_input: "none".into(),
            passive_monitor: true,
            ..LogicalFlags::default()
        })
    })
}

static BASELINE_FOCUS: OnceLock<Mutex<Option<glance_core::focus::FocusSnapshot>>> = OnceLock::new();

fn baseline_focus() -> &'static Mutex<Option<glance_core::focus::FocusSnapshot>> {
    BASELINE_FOCUS.get_or_init(|| Mutex::new(None))
}

#[derive(Clone, Debug, Serialize)]
struct ActionRecord {
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<serde_json::Value>,
}

/// Records one dispatched action before BackgroundMode suppresses focus/paste commands.
pub fn record_action(command: &PlatformCommand) {
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let mut record = ActionRecord {
        kind: "other",
        detail: None,
    };
    let mut guard = match flags().lock() {
        Ok(guard) => guard,
        Err(_) => return,
    };
    match command {
        PlatformCommand::ShowOverlay => {
            guard.parked_logical = false;
            record.kind = "show-overlay";
        }
        PlatformCommand::PrewarmOverlay => {
            guard.surface_warm_logical = true;
            guard.parked_logical = false;
            record.kind = "prewarm-overlay";
        }
        PlatformCommand::EnterWarmDormant => {
            guard.parked_logical = false;
            record.kind = "enter-warm-dormant";
        }
        PlatformCommand::ParkGpuSurface => {
            guard.surface_warm_logical = false;
            guard.parked_logical = true;
            record.kind = "park-gpu-surface";
        }
        PlatformCommand::ReleaseGpuSurface => {
            guard.surface_warm_logical = false;
            guard.parked_logical = true;
            record.kind = "release-gpu-surface";
        }
        PlatformCommand::TrimEphemeralCaches => record.kind = "trim-ephemeral-caches",
        PlatformCommand::ProbeMediaNowPlaying => record.kind = "probe-media",
        PlatformCommand::RequestOverlayKeys => {
            guard.keyboard_owned = true;
            record.kind = "request-overlay-keys";
        }
        PlatformCommand::ReleaseOverlayKeys => {
            guard.keyboard_owned = false;
            record.kind = "release-overlay-keys";
        }
        PlatformCommand::ResyncOverlayPointer => record.kind = "resync-overlay-pointer",
        PlatformCommand::SetShelfPasteShortcut { enabled } => {
            guard.paste_shortcut = *enabled;
            record.kind = "set-paste-shortcut";
            record.detail = Some(serde_json::json!({ "enabled": enabled }));
        }
        PlatformCommand::SetPassiveEdgeMonitor { enabled } => {
            guard.passive_monitor = *enabled;
            record.kind = "set-passive-monitor";
            record.detail = Some(serde_json::json!({ "enabled": enabled }));
        }
        PlatformCommand::SetOverlayInput(mode) => {
            guard.overlay_input = match mode {
                glance_core::platform::OverlayInputMode::None => "none",
                glance_core::platform::OverlayInputMode::Regions => "regions",
            }
            .into();
            record.kind = "set-overlay-input";
            record.detail = Some(serde_json::json!({ "mode": guard.overlay_input }));
        }
        PlatformCommand::ResizeOverlay { width, height } => {
            record.kind = "resize-overlay";
            record.detail = Some(serde_json::json!({ "width": width, "height": height }));
        }
        PlatformCommand::SetOverlayDisplay { display_id } => {
            record.kind = "set-overlay-display";
            record.detail = Some(serde_json::json!({ "display_id": display_id }));
        }
        PlatformCommand::ReconcileDisplays => record.kind = "reconcile-displays",
        PlatformCommand::SetPassiveEdgeFocus(_) => record.kind = "set-passive-focus",
        PlatformCommand::ScheduleTimer { kind, .. } => {
            record.kind = "schedule-timer";
            record.detail = Some(serde_json::json!({ "timer": format!("{kind:?}") }));
        }
        PlatformCommand::CancelTimer { kind } => {
            record.kind = "cancel-timer";
            record.detail = Some(serde_json::json!({ "timer": format!("{kind:?}") }));
        }
        PlatformCommand::ReadShelfPasteboard => record.kind = "read-pasteboard",
        PlatformCommand::WritePasteboardSelection { items } => {
            record.kind = "write-pasteboard";
            let files = items
                .iter()
                .filter(|item| matches!(item, glance_core::platform::ShelfClipboardItem::File(_)))
                .count();
            let texts = items.len().saturating_sub(files);
            record.detail = Some(serde_json::json!({ "files": files, "texts": texts }));
        }
        PlatformCommand::PreviewShelfItems { entries } => {
            record.kind = "preview-items";
            record.detail = Some(serde_json::json!({ "count": entries.len() }));
        }
        PlatformCommand::ShareItems { session_id, .. } => {
            record.kind = "share-items";
            record.detail = Some(serde_json::json!({ "session_id": session_id }));
        }
        PlatformCommand::SaveShelf(items) => {
            record.kind = "save-shelf";
            record.detail = Some(serde_json::json!({ "count": items.len() }));
        }
        PlatformCommand::SaveConfig(_) => record.kind = "save-config",
        PlatformCommand::OpenSettings { tab } => {
            record.kind = "open-settings";
            record.detail = Some(serde_json::json!({ "tab": format!("{tab:?}") }));
        }
        PlatformCommand::SetExcludeFromCapture { excluded } => {
            record.kind = "set-exclude";
            record.detail = Some(serde_json::json!({ "excluded": excluded }));
        }
        PlatformCommand::QuitApp => record.kind = "quit-app",
        PlatformCommand::RefreshCalendar { week } => {
            record.kind = "refresh-calendar";
            record.detail = Some(match week {
                CalendarWeekRequest::Today => serde_json::json!({ "week": "today" }),
                CalendarWeekRequest::Offset(offset) => {
                    serde_json::json!({ "week_offset": offset })
                }
                CalendarWeekRequest::WeekStart(start) => {
                    serde_json::json!({ "week_start": start })
                }
            });
        }
        PlatformCommand::RequestCalendarAccess => record.kind = "request-calendar-access",
        PlatformCommand::SetReminderCompleted { id, completed } => {
            record.kind = "set-reminder-completed";
            record.detail = Some(serde_json::json!({ "id": id, "completed": completed }));
        }
        _ => {}
    }
    guard.actions.push(record);
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
enum LiveCommand {
    Snapshot,
    ClearActions,
    Wait {
        ms: u64,
    },
    Quit,
    Hover {
        inside: bool,
    },
    WakeArmed {
        inside: bool,
    },
    Mouse {
        kind: String,
        x: f64,
        y: f64,
        #[serde(default)]
        clicks: isize,
    },
    Key {
        key: String,
        #[serde(default)]
        command: bool,
        #[serde(default)]
        shift: bool,
        #[serde(default)]
        alt: bool,
        #[serde(default)]
        ctrl: bool,
        down: bool,
    },
    Click,
    ToggleNotch,
    SettingsOpened,
    SettingsClosed,
    Media {
        title: String,
        artist: String,
        state: String,
        #[serde(default)]
        duration_secs: Option<f64>,
        #[serde(default)]
        position_secs: Option<f64>,
        #[serde(default)]
        position_known: Option<bool>,
    },
    MediaCleared,
    Pointer {
        x: f64,
        y: f64,
    },
    CaptureNative {
        path: String,
    },
    CaptureWindow {
        path: String,
    },
    Battery {
        level: u8,
        plugged: bool,
        charging: bool,
        low_power: bool,
    },
    CalendarAuth {
        authorized: bool,
    },
    CalendarAccessRequested,
    ShelfPasteHotkey,
    CalendarWeek,
    CalendarDay {
        index: usize,
    },
    CalendarPrevWeek,
    CalendarToday,
    ToggleReminder {
        id: String,
    },
    Fullscreen {
        on: bool,
    },
    Displays {
        connected: bool,
    },
    Tab {
        tab: String,
    },
    SelectShelf {
        index: usize,
    },
    ToggleShelf {
        index: usize,
    },
    ExtendShelf {
        index: usize,
    },
    RemoveSelection,
    SetPage {
        page: usize,
    },
    ShelfLoad {
        texts: Vec<String>,
        #[serde(default)]
        files: Vec<String>,
    },
    ShelfPasteTexts {
        texts: Vec<String>,
    },
    PasteText {
        text: String,
    },
    PasteFiles {
        paths: Vec<String>,
    },
    ShelfCopy,
    ShelfQuickLook,
    QuickLookClosed {
        resume: bool,
    },
    ShelfPasteRequested,
    Drag {
        active: bool,
        zone: Option<String>,
    },
    DropFiles {
        zone: String,
        paths: Vec<String>,
    },
    DropRejected {
        message: String,
    },
    CloseFence {
        fenced: bool,
    },
    ForceDeepDormant,
    SystemWillSleep {
        now: f64,
    },
    SystemDidWake {
        now: f64,
        wall_epoch_secs: i64,
    },
    ShareCompleted {
        id: u64,
    },
    ShareCancelled {
        id: u64,
    },
    Tray {
        action: String,
    },
}

#[derive(Debug, Serialize, Default)]
struct LiveObservation {
    phase: String,
    tab: String,
    hovered: bool,
    pointer_inside: bool,
    dimensions: Option<(f32, f32)>,
    overlay_visible: bool,
    overlay_input: String,
    gpu_parked: bool,
    surface_warm: bool,
    passive_monitor: bool,
    paste_shortcut_registered: bool,
    keyboard_owned: bool,
    share_active: bool,
    close_fenced: bool,
    media_active: bool,
    media: Option<LiveMedia>,
    native_media_time: Option<LiveNativeMediaTime>,
    edge_monitor: Option<LiveEdgeMonitor>,
    battery_alert: Option<String>,
    calendar: LiveCalendar,
    shelf: LiveShelf,
    drop: LiveDrop,
    timers: Vec<(String, u64)>,
    timer_fires: u64,
    focus_unchanged: bool,
    cursor_unchanged: bool,
    glance_active: bool,
    footprint_mb: f64,
    wake_samples: usize,
    window_frame: Option<(f64, f64, f64, f64)>,
    window_number: Option<u32>,
    window_alpha: Option<f64>,
    window_ignores_mouse: Option<bool>,
    window_is_key: Option<bool>,
    settings_frame: Option<(f64, f64, f64, f64)>,
    settings_visible_origin: Option<(f64, f64)>,
    actions: Vec<ActionRecord>,
}

#[derive(Debug, Serialize, Default)]
struct LiveMedia {
    title: String,
    artist: String,
    playing: bool,
    paused: bool,
    duration_secs: f64,
    position_secs: f64,
}

#[derive(Debug, Serialize, Default)]
struct LiveNativeMediaTime {
    installed: bool,
    visible: bool,
    compact: bool,
    elapsed: String,
    duration: String,
    elapsed_frame: [f32; 4],
    duration_frame: [f32; 4],
    slash_frame: [f32; 4],
    slash_hidden: bool,
    slash_color: [f32; 4],
    slash_string: String,
    font_size: f32,
    active: bool,
    elapsed_alignment: String,
    duration_alignment: String,
    compact_timer_armed: bool,
    updates: u64,
    elapsed_hidden: bool,
    visible_glyphs: usize,
    elapsed_string: String,
    duration_string: String,
    view_frame: Option<(f64, f64, f64, f64)>,
}

#[derive(Debug, Serialize, Default)]
struct LiveEdgeMonitor {
    enabled: bool,
    focus: Option<(f32, f32, f32, f32)>,
    pointer_inside: bool,
}

#[derive(Debug, Serialize, Default)]
struct LiveCalendar {
    enabled: bool,
    initialized: bool,
    auth: String,
    week_offset: i32,
    selected_day: usize,
    days: usize,
    items: usize,
    grant_prompt: bool,
}

#[derive(Debug, Serialize, Default)]
struct LiveShelf {
    items: usize,
    files: usize,
    texts: usize,
    page: usize,
    page_count: usize,
    visible_ids: Vec<String>,
    selected_ids: Vec<String>,
    highlighted: usize,
    thumbnails: usize,
}

#[derive(Debug, Serialize, Default)]
struct LiveDrop {
    active: bool,
    zone: Option<String>,
    rejection: Option<String>,
}

fn phase_name(phase: NotchPhase) -> &'static str {
    match phase {
        NotchPhase::WarmDormant => "warm-dormant",
        NotchPhase::DeepDormant => "deep-dormant",
        NotchPhase::CompactPill => "compact-pill",
        NotchPhase::ExpandedNotch => "expanded-notch",
    }
}

fn tab_name(tab: NotchTab) -> &'static str {
    match tab {
        NotchTab::Home => "home",
        NotchTab::Shelf => "shelf",
    }
}

fn observe(state: &NotchShellState, tx: &Tx) -> LiveObservation {
    let machine = state.machine();
    let window_number = WINDOW.load(Ordering::Relaxed);
    let window_number = (window_number != 0).then_some(window_number);
    let status = glance_macos::window::overlay_window_status(window_number);
    if let Some(status) = status {
        LAST_W.store(status.frame.2.round() as u32, Ordering::Relaxed);
        LAST_H.store(status.frame.3.round() as u32, Ordering::Relaxed);
    }
    let last_size = match (
        LAST_W.load(Ordering::Relaxed),
        LAST_H.load(Ordering::Relaxed),
    ) {
        (0, _) | (_, 0) => None,
        (w, h) => Some((w as f32, h as f32)),
    };
    let flags = flags()
        .lock()
        .map(|mut f| LogicalFlagsSnapshot {
            keyboard_owned: f.keyboard_owned,
            paste_shortcut: f.paste_shortcut,
            passive_monitor: f.passive_monitor,
            overlay_input: f.overlay_input.clone(),
            surface_warm_logical: f.surface_warm_logical,
            parked_logical: f.parked_logical,
            actions: std::mem::take(&mut f.actions),
        })
        .unwrap_or_default();
    let baseline = baseline_focus().lock().ok().and_then(|guard| guard.clone());
    let current_focus = glance_macos::focus::capture_focus_snapshot();
    let (focus_unchanged, cursor_unchanged, glance_active) = match (baseline, current_focus.clone())
    {
        (Some(base), cur) => (
            base.frontmost_app == cur.frontmost_app
                && base.key_window == cur.key_window
                && base.glance_active == cur.glance_active,
            base.cursor == cur.cursor,
            cur.glance_active,
        ),
        _ => (true, true, false),
    };
    let media = machine.media().track().map(|track| LiveMedia {
        title: track.title.clone(),
        artist: track.artist.clone(),
        playing: track.playback_state == glance_core::media::PlaybackState::Playing,
        paused: track.playback_state == glance_core::media::PlaybackState::Paused,
        duration_secs: track.duration_secs,
        position_secs: track.position_secs,
    });
    let native_media_time = glance_macos::media_time::media_time_overlay_snapshot().map(|snap| {
        let stats = glance_macos::media_time::media_time_overlay_stats();
        LiveNativeMediaTime {
            installed: stats.installed,
            visible: snap.visible && !snap.hidden,
            compact: snap.compact,
            elapsed: snap.elapsed,
            duration: snap.duration,
            elapsed_frame: snap.elapsed_frame,
            duration_frame: snap.duration_frame,
            slash_frame: snap.slash_frame,
            slash_hidden: snap.slash_hidden,
            slash_color: snap.slash_color,
            slash_string: snap.slash_string,
            font_size: snap.font_size,
            active: state.native_media_time_active(),
            elapsed_alignment: snap.elapsed_alignment,
            duration_alignment: snap.duration_alignment,
            compact_timer_armed: glance_macos::media_time::compact_timer_armed(),
            updates: stats.updates,
            elapsed_hidden: snap.elapsed_hidden,
            visible_glyphs: snap.visible_glyphs,
            elapsed_string: snap.elapsed_string.clone(),
            duration_string: snap.duration_string.clone(),
            view_frame: glance_macos::media_time::media_time_overlay_frame().map(|frame| {
                (
                    frame.origin.x,
                    frame.origin.y,
                    frame.size.width,
                    frame.size.height,
                )
            }),
        }
    });
    #[cfg(target_os = "macos")]
    let edge_monitor =
        glance_app::host::edge_monitor_state().map(|(enabled, focus, pointer_inside)| {
            LiveEdgeMonitor {
                enabled,
                focus,
                pointer_inside,
            }
        });
    #[cfg(not(target_os = "macos"))]
    let edge_monitor = None;
    let calendar = machine.calendar();
    let shelf = machine.shelf();
    LiveObservation {
        phase: phase_name(machine.phase()).into(),
        tab: tab_name(machine.active_tab()).into(),
        hovered: machine.is_hovered(),
        pointer_inside: machine.is_pointer_inside(),
        dimensions: last_size,
        overlay_visible: status.is_some_and(|s| s.visible && s.alpha > 0.01)
            && matches!(
                machine.phase(),
                NotchPhase::CompactPill | NotchPhase::ExpandedNotch
            ),
        overlay_input: flags.overlay_input,
        gpu_parked: flags.parked_logical
            || !(SURFACE_WARM.load(Ordering::Relaxed) || flags.surface_warm_logical),
        surface_warm: !flags.parked_logical
            && (SURFACE_WARM.load(Ordering::Relaxed)
                || window_number.is_some()
                || flags.surface_warm_logical),
        passive_monitor: flags.passive_monitor,
        paste_shortcut_registered: flags.paste_shortcut,
        keyboard_owned: flags.keyboard_owned,
        share_active: machine.share().is_active(),
        close_fenced: machine.is_close_fenced(),
        media_active: machine.is_media_active(),
        media,
        native_media_time,
        edge_monitor,
        battery_alert: machine
            .battery()
            .active_alert()
            .map(|kind| format!("{kind:?}")),
        calendar: LiveCalendar {
            enabled: calendar.is_enabled(),
            initialized: calendar.is_initialized(),
            auth: format!("{:?}", calendar.auth_status()),
            week_offset: calendar.week_offset_weeks(),
            selected_day: calendar.selected_day(),
            days: calendar.snapshot().map_or(0, |s| s.days().len()),
            items: calendar
                .snapshot()
                .map_or(0, |s| s.days().iter().map(|d| d.items().len()).sum()),
            grant_prompt: calendar.is_enabled()
                && calendar.auth_status() == CalendarAuthStatus::NotDetermined,
        },
        shelf: LiveShelf {
            items: shelf.items().len(),
            files: shelf.file_count(),
            texts: shelf.text_count(),
            page: shelf.page(),
            page_count: shelf.page_count(),
            visible_ids: shelf
                .visible_items()
                .iter()
                .map(|i| i.id().to_string())
                .collect(),
            selected_ids: shelf.selected_ids().to_vec(),
            highlighted: shelf.highlighted_count(),
            thumbnails: shelf.thumbnail_cache_len(),
        },
        drop: LiveDrop {
            active: machine.drop().is_active(),
            zone: machine.drop().zone().map(|zone| format!("{zone:?}")),
            rejection: machine.drop().rejection().map(|r| r.message().to_string()),
        },
        timers: state
            .pending_timers(tx.clock())
            .into_iter()
            .map(|(kind, ms)| (format!("{kind:?}"), ms))
            .collect(),
        timer_fires: state.timer_fires(),
        focus_unchanged,
        cursor_unchanged,
        glance_active,
        footprint_mb: procwatch::snapshot().map_or(0.0, |s| s.footprint as f64 / (1024.0 * 1024.0)),
        wake_samples: state.wake_trace().samples().len(),
        window_frame: status.map(|s| s.frame),
        window_number,
        window_alpha: status.map(|s| s.alpha),
        window_ignores_mouse: status.map(|s| s.ignores_mouse),
        window_is_key: status.map(|s| s.is_key),
        settings_frame: glance_macos::settings_window::window_number()
            .and_then(|number| glance_macos::window::window_frame(Some(number))),
        settings_visible_origin: glance_macos::window::main_screen_visible_origin(),
        actions: flags.actions,
    }
}

#[derive(Default)]
struct LogicalFlagsSnapshot {
    keyboard_owned: bool,
    paste_shortcut: bool,
    passive_monitor: bool,
    overlay_input: String,
    actions: Vec<ActionRecord>,
    surface_warm_logical: bool,
    parked_logical: bool,
}

fn zone(value: Option<&str>) -> Option<DropZone> {
    match value {
        Some("shelf") | Some("Shelf") => Some(DropZone::Shelf),
        Some("airdrop") | Some("AirDrop") => Some(DropZone::AirDrop),
        _ => None,
    }
}

fn media_track(
    title: String,
    artist: String,
    state: &str,
    duration_secs: Option<f64>,
    position_secs: Option<f64>,
    position_known: Option<bool>,
) -> glance_core::media::MediaTrack {
    let playback_state = match state {
        "playing" => glance_core::media::PlaybackState::Playing,
        "paused" => glance_core::media::PlaybackState::Paused,
        _ => glance_core::media::PlaybackState::Stopped,
    };
    glance_core::media::MediaTrack {
        provider: glance_core::media::MediaProvider::AppleMusic,
        source_bundle_id: glance_core::media::MediaProvider::AppleMusic
            .bundle_id()
            .map(str::to_string),
        source_label: String::new(),
        track_id: "live-track".into(),
        title,
        artist,
        album: String::new(),
        duration_secs: duration_secs.unwrap_or(243.0),
        position_secs: position_secs.unwrap_or(45.0),
        position_timestamp_secs: 1_000.0,
        position_known: position_known.unwrap_or(true),
        playback_state,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(glance_core::media::RepeatMode::Off),
        artwork_key: None,
    }
}

fn live_calendar_snapshot() -> CalendarWeekSnapshot {
    const WEEK: i64 = 1_795_392_000;
    const TUE: i64 = WEEK + 86_400;
    const HOUR: i64 = 3_600;
    let labels = ["MON", "TUE", "WED", "THU", "FRI", "SAT", "SUN"];
    let bounds = labels
        .into_iter()
        .enumerate()
        .map(|(index, label)| CalendarDayBounds {
            start_epoch_secs: WEEK + index as i64 * 86_400,
            end_epoch_secs: WEEK + (index as i64 + 1) * 86_400,
            utc_offset_secs: 0,
            weekday_label: label.into(),
            date_label: format!("{}", 23 + index),
        })
        .collect();
    CalendarWeekSnapshot::new(
        0,
        TUE + 86_400,
        bounds,
        vec![
            CalendarItem {
                id: "ev-standup".into(),
                calendar_id: "cal".into(),
                title: "Morning Standup".into(),
                color: CalendarColor::DEFAULT_BLUE,
                start_epoch_secs: TUE + 10 * HOUR,
                end_epoch_secs: TUE + 10 * HOUR + 1_800,
                is_all_day: false,
                kind: CalendarItemKind::Event,
                utc_offset_secs: None,
            },
            CalendarItem {
                id: "rem-ship".into(),
                calendar_id: "rem".into(),
                title: "Ship v1.3.1".into(),
                color: CalendarColor::DEFAULT_ORANGE,
                start_epoch_secs: TUE + 14 * HOUR,
                end_epoch_secs: TUE + 14 * HOUR,
                is_all_day: false,
                kind: CalendarItemKind::Reminder { completed: false },
                utc_offset_secs: None,
            },
        ],
        TUE + 10 * HOUR,
    )
}

fn execute(
    state: &mut NotchShellState,
    tx: &mut Tx,
    command: LiveCommand,
    window: u32,
) -> LiveObservation {
    let window = (window != 0).then_some(window);
    let dispatch = |state: &mut NotchShellState, tx: &mut Tx, event: PlatformEvent| {
        let _ = state.dispatch(event, tx);
    };
    match command {
        LiveCommand::Snapshot
        | LiveCommand::ClearActions
        | LiveCommand::Wait { .. }
        | LiveCommand::Quit => {}
        LiveCommand::Hover { inside } => {
            // The passive monitor's callback boundary. (The overlay's own Rune pointer polling
            // is not driven here: the real cursor must never move.)
            dispatch(
                state,
                tx,
                if inside {
                    PlatformEvent::PointerEnteredNotch
                } else {
                    PlatformEvent::PointerLeftNotch
                },
            );
        }
        LiveCommand::WakeArmed { inside } => {
            dispatch(
                state,
                tx,
                PlatformEvent::PointerWakeArmed {
                    pointer_inside: inside,
                },
            );
        }
        LiveCommand::Mouse { kind, x, y, clicks } => {
            let kind = match kind.as_str() {
                "moved" => Some(glance_macos::window::OverlayMouseKind::Moved),
                "entered" => Some(glance_macos::window::OverlayMouseKind::Entered),
                "exited" => Some(glance_macos::window::OverlayMouseKind::Exited),
                "down" => Some(glance_macos::window::OverlayMouseKind::Down),
                "up" => Some(glance_macos::window::OverlayMouseKind::Up),
                "dragged" => Some(glance_macos::window::OverlayMouseKind::Dragged),
                _ => None,
            };
            if let Some(kind) = kind {
                if matches!(
                    kind,
                    glance_macos::window::OverlayMouseKind::Entered
                        | glance_macos::window::OverlayMouseKind::Exited
                ) {
                    glance_macos::window::schedule_overlay_mouse(window, kind, x, y, clicks);
                } else {
                    let _ = glance_macos::window::send_overlay_mouse(window, kind, x, y, clicks);
                }
            }
        }
        LiveCommand::Key {
            key,
            command: cmd,
            shift,
            alt,
            ctrl,
            down,
        } => {
            let (code, chars): (u16, &str) = match key.as_str() {
                "escape" => (53, "\u{1b}"),
                "space" => (49, " "),
                "delete" => (51, "\u{8}"),
                "v" => (9, "v"),
                "c" => (8, "c"),
                "q" => (12, "q"),
                "comma" => (43, ","),
                _ => (0, ""),
            };
            let sent = glance_macos::window::send_overlay_key(
                window,
                code,
                chars,
                glance_macos::window::OverlayKeyModifiers {
                    command: cmd,
                    shift,
                    alt,
                    ctrl,
                },
                down,
            );
            let before = (
                state.machine().phase(),
                state.machine().active_tab(),
                state.machine().shelf().revision(),
            );
            if !sent
                || before
                    == (
                        state.machine().phase(),
                        state.machine().active_tab(),
                        state.machine().shelf().revision(),
                    )
            {
                // Headless fallback: same handler the Rune key path calls.
                let key = match key.as_str() {
                    "escape" => rune::Key::Escape,
                    "space" => rune::Key::Text(" ".into()),
                    "delete" => rune::Key::Backspace,
                    "v" => rune::Key::Command('v'),
                    "c" => rune::Key::Command('c'),
                    "q" => rune::Key::Command('q'),
                    "comma" => rune::Key::Command(','),
                    _ => rune::Key::Text(String::new()),
                };
                let event = rune::KeyEvent {
                    key,
                    mods: rune::Mods {
                        shift,
                        cmd,
                        alt,
                        ctrl,
                        logo: cmd,
                    },
                };
                let _ = state.handle_key(&event, tx);
            }
        }
        LiveCommand::ToggleNotch => {
            dispatch(state, tx, PlatformEvent::ToggleNotch);
        }
        LiveCommand::Click => {
            let before = (state.machine().phase(), state.machine().active_tab());
            let _ = glance_macos::window::send_overlay_mouse(
                window,
                glance_macos::window::OverlayMouseKind::Down,
                340.0,
                18.0,
                1,
            );
            let _ = glance_macos::window::send_overlay_mouse(
                window,
                glance_macos::window::OverlayMouseKind::Up,
                340.0,
                18.0,
                1,
            );
            if (state.machine().phase(), state.machine().active_tab()) == before {
                // The synthetic AppKit click did not reach Rune in this background session;
                // keep the core boundary exercised rather than silently skipping the scenario.
                dispatch(state, tx, PlatformEvent::NotchClicked);
            }
        }
        LiveCommand::Media {
            title,
            artist,
            state: playback,
            duration_secs,
            position_secs,
            position_known,
        } => {
            dispatch(
                state,
                tx,
                PlatformEvent::MediaPlaybackUpdated(media_track(
                    title,
                    artist,
                    &playback,
                    duration_secs,
                    position_secs,
                    position_known,
                )),
            );
        }
        LiveCommand::MediaCleared => dispatch(state, tx, PlatformEvent::MediaPlaybackCleared),
        LiveCommand::Pointer { x, y } => {
            // Deliver on the main queue, after this Rune state borrow ends, exactly like a
            // passive monitor callback. A disabled monitor stays inert.
            #[cfg(target_os = "macos")]
            glance_macos::hover::schedule_injected_pointer(
                glance_app::host::inject_edge_pointer_now,
                x as f32,
                y as f32,
            );
            #[cfg(not(target_os = "macos"))]
            let _ = (x, y);
        }
        LiveCommand::CaptureNative { path } => {
            let _ = glance_macos::media_time::capture_media_time_overlay_png(&path);
        }
        LiveCommand::CaptureWindow { path } => {
            if let Some(number) = window {
                let _ = glance_macos::window::capture_window_png(number, &path);
            }
        }
        LiveCommand::Battery {
            level,
            plugged,
            charging,
            low_power,
        } => {
            dispatch(
                state,
                tx,
                PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
                    level, plugged, charging, low_power, None,
                ))),
            );
        }
        LiveCommand::CalendarAuth { authorized } => {
            dispatch(state, tx, PlatformEvent::SetCalendarEnabled(true));
            dispatch(
                state,
                tx,
                PlatformEvent::CalendarAuthChanged(if authorized {
                    CalendarAuthStatus::Authorized
                } else {
                    CalendarAuthStatus::NotDetermined
                }),
            );
        }
        LiveCommand::CalendarAccessRequested => {
            dispatch(state, tx, PlatformEvent::CalendarAccessRequested);
        }
        LiveCommand::ShelfPasteHotkey => {
            dispatch(state, tx, PlatformEvent::ShelfPasteHotkeyPressed);
        }
        LiveCommand::CalendarWeek => {
            if state.machine().calendar().auth_status() != CalendarAuthStatus::Authorized {
                dispatch(
                    state,
                    tx,
                    PlatformEvent::CalendarAuthChanged(CalendarAuthStatus::Authorized),
                );
            }
            dispatch(
                state,
                tx,
                PlatformEvent::CalendarUpdated {
                    snapshot: live_calendar_snapshot(),
                    now_epoch_secs: 1_795_478_400 + 10 * 3_600,
                },
            );
        }
        LiveCommand::CalendarDay { index } => {
            dispatch(state, tx, PlatformEvent::SelectCalendarDay { index });
        }
        LiveCommand::CalendarPrevWeek => {
            dispatch(
                state,
                tx,
                PlatformEvent::SelectCalendarWeek { week_offset: -1 },
            );
        }
        LiveCommand::CalendarToday => dispatch(state, tx, PlatformEvent::CalendarToday),
        LiveCommand::ToggleReminder { id } => {
            dispatch(state, tx, PlatformEvent::ToggleReminder { id });
        }
        LiveCommand::Fullscreen { on } => {
            let uuid = state
                .machine()
                .active_display()
                .map(|d| d.uuid.clone())
                .or_else(|| {
                    state
                        .machine()
                        .connected_displays()
                        .first()
                        .map(|d| d.uuid.clone())
                })
                .unwrap_or_else(|| "LIVE".into());
            dispatch(
                state,
                tx,
                PlatformEvent::FullscreenStateChanged(if on {
                    vec![DisplayFullscreenState {
                        display_uuid: uuid,
                        is_fullscreen: true,
                        app_bundle_ids: vec!["com.apple.Safari".into()],
                    }]
                } else {
                    Vec::new()
                }),
            );
        }
        LiveCommand::Displays { connected } => {
            let displays = state.machine().connected_displays().to_vec();
            let displays = if connected && displays.is_empty() {
                glance_macos::display::current_displays()
            } else {
                displays
            };
            dispatch(
                state,
                tx,
                PlatformEvent::DisplaysChanged(if connected { displays } else { Vec::new() }),
            );
        }
        LiveCommand::Tab { tab } => {
            dispatch(
                state,
                tx,
                PlatformEvent::SelectTab(if tab == "shelf" {
                    NotchTab::Shelf
                } else {
                    NotchTab::Home
                }),
            );
        }
        LiveCommand::ShelfLoad { texts, files } => {
            let mut entries: Vec<ShelfEntry> =
                files.into_iter().map(ShelfEntry::from_path).collect();
            entries.extend(texts.into_iter().filter_map(ShelfEntry::text));
            dispatch(state, tx, PlatformEvent::ShelfItemsLoaded(entries));
        }
        LiveCommand::ShelfPasteTexts { texts } => {
            dispatch(state, tx, PlatformEvent::ShelfTextsPasted { texts });
        }
        LiveCommand::SelectShelf { index } => {
            if let Some(id) = state
                .machine()
                .shelf()
                .visible_items()
                .get(index)
                .map(|i| i.id().to_string())
            {
                dispatch(state, tx, PlatformEvent::SelectShelfItem { id });
            }
        }
        LiveCommand::ToggleShelf { index } => {
            if let Some(id) = state
                .machine()
                .shelf()
                .visible_items()
                .get(index)
                .map(|i| i.id().to_string())
            {
                dispatch(state, tx, PlatformEvent::ToggleShelfSelection { id });
            }
        }
        LiveCommand::ExtendShelf { index } => {
            if let Some(id) = state
                .machine()
                .shelf()
                .visible_items()
                .get(index)
                .map(|i| i.id().to_string())
            {
                dispatch(state, tx, PlatformEvent::ExtendShelfSelection { id });
            }
        }
        LiveCommand::RemoveSelection => dispatch(state, tx, PlatformEvent::RemoveShelfSelection),
        LiveCommand::SetPage { page } => dispatch(state, tx, PlatformEvent::SetShelfPage { page }),
        LiveCommand::PasteText { text } => {
            if let Ok(Some(payload)) = glance_macos::pasteboard::read_private_pasteboard_text(&text)
            {
                match payload {
                    glance_macos::pasteboard::ClipboardPayload::Text(text) => {
                        dispatch(
                            state,
                            tx,
                            PlatformEvent::ShelfTextsPasted { texts: vec![text] },
                        );
                    }
                    glance_macos::pasteboard::ClipboardPayload::Files(paths) => {
                        dispatch(state, tx, PlatformEvent::ShelfFilesPasted { paths });
                    }
                    glance_macos::pasteboard::ClipboardPayload::Image {
                        data,
                        display_name,
                        ..
                    } => {
                        if let Ok(path) = glance_core::drop_payload::default_drop_cache_path()
                            .map(|root| {
                                glance_core::drop_payload::DropCache::new(
                                    root,
                                    glance_core::drop_payload::DropCacheLimits::default(),
                                )
                                .materialize_image_content_addressed(
                                    "Pasted Image",
                                    &data,
                                    glance_core::drop_payload::DropCacheRetention::Retained,
                                )
                            })
                            .unwrap_or(Err(glance_core::drop_payload::DropPayloadError::Io(
                                "no cache".into(),
                            )))
                        {
                            dispatch(
                                state,
                                tx,
                                PlatformEvent::ShelfImagePasted { path, display_name },
                            );
                        }
                    }
                }
            } else {
                dispatch(
                    state,
                    tx,
                    PlatformEvent::ShelfTextsPasted { texts: vec![text] },
                );
            }
        }
        LiveCommand::PasteFiles { paths } => {
            let paths: Vec<std::path::PathBuf> = paths.into_iter().map(Into::into).collect();
            if let Ok(Some(glance_macos::pasteboard::ClipboardPayload::Files(files))) =
                glance_macos::pasteboard::read_private_pasteboard_files(&paths)
            {
                dispatch(state, tx, PlatformEvent::ShelfFilesPasted { paths: files });
            } else {
                dispatch(state, tx, PlatformEvent::ShelfFilesPasted { paths });
            }
        }
        LiveCommand::ShelfCopy => dispatch(state, tx, PlatformEvent::ShelfCopyRequested),
        LiveCommand::ShelfQuickLook => {
            dispatch(state, tx, PlatformEvent::ShelfQuickLookRequested);
        }
        LiveCommand::QuickLookClosed { resume } => {
            dispatch(
                state,
                tx,
                PlatformEvent::ShelfQuickLookClosed {
                    resume_keys: resume,
                },
            );
        }
        LiveCommand::ShelfPasteRequested => {
            dispatch(state, tx, PlatformEvent::ShelfPasteRequested);
        }
        LiveCommand::Drag { active, zone: z } => {
            dispatch(
                state,
                tx,
                PlatformEvent::DropSessionChanged {
                    active,
                    zone: zone(z.as_deref()),
                },
            );
        }
        LiveCommand::DropFiles { zone: z, paths } => {
            dispatch(
                state,
                tx,
                PlatformEvent::DropFilesDropped {
                    zone: zone(Some(&z)).unwrap_or(DropZone::Shelf),
                    paths: paths.into_iter().map(Into::into).collect(),
                },
            );
        }
        LiveCommand::DropRejected { message } => {
            dispatch(
                state,
                tx,
                PlatformEvent::DropPayloadRejected {
                    zone: DropZone::Shelf,
                    message,
                },
            );
        }
        LiveCommand::CloseFence { fenced } => {
            dispatch(state, tx, PlatformEvent::SetCloseFence { fenced });
        }
        LiveCommand::ForceDeepDormant => {
            dispatch(state, tx, PlatformEvent::ForceDeepDormant);
        }
        LiveCommand::SystemWillSleep { now } => {
            dispatch(state, tx, PlatformEvent::SystemWillSleep { now });
        }
        LiveCommand::SystemDidWake {
            now,
            wall_epoch_secs,
        } => {
            dispatch(
                state,
                tx,
                PlatformEvent::SystemDidWake {
                    now,
                    wall_epoch_secs,
                },
            );
        }
        LiveCommand::SettingsOpened => {
            dispatch(state, tx, PlatformEvent::SettingsOpened);
        }
        LiveCommand::SettingsClosed => {
            dispatch(state, tx, PlatformEvent::SettingsClosed);
        }
        LiveCommand::ShareCompleted { id } => {
            dispatch(state, tx, PlatformEvent::ShareCompleted { session_id: id });
        }
        LiveCommand::ShareCancelled { id } => {
            dispatch(state, tx, PlatformEvent::ShareCancelled { session_id: id });
        }
        LiveCommand::Tray { action } => {
            let action = match action.as_str() {
                "toggle" => TrayAction::ToggleGlance,
                "settings" => TrayAction::OpenSettings,
                "memory" => TrayAction::OpenMemoryMonitor,
                "exclude" => TrayAction::ToggleExcludeFromCapture,
                "quit" => TrayAction::Quit,
                _ => return observe(state, tx),
            };
            dispatch(state, tx, PlatformEvent::TrayAction(action));
        }
    }
    glance_macos::window::deactivate_glance();
    observe(state, tx)
}

fn write_observation(stdout: &mut impl Write, value: &str) {
    if let Err(err) = writeln!(stdout, "{value}") {
        eprintln!("live E2E write: {err}");
    }
    if let Err(err) = stdout.flush() {
        eprintln!("live E2E flush: {err}");
    }
}

fn spawn_thread(overlay: OverlayHandle<NotchShellState>, app_handle: rune::AppHandle<()>) {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    println!("LIVE_READY");
    if let Err(err) = stdout.flush() {
        eprintln!("live E2E ready flush: {err}");
    }
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(command) = serde_json::from_str::<LiveCommand>(&line) else {
            write_observation(
                &mut stdout,
                &serde_json::json!({ "error": "bad command" }).to_string(),
            );
            continue;
        };
        if matches!(command, LiveCommand::Quit) {
            write_observation(
                &mut stdout,
                &serde_json::json!({ "phase": "quit" }).to_string(),
            );
            std::process::exit(0);
        }
        if let LiveCommand::Wait { ms } = command {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            // Fall through to a fresh observation after the wait.
            let (tx_reply, rx_reply) = mpsc::channel();
            let window = WINDOW.load(Ordering::Relaxed);
            overlay.update(move |state, tx| {
                if tx_reply
                    .send(execute(state, tx, LiveCommand::Snapshot, window))
                    .is_err()
                {
                    // The reader dropped; nothing to report.
                }
            });
            if let Ok(observation) = rx_reply.recv_timeout(std::time::Duration::from_secs(5)) {
                write_observation(
                    &mut stdout,
                    &serde_json::to_string(&observation).unwrap_or_default(),
                );
            }
            if take_deferred_quit() {
                app_handle.quit();
                return;
            }
            continue;
        }
        WINDOW.store(overlay.window_number().unwrap_or(0), Ordering::Relaxed);
        SURFACE_WARM.store(overlay.surface_description().is_some(), Ordering::Relaxed);
        let window = WINDOW.load(Ordering::Relaxed);
        let (tx_reply, rx_reply) = mpsc::channel();
        overlay.update(move |state, tx| {
            if tx_reply.send(execute(state, tx, command, window)).is_err() {
                // The reader dropped; nothing to report.
            }
        });
        match rx_reply.recv_timeout(std::time::Duration::from_secs(8)) {
            Ok(observation) => {
                write_observation(
                    &mut stdout,
                    &serde_json::to_string(&observation).unwrap_or_default(),
                );
            }
            Err(_) => {
                write_observation(
                    &mut stdout,
                    &serde_json::json!({ "error": "timeout" }).to_string(),
                );
            }
        }
        if take_deferred_quit() {
            // Final teardown observation is flushed; now run the real product quit.
            app_handle.quit();
            return;
        }
    }
}

/// Starts the live harness when `--glance-harness=live-e2e GLANCE_LIVE_E2E=1` is set.
#[cfg(target_os = "macos")]
/// Defers the product Quit command until the harness observation has been written and
/// flushed. Returns whether the command was deferred (live harness only).
pub fn defer_quit() -> bool {
    if ACTIVE.load(Ordering::Relaxed) {
        DEFERRED_QUIT.store(true, Ordering::Relaxed);
        true
    } else {
        false
    }
}

fn take_deferred_quit() -> bool {
    DEFERRED_QUIT.swap(false, Ordering::Relaxed)
}

pub fn maybe_spawn(overlay: &OverlayHandle<NotchShellState>, app_handle: rune::AppHandle<()>) {
    if !std::env::args().any(|arg| arg == "--glance-harness=live-e2e")
        || std::env::var_os("GLANCE_LIVE_E2E").is_none()
    {
        return;
    }
    ACTIVE.store(true, Ordering::Relaxed);
    // Deterministic v1.3.0 timings independent of the user's persisted preferences.
    let config_overlay = overlay.clone();
    config_overlay.update(|state, tx| {
        state
            .machine_mut()
            .set_config(glance_core::machine::NotchConfig::default());
        // Isolate the scenario from whatever full-screen Space the host happens to show; the
        // suite drives fullscreen explicitly when it tests the policy.
        let _ = state.dispatch(
            glance_core::platform::PlatformEvent::FullscreenStateChanged(Vec::new()),
            tx,
        );
        let _ = state.dispatch(
            glance_core::platform::PlatformEvent::SetCalendarEnabled(false),
            tx,
        );
        let _ = state.dispatch(
            glance_core::platform::PlatformEvent::ConfigUpdated(Box::default()),
            tx,
        );
    });
    if let Ok(mut guard) = baseline_focus().lock() {
        *guard = Some(glance_macos::focus::capture_focus_snapshot());
    }
    let overlay = overlay.clone();
    std::thread::Builder::new()
        .name("glance-live-e2e".into())
        .spawn(move || spawn_thread(overlay, app_handle))
        .expect("spawn live E2E harness thread");
}

#[cfg(not(target_os = "macos"))]
pub fn maybe_spawn(_overlay: &OverlayHandle<NotchShellState>, _app_handle: rune::AppHandle<()>) {}
