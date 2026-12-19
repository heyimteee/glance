//! `PlatformBridge` conformance: one command script through `FakePlatform` and the
//! production `ProductionExecutor` wired to a recording `AppPorts` implementation.
//!
//! Runs on the Linux host: it only depends on `glance-core` and the platform-neutral
//! executor module of `glance-app`. After every command it compares the observable
//! state and the exact command log. Negative cases inject a dropped or inconsistent port
//! handler and require the harness to report the divergence.

use std::path::PathBuf;
use std::time::Duration;

use glance_app::{AppPorts, ProductionExecutor};
use glance_core::calendar::CalendarWeekRequest;
use glance_core::config::AppConfig;
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::effect::Attempt;
use glance_core::media::{MediaCommand, MediaProvider};
use glance_core::platform::{
    FakePlatform, OverlayInputMode, PlatformBridge, PlatformCommand, SettingsTab,
    ShelfClipboardItem, TimerKind,
};
use glance_core::share::{ShareAnchor, ShareFileSpec, ShareTarget};
use glance_core::shelf::ShelfEntry;

fn sample_displays() -> Vec<DisplayGeometry> {
    vec![
        DisplayGeometry {
            uuid: String::from("builtin-uuid"),
            display_id: 1,
            name: Some(String::from("Built-in Retina Display")),
            frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
            visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
            scale: 2.0,
            safe_area_top: 32.0,
            aux_top_left_width: 620.0,
            aux_top_right_width: 620.0,
            is_primary: true,
        },
        DisplayGeometry {
            uuid: String::from("external-uuid"),
            display_id: 2,
            name: Some(String::from("Studio Display")),
            frame: Rect::new(1512.0, 0.0, 2560.0, 1440.0),
            visible_frame: Rect::new(1512.0, 25.0, 2560.0, 1415.0),
            scale: 2.0,
            safe_area_top: 0.0,
            aux_top_left_width: 0.0,
            aux_top_right_width: 0.0,
            is_primary: false,
        },
    ]
}

fn sample_shelf_entries() -> Vec<ShelfEntry> {
    vec![
        ShelfEntry::from_path("/tmp/glance-conformance.png"),
        ShelfEntry::text("staged text").expect("sample text fits the shelf limit"),
    ]
}

fn sample_config() -> AppConfig {
    AppConfig {
        hover_delay_ms: 250,
        show_menu_bar_icon: false,
        exclude_from_capture: true,
        ..AppConfig::default()
    }
}

/// One script covering every `PlatformCommand` variant, plus extra timer replacement
/// steps so pending-timer state is compared too.
fn command_script() -> Vec<PlatformCommand> {
    let entries = sample_shelf_entries();
    let path = PathBuf::from("/tmp/glance-conformance.png");
    let file = ShareFileSpec {
        path: path.clone(),
        bookmark_b64: Some(String::from("Ym9va21hcms=")),
    };
    vec![
        // Overlay display / surface / input family.
        PlatformCommand::SetOverlayDisplay {
            display_id: Some(2),
        },
        PlatformCommand::ReconcileDisplays,
        PlatformCommand::ResizeOverlay {
            width: 640.0,
            height: 44.0,
        },
        PlatformCommand::SetOverlayInput(OverlayInputMode::Regions),
        PlatformCommand::PrewarmOverlay,
        PlatformCommand::ShowOverlay,
        PlatformCommand::EnterWarmDormant,
        PlatformCommand::ParkGpuSurface,
        PlatformCommand::ReleaseGpuSurface,
        PlatformCommand::TrimEphemeralCaches,
        PlatformCommand::SetPassiveEdgeMonitor { enabled: true },
        PlatformCommand::SetPassiveEdgeFocus(Some(Rect::new(10.0, 0.0, 120.0, 32.0))),
        // Explicit keyboard + hover paste shortcut family.
        PlatformCommand::RequestOverlayKeys,
        PlatformCommand::ReleaseOverlayKeys,
        PlatformCommand::ResyncOverlayPointer,
        PlatformCommand::SetShelfPasteShortcut { enabled: true },
        // Timer family: schedule, replace same kind, schedule another kind, cancel.
        PlatformCommand::ScheduleTimer {
            kind: TimerKind::HoverEnter,
            attempt: Attempt(1),
            delay: Duration::from_millis(120),
        },
        PlatformCommand::ScheduleTimer {
            kind: TimerKind::HoverEnter,
            attempt: Attempt(2),
            delay: Duration::from_millis(80),
        },
        PlatformCommand::ScheduleTimer {
            kind: TimerKind::DeepDormant,
            attempt: Attempt(3),
            delay: Duration::from_secs(5),
        },
        PlatformCommand::CancelTimer {
            kind: TimerKind::HoverEnter,
        },
        // Capture / tray / config / settings / quit family.
        PlatformCommand::SetExcludeFromCapture { excluded: true },
        PlatformCommand::SetMenuBarIconVisible { visible: false },
        PlatformCommand::SaveConfig(Box::new(sample_config())),
        PlatformCommand::OpenSettings {
            tab: SettingsTab::MediaAndCalendar,
        },
        PlatformCommand::QuitApp,
        // Calendar family.
        PlatformCommand::InitCalendar,
        PlatformCommand::RequestCalendarAccess,
        PlatformCommand::RefreshCalendar {
            week: CalendarWeekRequest::Offset(-1),
        },
        PlatformCommand::RecheckCalendarAuth,
        PlatformCommand::SetReminderCompleted {
            id: String::from("reminder-1"),
            completed: true,
        },
        PlatformCommand::ShutdownCalendar,
        // Shelf persistence / pasteboard / Quick Look family.
        PlatformCommand::SaveShelf(entries.clone()),
        PlatformCommand::RevalidateShelfItems(entries.clone()),
        PlatformCommand::ReadShelfPasteboard,
        PlatformCommand::WritePasteboardSelection {
            items: vec![
                ShelfClipboardItem::File(file.clone()),
                ShelfClipboardItem::Text(String::from("staged text")),
            ],
        },
        PlatformCommand::PreviewShelfItems {
            entries: entries.clone(),
        },
        PlatformCommand::PrepareShelfItem {
            id: String::from("item-1"),
            path: path.clone(),
            epoch: 7,
            export_name: Some(String::from("image.png")),
        },
        PlatformCommand::RequestShelfThumbnail {
            id: String::from("item-1"),
            path: path.clone(),
            bookmark_b64: Some(String::from("Ym9va21hcms=")),
            epoch: 8,
        },
        PlatformCommand::RevealShelfItem {
            path: path.clone(),
            bookmark_b64: Some(String::from("Ym9va21hcms=")),
        },
        // Share family.
        PlatformCommand::ShareItems {
            session_id: 9,
            target: ShareTarget::AirDrop,
            items: vec![file],
            anchor: Some(ShareAnchor { x: 12.5, y: 34.0 }),
        },
        PlatformCommand::CancelShare { session_id: 9 },
        // Media family.
        PlatformCommand::SendMediaCommand {
            provider: MediaProvider::Spotify,
            command: MediaCommand::PlayPause,
        },
        PlatformCommand::SetUniversalMediaRemote { enabled: true },
        PlatformCommand::ProbeMediaNowPlaying,
        // Hover evidence.
        PlatformCommand::HoverTrace {
            source: "pointer",
            decision: "arm",
            reason: "hover",
        },
    ]
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum PortFault {
    #[default]
    None,
    DropTrimEphemeralCaches,
    InconsistentShowOverlay,
}

/// Recording `AppPorts` implementation mirroring the observable model of `FakePlatform`.
struct RecordingPorts {
    displays: Vec<DisplayGeometry>,
    commands: Vec<PlatformCommand>,
    pending_timers: Vec<(TimerKind, Attempt, Duration)>,
    overlay_visible: bool,
    gpu_parked: bool,
    surface_warm: bool,
    prewarm_requests: u32,
    passive_edge_monitor_enabled: bool,
    passive_edge_focus: Option<Rect>,
    overlay_input: OverlayInputMode,
    overlay_size: Option<(f32, f32)>,
    overlay_display_id: Option<u32>,
    display_reconcile_requests: u32,
    cache_trim_count: u32,
    exclude_from_capture: bool,
    menu_bar_icon_visible: bool,
    shelf_paste_shortcut_registered: bool,
    saved_configs: Vec<AppConfig>,
    saved_shelf_snapshots: Vec<Vec<ShelfEntry>>,
    last_opened_settings_tab: Option<SettingsTab>,
    quit_requested: bool,
    fault: PortFault,
}

impl RecordingPorts {
    fn new(displays: Vec<DisplayGeometry>) -> Self {
        Self::with_fault(displays, PortFault::None)
    }

    fn with_fault(displays: Vec<DisplayGeometry>, fault: PortFault) -> Self {
        Self {
            displays,
            commands: Vec::new(),
            pending_timers: Vec::new(),
            overlay_visible: false,
            gpu_parked: false,
            surface_warm: false,
            prewarm_requests: 0,
            passive_edge_monitor_enabled: false,
            passive_edge_focus: None,
            overlay_input: OverlayInputMode::None,
            overlay_size: None,
            overlay_display_id: None,
            display_reconcile_requests: 0,
            cache_trim_count: 0,
            exclude_from_capture: false,
            menu_bar_icon_visible: true,
            shelf_paste_shortcut_registered: false,
            saved_configs: Vec::new(),
            saved_shelf_snapshots: Vec::new(),
            last_opened_settings_tab: None,
            quit_requested: false,
            fault,
        }
    }
}

impl AppPorts for RecordingPorts {
    fn displays(&self) -> Vec<DisplayGeometry> {
        self.displays.clone()
    }

    fn set_overlay_display(&mut self, display_id: Option<u32>) {
        self.overlay_display_id = display_id;
        self.commands
            .push(PlatformCommand::SetOverlayDisplay { display_id });
    }

    fn reconcile_displays(&mut self) {
        self.display_reconcile_requests = self.display_reconcile_requests.saturating_add(1);
        self.commands.push(PlatformCommand::ReconcileDisplays);
    }

    fn resize_overlay(&mut self, width: f32, height: f32) {
        self.overlay_size = Some((width, height));
        self.commands
            .push(PlatformCommand::ResizeOverlay { width, height });
    }

    fn set_overlay_input(&mut self, mode: OverlayInputMode) {
        self.overlay_input = mode;
        self.commands.push(PlatformCommand::SetOverlayInput(mode));
    }

    fn prewarm_overlay(&mut self) {
        self.prewarm_requests = self.prewarm_requests.saturating_add(1);
        self.gpu_parked = false;
        self.surface_warm = true;
        self.commands.push(PlatformCommand::PrewarmOverlay);
    }

    fn show_overlay(&mut self) {
        if self.fault != PortFault::InconsistentShowOverlay {
            self.overlay_visible = true;
        }
        self.gpu_parked = false;
        self.surface_warm = true;
        self.commands.push(PlatformCommand::ShowOverlay);
    }

    fn enter_warm_dormant(&mut self) {
        self.overlay_visible = false;
        self.gpu_parked = false;
        self.surface_warm = true;
        self.commands.push(PlatformCommand::EnterWarmDormant);
    }

    fn park_gpu_surface(&mut self) {
        self.overlay_visible = false;
        self.gpu_parked = true;
        self.surface_warm = false;
        self.commands.push(PlatformCommand::ParkGpuSurface);
    }

    fn release_gpu_surface(&mut self) {
        self.overlay_visible = false;
        self.gpu_parked = true;
        self.surface_warm = false;
        self.commands.push(PlatformCommand::ReleaseGpuSurface);
    }

    fn trim_ephemeral_caches(&mut self) {
        if self.fault == PortFault::DropTrimEphemeralCaches {
            return;
        }
        self.cache_trim_count = self.cache_trim_count.saturating_add(1);
        self.commands.push(PlatformCommand::TrimEphemeralCaches);
    }

    fn set_passive_edge_monitor(&mut self, enabled: bool) {
        self.passive_edge_monitor_enabled = enabled;
        self.commands
            .push(PlatformCommand::SetPassiveEdgeMonitor { enabled });
    }

    fn set_passive_edge_focus(&mut self, focus: Option<Rect>) {
        self.passive_edge_focus = focus;
        self.commands
            .push(PlatformCommand::SetPassiveEdgeFocus(focus));
    }

    fn request_overlay_keys(&mut self) {
        self.commands.push(PlatformCommand::RequestOverlayKeys);
    }

    fn release_overlay_keys(&mut self) {
        self.commands.push(PlatformCommand::ReleaseOverlayKeys);
    }

    fn resync_overlay_pointer(&mut self) {
        self.commands.push(PlatformCommand::ResyncOverlayPointer);
    }

    fn set_shelf_paste_shortcut(&mut self, enabled: bool) {
        self.shelf_paste_shortcut_registered = enabled;
        self.commands
            .push(PlatformCommand::SetShelfPasteShortcut { enabled });
    }

    fn schedule_timer(&mut self, kind: TimerKind, attempt: Attempt, delay: Duration) {
        self.pending_timers
            .retain(|(pending_kind, _, _)| *pending_kind != kind);
        self.pending_timers.push((kind, attempt, delay));
        self.commands.push(PlatformCommand::ScheduleTimer {
            kind,
            attempt,
            delay,
        });
    }

    fn cancel_timer(&mut self, kind: TimerKind) {
        self.pending_timers
            .retain(|(pending_kind, _, _)| *pending_kind != kind);
        self.commands.push(PlatformCommand::CancelTimer { kind });
    }

    fn set_exclude_from_capture(&mut self, excluded: bool) {
        self.exclude_from_capture = excluded;
        self.commands
            .push(PlatformCommand::SetExcludeFromCapture { excluded });
    }

    fn set_menu_bar_icon_visible(&mut self, visible: bool) {
        self.menu_bar_icon_visible = visible;
        self.commands
            .push(PlatformCommand::SetMenuBarIconVisible { visible });
    }

    fn save_config(&mut self, config: Box<AppConfig>) {
        self.saved_configs.push(config.as_ref().clone());
        self.commands.push(PlatformCommand::SaveConfig(config));
    }

    fn open_settings(&mut self, tab: SettingsTab) {
        self.last_opened_settings_tab = Some(tab);
        self.commands.push(PlatformCommand::OpenSettings { tab });
    }

    fn quit_app(&mut self) {
        self.quit_requested = true;
        self.commands.push(PlatformCommand::QuitApp);
    }

    fn init_calendar(&mut self) {
        self.commands.push(PlatformCommand::InitCalendar);
    }

    fn request_calendar_access(&mut self) {
        self.commands.push(PlatformCommand::RequestCalendarAccess);
    }

    fn refresh_calendar(&mut self, week: CalendarWeekRequest) {
        self.commands
            .push(PlatformCommand::RefreshCalendar { week });
    }

    fn recheck_calendar_auth(&mut self) {
        self.commands.push(PlatformCommand::RecheckCalendarAuth);
    }

    fn set_reminder_completed(&mut self, id: String, completed: bool) {
        self.commands
            .push(PlatformCommand::SetReminderCompleted { id, completed });
    }

    fn shutdown_calendar(&mut self) {
        self.commands.push(PlatformCommand::ShutdownCalendar);
    }

    fn save_shelf(&mut self, entries: Vec<ShelfEntry>) {
        self.saved_shelf_snapshots.push(entries.clone());
        self.commands.push(PlatformCommand::SaveShelf(entries));
    }

    fn revalidate_shelf_items(&mut self, entries: Vec<ShelfEntry>) {
        self.commands
            .push(PlatformCommand::RevalidateShelfItems(entries));
    }

    fn read_shelf_pasteboard(&mut self) {
        self.commands.push(PlatformCommand::ReadShelfPasteboard);
    }

    fn write_pasteboard_selection(&mut self, items: Vec<ShelfClipboardItem>) {
        self.commands
            .push(PlatformCommand::WritePasteboardSelection { items });
    }

    fn preview_shelf_items(&mut self, entries: Vec<ShelfEntry>) {
        self.commands
            .push(PlatformCommand::PreviewShelfItems { entries });
    }

    fn prepare_shelf_item(
        &mut self,
        id: String,
        path: PathBuf,
        epoch: u64,
        export_name: Option<String>,
    ) {
        self.commands.push(PlatformCommand::PrepareShelfItem {
            id,
            path,
            epoch,
            export_name,
        });
    }

    fn request_shelf_thumbnail(
        &mut self,
        id: String,
        path: PathBuf,
        bookmark_b64: Option<String>,
        epoch: u64,
    ) {
        self.commands.push(PlatformCommand::RequestShelfThumbnail {
            id,
            path,
            bookmark_b64,
            epoch,
        });
    }

    fn reveal_shelf_item(&mut self, path: PathBuf, bookmark_b64: Option<String>) {
        self.commands
            .push(PlatformCommand::RevealShelfItem { path, bookmark_b64 });
    }

    fn share_items(
        &mut self,
        session_id: u64,
        target: ShareTarget,
        items: Vec<ShareFileSpec>,
        anchor: Option<ShareAnchor>,
    ) {
        self.commands.push(PlatformCommand::ShareItems {
            session_id,
            target,
            items,
            anchor,
        });
    }

    fn cancel_share(&mut self, session_id: u64) {
        self.commands
            .push(PlatformCommand::CancelShare { session_id });
    }

    fn send_media_command(&mut self, provider: MediaProvider, command: MediaCommand) {
        self.commands
            .push(PlatformCommand::SendMediaCommand { provider, command });
    }

    fn set_universal_media_remote(&mut self, enabled: bool) {
        self.commands
            .push(PlatformCommand::SetUniversalMediaRemote { enabled });
    }

    fn probe_media_now_playing(&mut self) {
        self.commands.push(PlatformCommand::ProbeMediaNowPlaying);
    }

    fn hover_trace(&mut self, source: &'static str, decision: &'static str, reason: &'static str) {
        self.commands.push(PlatformCommand::HoverTrace {
            source,
            decision,
            reason,
        });
    }
}

#[derive(Debug, PartialEq)]
struct Observable {
    displays: Vec<DisplayGeometry>,
    commands: Vec<PlatformCommand>,
    pending_timers: Vec<(TimerKind, Attempt, Duration)>,
    overlay_visible: bool,
    gpu_parked: bool,
    surface_warm: bool,
    prewarm_requests: u32,
    passive_edge_monitor_enabled: bool,
    passive_edge_focus: Option<Rect>,
    overlay_input: OverlayInputMode,
    overlay_size: Option<(f32, f32)>,
    overlay_display_id: Option<u32>,
    display_reconcile_requests: u32,
    cache_trim_count: u32,
    exclude_from_capture: bool,
    menu_bar_icon_visible: bool,
    shelf_paste_shortcut_registered: bool,
    saved_configs: Vec<AppConfig>,
    saved_shelf_snapshots: Vec<Vec<ShelfEntry>>,
    last_opened_settings_tab: Option<SettingsTab>,
    quit_requested: bool,
}

fn fake_observable(fake: &FakePlatform) -> Observable {
    Observable {
        displays: PlatformBridge::displays(fake),
        commands: fake.commands().to_vec(),
        pending_timers: fake.pending_timers().to_vec(),
        overlay_visible: fake.overlay_visible(),
        gpu_parked: fake.gpu_parked(),
        surface_warm: fake.surface_warm(),
        prewarm_requests: fake.prewarm_requests(),
        passive_edge_monitor_enabled: fake.passive_edge_monitor_enabled(),
        passive_edge_focus: fake.passive_edge_focus(),
        overlay_input: fake.overlay_input(),
        overlay_size: fake.overlay_size(),
        overlay_display_id: fake.overlay_display_id(),
        display_reconcile_requests: fake.display_reconcile_requests(),
        cache_trim_count: fake.cache_trim_count(),
        exclude_from_capture: fake.exclude_from_capture(),
        menu_bar_icon_visible: fake.menu_bar_icon_visible(),
        shelf_paste_shortcut_registered: fake.shelf_paste_shortcut_registered(),
        saved_configs: fake.saved_configs().to_vec(),
        saved_shelf_snapshots: fake.saved_shelf_snapshots().to_vec(),
        last_opened_settings_tab: fake.last_opened_settings_tab(),
        quit_requested: fake.quit_requested(),
    }
}

fn production_observable(executor: &ProductionExecutor<RecordingPorts>) -> Observable {
    let ports = executor.ports();
    Observable {
        displays: PlatformBridge::displays(executor),
        commands: ports.commands.clone(),
        pending_timers: ports.pending_timers.clone(),
        overlay_visible: ports.overlay_visible,
        gpu_parked: ports.gpu_parked,
        surface_warm: ports.surface_warm,
        prewarm_requests: ports.prewarm_requests,
        passive_edge_monitor_enabled: ports.passive_edge_monitor_enabled,
        passive_edge_focus: ports.passive_edge_focus,
        overlay_input: ports.overlay_input,
        overlay_size: ports.overlay_size,
        overlay_display_id: ports.overlay_display_id,
        display_reconcile_requests: ports.display_reconcile_requests,
        cache_trim_count: ports.cache_trim_count,
        exclude_from_capture: ports.exclude_from_capture,
        menu_bar_icon_visible: ports.menu_bar_icon_visible,
        shelf_paste_shortcut_registered: ports.shelf_paste_shortcut_registered,
        saved_configs: ports.saved_configs.clone(),
        saved_shelf_snapshots: ports.saved_shelf_snapshots.clone(),
        last_opened_settings_tab: ports.last_opened_settings_tab,
        quit_requested: ports.quit_requested,
    }
}

/// Runs one script through both implementations and returns the first divergence.
fn conformance_diff(
    script: &[PlatformCommand],
    displays: &[DisplayGeometry],
    ports: RecordingPorts,
) -> Option<String> {
    let mut fake = FakePlatform::new(displays.to_vec());
    let mut executor = ProductionExecutor::new(ports);

    let expected = fake_observable(&fake);
    let actual = production_observable(&executor);
    if expected != actual {
        return Some(format!(
            "initial state diverged:\nfake: {expected:?}\nports: {actual:?}"
        ));
    }

    for (step, command) in script.iter().enumerate() {
        fake.execute(command.clone());
        executor.execute(command.clone());
        let expected = fake_observable(&fake);
        let actual = production_observable(&executor);
        if expected != actual {
            return Some(format!(
                "diverged after step {step} ({command:?}):\nfake: {expected:?}\nports: {actual:?}"
            ));
        }
    }
    None
}

#[test]
fn production_executor_conforms_to_fake_platform_on_every_command_family() {
    let script = command_script();
    let displays = sample_displays();
    if let Some(diff) = conformance_diff(&script, &displays, RecordingPorts::new(displays.clone()))
    {
        panic!("PlatformBridge conformance failed: {diff}");
    }
}

#[test]
fn conformance_harness_detects_a_dropped_command_in_a_port() {
    let script = command_script();
    let displays = sample_displays();
    let diff = conformance_diff(
        &script,
        &displays,
        RecordingPorts::with_fault(displays.clone(), PortFault::DropTrimEphemeralCaches),
    )
    .expect("the harness must report a command dropped by the production port");
    assert!(
        diff.contains("TrimEphemeralCaches"),
        "diff should identify the dropped trim command: {diff}"
    );
}

#[test]
fn conformance_harness_detects_inconsistent_port_handling() {
    let script = command_script();
    let displays = sample_displays();
    let diff = conformance_diff(
        &script,
        &displays,
        RecordingPorts::with_fault(displays.clone(), PortFault::InconsistentShowOverlay),
    )
    .expect("the harness must report inconsistent state handling");
    assert!(
        diff.contains("ShowOverlay"),
        "diff should identify the divergent show command: {diff}"
    );
}
