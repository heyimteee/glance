//! Deep host for the native Notch surface.
//!
//! One [`NativeNotchHost`] owns the mounted declarative Notch view, the backend handle table,
//! revision diffing, live compact/media pushes and typed action round-trips. It is independent
//! of AppKit: Linux tests drive it with [`crate::recording::RecordingBackend`], while the macOS
//! panel owns the same host over [`crate::macos::LayerBackend`].

use glance_core::config::CompactPillLayout;
use glance_core::display::NotchDimensions;
use glance_core::machine::{NotchPhase, NotchTab};
use glance_core::platform::PlatformEvent;
use glance_core::ui::{
    A11yTree, InvariantViolation, LiveBindingKey, LiveValue, NOTCH_LIVE_COMPACT_SYNTH,
    NOTCH_LIVE_COMPACT_TIME, NOTCH_LIVE_MEDIA_ELAPSED, NOTCH_LIVE_MEDIA_PROGRESS,
    NOTCH_LIVE_MEDIA_REMAINING, NodeKey, NotchViewInput, PatchList, UiTree, notch_action_to_event,
    notch_view,
};
use glance_design::geometry::Point;
use glance_design::geometry::Size;
use glance_design::motion::MotionContext;

use crate::backend::UiBackend;
use crate::runtime::{CommitReport, SurfaceSession};

#[derive(Clone, Copy, Debug, PartialEq)]
struct ApplySignature {
    revision: u64,
    phase: NotchPhase,
    active_tab: NotchTab,
    compact_pill_layout: CompactPillLayout,
    drop_active: bool,
    drop_zone: Option<glance_core::drop::DropZone>,
    notch_geometry: glance_core::display::NotchGeometry,
}

impl ApplySignature {
    fn from_input(revision: u64, input: &NotchViewInput<'_>) -> Self {
        Self {
            revision,
            phase: input.phase,
            active_tab: input.active_tab,
            compact_pill_layout: input.compact_pill_layout,
            drop_active: input.drop_active,
            drop_zone: input.drop_zone,
            notch_geometry: input.notch_geometry,
        }
    }
}

/// Canvas size for a Notch phase's declarative layout viewport.
pub const fn notch_viewport(phase: NotchPhase) -> Size {
    let (width, height) = match phase {
        NotchPhase::DeepDormant | NotchPhase::WarmDormant => {
            NotchDimensions::warm_dormant_canvas_size()
        }
        NotchPhase::CompactPill => NotchDimensions::compact_pill_canvas_size(),
        NotchPhase::ExpandedNotch => NotchDimensions::overlay_canvas_size(),
    };
    Size::new(width, height)
}

/// Owns the mounted Notch host: backend handles, revision history, live values and invariants.
/// Every render pass checks structural invariants and backend handles.
pub struct NativeNotchHost<B: UiBackend> {
    session: SurfaceSession<B>,
    render_revision: u64,
    last_applied_signature: Option<ApplySignature>,
}

impl<B: UiBackend> NativeNotchHost<B> {
    /// Mounts the declarative Notch view for `input`, lays it out at the phase canvas viewport,
    /// applies the initial patches and verifies invariants plus backend handles.
    pub fn build(backend: B, input: &NotchViewInput<'_>, motion: &MotionContext) -> Self {
        let mut host = Self {
            session: SurfaceSession::new(backend),
            render_revision: 0,
            last_applied_signature: None,
        };
        let report = host.render_input(input, motion);
        debug_assert!(
            report.is_clean(),
            "native notch host build must be clean: {:?}",
            report.violations
        );
        host
    }

    /// Read-only backend access for handle inspection and action injection in tests.
    pub fn backend(&self) -> &B {
        self.session.backend()
    }

    /// Mutable backend access so callers/tests can inject native action events.
    pub fn backend_mut(&mut self) -> &mut B {
        self.session.backend_mut()
    }

    /// The latest laid-out Notch tree, if mounted.
    pub fn last_tree(&self) -> Option<&UiTree> {
        self.session.last_tree()
    }

    /// Number of patches that reached the backend so far.
    pub fn commit_count(&self) -> u64 {
        self.session.commit_count()
    }

    /// Number of live leaf values successfully applied so far.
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

    /// Focus order derived purely from the latest tree's accessibility projection.
    pub fn focus_order(&self) -> Vec<NodeKey> {
        self.session
            .last_tree()
            .map(|tree| tree.a11y().focus_order)
            .unwrap_or_default()
    }

    /// Structural and handle invariants observed on the latest commit/apply.
    pub fn invariants(&self) -> &[InvariantViolation] {
        self.session.last_violations()
    }

    /// Accessibility tree for the latest laid-out Notch view.
    pub fn a11y(&self) -> Option<A11yTree> {
        self.session.a11y()
    }

    /// Applies a view revision with diffed updates.
    ///
    /// Revision `0` is a no-op sentinel and never commits. Repeating the last applied revision
    /// with the same view inputs is also a no-op and commits nothing.
    pub fn apply(
        &mut self,
        revision: u64,
        input: &NotchViewInput<'_>,
        motion: &MotionContext,
    ) -> CommitReport {
        if revision == 0 {
            return self.noop_report(revision);
        }
        let signature = ApplySignature::from_input(revision, input);
        if self.last_applied_signature == Some(signature) {
            return self.noop_report(revision);
        }
        self.last_applied_signature = Some(signature);
        self.render_input(input, motion)
    }

    /// Pushes compact-pill time text and synth bars through live leaves only.
    ///
    /// No view is rebuilt, no tree is laid out or diffed and no commit is bumped. Returns the
    /// number of live leaf values the backend accepted.
    pub fn push_compact_live(&mut self, time_text: &str, synth_bars: [f32; 3]) -> usize {
        let mut applied = 0usize;
        if self.push_live(
            NOTCH_LIVE_COMPACT_TIME,
            LiveValue::Text(time_text.to_owned()),
        ) {
            applied += 1;
        }
        if self.push_live(NOTCH_LIVE_COMPACT_SYNTH, LiveValue::SynthBars(synth_bars)) {
            applied += 1;
        }
        applied
    }

    /// Pushes expanded media elapsed/remaining text and progress through live leaves only.
    ///
    /// No view is rebuilt, no tree is laid out or diffed and no commit is bumped. Returns the
    /// number of live leaf values the backend accepted.
    pub fn push_media_live(&mut self, elapsed: &str, remaining: &str, progress: f32) -> usize {
        let mut applied = 0usize;
        if self.push_live(
            NOTCH_LIVE_MEDIA_ELAPSED,
            LiveValue::Text(elapsed.to_owned()),
        ) {
            applied += 1;
        }
        if self.push_live(
            NOTCH_LIVE_MEDIA_REMAINING,
            LiveValue::Text(remaining.to_owned()),
        ) {
            applied += 1;
        }
        if self.push_live(NOTCH_LIVE_MEDIA_PROGRESS, LiveValue::Progress(progress)) {
            applied += 1;
        }
        applied
    }

    /// Delegates point hit-testing to the laid-out tree's exact silhouette shape.
    pub fn hit_test(&self, point: Point) -> Option<&NodeKey> {
        self.session.hit_test(point)
    }

    /// Drains typed backend actions and maps them to core [`PlatformEvent`]s.
    pub fn drain_events(&mut self) -> Vec<PlatformEvent> {
        self.session
            .drain_actions()
            .iter()
            .filter_map(notch_action_to_event)
            .collect()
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

    fn render_input(&mut self, input: &NotchViewInput<'_>, motion: &MotionContext) -> CommitReport {
        self.render_revision = self.render_revision.wrapping_add(1).max(1);
        let view = notch_view(input, motion);
        let viewport = notch_viewport(input.phase);
        self.session
            .render(self.render_revision, viewport, view, motion, None)
    }

    fn push_live(&mut self, binding: &str, value: LiveValue) -> bool {
        self.session.push_live(&LiveBindingKey::new(binding), value)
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
