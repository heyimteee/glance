//! The single exhaustive interpreter for [`PlatformCommand`].
//!
//! Before #122 the production effect sink (`raw_sink` in `glance-app/src/main.rs`) was a
//! closure mixing overlay lifecycle, platform observers, calendar, shelf, sharing, media,
//! settings and quit. [`ProductionExecutor`] implements [`PlatformBridge`] over the
//! host-independent [`AppPorts`] boundary instead, so production and the conformance suite
//! run the same interpreter.
//!
//! Every [`PlatformCommand`] variant has an explicit arm in [`ProductionExecutor::execute`]
//! — there is no `_` catch-all. Adding a variant to `PlatformCommand` fails to compile here
//! until this crate handles it.
//!
//! Silently dropped commands fixed: the old `raw_sink` grouped
//! `PlatformCommand::ScheduleTimer { .. } | PlatformCommand::CancelTimer { .. } => {}`.
//! `NotchShellState` happened to intercept timers before the sink, so those arms were dead
//! in the UI path, while a timer command routed straight to production disappeared and
//! `FakePlatform` disagreed with the real adapter. [`ProductionExecutor`] forwards both
//! commands to [`AppPorts::schedule_timer`] and [`AppPorts::cancel_timer`].

use std::path::PathBuf;
use std::time::Duration;

use glance_core::calendar::CalendarWeekRequest;
use glance_core::config::AppConfig;
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::effect::Attempt;
use glance_core::media::{MediaCommand, MediaProvider};
use glance_core::platform::{
    OverlayInputMode, PlatformBridge, PlatformCommand, SettingsTab, ShelfClipboardItem, TimerKind,
};
use glance_core::share::{ShareAnchor, ShareFileSpec, ShareTarget};
use glance_core::shelf::ShelfEntry;

/// Host-independent ports behind Glance's platform effects.
///
/// Each method corresponds to one effect the pure core asks for. The macOS production host
/// implements this over Rune/AppKit/EventKit/MediaRemote adapters; tests implement it with a
/// recording or deliberately divergent port. Every `PlatformCommand` maps to exactly one
/// call, and timer commands are real state transitions rather than no-ops.
pub trait AppPorts {
    /// Current host display geometry (the [`PlatformBridge::displays`] read).
    fn displays(&self) -> Vec<DisplayGeometry>;

    /// Target the overlay at `display_id` (`None` = primary display).
    fn set_overlay_display(&mut self, display_id: Option<u32>);
    /// Re-enumerate displays, active display UUID, and full-screen occupancy.
    fn reconcile_displays(&mut self);
    /// Resize the overlay surface in logical points.
    fn resize_overlay(&mut self, width: f32, height: f32);
    /// Configure overlay pointer hit-testing.
    fn set_overlay_input(&mut self, mode: OverlayInputMode);
    /// Warm the hidden overlay surface without showing notch content.
    fn prewarm_overlay(&mut self);
    /// Show/reveal the overlay surface.
    fn show_overlay(&mut self);
    /// Enter Tier 0a Warm Dormant.
    fn enter_warm_dormant(&mut self);
    /// Enter Tier 0b Deep Dormant and park/release the GPU surface.
    fn park_gpu_surface(&mut self);
    /// Release the overlay GPU device while staying in Warm Dormant.
    fn release_gpu_surface(&mut self);
    /// Flush ephemeral caches on Deep Dormant entry or manual trim.
    fn trim_ephemeral_caches(&mut self);
    /// Enable or disable the passive global top-edge hover/drag wake monitor.
    fn set_passive_edge_monitor(&mut self, enabled: bool);
    /// Restrict the passive edge monitor to this rect (`None` = whole top band).
    fn set_passive_edge_focus(&mut self, focus: Option<Rect>);
    /// Enter the overlay's explicit keyboard mode without app activation.
    fn request_overlay_keys(&mut self);
    /// Leave explicit keyboard mode and resign the panel key.
    fn release_overlay_keys(&mut self);
    /// Re-deliver the live pointer position to the overlay view after key resignation.
    fn resync_overlay_pointer(&mut self);
    /// Claim (`true`) or release (`false`) the hover-scoped system-wide `Cmd+V` shortcut.
    fn set_shelf_paste_shortcut(&mut self, enabled: bool);

    /// Schedule (replace any prior attempt of the same kind) a one-shot timer.
    fn schedule_timer(&mut self, kind: TimerKind, attempt: Attempt, delay: Duration);
    /// Cancel the pending timer of `kind`, if any.
    fn cancel_timer(&mut self, kind: TimerKind);

    /// Update live overlay screen-capture exclusion and tray checkmark state.
    fn set_exclude_from_capture(&mut self, excluded: bool);
    /// Show or hide the native menu bar status item.
    fn set_menu_bar_icon_visible(&mut self, visible: bool);
    /// Persist updated configuration.
    fn save_config(&mut self, config: Box<AppConfig>);
    /// Open or focus the native Settings window at `tab`.
    fn open_settings(&mut self, tab: SettingsTab);
    /// Terminate the application cleanly.
    fn quit_app(&mut self);

    /// Lazily check EventKit authorization and initialize the store if authorized.
    fn init_calendar(&mut self);
    /// Prompt for EventKit Calendar & Reminders full access.
    fn request_calendar_access(&mut self);
    /// Query one week of events and due reminders off the main thread.
    fn refresh_calendar(&mut self, week: CalendarWeekRequest);
    /// Re-read EventKit authorization without instantiating a store.
    fn recheck_calendar_auth(&mut self);
    /// Persist one reminder's completion toggle.
    fn set_reminder_completed(&mut self, id: String, completed: bool);
    /// Tear down the EventKit store and observer.
    fn shutdown_calendar(&mut self);

    /// Atomically persist staged shelf files and text.
    fn save_shelf(&mut self, entries: Vec<ShelfEntry>);
    /// Re-check staged entries that are currently offline.
    fn revalidate_shelf_items(&mut self, entries: Vec<ShelfEntry>);
    /// Read the general pasteboard for a Shelf paste.
    fn read_shelf_pasteboard(&mut self);
    /// Write the selected Shelf payloads to the general pasteboard in one write.
    fn write_pasteboard_selection(&mut self, items: Vec<ShelfClipboardItem>);
    /// Open the native Quick Look panel for the selected Shelf entries.
    fn preview_shelf_items(&mut self, entries: Vec<ShelfEntry>);
    /// Resolve path/bookmark and prepare a newly dropped shelf item.
    fn prepare_shelf_item(
        &mut self,
        id: String,
        path: PathBuf,
        epoch: u64,
        export_name: Option<String>,
    );
    /// Lazily generate an epoch-fenced Quick Look thumbnail.
    fn request_shelf_thumbnail(
        &mut self,
        id: String,
        path: PathBuf,
        bookmark_b64: Option<String>,
        epoch: u64,
    );
    /// Reveal a staged shelf item in Finder.
    fn reveal_shelf_item(&mut self, path: PathBuf, bookmark_b64: Option<String>);
    /// Invoke AirDrop or System Share for `items`.
    fn share_items(
        &mut self,
        session_id: u64,
        target: ShareTarget,
        items: Vec<ShareFileSpec>,
        anchor: Option<ShareAnchor>,
    );
    /// Cancel and release an active sharing session.
    fn cancel_share(&mut self, session_id: u64);

    /// Dispatch a media transport action to the active player.
    fn send_media_command(&mut self, provider: MediaProvider, command: MediaCommand);
    /// Enable or disable opt-in universal MediaRemote tracking.
    fn set_universal_media_remote(&mut self, enabled: bool);
    /// Probe the current system now-playing item.
    fn probe_media_now_playing(&mut self);
    /// Emit one low-volume hover decision trace line.
    fn hover_trace(&mut self, source: &'static str, decision: &'static str, reason: &'static str);
}

/// Production effect executor implementing [`PlatformBridge`] over any [`AppPorts`] host.
pub struct ProductionExecutor<P: AppPorts> {
    ports: P,
}

impl<P: AppPorts> ProductionExecutor<P> {
    /// Builds the executor around its host ports.
    pub const fn new(ports: P) -> Self {
        Self { ports }
    }

    /// Borrows the host ports for inspection.
    pub const fn ports(&self) -> &P {
        &self.ports
    }

    /// Mutably borrows the host ports (used by tests and host shutdown paths).
    pub fn ports_mut(&mut self) -> &mut P {
        &mut self.ports
    }

    /// Consumes the executor and returns the host ports.
    pub fn into_ports(self) -> P {
        self.ports
    }
}

impl<P: AppPorts> PlatformBridge for ProductionExecutor<P> {
    fn displays(&self) -> Vec<DisplayGeometry> {
        self.ports.displays()
    }

    fn execute(&mut self, command: PlatformCommand) {
        match command {
            PlatformCommand::SetOverlayDisplay { display_id } => {
                self.ports.set_overlay_display(display_id);
            }
            PlatformCommand::ReconcileDisplays => {
                self.ports.reconcile_displays();
            }
            PlatformCommand::ResizeOverlay { width, height } => {
                self.ports.resize_overlay(width, height);
            }
            PlatformCommand::SetOverlayInput(mode) => {
                self.ports.set_overlay_input(mode);
            }
            PlatformCommand::PrewarmOverlay => {
                self.ports.prewarm_overlay();
            }
            PlatformCommand::ShowOverlay => {
                self.ports.show_overlay();
            }
            PlatformCommand::EnterWarmDormant => {
                self.ports.enter_warm_dormant();
            }
            PlatformCommand::ParkGpuSurface => {
                self.ports.park_gpu_surface();
            }
            PlatformCommand::ReleaseGpuSurface => {
                self.ports.release_gpu_surface();
            }
            PlatformCommand::TrimEphemeralCaches => {
                self.ports.trim_ephemeral_caches();
            }
            PlatformCommand::SetPassiveEdgeMonitor { enabled } => {
                self.ports.set_passive_edge_monitor(enabled);
            }
            PlatformCommand::SetPassiveEdgeFocus(focus) => {
                self.ports.set_passive_edge_focus(focus);
            }
            PlatformCommand::RequestOverlayKeys => {
                self.ports.request_overlay_keys();
            }
            PlatformCommand::ReleaseOverlayKeys => {
                self.ports.release_overlay_keys();
            }
            PlatformCommand::ResyncOverlayPointer => {
                self.ports.resync_overlay_pointer();
            }
            PlatformCommand::SetShelfPasteShortcut { enabled } => {
                self.ports.set_shelf_paste_shortcut(enabled);
            }
            PlatformCommand::ScheduleTimer {
                kind,
                attempt,
                delay,
            } => {
                self.ports.schedule_timer(kind, attempt, delay);
            }
            PlatformCommand::CancelTimer { kind } => {
                self.ports.cancel_timer(kind);
            }
            PlatformCommand::SetExcludeFromCapture { excluded } => {
                self.ports.set_exclude_from_capture(excluded);
            }
            PlatformCommand::SetMenuBarIconVisible { visible } => {
                self.ports.set_menu_bar_icon_visible(visible);
            }
            PlatformCommand::SaveConfig(config) => {
                self.ports.save_config(config);
            }
            PlatformCommand::OpenSettings { tab } => {
                self.ports.open_settings(tab);
            }
            PlatformCommand::QuitApp => {
                self.ports.quit_app();
            }
            PlatformCommand::InitCalendar => {
                self.ports.init_calendar();
            }
            PlatformCommand::RequestCalendarAccess => {
                self.ports.request_calendar_access();
            }
            PlatformCommand::RefreshCalendar { week } => {
                self.ports.refresh_calendar(week);
            }
            PlatformCommand::RecheckCalendarAuth => {
                self.ports.recheck_calendar_auth();
            }
            PlatformCommand::SetReminderCompleted { id, completed } => {
                self.ports.set_reminder_completed(id, completed);
            }
            PlatformCommand::ShutdownCalendar => {
                self.ports.shutdown_calendar();
            }
            PlatformCommand::SaveShelf(entries) => {
                self.ports.save_shelf(entries);
            }
            PlatformCommand::RevalidateShelfItems(entries) => {
                self.ports.revalidate_shelf_items(entries);
            }
            PlatformCommand::ReadShelfPasteboard => {
                self.ports.read_shelf_pasteboard();
            }
            PlatformCommand::WritePasteboardSelection { items } => {
                self.ports.write_pasteboard_selection(items);
            }
            PlatformCommand::PreviewShelfItems { entries } => {
                self.ports.preview_shelf_items(entries);
            }
            PlatformCommand::PrepareShelfItem {
                id,
                path,
                epoch,
                export_name,
            } => {
                self.ports.prepare_shelf_item(id, path, epoch, export_name);
            }
            PlatformCommand::RequestShelfThumbnail {
                id,
                path,
                bookmark_b64,
                epoch,
            } => {
                self.ports
                    .request_shelf_thumbnail(id, path, bookmark_b64, epoch);
            }
            PlatformCommand::RevealShelfItem { path, bookmark_b64 } => {
                self.ports.reveal_shelf_item(path, bookmark_b64);
            }
            PlatformCommand::ShareItems {
                session_id,
                target,
                items,
                anchor,
            } => {
                self.ports.share_items(session_id, target, items, anchor);
            }
            PlatformCommand::CancelShare { session_id } => {
                self.ports.cancel_share(session_id);
            }
            PlatformCommand::SendMediaCommand { provider, command } => {
                self.ports.send_media_command(provider, command);
            }
            PlatformCommand::SetUniversalMediaRemote { enabled } => {
                self.ports.set_universal_media_remote(enabled);
            }
            PlatformCommand::ProbeMediaNowPlaying => {
                self.ports.probe_media_now_playing();
            }
            PlatformCommand::HoverTrace {
                source,
                decision,
                reason,
            } => {
                self.ports.hover_trace(source, decision, reason);
            }
        }
    }
}
