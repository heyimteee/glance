//! Deep host for the native Settings surface.
//!
//! One [`NativeSettingsHost`] owns the mounted Settings window view, the backend handle table,
//! revision diffing, live-memory pushes and typed action round-trips. It is independent of
//! AppKit: Linux tests drive it with [`crate::recording::RecordingBackend`], while the macOS
//! panel owns the same host over [`crate::macos::AppKitBackend`].

use glance_core::platform::SettingsTab;
use glance_core::settings::{MemoryPresentation, SettingsModel, SubsystemTone};
use glance_core::settings_registry::SettingId;
use glance_core::ui::{
    InvariantViolation, LiveBindingKey, LiveValue, MEMORY_FOOTPRINT_BINDING,
    MEMORY_GRAPHICS_BINDING, MEMORY_RSS_BINDING, NodeKey, PatchList, SettingsCheckReason,
    SettingsDiagnostics, UiActionEvent, UiTree, general_setting_ids, media_setting_ids,
    memory_setting_ids, settings_apply_action, settings_window_view_for_viewport,
};
use glance_design::geometry::Size;
use glance_design::motion::MotionContext;

use crate::backend::UiBackend;
use crate::runtime::{CommitReport, SurfaceSession};

/// Owns the mounted Settings host: active tab, backend handles, revision history, live values
/// and invariants. Every render pass checks structural invariants and backend handles.
pub struct NativeSettingsHost<B: UiBackend> {
    session: SurfaceSession<B>,
    active_tab: SettingsTab,
    viewport: Size,
    render_revision: u64,
    switch_count: u64,
    last_applied_revision: Option<u64>,
    last_applied_tab: Option<SettingsTab>,
    last_applied_viewport: Option<Size>,
    check_count: u64,
    last_check_reason: Option<SettingsCheckReason>,
    diagnostics: SettingsDiagnostics,
}

impl<B: UiBackend> NativeSettingsHost<B> {
    /// Mounts the model's active tab through [`settings_window_view`], lays it out at
    /// `viewport`, applies the initial patches, and verifies invariants plus backend handles.
    pub fn build(
        backend: B,
        viewport: Size,
        model: &SettingsModel,
        motion: &MotionContext,
    ) -> Self {
        let mut host = Self {
            session: SurfaceSession::new(backend),
            active_tab: model.active_tab(),
            viewport,
            render_revision: 0,
            switch_count: 0,
            last_applied_revision: None,
            last_applied_tab: None,
            last_applied_viewport: None,
            check_count: 0,
            last_check_reason: None,
            diagnostics: SettingsDiagnostics::new(),
        };
        host.render_active_tab(SettingsCheckReason::Build, model, motion);
        host.last_applied_tab = Some(host.active_tab);
        host.last_applied_viewport = Some(host.viewport);
        host
    }

    /// The currently mounted Settings tab.
    pub const fn active_tab(&self) -> SettingsTab {
        self.active_tab
    }

    /// The host's current viewport size.
    pub const fn viewport(&self) -> Size {
        self.viewport
    }

    /// Number of layout + invariants checks run so far (build, switch, revision, resize,
    /// appearance change and first frame).
    pub const fn check_count(&self) -> u64 {
        self.check_count
    }

    /// Reason for the most recent layout + invariants check.
    pub const fn last_check_reason(&self) -> Option<SettingsCheckReason> {
        self.last_check_reason
    }

    /// Read-only backend access for handle inspection and action injection in tests.
    pub fn backend(&self) -> &B {
        self.session.backend()
    }

    /// Mutable backend access so callers/tests can inject native action events.
    pub fn backend_mut(&mut self) -> &mut B {
        self.session.backend_mut()
    }

    /// Number of patches that reached the backend so far.
    pub fn commit_count(&self) -> u64 {
        self.session.commit_count()
    }

    /// Number of clean tab switches performed through [`Self::select`].
    pub const fn switch_count(&self) -> u64 {
        self.switch_count
    }

    /// Number of live leaf values successfully applied through [`Self::push_live_memory`].
    pub fn live_update_count(&self) -> u64 {
        self.session.live_update_count()
    }

    /// Backend handle count for the currently mounted tree.
    pub fn handle_count(&self) -> usize {
        self.session.handle_count()
    }

    /// Backend live-leaf handle count for the currently mounted tree.
    pub fn live_handle_count(&self) -> usize {
        self.session.live_handle_count()
    }

    /// The latest laid-out tree, if mounted.
    pub fn last_tree(&self) -> Option<&UiTree> {
        self.session.last_tree()
    }

    /// Focus order derived purely from the latest tree's accessibility projection.
    pub fn focus_order(&self) -> Vec<NodeKey> {
        self.session
            .last_tree()
            .map(|tree| tree.a11y().focus_order)
            .unwrap_or_default()
    }

    /// Structural and handle invariants observed on the latest commit/switch/apply.
    pub fn invariants(&self) -> &[InvariantViolation] {
        self.session.last_violations()
    }

    /// Applies a model revision to the active tab with diffed updates.
    ///
    /// Revision `0` is a no-op sentinel and never commits. Repeating the last applied revision
    /// with the same tab and viewport is also a no-op and commits nothing.
    pub fn apply(
        &mut self,
        revision: u64,
        model: &SettingsModel,
        motion: &MotionContext,
    ) -> CommitReport {
        if revision == 0 {
            return self.noop_report(revision);
        }
        if self.last_applied_revision == Some(revision)
            && self.last_applied_tab == Some(self.active_tab)
            && self.last_applied_viewport == Some(self.viewport)
        {
            return self.noop_report(revision);
        }
        self.last_applied_revision = Some(revision);
        self.last_applied_tab = Some(self.active_tab);
        self.last_applied_viewport = Some(self.viewport);
        self.render_active_tab(SettingsCheckReason::Revision, model, motion)
    }

    /// Switches the mounted tab cleanly, increments the switch counter and verifies zero
    /// orphan handles and zero invariant violations.
    pub fn select(
        &mut self,
        tab: SettingsTab,
        model: &SettingsModel,
        motion: &MotionContext,
    ) -> CommitReport {
        self.active_tab = tab;
        self.switch_count = self.switch_count.wrapping_add(1);
        self.last_applied_revision = None;
        self.last_applied_tab = Some(tab);
        self.last_applied_viewport = Some(self.viewport);
        self.render_active_tab(SettingsCheckReason::Switch, model, motion)
    }

    /// Resizes the mounted viewport and relayouts through Taffy only: existing handles receive
    /// frame patches, and invariants/page completeness run again for the new geometry.
    pub fn resize(
        &mut self,
        viewport: Size,
        model: &SettingsModel,
        motion: &MotionContext,
    ) -> CommitReport {
        if !viewport.width.is_finite()
            || !viewport.height.is_finite()
            || viewport.width <= 0.0
            || viewport.height <= 0.0
        {
            return self.noop_report(self.last_applied_revision.unwrap_or(0));
        }
        self.viewport = viewport;
        self.last_applied_viewport = Some(viewport);
        self.render_active_tab(SettingsCheckReason::Resize, model, motion)
    }

    /// Re-renders the active tab after a system appearance change and re-runs invariants.
    pub fn appearance_changed(
        &mut self,
        model: &SettingsModel,
        motion: &MotionContext,
    ) -> CommitReport {
        self.render_active_tab(SettingsCheckReason::Appearance, model, motion)
    }

    /// Runs the first-frame layout + invariants check once the panel has ordered its view.
    pub fn first_frame(&mut self, model: &SettingsModel, motion: &MotionContext) -> CommitReport {
        self.render_active_tab(SettingsCheckReason::FirstFrame, model, motion)
    }

    /// Pushes one live value through a `LiveBinding` leaf without rebuilding, laying out or
    /// diffing the view.
    pub fn push_live_value(&mut self, binding: &LiveBindingKey, value: LiveValue) -> bool {
        self.session.push_live(binding, value)
    }

    /// Pushes live memory strings through `LiveBinding` leaves only.
    ///
    /// No view is rebuilt, no tree is laid out or diffed and no commit is bumped. Returns the
    /// number of live leaf values the backend accepted. Pushes are ignored outside the Memory
    /// & Performance tab, where those leaves are not mounted.
    pub fn push_live_memory(&mut self, presentation: &MemoryPresentation) -> usize {
        if self.active_tab != SettingsTab::MemoryAndPerformance {
            return 0;
        }
        let mut applied = 0usize;
        if self.push_live_text(MEMORY_FOOTPRINT_BINDING, &presentation.footprint_label) {
            applied += 1;
        }
        if let Some(row) = presentation
            .subsystems
            .iter()
            .find(|row| row.tone == SubsystemTone::Gpu)
            && self.push_live_text(MEMORY_GRAPHICS_BINDING, &row.value)
        {
            applied += 1;
        }
        if self.push_live_text(MEMORY_RSS_BINDING, &presentation.resident_rss_label) {
            applied += 1;
        }
        applied
    }

    /// Drains typed backend actions and applies each recognized Settings action to `model`.
    /// Returns only the events recognized and applied by [`settings_apply_action`].
    pub fn drain_and_apply_actions(&mut self, model: &mut SettingsModel) -> Vec<UiActionEvent> {
        let drained = self.session.drain_actions();
        let mut applied = Vec::with_capacity(drained.len());
        for event in drained {
            if settings_apply_action(model, &event) {
                applied.push(event);
            }
        }
        applied
    }

    /// Tears down every backend handle and live leaf, returning
    /// `(backend_handle_count, backend_live_handle_count)` after teardown (both `0`).
    pub fn teardown(mut self) -> (usize, usize) {
        self.session.teardown();
        (
            self.session.handle_count(),
            self.session.live_handle_count(),
        )
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn teardown_handles(&mut self) {
        self.session.teardown();
    }

    fn render_active_tab(
        &mut self,
        reason: SettingsCheckReason,
        model: &SettingsModel,
        motion: &MotionContext,
    ) -> CommitReport {
        self.render_revision = self.render_revision.wrapping_add(1).max(1);
        let expected = expected_setting_ids(self.active_tab);
        let view = settings_window_view_for_viewport(self.active_tab, model, motion, self.viewport);
        let report = self.session.render(
            self.render_revision,
            self.viewport,
            view,
            motion,
            Some(&expected),
        );
        self.check_count = self.check_count.wrapping_add(1);
        self.last_check_reason = Some(reason);
        // One bounded diagnostic event per distinct violation set; the report still carries
        // every violation to the caller so harness runs fail on any of them.
        let _ = self.diagnostics.note(reason.label(), &report.violations);
        report
    }

    fn push_live_text(&mut self, binding: &str, text: &str) -> bool {
        self.session.push_live(
            &LiveBindingKey::new(binding),
            LiveValue::Text(text.to_owned()),
        )
    }

    fn noop_report(&self, revision: u64) -> CommitReport {
        CommitReport {
            revision,
            patches: PatchList::new(),
            committed: false,
            violations: self.invariants().to_vec(),
            backend_error: None,
            handle_count: self.handle_count(),
            live_handle_count: self.live_handle_count(),
        }
    }
}

fn expected_setting_ids(tab: SettingsTab) -> Vec<SettingId> {
    match tab {
        SettingsTab::General => general_setting_ids(),
        SettingsTab::MediaAndCalendar => media_setting_ids(),
        SettingsTab::MemoryAndPerformance => memory_setting_ids(),
    }
}
