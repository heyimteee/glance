//! Rune-free product controller for the native Settings surface.
//!
//! One [`NativeSettingsController`] wraps the deep [`NativeSettingsHost`] over any
//! [`UiBackend`], so the product drives the shared pure kernel either through the headless
//! recording backend on Linux or through the native AppKit surface on macOS.

use glance_core::config::AppConfig;
use glance_core::platform::SettingsTab;
use glance_core::settings::{MemoryPresentation, SettingsModel};
use glance_core::ui::{InvariantViolation, NodeKey, UiTree};
use glance_design::geometry::Size;
use glance_design::motion::MotionContext;
use glance_ui_native::backend::UiBackend;
use glance_ui_native::recording::RecordingBackend;
use glance_ui_native::runtime::CommitReport;
use glance_ui_native::settings_host::NativeSettingsHost;

/// Temporary switch default (#198): the old Settings window stays the shipped default until
/// the approved parity tickets #202–#204 pass, and the switch is removed in #205. The shipped
/// binary never reads an environment variable for this; only the dev harness sets the
/// [`crate::host::HostOptions::native_settings_panel`] seam.
pub const NATIVE_SETTINGS_PANEL_DEFAULT: bool = false;

/// Outcome of draining and applying native Settings actions to a [`SettingsModel`].
#[derive(Clone, Debug, PartialEq)]
pub struct NativeSettingsSyncResult {
    /// Whether applying the drained actions changed the model revision.
    pub changed: bool,
    /// The updated configuration after applying the drained actions.
    pub config: AppConfig,
    /// Number of recognized Settings actions applied to the model.
    pub applied_count: usize,
}

/// Product controller for the native Settings surface over any [`UiBackend`].
pub struct NativeSettingsController<B: UiBackend> {
    host: NativeSettingsHost<B>,
}

impl<B: UiBackend> NativeSettingsController<B> {
    /// Mounts the model's active tab into `backend` at `viewport` and verifies invariants/handles.
    pub fn open(backend: B, viewport: Size, model: &SettingsModel, motion: &MotionContext) -> Self {
        Self {
            host: NativeSettingsHost::build(backend, viewport, model, motion),
        }
    }

    /// Applies a model revision to the active tab with diffed updates.
    pub fn sync(
        &mut self,
        revision: u64,
        model: &SettingsModel,
        motion: &MotionContext,
    ) -> CommitReport {
        self.host.apply(revision, model, motion)
    }

    /// Switches the mounted tab cleanly and returns the commit report.
    pub fn select_tab(
        &mut self,
        tab: SettingsTab,
        model: &SettingsModel,
        motion: &MotionContext,
    ) -> CommitReport {
        self.host.select(tab, model, motion)
    }

    /// Resizes the mounted viewport and relayouts through Taffy only.
    pub fn resize(
        &mut self,
        viewport: Size,
        model: &SettingsModel,
        motion: &MotionContext,
    ) -> CommitReport {
        self.host.resize(viewport, model, motion)
    }

    /// Re-renders and checks invariants after a system appearance change.
    pub fn appearance_changed(
        &mut self,
        model: &SettingsModel,
        motion: &MotionContext,
    ) -> CommitReport {
        self.host.appearance_changed(model, motion)
    }

    /// Runs the first-frame layout + invariants check.
    pub fn first_frame(&mut self, model: &SettingsModel, motion: &MotionContext) -> CommitReport {
        self.host.first_frame(model, motion)
    }

    /// Pushes live memory readouts through live binding leaves only.
    pub fn push_live_memory(&mut self, presentation: &MemoryPresentation) -> usize {
        self.host.push_live_memory(presentation)
    }

    /// Drains native backend actions, applies them to `model`, and reports the change.
    pub fn poll_and_apply(&mut self, model: &mut SettingsModel) -> NativeSettingsSyncResult {
        let revision_before = model.revision();
        let applied = self.host.drain_and_apply_actions(model);
        NativeSettingsSyncResult {
            changed: model.revision() != revision_before,
            config: model.config().clone(),
            applied_count: applied.len(),
        }
    }

    /// Focus order derived purely from the latest tree's accessibility projection.
    pub fn focus_order(&self) -> Vec<NodeKey> {
        self.host.focus_order()
    }

    /// Structural and handle invariants observed on the latest commit/select.
    pub fn invariants(&self) -> &[InvariantViolation] {
        self.host.invariants()
    }

    /// Tears down every backend handle and live leaf, returning both post-teardown counts.
    pub fn teardown(self) -> (usize, usize) {
        self.host.teardown()
    }

    /// The currently mounted Settings tab.
    pub const fn active_tab(&self) -> SettingsTab {
        self.host.active_tab()
    }

    /// Read-only backend access for handle inspection and action injection.
    pub fn backend(&self) -> &B {
        self.host.backend()
    }

    /// Mutable backend access so callers/tests can inject native action events.
    pub fn backend_mut(&mut self) -> &mut B {
        self.host.backend_mut()
    }

    /// Number of patches that reached the backend so far.
    pub fn commit_count(&self) -> u64 {
        self.host.commit_count()
    }

    /// Number of clean tab switches performed so far.
    pub const fn switch_count(&self) -> u64 {
        self.host.switch_count()
    }

    /// Number of live leaf values successfully applied.
    pub fn live_update_count(&self) -> u64 {
        self.host.live_update_count()
    }

    /// Backend handle count for the currently mounted tree.
    pub fn handle_count(&self) -> usize {
        self.host.handle_count()
    }

    /// Backend live-leaf handle count for the currently mounted tree.
    pub fn live_handle_count(&self) -> usize {
        self.host.live_handle_count()
    }

    /// The latest laid-out tree, if mounted.
    pub fn last_tree(&self) -> Option<&UiTree> {
        self.host.last_tree()
    }
}

impl NativeSettingsController<RecordingBackend> {
    /// Builds a headless recording-backed controller for Linux tests and deterministic loops.
    pub fn new_recording(viewport: Size, model: &SettingsModel, motion: &MotionContext) -> Self {
        Self::open(RecordingBackend::new(), viewport, model, motion)
    }
}

#[cfg(target_os = "macos")]
impl NativeSettingsController<glance_ui_native::macos::AppKitBackend> {
    /// Builds a main-thread controller over the real AppKit Settings backend.
    pub fn new_native(
        mtm: objc2::MainThreadMarker,
        viewport: Size,
        model: &SettingsModel,
        motion: &MotionContext,
    ) -> Self {
        Self::open(
            glance_ui_native::macos::AppKitBackend::new(mtm),
            viewport,
            model,
            motion,
        )
    }
}

/// Opens the native non-activating Settings panel, if the main thread and viewport are valid.
#[cfg(target_os = "macos")]
pub fn open_native_settings_panel(
    mtm: objc2::MainThreadMarker,
    viewport: Size,
    model: &SettingsModel,
    motion: &MotionContext,
    shadow_level: Option<i32>,
) -> Option<glance_ui_native::macos::NativeSettingsPanel> {
    glance_ui_native::macos::NativeSettingsPanel::new(mtm, viewport, model, motion, shadow_level)
}

#[cfg(target_os = "macos")]
mod product {
    //! Product-side temporary switch path: the shipped Settings window remains the default,
    //! while the harness can flip `HostOptions::native_settings_panel` to drive the native panel
    //! through the normal open/sync/close lifecycle.

    use std::cell::RefCell;
    use std::sync::Arc;

    use glance_core::calendar::CalendarAuthStatus;
    use glance_core::config::AppConfig;
    use glance_core::display::DisplayGeometry;
    use glance_core::machine::{NotchPhase, SurfaceState};
    use glance_core::media_adapter::MediaHelperInfo;
    use glance_core::platform::SettingsTab;
    use glance_core::settings::SettingsModel;
    use glance_design::motion::MotionContext;
    use glance_ui_native::macos::NativeSettingsPanel;
    use objc2::MainThreadMarker;

    struct ProductPanel {
        panel: NativeSettingsPanel,
    }

    thread_local! {
        static PRODUCT_PANEL: RefCell<Option<ProductPanel>> = const { RefCell::new(None) };
    }

    fn build_model(
        config: AppConfig,
        displays: Vec<DisplayGeometry>,
        calendar_auth: CalendarAuthStatus,
        phase: NotchPhase,
        surface: SurfaceState,
        media_helper: MediaHelperInfo,
        tab: SettingsTab,
    ) -> SettingsModel {
        let mut model = SettingsModel::new(config.clone());
        let _ = model.sync_from_notch_with_surface(config, displays, calendar_auth, phase, surface);
        let _ = model.sync_media_helper(media_helper);
        let _ = model.set_visible(true);
        let _ = model.select_tab(tab);
        model
    }

    /// Opens (or refocuses) the native Settings panel through the temporary switch.
    #[allow(clippy::too_many_arguments)]
    pub fn open_panel(
        config: AppConfig,
        displays: Vec<DisplayGeometry>,
        calendar_auth: CalendarAuthStatus,
        phase: NotchPhase,
        surface: SurfaceState,
        media_helper: MediaHelperInfo,
        tab: SettingsTab,
        motion: MotionContext,
        on_close: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<(), String> {
        let mtm = MainThreadMarker::new()
            .ok_or_else(|| String::from("native Settings panel must open on the main thread"))?;
        let model = build_model(
            config.clone(),
            displays.clone(),
            calendar_auth,
            phase,
            surface,
            media_helper.clone(),
            tab,
        );
        let reused = PRODUCT_PANEL.with(|slot| {
            let mut guard = slot.borrow_mut();
            if let Some(panel) = guard.as_mut() {
                if panel.panel.is_closed() {
                    *guard = None;
                    return false;
                }
                let _ = panel.panel.sync(&model, &motion);
                panel.panel.panel().orderFrontRegardless();
                return true;
            }
            false
        });
        if reused {
            return Ok(());
        }
        let on_close_callback: Box<dyn Fn()> = Box::new(move || on_close());
        let panel = NativeSettingsPanel::open_with_close(
            mtm,
            &model,
            &motion,
            None,
            Some(on_close_callback),
        )
        .ok_or_else(|| String::from("native Settings panel creation failed"))?;
        PRODUCT_PANEL.with(|slot| *slot.borrow_mut() = Some(ProductPanel { panel }));
        Ok(())
    }

    /// Synchronizes the open native panel from the running notch machine.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_panel(
        config: AppConfig,
        displays: Vec<DisplayGeometry>,
        calendar_auth: CalendarAuthStatus,
        phase: NotchPhase,
        surface: SurfaceState,
        media_helper: MediaHelperInfo,
        motion: MotionContext,
    ) -> Result<(), String> {
        let existing = PRODUCT_PANEL.with(|slot| slot.borrow_mut().take());
        let Some(mut panel) = existing else {
            return Ok(());
        };
        if panel.panel.is_closed() {
            return Ok(());
        }
        let current = panel.panel.host().active_tab();
        let model = build_model(
            config,
            displays,
            calendar_auth,
            phase,
            surface,
            media_helper,
            current,
        );
        let _ = panel.panel.sync(&model, &motion);
        PRODUCT_PANEL.with(|slot| *slot.borrow_mut() = Some(panel));
        Ok(())
    }

    /// Closes the native panel, firing its close callback once.
    pub fn close_panel() {
        let existing = PRODUCT_PANEL.with(|slot| slot.borrow_mut().take());
        if let Some(panel) = existing {
            let _ = panel.panel.teardown();
        }
    }

    /// Whether the native product panel is open.
    pub fn is_open() -> bool {
        PRODUCT_PANEL.with(|slot| {
            slot.borrow()
                .as_ref()
                .is_some_and(|panel| !panel.panel.is_closed())
        })
    }
}

#[cfg(target_os = "macos")]
pub use product::{close_panel, is_open as native_panel_is_open, open_panel, sync_panel};

/// Whether the temporary harness-only native Settings panel switch is enabled.
#[cfg(target_os = "macos")]
pub fn panel_switch_enabled() -> bool {
    crate::host::current_options().native_settings_panel
}

/// System Reduce Motion state, resolved once per layout event.
#[cfg(target_os = "macos")]
pub fn reduce_motion_enabled() -> bool {
    glance_macos::settings_window::reduce_motion_enabled()
}
