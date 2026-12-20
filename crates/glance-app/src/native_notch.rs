//! Rune-free product controller for the native Notch surface.
//!
//! One [`NativeNotchController`] wraps the deep [`NativeNotchHost`] over any [`UiBackend`].
//! It owns no Metal device and no pointer poll timer: rendering is a keyed diff, live updates
//! go straight to binding leaves, and hit-testing is an on-demand pure tree query.

use glance_core::clock::CoreTime;
use glance_core::effect::Effects;
use glance_core::machine::NotchMachine;
use glance_core::platform::PlatformCommand;
use glance_core::ui::{A11yTree, InvariantViolation, NodeKey, NotchViewInput, UiTree};
use glance_design::geometry::Point;
use glance_design::motion::MotionContext;
use glance_ui_native::backend::UiBackend;
use glance_ui_native::notch_host::NativeNotchHost;
use glance_ui_native::runtime::CommitReport;

/// Product controller for the native Notch surface over any [`UiBackend`].
pub struct NativeNotchController<B: UiBackend> {
    host: NativeNotchHost<B>,
}

impl<B: UiBackend> NativeNotchController<B> {
    /// Mounts the declarative Notch view for `machine` into `backend` and verifies invariants.
    pub fn open(backend: B, machine: &NotchMachine, motion: &MotionContext) -> Self {
        let input = NotchViewInput::from_machine(machine);
        Self {
            host: NativeNotchHost::build(backend, &input, motion),
        }
    }

    /// Applies a machine revision to the mounted Notch view with diffed updates.
    pub fn sync(
        &mut self,
        revision: u64,
        machine: &NotchMachine,
        motion: &MotionContext,
    ) -> CommitReport {
        let input = NotchViewInput::from_machine(machine);
        self.host.apply(revision, &input, motion)
    }

    /// Pushes compact-pill time text and synth bars through live leaves only.
    pub fn tick_compact_live(&mut self, time_text: &str, synth_bars: [f32; 3]) -> usize {
        self.host.push_compact_live(time_text, synth_bars)
    }

    /// Pushes expanded-media elapsed/remaining text and progress through live leaves only.
    pub fn tick_media_live(&mut self, elapsed: &str, remaining: &str, progress: f32) -> usize {
        self.host.push_media_live(elapsed, remaining, progress)
    }

    /// Delegates point hit-testing to the laid-out tree's exact concave silhouette.
    pub fn hit_test(&self, point: Point) -> Option<&NodeKey> {
        self.host.hit_test(point)
    }

    /// Drains native backend actions, maps them to core events, dispatches each through
    /// `machine`, and returns the aggregated platform effects.
    pub fn poll_and_dispatch(&mut self, machine: &mut NotchMachine) -> Effects<PlatformCommand> {
        let mut effects = Effects::none();
        for event in self.host.drain_events() {
            effects.extend(machine.step(event, CoreTime::ZERO));
        }
        effects
    }

    /// Accessibility tree for the latest laid-out Notch view.
    pub fn a11y(&self) -> Option<A11yTree> {
        self.host.a11y()
    }

    /// Structural and handle invariants observed on the latest commit/apply.
    pub fn invariants(&self) -> &[InvariantViolation] {
        self.host.invariants()
    }

    /// Tears down every backend handle and live leaf, returning both post-teardown counts.
    pub fn teardown(self) -> (usize, usize) {
        self.host.teardown()
    }

    /// Read-only backend access for handle inspection and action injection.
    pub fn backend(&self) -> &B {
        self.host.backend()
    }

    /// Mutable backend access so callers/tests can inject native action events.
    pub fn backend_mut(&mut self) -> &mut B {
        self.host.backend_mut()
    }

    /// The latest laid-out Notch tree, if mounted.
    pub fn last_tree(&self) -> Option<&UiTree> {
        self.host.last_tree()
    }

    /// Focus order derived purely from the latest tree's accessibility projection.
    pub fn focus_order(&self) -> Vec<NodeKey> {
        self.host.focus_order()
    }

    /// Number of patches that reached the backend so far.
    pub fn commit_count(&self) -> u64 {
        self.host.commit_count()
    }

    /// Number of live leaf values successfully applied so far.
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
}

#[cfg(target_os = "macos")]
impl NativeNotchController<glance_ui_native::macos::LayerBackend> {
    /// Builds a controller over the real Core Animation layer backend.
    pub fn new_native(machine: &NotchMachine, motion: &MotionContext) -> Self {
        Self::open(
            glance_ui_native::macos::LayerBackend::new(),
            machine,
            motion,
        )
    }
}

/// Opens the native non-activating Notch panel, if the main thread and viewport are valid.
#[cfg(target_os = "macos")]
pub fn open_native_notch_panel(
    mtm: objc2::MainThreadMarker,
    machine: &NotchMachine,
    motion: &MotionContext,
    shadow_level: Option<i32>,
) -> Option<glance_ui_native::macos::NativeNotchPanel> {
    let input = NotchViewInput::from_machine(machine);
    glance_ui_native::macos::NativeNotchPanel::new(mtm, &input, motion, shadow_level)
}
