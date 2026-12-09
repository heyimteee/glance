//! `LiveAppDriver` — drives the real Glance binary through its live E2E harness.
//!
//! The app runs its real Rune renderer and `glance-macos` platform in Background mode. Commands
//! cross a line-oriented JSON protocol; the app synthesizes in-process `NSEvent`s for pointer
//! and key input and delivers real platform updates to the same `NotchShellState` the user's
//! notch uses. Observations are the live window frame/alpha/visibility, the machine content
//! model, logical/forwarded key state, armed timers, fired-timer count, focus evidence and
//! process footprint.

// REG-105: see docs/regressions.md
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

use glance_core::battery::BatteryAlertKind;
use glance_core::drop::DropZone;
use glance_core::machine::{NotchPhase, NotchTab};
use glance_core::media::MediaProvider;
use glance_core::platform::{
    OverlayInputMode, PlatformCommand, PlatformEvent, ShelfClipboardItem, TimerKind,
};
use glance_core::share::ShareFileSpec;
use glance_core::shelf::ShelfEntry;
use serde::Deserialize;

use crate::{MediaContent, NotchContent, NotchDriver, PendingTimer};

#[derive(Debug, Deserialize)]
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
    #[allow(dead_code)]
    cursor_unchanged: bool,
    footprint_mb: f64,
    glance_active: bool,
    wake_samples: usize,
    window_frame: Option<(f64, f64, f64, f64)>,
    window_number: Option<u32>,
    window_alpha: Option<f64>,
    window_ignores_mouse: Option<bool>,
    window_is_key: Option<bool>,
    settings_frame: Option<(f64, f64, f64, f64)>,
    settings_visible_origin: Option<(f64, f64)>,
    actions: Vec<LiveAction>,
}

#[derive(Debug, Deserialize)]
struct LiveMedia {
    title: String,
    artist: String,
    playing: bool,
    paused: bool,
    duration_secs: f64,
    position_secs: f64,
}

/// Native AppKit label/seek layer state, for media-time label assertions.
#[derive(Clone, Debug, Deserialize, Default)]
pub struct LiveNativeMediaTime {
    pub installed: bool,
    pub visible: bool,
    pub compact: bool,
    pub elapsed: String,
    pub duration: String,
    pub elapsed_frame: [f32; 4],
    pub duration_frame: [f32; 4],
    pub slash_frame: [f32; 4],
    pub slash_hidden: bool,
    pub slash_color: [f32; 4],
    pub slash_string: String,
    pub font_size: f32,
    pub active: bool,
    pub elapsed_alignment: String,
    pub duration_alignment: String,
    pub compact_timer_armed: bool,
    pub updates: u64,
    pub elapsed_hidden: bool,
    pub visible_glyphs: usize,
    pub elapsed_string: String,
    pub duration_string: String,
    pub view_frame: Option<(f64, f64, f64, f64)>,
}

/// The actual passive hover monitor state (not the last command's logical flag).
#[derive(Clone, Debug, Deserialize, Default)]
pub struct LiveEdgeMonitor {
    pub enabled: bool,
    pub focus: Option<(f32, f32, f32, f32)>,
    pub pointer_inside: bool,
}

#[derive(Debug, Deserialize, Default)]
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

#[derive(Debug, Deserialize, Default)]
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

#[derive(Debug, Deserialize, Default)]
struct LiveDrop {
    active: bool,
    zone: Option<String>,
    rejection: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LiveAction {
    kind: String,
    #[serde(default)]
    detail: serde_json::Value,
}

/// The live driver. One process per scenario; `Drop` kills only its own child.
pub struct LiveAppDriver {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    last: LiveObservation,
    actions: Vec<PlatformCommand>,
    last_content: NotchContent,
    now: Duration,
    temp_home: PathBuf,
    /// The app sent its final quit observation and exited; no command may follow.
    session_ended: bool,
}

impl LiveAppDriver {
    /// Spawns `glance-app --glance-harness=live-e2e` in Background mode.
    ///
    /// The binary is `GLANCE_E2E_BIN` when set, else `glance-app` beside the test executable.
    pub fn new() -> Self {
        Self::spawn(false)
    }

    /// Like [`Self::new`], but installs the real passive global monitor in the child so hover
    /// scenarios can inject pointer samples through the product tracking path.
    pub fn with_edge_monitor() -> Self {
        Self::spawn(true)
    }

    fn spawn(edge_monitor: bool) -> Self {
        let bin = binary_path();
        let temp_home = std::env::temp_dir().join(format!(
            "glance-live-e2e-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&temp_home).expect("create live temp home");
        let temp_data = temp_home.join("data");
        std::fs::create_dir_all(&temp_data).expect("create live temp data root");
        assert!(
            !glance_core::data_root::is_production_data_dir(&temp_data),
            "live harness data root must not be the production directory: {}",
            temp_data.display()
        );
        let mut child = Command::new(&bin)
            .args(["--glance-harness=live-e2e"])
            .env("GLANCE_LIVE_E2E", "1")
            .env("GLANCE_BACKGROUND", "1")
            .env("HOME", &temp_home)
            .env("CFFIXED_USER_HOME", &temp_home)
            .env(glance_core::data_root::DATA_DIR_ENV, &temp_data)
            .env(
                "GLANCE_LIVE_EDGE_MONITOR",
                if edge_monitor { "1" } else { "0" },
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap_or_else(|err| panic!("spawn live glance-app {}: {err}", bin.display()));
        let stdin = child.stdin.take().expect("live stdin");
        let stdout = BufReader::new(child.stdout.take().expect("live stdout"));
        let mut driver = Self {
            child,
            stdin,
            stdout,
            last: initial_observation(),
            actions: Vec::new(),
            last_content: NotchContent::default(),
            now: Duration::ZERO,
            temp_home,
            session_ended: false,
        };
        driver.wait_ready();
        std::thread::sleep(Duration::from_millis(350));
        driver.refresh();
        driver
    }

    fn wait_ready(&mut self) {
        let mut line = String::new();
        if let Err(err) = self.stdout.read_line(&mut line) {
            panic!("live app ready read failed: {err}");
        }
        assert!(
            line.trim().starts_with("LIVE_READY"),
            "live app did not become ready: {line:?}"
        );
    }

    fn send(&mut self, value: serde_json::Value) {
        assert!(
            !self.session_ended,
            "live session already ended with the final quit observation"
        );
        let line = serde_json::to_string(&value).expect("serialize command");
        writeln!(self.stdin, "{line}").expect("write live command");
        self.stdin.flush().expect("flush live command");
        let mut response = String::new();
        self.stdout
            .read_line(&mut response)
            .expect("read live observation");
        let observation: LiveObservation = serde_json::from_str(response.trim())
            .unwrap_or_else(|err| panic!("parse live observation {err}: {response}"));
        let ended = observation
            .actions
            .iter()
            .any(|action| action.kind == "quit-app");
        self.actions.extend(construct_actions(&observation.actions));
        self.last_content = convert_content(&observation);
        self.last = observation;
        self.session_ended = ended;
        if std::env::var_os("GLANCE_E2E_DEBUG").is_some() {
            eprintln!(
                "LIVE {:?} constructed={:?}",
                self.last_content.phase, self.actions
            );
        }
    }

    fn refresh(&mut self) {
        self.send(serde_json::json!({ "cmd": "snapshot" }));
    }

    fn run(&mut self, command: serde_json::Value) {
        self.send(command);
    }

    /// Waits one presentation turn when a command changed the lifecycle phase, so the observed
    /// AppKit frame/visibility matches the state transition the scenario just caused.
    fn settle_after(&mut self, before: NotchPhase) {
        if self.phase() != before {
            std::thread::sleep(Duration::from_millis(50));
            self.refresh();
        }
    }

    fn index_of(&self, id: &str) -> Option<usize> {
        self.last
            .shelf
            .visible_ids
            .iter()
            .position(|visible| visible == id)
    }
}

impl Default for LiveAppDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for LiveAppDriver {
    fn drop(&mut self) {
        if let Err(err) = self.child.kill() {
            eprintln!("live app kill: {err}");
        }
        if let Err(err) = self.child.wait() {
            eprintln!("live app wait: {err}");
        }
        if let Err(err) = std::fs::remove_dir_all(&self.temp_home) {
            eprintln!("live temp home cleanup: {err}");
        }
    }
}

fn binary_path() -> PathBuf {
    if let Some(path) = std::env::var_os("GLANCE_E2E_BIN") {
        return PathBuf::from(path);
    }
    let exe = std::env::current_exe().expect("current test executable");
    // The harness may live in target/debug/deps or target/debug/build/.../out; walk up until
    // the sibling glance-app binary is found.
    for ancestor in exe.ancestors().skip(1).take(8) {
        let candidate = ancestor.join("glance-app");
        if candidate.is_file() {
            return candidate;
        }
    }
    exe.parent()
        .map(|p| p.join("glance-app"))
        .expect("target debug directory")
}

fn initial_observation() -> LiveObservation {
    LiveObservation {
        phase: "warm-dormant".into(),
        tab: "home".into(),
        hovered: false,
        pointer_inside: false,
        dimensions: None,
        overlay_visible: false,
        overlay_input: "none".into(),
        gpu_parked: false,
        surface_warm: false,
        passive_monitor: true,
        paste_shortcut_registered: false,
        keyboard_owned: false,
        share_active: false,
        close_fenced: false,
        media_active: false,
        media: None,
        native_media_time: None,
        edge_monitor: None,
        battery_alert: None,
        calendar: LiveCalendar::default(),
        shelf: LiveShelf::default(),
        drop: LiveDrop::default(),
        timers: Vec::new(),
        timer_fires: 0,
        focus_unchanged: true,
        cursor_unchanged: true,
        footprint_mb: 0.0,
        glance_active: false,
        wake_samples: 0,
        window_frame: None,
        window_number: None,
        window_alpha: None,
        window_ignores_mouse: None,
        window_is_key: None,
        settings_frame: None,
        settings_visible_origin: None,
        actions: Vec::new(),
    }
}

fn phase(value: &str) -> NotchPhase {
    match value {
        "deep-dormant" => NotchPhase::DeepDormant,
        "compact-pill" => NotchPhase::CompactPill,
        "expanded-notch" => NotchPhase::ExpandedNotch,
        _ => NotchPhase::WarmDormant,
    }
}

fn convert_content(observation: &LiveObservation) -> NotchContent {
    let media = observation.media.as_ref().map(|media| MediaContent {
        title: media.title.clone(),
        artist: media.artist.clone(),
        provider: MediaProvider::AppleMusic.display_name().to_string(),
        playing: media.playing,
        paused: media.paused,
        duration_secs: media.duration_secs,
        position_secs: media.position_secs,
        position_known: true,
    });
    NotchContent {
        phase: phase(&observation.phase),
        tab: if observation.tab == "shelf" {
            NotchTab::Shelf
        } else {
            NotchTab::Home
        },
        hovered: observation.hovered,
        pointer_inside: observation.pointer_inside,
        dimensions: observation.dimensions,
        overlay_visible: observation.overlay_visible,
        overlay_input: if observation.overlay_input == "regions" {
            OverlayInputMode::Regions
        } else {
            OverlayInputMode::None
        },
        gpu_parked: observation.gpu_parked,
        surface_warm: observation.surface_warm,
        passive_monitor: observation.passive_monitor,
        paste_shortcut_registered: observation.paste_shortcut_registered,
        keyboard_owned: observation.keyboard_owned,
        share_active: observation.share_active,
        close_fenced: observation.close_fenced,
        media_active: observation.media_active,
        media,
        battery_alert: observation
            .battery_alert
            .as_deref()
            .and_then(|kind| match kind {
                "PluggedIn" => Some(BatteryAlertKind::PluggedIn),
                "Unplugged" => Some(BatteryAlertKind::Unplugged),
                "LowBattery" => Some(BatteryAlertKind::LowBattery),
                _ => None,
            }),
        calendar: crate::CalendarContent {
            enabled: observation.calendar.enabled,
            initialized: observation.calendar.initialized,
            auth: Some(observation.calendar.auth.clone()),
            week_offset: observation.calendar.week_offset,
            selected_day: observation.calendar.selected_day,
            days: observation.calendar.days,
            items: observation.calendar.items,
            grant_prompt: observation.calendar.grant_prompt,
        },
        shelf: crate::ShelfContent {
            items: observation.shelf.items,
            files: observation.shelf.files,
            texts: observation.shelf.texts,
            page: observation.shelf.page,
            page_count: observation.shelf.page_count,
            visible_ids: observation.shelf.visible_ids.clone(),
            selected_ids: observation.shelf.selected_ids.clone(),
            highlighted: observation.shelf.highlighted,
            thumbnails: observation.shelf.thumbnails,
        },
        drop: crate::DropContent {
            active: observation.drop.active,
            zone: observation
                .drop
                .zone
                .as_deref()
                .and_then(|zone| match zone {
                    "Shelf" => Some(DropZone::Shelf),
                    "AirDrop" => Some(DropZone::AirDrop),
                    _ => None,
                }),
            rejection: observation.drop.rejection.clone(),
        },
    }
}

fn construct_actions(records: &[LiveAction]) -> Vec<PlatformCommand> {
    records
        .iter()
        .filter_map(|record| {
            let detail = &record.detail;
            Some(match record.kind.as_str() {
                "show-overlay" => PlatformCommand::ShowOverlay,
                "prewarm-overlay" => PlatformCommand::PrewarmOverlay,
                "enter-warm-dormant" => PlatformCommand::EnterWarmDormant,
                "park-gpu-surface" => PlatformCommand::ParkGpuSurface,
                "release-gpu-surface" => PlatformCommand::ReleaseGpuSurface,
                "trim-ephemeral-caches" => PlatformCommand::TrimEphemeralCaches,
                "probe-media" => PlatformCommand::ProbeMediaNowPlaying,
                "request-overlay-keys" => PlatformCommand::RequestOverlayKeys,
                "release-overlay-keys" => PlatformCommand::ReleaseOverlayKeys,
                "resync-overlay-pointer" => PlatformCommand::ResyncOverlayPointer,
                "read-pasteboard" => PlatformCommand::ReadShelfPasteboard,
                "set-paste-shortcut" => PlatformCommand::SetShelfPasteShortcut {
                    enabled: detail["enabled"].as_bool().unwrap_or(false),
                },
                "set-passive-monitor" => PlatformCommand::SetPassiveEdgeMonitor {
                    enabled: detail["enabled"].as_bool().unwrap_or(false),
                },
                "set-overlay-input" => PlatformCommand::SetOverlayInput(
                    if detail["mode"].as_str() == Some("regions") {
                        OverlayInputMode::Regions
                    } else {
                        OverlayInputMode::None
                    },
                ),
                "resize-overlay" => PlatformCommand::ResizeOverlay {
                    width: detail["width"].as_f64().unwrap_or(0.0) as f32,
                    height: detail["height"].as_f64().unwrap_or(0.0) as f32,
                },
                "set-overlay-display" => PlatformCommand::SetOverlayDisplay {
                    display_id: detail["display_id"].as_u64().map(|id| id as u32),
                },
                "reconcile-displays" => PlatformCommand::ReconcileDisplays,
                "write-pasteboard" => {
                    let files = detail["files"].as_u64().unwrap_or(0) as usize;
                    let texts = detail["texts"].as_u64().unwrap_or(0) as usize;
                    let mut items = Vec::new();
                    for _ in 0..files {
                        items.push(ShelfClipboardItem::File(ShareFileSpec {
                            path: PathBuf::from("/live/file"),
                            bookmark_b64: None,
                        }));
                    }
                    for _ in 0..texts {
                        items.push(ShelfClipboardItem::Text("live".into()));
                    }
                    PlatformCommand::WritePasteboardSelection { items }
                }
                "preview-items" => PlatformCommand::PreviewShelfItems {
                    entries: std::iter::repeat_with(|| ShelfEntry::text("live").expect("text"))
                        .take(detail["count"].as_u64().unwrap_or(0) as usize)
                        .collect(),
                },
                "share-items" => PlatformCommand::ShareItems {
                    session_id: detail["session_id"].as_u64().unwrap_or(0),
                    target: glance_core::share::ShareTarget::AirDrop,
                    items: Vec::new(),
                    anchor: None,
                },
                "save-config" => PlatformCommand::SaveConfig(Box::default()),
                "open-settings" => PlatformCommand::OpenSettings {
                    tab: match detail["tab"].as_str() {
                        Some("MemoryAndPerformance") => crate::SettingsTab::MemoryAndPerformance,
                        Some("MediaAndCalendar") => crate::SettingsTab::MediaAndCalendar,
                        _ => crate::SettingsTab::General,
                    },
                },
                "set-exclude" => PlatformCommand::SetExcludeFromCapture {
                    excluded: detail["excluded"].as_bool().unwrap_or(false),
                },
                "quit-app" => PlatformCommand::QuitApp,
                "refresh-calendar" => PlatformCommand::RefreshCalendar {
                    week: if let Some(start) = detail["week_start"].as_i64() {
                        glance_core::calendar::CalendarWeekRequest::WeekStart(start)
                    } else if let Some(offset) = detail["week_offset"].as_i64() {
                        glance_core::calendar::CalendarWeekRequest::Offset(offset as i32)
                    } else {
                        glance_core::calendar::CalendarWeekRequest::Today
                    },
                },
                "request-calendar-access" => PlatformCommand::RequestCalendarAccess,
                "set-reminder-completed" => PlatformCommand::SetReminderCompleted {
                    id: detail["id"].as_str().unwrap_or_default().to_string(),
                    completed: detail["completed"].as_bool().unwrap_or(false),
                },
                _ => return None,
            })
        })
        .collect()
}

fn timer_kind(value: &str) -> Option<TimerKind> {
    Some(match value {
        "HoverEnter" => TimerKind::HoverEnter,
        "SyntheticHoverEnter" => TimerKind::SyntheticHoverEnter,
        "HoverLeave" => TimerKind::HoverLeave,
        "DeepDormant" => TimerKind::DeepDormant,
        "GpuRelease" => TimerKind::GpuRelease,
        "CalendarMidnightRollover" => TimerKind::CalendarMidnightRollover,
        "MediaPauseIdleGrace" => TimerKind::MediaPauseIdleGrace,
        "BatteryAlertDismiss" => TimerKind::BatteryAlertDismiss,
        "PreviewToggle" => TimerKind::PreviewToggle,
        _ => return None,
    })
}

impl NotchDriver for LiveAppDriver {
    fn dispatch(&mut self, event: PlatformEvent) {
        let before = self.phase();
        self.actions.clear();
        let command = match event {
            PlatformEvent::PointerEnteredNotch => {
                serde_json::json!({ "cmd": "hover", "inside": true })
            }
            PlatformEvent::PointerLeftNotch => {
                serde_json::json!({ "cmd": "hover", "inside": false })
            }
            PlatformEvent::PointerWakeArmed { pointer_inside } => {
                serde_json::json!({ "cmd": "wake-armed", "inside": pointer_inside })
            }
            PlatformEvent::NotchClicked | PlatformEvent::ToggleNotch => {
                // The platform event boundary; the dedicated `Mouse` command still exercises
                // synthesized NSEvent clicks without letting a test click activate the app.
                serde_json::json!({ "cmd": "toggle-notch" })
            }
            PlatformEvent::EscapePressed => {
                serde_json::json!({ "cmd": "key", "key": "escape", "down": true })
            }
            PlatformEvent::MediaPlaybackUpdated(track) => serde_json::json!({
                "cmd": "media",
                "title": track.title,
                "artist": track.artist,
                "state": match track.playback_state {
                    glance_core::media::PlaybackState::Playing => "playing",
                    glance_core::media::PlaybackState::Paused => "paused",
                    _ => "stopped",
                },
                "duration_secs": track.duration_secs,
                "position_secs": track.position_secs,
                "position_known": track.position_known,
            }),
            PlatformEvent::MediaPlaybackCleared => serde_json::json!({ "cmd": "media-cleared" }),
            PlatformEvent::BatteryUpdated(Some(snapshot)) => serde_json::json!({
                "cmd": "battery",
                "level": snapshot.level_pct,
                "plugged": snapshot.is_plugged,
                "charging": snapshot.is_charging,
                "low_power": snapshot.is_low_power,
            }),
            PlatformEvent::FullscreenStateChanged(states) => serde_json::json!({
                "cmd": "fullscreen",
                "on": states.iter().any(|state| state.is_fullscreen),
            }),
            PlatformEvent::DisplaysChanged(displays) => serde_json::json!({
                "cmd": "displays",
                "connected": !displays.is_empty(),
            }),
            PlatformEvent::SelectTab(tab) => serde_json::json!({
                "cmd": "tab",
                "tab": match tab {
                    NotchTab::Home => "home",
                    NotchTab::Shelf => "shelf",
                },
            }),
            PlatformEvent::ShelfItemsLoaded(entries) => {
                let mut texts = Vec::new();
                let mut files = Vec::new();
                for entry in entries {
                    if let Some(text) = entry.text_contents() {
                        texts.push(text.to_string());
                    } else if let Some(path) = entry.path() {
                        files.push(path.to_string_lossy().into_owned());
                    }
                }
                serde_json::json!({ "cmd": "shelf-load", "texts": texts, "files": files })
            }
            PlatformEvent::ShelfTextsPasted { texts } => {
                serde_json::json!({ "cmd": "shelf-paste-texts", "texts": texts })
            }
            PlatformEvent::ShelfPasteRequested => {
                serde_json::json!({ "cmd": "shelf-paste-requested" })
            }
            PlatformEvent::ShelfPasteHotkeyPressed => {
                serde_json::json!({ "cmd": "shelf-paste-hotkey" })
            }
            PlatformEvent::ShelfCopyRequested => serde_json::json!({ "cmd": "shelf-copy" }),
            PlatformEvent::ShelfQuickLookRequested => {
                serde_json::json!({ "cmd": "shelf-quick-look" })
            }
            PlatformEvent::ShelfQuickLookClosed { resume_keys } => {
                serde_json::json!({ "cmd": "quick-look-closed", "resume": resume_keys })
            }
            PlatformEvent::SelectShelfItem { id } => match self.index_of(&id) {
                Some(index) => serde_json::json!({ "cmd": "select-shelf", "index": index }),
                None => return,
            },
            PlatformEvent::ToggleShelfSelection { id } => match self.index_of(&id) {
                Some(index) => serde_json::json!({ "cmd": "toggle-shelf", "index": index }),
                None => return,
            },
            PlatformEvent::ExtendShelfSelection { id } => match self.index_of(&id) {
                Some(index) => serde_json::json!({ "cmd": "extend-shelf", "index": index }),
                None => return,
            },
            PlatformEvent::RemoveShelfSelection => serde_json::json!({ "cmd": "remove-selection" }),
            PlatformEvent::SetShelfPage { page } => {
                serde_json::json!({ "cmd": "set-page", "page": page })
            }
            PlatformEvent::DragEnteredNotch => {
                serde_json::json!({ "cmd": "drag", "active": true, "zone": null })
            }
            PlatformEvent::DragLeftNotch => {
                serde_json::json!({ "cmd": "drag", "active": false, "zone": null })
            }
            PlatformEvent::DropSessionChanged { active, zone } => serde_json::json!({
                "cmd": "drag",
                "active": active,
                "zone": zone.map(|zone| match zone {
                    DropZone::Shelf => "shelf",
                    DropZone::AirDrop => "airdrop",
                }),
            }),
            PlatformEvent::DropFilesDropped { zone, paths } => serde_json::json!({
                "cmd": "drop-files",
                "zone": match zone {
                    DropZone::Shelf => "shelf",
                    DropZone::AirDrop => "airdrop",
                },
                "paths": paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>(),
            }),
            PlatformEvent::DropPayloadRejected { message, .. } => {
                serde_json::json!({ "cmd": "drop-rejected", "message": message })
            }
            PlatformEvent::SetCloseFence { fenced } => {
                serde_json::json!({ "cmd": "close-fence", "fenced": fenced })
            }
            PlatformEvent::SetCalendarEnabled(enabled) => serde_json::json!({
                "cmd": "calendar-auth",
                "authorized": false,
                "enabled": enabled,
            }),
            PlatformEvent::CalendarAccessRequested => {
                serde_json::json!({ "cmd": "calendar-access-requested" })
            }
            PlatformEvent::CalendarAuthChanged(status) => serde_json::json!({
                "cmd": "calendar-auth",
                "authorized": status == glance_core::calendar::CalendarAuthStatus::Authorized,
            }),
            PlatformEvent::CalendarUpdated { .. } => serde_json::json!({ "cmd": "calendar-week" }),
            PlatformEvent::SelectCalendarDay { index } => {
                serde_json::json!({ "cmd": "calendar-day", "index": index })
            }
            PlatformEvent::SelectCalendarWeek { week_offset } => {
                serde_json::json!({ "cmd": "calendar-prev-week", "offset": week_offset })
            }
            PlatformEvent::CalendarToday => serde_json::json!({ "cmd": "calendar-today" }),
            PlatformEvent::ToggleReminder { id } => {
                serde_json::json!({ "cmd": "toggle-reminder", "id": id })
            }
            PlatformEvent::TrayAction(action) => serde_json::json!({
                "cmd": "tray",
                "action": match action {
                    glance_core::platform::TrayAction::ToggleGlance => "toggle",
                    glance_core::platform::TrayAction::OpenSettings => "settings",
                    glance_core::platform::TrayAction::OpenMemoryMonitor => "memory",
                    glance_core::platform::TrayAction::ToggleExcludeFromCapture => "exclude",
                    glance_core::platform::TrayAction::Quit => "quit",
                },
            }),
            PlatformEvent::ShareCompleted { session_id } => {
                serde_json::json!({ "cmd": "share-completed", "id": session_id })
            }
            PlatformEvent::ShareCancelled { session_id } => {
                serde_json::json!({ "cmd": "share-cancelled", "id": session_id })
            }
            PlatformEvent::ForceDeepDormant => serde_json::json!({ "cmd": "force-deep-dormant" }),
            PlatformEvent::SystemWillSleep { now } => {
                serde_json::json!({ "cmd": "system-will-sleep", "now": now })
            }
            PlatformEvent::SystemDidWake {
                now,
                wall_epoch_secs,
            } => serde_json::json!({
                "cmd": "system-did-wake",
                "now": now,
                "wall_epoch_secs": wall_epoch_secs,
            }),
            PlatformEvent::SettingsOpened => serde_json::json!({ "cmd": "settings-opened" }),
            PlatformEvent::SettingsClosed => serde_json::json!({ "cmd": "settings-closed" }),
            PlatformEvent::TimerFired { .. } => return,
            _ => return,
        };
        self.run(command);
        self.settle_after(before);
    }

    fn advance(&mut self, by: Duration) {
        let before_phase = self.phase();
        self.now += by;
        let before_fires = self.last.timer_fires;
        // Live time is wall-clock time; when a timer is due inside this window, give the real
        // event loop a short settle window so the deadline is observed before we snapshot.
        let due = self.timers().iter().any(|timer| timer.remaining <= by);
        std::thread::sleep(by);
        self.refresh();
        if due {
            for _ in 0..24 {
                if self.last.timer_fires > before_fires {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
                self.refresh();
            }
        }
        self.settle_after(before_phase);
    }

    fn phase(&self) -> NotchPhase {
        phase(&self.last.phase)
    }

    fn content(&self) -> NotchContent {
        self.last_content.clone()
    }

    fn take_actions(&mut self) -> Vec<PlatformCommand> {
        let actions = std::mem::take(&mut self.actions);
        if !self.session_ended {
            // Clear any action recorded by the app between commands (e.g. an async permission
            // request) so the next assertion only sees actions caused by its own command.
            self.run(serde_json::json!({ "cmd": "clear-actions" }));
        }
        actions
    }

    fn timers(&self) -> Vec<PendingTimer> {
        self.last
            .timers
            .iter()
            .filter_map(|(kind, ms)| {
                timer_kind(kind).map(|kind| PendingTimer {
                    kind,
                    remaining: Duration::from_millis(*ms),
                })
            })
            .collect()
    }

    fn now(&self) -> Duration {
        self.now
    }

    fn timer_fires(&self) -> u64 {
        self.last.timer_fires
    }

    fn timing_slack(&self) -> Duration {
        Duration::from_millis(20)
    }

    fn focus_unchanged(&self) -> Option<bool> {
        Some(self.last.focus_unchanged)
    }

    fn footprint_mb(&self) -> Option<f64> {
        Some(self.last.footprint_mb)
    }

    fn focus_stolen(&self) -> Option<bool> {
        Some(self.last.glance_active)
    }
}

/// Opens a live driver when `GLANCE_E2E_DRIVER=live`, else `None`.
pub fn live_driver_if_enabled() -> Option<Box<dyn NotchDriver>> {
    (std::env::var("GLANCE_E2E_DRIVER").ok()?.as_str() == "live")
        .then(|| Box::new(LiveAppDriver::new()) as Box<dyn NotchDriver>)
}

/// Extra live evidence for assertions and the stress report.
impl LiveAppDriver {
    pub fn footprint_mb(&self) -> f64 {
        self.last.footprint_mb
    }

    pub fn focus_unchanged(&self) -> bool {
        self.last.focus_unchanged
    }

    pub fn window_frame(&self) -> Option<(f64, f64, f64, f64)> {
        self.last.window_frame
    }

    pub fn window_number(&self) -> Option<u32> {
        self.last.window_number
    }

    /// Deliver one pointer sample through the child's real passive monitor tracker.
    pub fn pointer(&mut self, x: f64, y: f64) {
        self.run(serde_json::json!({ "cmd": "pointer", "x": x, "y": y }));
    }

    /// Native media-time snapshot (labels, frames, compact timer).
    pub fn native_media_time(&self) -> Option<LiveNativeMediaTime> {
        self.last.native_media_time.clone()
    }

    /// Actual passive monitor state inside the app.
    pub fn edge_monitor(&self) -> Option<LiveEdgeMonitor> {
        self.last.edge_monitor.clone()
    }

    /// Capture the native media-time layer from the app process to a PNG.
    pub fn capture_native_media_time(&mut self, path: &str) {
        self.run(serde_json::json!({ "cmd": "capture-native", "path": path }));
    }

    /// Capture the real composited overlay window to a PNG (compositor pixels).
    pub fn capture_window(&mut self, path: &str) {
        self.run(serde_json::json!({ "cmd": "capture-window", "path": path }));
    }

    /// Delivers one synthetic overlay mouse event through the live harness.
    pub fn send_mouse(&mut self, kind: &str, x: f64, y: f64) {
        self.run(serde_json::json!({
            "cmd": "mouse",
            "kind": kind,
            "x": x,
            "y": y,
            "clicks": 1,
        }));
    }

    /// Re-reads the live app state (e.g. after an asynchronous Settings open).
    pub fn refresh_now(&mut self) {
        self.refresh();
    }

    pub fn settings_frame(&self) -> Option<(f64, f64, f64, f64)> {
        self.last.settings_frame
    }

    pub fn settings_visible_origin(&self) -> Option<(f64, f64)> {
        self.last.settings_visible_origin
    }

    pub fn window_alpha(&self) -> Option<f64> {
        self.last.window_alpha
    }

    pub fn window_ignores_mouse(&self) -> Option<bool> {
        self.last.window_ignores_mouse
    }

    pub fn window_is_key(&self) -> Option<bool> {
        self.last.window_is_key
    }

    /// Actual AppKit window visibility (the warm-dormant panel is ordered in but transparent).
    pub fn window_is_visible(&self) -> bool {
        self.last.window_frame.is_some() && self.last.window_alpha.is_some_and(|alpha| alpha > 0.01)
    }

    pub fn wake_samples(&self) -> usize {
        self.last.wake_samples
    }
}
