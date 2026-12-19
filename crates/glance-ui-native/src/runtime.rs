//! Single event-driven surface session owning layout, reconciliation and one native backend.

use glance_core::settings_registry::SettingId;
use glance_core::ui::{
    A11yTree, InvariantViolation, LayoutEngine, LiveBindingKey, LiveValue, NodeKey, PatchList,
    Reconciler, UiActionEvent, UiTree, View, check_invariants,
};
use glance_design::geometry::{Point, Size};
use glance_design::motion::MotionContext;

use crate::backend::{BackendError, UiBackend};

/// Result of one `render` call.
#[derive(Clone, Debug)]
pub struct CommitReport {
    pub revision: u64,
    pub patches: PatchList,
    pub committed: bool,
    pub violations: Vec<InvariantViolation>,
    pub backend_error: Option<BackendError>,
    pub handle_count: usize,
    pub live_handle_count: usize,
}

impl CommitReport {
    pub fn patch_count(&self) -> usize {
        self.patches.len()
    }

    pub fn is_clean(&self) -> bool {
        self.violations.is_empty() && self.backend_error.is_none()
    }
}

/// One surface's event-driven session: layout only on view revisions, live values straight to
/// the backend without view, layout, diff or commit work.
pub struct SurfaceSession<B: UiBackend> {
    backend: B,
    layout: LayoutEngine,
    last_tree: Option<UiTree>,
    last_viewport: Option<Size>,
    commit_count: u64,
    live_update_count: u64,
    last_violations: Vec<InvariantViolation>,
}

impl<B: UiBackend> SurfaceSession<B> {
    pub fn new(backend: B) -> Self {
        Self::with_layout_engine(backend, LayoutEngine::new())
    }

    pub fn with_layout_engine(backend: B, layout: LayoutEngine) -> Self {
        Self {
            backend,
            layout,
            last_tree: None,
            last_viewport: None,
            commit_count: 0,
            live_update_count: 0,
            last_violations: Vec::new(),
        }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn into_backend(self) -> B {
        self.backend
    }

    pub fn last_tree(&self) -> Option<&UiTree> {
        self.last_tree.as_ref()
    }

    pub fn last_violations(&self) -> &[InvariantViolation] {
        &self.last_violations
    }

    pub fn commit_count(&self) -> u64 {
        self.commit_count
    }

    pub fn live_update_count(&self) -> u64 {
        self.live_update_count
    }

    pub fn handle_count(&self) -> usize {
        self.backend.handle_count()
    }

    pub fn live_handle_count(&self) -> usize {
        self.backend.live_handle_count()
    }

    pub fn render(
        &mut self,
        revision: u64,
        viewport: Size,
        view: View,
        motion: &MotionContext,
        expected_settings: Option<&[SettingId]>,
    ) -> CommitReport {
        if self
            .last_tree
            .as_ref()
            .is_some_and(|tree| tree.revision == revision)
            && self.last_viewport == Some(viewport)
        {
            return CommitReport {
                revision,
                patches: PatchList::new(),
                committed: false,
                violations: self.last_violations.clone(),
                backend_error: None,
                handle_count: self.backend.handle_count(),
                live_handle_count: self.backend.live_handle_count(),
            };
        }

        let tree = self.layout.layout(&view, viewport, revision);
        let mut violations = check_invariants(&tree, motion, expected_settings);
        let patches = Reconciler::diff(self.last_tree.as_ref(), &tree, motion);
        let mut backend_error = None;
        let mut committed = false;
        if !patches.is_empty() {
            match self.backend.apply(&patches) {
                Ok(()) => {
                    self.commit_count += 1;
                    committed = true;
                }
                Err(error) => backend_error = Some(error),
            }
        }
        violations.extend(self.backend.verify_handles(&tree));
        self.last_tree = Some(tree);
        self.last_viewport = Some(viewport);
        self.last_violations = violations.clone();

        CommitReport {
            revision,
            patches,
            committed,
            violations,
            backend_error,
            handle_count: self.backend.handle_count(),
            live_handle_count: self.backend.live_handle_count(),
        }
    }

    pub fn push_live(&mut self, binding: &LiveBindingKey, value: LiveValue) -> bool {
        if !value.is_finite() {
            return false;
        }
        match self.backend.apply_live(binding, &value) {
            Ok(true) => {
                self.live_update_count += 1;
                true
            }
            Ok(false) | Err(_) => false,
        }
    }

    pub fn hit_test(&self, point: Point) -> Option<&NodeKey> {
        self.last_tree
            .as_ref()
            .and_then(|tree| tree.hit_test(point))
    }

    pub fn a11y(&self) -> Option<A11yTree> {
        self.last_tree.as_ref().map(UiTree::a11y)
    }

    /// Drains typed action events emitted by the backend since the previous drain.
    pub fn drain_actions(&mut self) -> Vec<UiActionEvent> {
        self.backend.drain_actions()
    }

    pub fn teardown(&mut self) {
        self.backend.teardown();
        self.last_tree = None;
        self.last_viewport = None;
        self.last_violations.clear();
    }
}
