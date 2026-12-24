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
pub mod native_notch;
pub mod native_settings;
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
mod runtime {
    #[cfg(feature = "harness")]
    use crate::harness_socket;

    use std::cell::RefCell;
    use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    static HOST_EXIT_FAILED: AtomicBool = AtomicBool::new(false);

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

    /// Cross-thread mirror of the native scoped shortcut registration (false = free).
    static SHELF_PASTE_SHORTCUT_REGISTERED: AtomicBool = AtomicBool::new(false);

    pub mod host {
        //! Public host/runtime builder hooks (ADR 0009): the shipped binary calls `run()`
        //! with default options; the separate harness binary links this library and supplies
        //! scene fixtures, lifecycle hooks and host configuration here.

        use std::sync::atomic::Ordering;
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        use glance_core::background::BackgroundMode;
        use glance_core::platform::{PlatformCommand, SettingsTab};
        use glance_core::settings::SettingsOpenMode;
        use glance_ui::notch_shell::NotchShellState;
        use rune::{AppHandle, OverlayHandle};

        pub type SettingsSlot =
            Arc<Mutex<Option<glance_macos::settings_window::SettingsWindowStatus>>>;

        /// Named headless scene fixture: scene name plus the state mutator.
        pub type SceneFixture = (&'static str, fn(&mut NotchShellState));

        /// Process-wide host options resolved once by the caller (product defaults, or the
        /// harness binary's CLI/env). No behavioural environment switch is read by the product.
        #[derive(Clone)]
        pub struct HostOptions {
            pub background: BackgroundMode,
            pub quiet_probe: bool,
            pub quiet_services: bool,
            pub live_edge_monitor: bool,
            pub host_label: Option<String>,
            pub bottom_left_settings: bool,
            /// Temporary native Settings panel switch (#198). Default false: the old Settings
            /// window stays the shipped default. Only the dev harness flips this seam (#205
            /// removes it after parity).
            pub native_settings_panel: bool,
            pub settings_open_tab: Option<SettingsTab>,
            pub appearance_dark: Option<bool>,
            pub deep_dormant_timeout: Option<Duration>,
            pub hover_delay: Option<Duration>,
            pub hooks: Option<Arc<dyn HostHooks>>,
        }

        impl Default for HostOptions {
            fn default() -> Self {
                Self {
                    background: BackgroundMode::from_requested(false),
                    quiet_probe: false,
                    quiet_services: false,
                    live_edge_monitor: false,
                    host_label: None,
                    bottom_left_settings: false,
                    native_settings_panel: crate::native_settings::NATIVE_SETTINGS_PANEL_DEFAULT,
                    settings_open_tab: None,
                    appearance_dark: None,
                    deep_dormant_timeout: None,
                    hover_delay: None,
                    hooks: None,
                }
            }
        }

        /// What happened to one logical platform command at the background-policy gate.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum CommandDelivery {
            Forwarded,
            SuppressedKeyRequest,
            SuppressedPasteShortcut,
        }

        /// Runtime lifecycle hooks a host binary may attach to the product composition.
        pub trait HostHooks: Send + Sync {
            /// Named scene fixtures exposed to Rune's headless tooling (empty for the product).
            fn scenes(&self) -> &'static [SceneFixture] {
                &[]
            }

            /// Called once after process/identity/diagnostic setup, before the event loop.
            fn on_start(&self) {}

            /// Called after the overlay and Settings host exist, before subsystem install.
            fn on_overlay_attached(&self, _ctx: HostContext) {}

            /// Called after the effect sink and shelf loader are wired.
            fn on_started(&self, _ctx: HostContext) {}

            /// Observer for every logical command before background-policy suppression.
            fn record_command(&self, _command: &PlatformCommand, _delivery: CommandDelivery) {}

            /// Whether the product quit request should be deferred to the host.
            fn defer_quit(&self) -> bool {
                false
            }
        }

        /// Cloneable handle to the running product host for host hooks.
        #[derive(Clone)]
        pub struct HostContext {
            pub(crate) overlay: OverlayHandle<NotchShellState>,
            pub(crate) app_handle: AppHandle<()>,
            pub(crate) settings_slot: SettingsSlot,
            pub(crate) background: BackgroundMode,
        }

        impl HostContext {
            pub(crate) fn new(
                overlay: OverlayHandle<NotchShellState>,
                app_handle: AppHandle<()>,
                settings_slot: SettingsSlot,
                background: BackgroundMode,
            ) -> Self {
                Self {
                    overlay,
                    app_handle,
                    settings_slot,
                    background,
                }
            }

            pub fn overlay(&self) -> OverlayHandle<NotchShellState> {
                self.overlay.clone()
            }

            pub fn app_handle(&self) -> AppHandle<()> {
                self.app_handle.clone()
            }

            pub fn settings_slot(&self) -> SettingsSlot {
                Arc::clone(&self.settings_slot)
            }

            pub fn settings_status(
                &self,
            ) -> Option<glance_macos::settings_window::SettingsWindowStatus> {
                settings_status(&self.settings_slot)
            }

            pub fn settings_visible(&self) -> bool {
                settings_visible(&self.settings_slot)
            }

            pub fn settings_displayed_mb(&self) -> Option<f64> {
                settings_displayed_mb(&self.settings_slot)
            }

            pub fn settings_open_mode(&self) -> SettingsOpenMode {
                self.background.settings_open_mode()
            }

            /// Opens Settings from the live status-item menu. Must run on the AppKit main thread.
            pub fn open_settings_menu(&self) -> bool {
                super::STATUS_ITEM.with(|slot| {
                    slot.borrow()
                        .as_ref()
                        .is_some_and(|controller| controller.qa_open_settings_menu())
                })
            }

            /// Screen rect of the status-item button as `[x, y, w, h]`. Main thread only.
            pub fn status_item_rect(&self) -> Option<[f64; 4]> {
                super::STATUS_ITEM.with(|slot| {
                    slot.borrow()
                        .as_ref()
                        .and_then(|controller| controller.qa_button_rect())
                        .map(|rect| {
                            [
                                rect.origin.x,
                                rect.origin.y,
                                rect.size.width,
                                rect.size.height,
                            ]
                        })
                })
            }

            pub fn settings_host_closed(&self) -> bool {
                super::SETTINGS_HOST_CLOSED.load(Ordering::Relaxed)
            }

            pub fn settings_close_count(&self) -> u64 {
                super::SETTINGS_HOST_CLOSE_COUNT.load(Ordering::Relaxed)
            }

            pub fn settings_window_generation(&self) -> u64 {
                super::SETTINGS_WINDOW_GENERATION.load(Ordering::Relaxed)
            }

            pub fn settings_request_ms(&self) -> u64 {
                super::SETTINGS_REQUEST_MS.load(Ordering::Relaxed)
            }

            pub fn calendar_rechecks(&self) -> u64 {
                super::CALENDAR_RECHECKS.load(Ordering::Relaxed)
            }

            pub fn shelf_paste_shortcut_registered(&self) -> bool {
                super::SHELF_PASTE_SHORTCUT_REGISTERED.load(Ordering::Relaxed)
            }

            /// Ask the product's media supervisor for the bounded now-playing probe.
            pub fn probe_media_now_playing(&self) {
                let overlay = self.overlay.clone();
                overlay.update_if(|_state, _tx| {
                    super::MEDIA_MONITOR.with(|slot| {
                        if let Ok(guard) = slot.try_borrow()
                            && let Some(monitor) = guard.as_ref()
                        {
                            monitor.probe_now_playing();
                        }
                    });
                    false
                });
            }

            pub fn request_exit_failure(&self) {
                request_exit_failure();
            }
        }

        /// Marks the process as failed so the host exits nonzero after its event loop.
        pub fn request_exit_failure() {
            super::HOST_EXIT_FAILED.store(true, Ordering::Relaxed);
        }

        pub fn exit_failure_requested() -> bool {
            super::HOST_EXIT_FAILED.load(Ordering::Relaxed)
        }

        pub fn settings_status(
            slot: &SettingsSlot,
        ) -> Option<glance_macos::settings_window::SettingsWindowStatus> {
            slot.lock().ok().and_then(|guard| guard.as_ref().cloned())
        }

        pub fn settings_visible(slot: &SettingsSlot) -> bool {
            settings_status(slot).is_some_and(|status| status.is_visible())
        }

        pub fn settings_displayed_mb(slot: &SettingsSlot) -> Option<f64> {
            settings_status(slot).and_then(|status| status.displayed_mb())
        }

        pub fn close_open_settings(slot: &SettingsSlot) {
            if crate::native_settings::panel_switch_enabled() {
                crate::native_settings::close_panel();
                return;
            }
            if settings_status(slot).is_some() {
                glance_macos::settings_window::close_active();
            }
        }

        pub type EdgeMonitorState = (bool, Option<(f32, f32, f32, f32)>, bool);

        pub fn edge_monitor_state() -> Option<EdgeMonitorState> {
            super::edge_monitor_state()
        }

        /// Deliver one pointer sample through the real passive tracker on the main thread.
        pub fn inject_edge_pointer_now(x: f32, y: f32) {
            super::inject_edge_pointer_now(x, y);
        }

        pub(crate) fn current_options() -> &'static HostOptions {
            super::HOST_OPTIONS
                .get()
                .expect("host options initialised before run")
        }
    }

    static HOST_OPTIONS: OnceLock<host::HostOptions> = OnceLock::new();

    use crate::executor::{AppPorts, ProductionExecutor};
    use glance_core::background::BackgroundMode;
    use glance_core::calendar::CalendarWeekRequest;
    use glance_core::config::{AppConfig, ConfigLoadStatus, ConfigSaver, ConfigStore};
    use glance_core::diag::{self, Level};
    use glance_core::display::{
        DisplayFullscreenState, DisplayGeometry, NotchDimensions, NotchGeometry, Rect,
        resolve_target_display,
    };
    use glance_core::drop::DropZone;
    use glance_core::health::{self, SubsystemKind, SubsystemStatus};
    #[cfg(target_os = "macos")]
    use glance_core::hotkey::{ShelfPasteShortcut, ShelfPasteShortcutChange};
    use glance_core::machine::{NotchConfig, NotchPhase};
    use glance_core::media::{MediaCommand, MediaProvider};
    use glance_core::platform::{
        OverlayInputMode, PlatformBridge, PlatformCommand, PlatformEvent, SettingsTab,
        ShelfClipboardItem, TrayAction, launch_lazy_gpu,
    };
    use glance_core::settings::SettingsAction;
    use glance_core::share::{ShareFileSpec, ShareTarget};
    #[cfg(target_os = "macos")]
    use glance_core::shelf::decode_base64;
    use glance_core::shelf::{LoadedShelf, ShelfEntry, ShelfLoadStatus, ShelfStore};
    use glance_ui::notch_shell::{self, NotchShellState};
    use rune::{
        Align, AnyWindowSpec, App, AppHandle, AppSpec, Availability, DisplayTarget, GpuBackend,
        KeyPolicy, NativeDisplayId, OverlayHandle, OverlayInput, OverlayLevel, OverlayOptions,
        OverlayPlacement, OverlaySpec, RunOptions, ScreenEdge, Tx, WindowOptions, WindowSpec,
    };

    use self::host::SettingsSlot as SettingsWindowSlot;
    use self::host::settings_status;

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
        static DISPLAY_WORLD: RefCell<Option<glance_macos::display_world::DisplayWorldMonitor>> =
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

    fn sync_open_settings_from_overlay(
        overlay: &OverlayHandle<NotchShellState>,
        settings_slot: &SettingsWindowSlot,
    ) {
        if host::current_options().native_settings_panel {
            overlay.update(move |state, _tx| {
                let machine = state.machine();
                let surface = machine.surface_state();
                let motion = glance_design::motion::MotionContext::new(
                    crate::native_settings::reduce_motion_enabled(),
                );
                if let Err(err) = crate::native_settings::sync_panel(
                    machine.app_config().clone(),
                    machine.connected_displays().to_vec(),
                    machine.calendar().auth_status(),
                    machine.phase(),
                    surface,
                    machine.media().helper_info().clone(),
                    motion,
                ) {
                    diag::event(Level::Warn, "settings.sync_failed")
                        .field("error", err)
                        .emit();
                }
            });
            return;
        }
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

    fn open_or_focus_settings_from_overlay(
        overlay: &OverlayHandle<NotchShellState>,
        settings_slot: &SettingsWindowSlot,
        calendar_slot: &CalendarSlot,
        live_phase: &Arc<AtomicU8>,
        tab: SettingsTab,
        background: BackgroundMode,
        tab_override: Option<SettingsTab>,
    ) {
        let tab = tab_override.unwrap_or(tab);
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
        let open_mode = background.settings_open_mode();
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

            if host::current_options().native_settings_panel {
                let motion = glance_design::motion::MotionContext::new(
                    crate::native_settings::reduce_motion_enabled(),
                );
                let close_handler_native = Arc::clone(&close_handler);
                let result = crate::native_settings::open_panel(
                    cfg,
                    displays,
                    cal_auth,
                    phase,
                    surface,
                    media_helper,
                    tab,
                    motion,
                    Arc::new(move || close_handler_native()),
                );
                match result {
                    Ok(()) => {
                        SETTINGS_HOST_CLOSED.store(false, Ordering::Relaxed);
                    }
                    Err(err) => {
                        diag::event(Level::Error, "settings.open_failed")
                            .field("error", err)
                            .emit();
                        SETTINGS_HOST_CLOSED.store(true, Ordering::Relaxed);
                        open_fail_overlay.update(|state, tx| {
                            let _ = state.dispatch(PlatformEvent::SettingsClosed, tx);
                        });
                    }
                }
                return;
            }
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
                        *guard = Some(status);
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
        background: BackgroundMode,
        settings_open_tab: Option<SettingsTab>,
        hooks: Option<Arc<dyn host::HostHooks>>,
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
        background: BackgroundMode,
        settings_open_tab: Option<SettingsTab>,
        hooks: Option<Arc<dyn host::HostHooks>>,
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
                self.background,
                self.settings_open_tab,
            );
        }

        fn quit_app(&mut self) {
            glance_macos::quicklook::close_preview();
            // A host hook may defer quit until its final observation is flushed.
            if !self.hooks.as_ref().is_some_and(|hooks| hooks.defer_quit()) {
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
            background,
            settings_open_tab,
            hooks,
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
            background,
            settings_open_tab,
            hooks: hooks.clone(),
        };
        let executor = Arc::new(Mutex::new(ProductionExecutor::new(ports)));

        // #48 background mode: drop every explicit key request before it reaches the native
        // overlay. #60 also drops the hover-scoped Cmd+V registration: a gate or live harness
        // must never grab the user's paste chord. The executor owns the effect arms; this
        // closure is only the background policy gate and delegates observation to host hooks.
        let sink = Arc::new(move |cmd: PlatformCommand| {
            let allowed = background.forwards_command(&cmd);
            let delivery = if allowed {
                host::CommandDelivery::Forwarded
            } else if matches!(
                cmd,
                PlatformCommand::SetShelfPasteShortcut { enabled: true }
            ) {
                host::CommandDelivery::SuppressedPasteShortcut
            } else {
                host::CommandDelivery::SuppressedKeyRequest
            };
            if let Some(hooks) = &hooks {
                hooks.record_command(&cmd, delivery);
            }
            if !allowed {
                return;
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
            DISPLAY_WORLD.with(|slot| {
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
        let options = host::current_options();
        if let Some(dark) = options.appearance_dark {
            glance_macos::settings_window::qa_prepare_appearance(dark);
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
        let mut effective_notch_config = initial_config.notch_config();
        if let Some(timeout) = options.deep_dormant_timeout {
            effective_notch_config.deep_dormant_timeout = timeout;
        }
        if let Some(delay) = options.hover_delay {
            effective_notch_config.hover_delay = delay;
        }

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

        // Host-provided placement rule: a test/gate/soak host may pin Settings at the
        // screen's bottom-left visible corner. Product runs never enable this.
        if options.bottom_left_settings {
            glance_macos::settings_window::qa_set_bottom_left(true);
        }

        // Typed harness endpoint (ADR 0010). Dev/test builds only; inert unless the launcher passes
        // an explicit socket path. The harness drives Settings through snapshot/act/wait and never
        // scrapes logs or calls qa_* for state.
        #[cfg(all(target_os = "macos", feature = "harness"))]
        if let Some(path) = harness_socket::requested_path() {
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

        let hook_ctx = host::HostContext::new(
            overlay.clone(),
            app_handle.clone(),
            Arc::clone(&settings_slot),
            options.background,
        );
        if let Some(hooks) = &options.hooks {
            hooks.on_overlay_attached(hook_ctx.clone());
        }

        let mut initial_fullscreen_states = Vec::new();

        #[cfg(target_os = "macos")]
        {
            let quiet_services = options.quiet_services;
            let quiet_probe = options.quiet_probe;
            let live_edge_monitor = options.live_edge_monitor;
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
                            reason: if quiet_services {
                                "quiet_services".to_owned()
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
            // One DisplayWorldMonitor owns display geometry, focused display and fullscreen
            // state (#139). Its single install outcome reports both the DisplayObserver and
            // FullscreenMonitor subsystems (#119) so neither failure can go silent.
            let display_world_install =
                glance_macos::display_world::DisplayWorldMonitor::install(move |snapshot| {
                    EDGE_MONITOR.with(|slot| {
                        if let Ok(guard) = slot.try_borrow()
                            && let Some(monitor) = guard.as_ref()
                        {
                            monitor.set_displays(snapshot.displays.clone());
                        }
                    });
                    let displays = snapshot.displays;
                    let active_uuid = snapshot.focused_display_uuid;
                    let fullscreen_states = snapshot.fullscreen_states;
                    observer_overlay.update(move |state, tx| {
                        let _ = state.dispatch(
                            PlatformEvent::ActiveDisplayChanged {
                                display_uuid: active_uuid,
                            },
                            tx,
                        );
                        let _ = state
                            .dispatch(PlatformEvent::FullscreenStateChanged(fullscreen_states), tx);
                        let _ = state.set_displays(displays, tx);
                    });
                });
            let display_world_ok = display_world_install.is_some();
            let display_world_install = health::install_option(
                SubsystemKind::DisplayObserver,
                display_world_install,
                "install_returned_none",
            );
            if display_world_ok {
                health::record(SubsystemKind::FullscreenMonitor, SubsystemStatus::Healthy);
            } else {
                health::record(
                    SubsystemKind::FullscreenMonitor,
                    SubsystemStatus::Failed {
                        reason: "install_returned_none".to_owned(),
                    },
                );
            }
            if let Some(monitor) = display_world_install {
                let snapshot = monitor.snapshot();
                initial_fullscreen_states = snapshot.fullscreen_states;
                if let Some(active) = snapshot.focused_display_uuid {
                    initial_active_display_uuid = Some(active);
                }
                DISPLAY_WORLD.with(|slot| {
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
                        reason: if quiet_services {
                            "quiet_services".to_owned()
                        } else {
                            "quiet_probe".to_owned()
                        },
                    },
                );
            }

            let battery_overlay = overlay.clone();
            // Battery monitor startup outcome (#119): installed, refused (None), or skipped
            // by the live-e2e harness. A refusal is Failed and logged; startup continues.
            let battery_install = (!quiet_services).then(|| {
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
                            reason: "quiet_services".to_owned(),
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
                background: options.background,
                settings_open_tab: options.settings_open_tab,
                hooks: options.hooks.clone(),
            },
        );

        #[cfg(target_os = "macos")]
        if !options.quiet_services
            && let Some(store) = shelf_store
            && let Some(loaded) = startup_shelf
        {
            spawn_startup_shelf_loader(store, loaded, overlay.clone());
        }
        #[cfg(not(target_os = "macos"))]
        let _ = startup_shelf;

        if let Some(hooks) = &options.hooks {
            hooks.on_started(hook_ctx);
        }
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
        run_with(host::HostOptions::default());
    }

    pub fn run_with(options: host::HostOptions) {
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
        drop(HOST_OPTIONS.set(options));
        let options = host::current_options();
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
                        .field("host", options.host_label.as_deref().unwrap_or("product"))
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
        if let Some(hooks) = &options.hooks {
            hooks.on_start();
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
                let scenes = host::current_options()
                    .hooks
                    .as_ref()
                    .map_or(&[][..], |hooks| hooks.scenes());
                let app = App::new(headless_app_spec(scenes))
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

        if host::exit_failure_requested() {
            std::process::exit(1);
        }
    }

    fn headless_app_spec(scenes: &'static [host::SceneFixture]) -> AppSpec<NotchShellState> {
        AppSpec {
            title: "Glance",
            size: NotchDimensions::overlay_canvas_size(),
            min_size: Some((0.0, 0.0)),
            init: || {
                NotchShellState::new(NotchConfig::default(), NotchGeometry::macbook_pro_default())
            },
            view: notch_shell::view,
            scenes,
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
}

#[cfg(target_os = "macos")]
pub use runtime::{host, run, run_with};

#[cfg(not(target_os = "macos"))]
pub fn run() {
    eprintln!(
        "glance: the product runtime is macOS-only; on Linux run the library tests \
         (`cargo test -p glance-app --lib --test bridge_conformance`)"
    );
    std::process::exit(1);
}
