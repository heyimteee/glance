//! Pure pointer-presence reducer shared by the native input hub and `PassiveEdgeTracker`.
//!
//! One [`PresenceState`] owns the pointer-presence facts (`inside`, `drag_inside`,
//! `content_drag_active`, `drag_baseline`) and the active [`ShapeSet`]. Native AppKit
//! monitors translate `NSEvent`s into [`PresenceEvent`]s; the reducer emits only genuine
//! boundary crossings as [`PresenceSignal`]s.

use crate::display::Rect;

/// Upward tolerance (pt) above a shape's top edge so AppKit sub-pixel top-edge cursor
/// clamping (`NSEvent::mouseLocation().y >= primary_height`) never misses entry.
pub const TOP_EDGE_TOLERANCE: f32 = 1.0;

/// Active pointer target shapes from the notch shell.
///
/// `wake`/`leave` are the top-edge entry/hysteresis bands; `focus`, when present, is the
/// exact visible compact-pill shape and overrides the notch band for containment.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ShapeSet {
    pub wake: Option<Rect>,
    pub leave: Option<Rect>,
    pub focus: Option<Rect>,
}

/// Inputs consumed by [`PresenceState::step`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PresenceEvent {
    /// Pointer moved to top-down screen points `(x, y)`.
    Moved { x: f32, y: f32 },
    /// Left mouse button went down; snapshots the drag pasteboard baseline.
    LeftMouseDown { drag_change_count: isize },
    /// Left mouse button dragged to `(x, y)` with the current pasteboard change count and
    /// whether the pasteboard holds a supported content-drag type.
    LeftMouseDragged {
        x: f32,
        y: f32,
        drag_change_count: isize,
        has_valid_drag_types: bool,
    },
    /// Left mouse button released; resets drag tracking.
    LeftMouseUp,
    /// Active shapes changed. `focus` is updated only when `Some`, so an unrelated display
    /// update that omits focus never silently erases the compact-pill shape.
    ShapesChanged(ShapeSet),
}

/// Boundary-crossing signal emitted by a presence transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresenceSignal {
    None,
    Entered,
    Left,
    DragEntered,
    DragLeft,
}

/// Single-owner inventory for pointer-presence state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresenceInventory {
    pub state_machines: usize,
    pub inside_copies: usize,
    pub drag_inside_copies: usize,
    pub content_drag_active_copies: usize,
    pub drag_baseline_copies: usize,
    pub shapes_copies: usize,
}

/// Sole owner of pointer-presence state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PresenceState {
    inside: bool,
    drag_inside: bool,
    content_drag_active: bool,
    drag_baseline: Option<isize>,
    shapes: ShapeSet,
}

impl PresenceState {
    pub const fn new() -> Self {
        Self {
            inside: false,
            drag_inside: false,
            content_drag_active: false,
            drag_baseline: None,
            shapes: ShapeSet {
                wake: None,
                leave: None,
                focus: None,
            },
        }
    }

    /// Current active shapes.
    pub const fn shapes(&self) -> ShapeSet {
        self.shapes
    }

    /// Whether the pointer is currently inside the active wake/focus shape.
    pub const fn inside(&self) -> bool {
        self.inside
    }

    /// Whether a content drag is currently inside the active shape.
    pub const fn drag_inside(&self) -> bool {
        self.drag_inside
    }

    /// Whether the current mouse-down has been recognised as a content drag.
    pub const fn content_drag_active(&self) -> bool {
        self.content_drag_active
    }

    /// Pasteboard change count snapshotted at the last `LeftMouseDown` (or rejected drag).
    pub const fn drag_baseline(&self) -> Option<isize> {
        self.drag_baseline
    }

    /// Explicitly replaces or clears the focus shape without touching wake/leave or `inside`.
    ///
    /// `ShapesChanged` preserves a previously-set focus when its `focus` is `None`; callers
    /// that intend to clear the pill shape (leaving `CompactPill`, retargeting) use this.
    pub fn set_focus(&mut self, focus: Option<Rect>) {
        self.shapes.focus = focus;
    }

    /// Reports whether a drag event must evaluate the pasteboard's supported content types.
    ///
    /// Adapters call this before constructing [`PresenceEvent::LeftMouseDragged`] so the
    /// pasteboard is queried at most once per drag session, strictly after the change count
    /// moves past the `LeftMouseDown` baseline.
    pub const fn should_query_drag_types(&self, drag_change_count: isize) -> bool {
        if self.content_drag_active {
            return false;
        }
        match self.drag_baseline {
            Some(baseline) => drag_change_count != baseline,
            None => false,
        }
    }

    /// Synchronises initial pointer state from top-down coordinates when a monitor arms.
    ///
    /// Also clears drag tracking; returns whether the pointer is already inside.
    pub fn sync_initial_pointer(&mut self, x: f32, y: f32) -> bool {
        self.inside = self.contains_point(x, y, false);
        self.drag_baseline = None;
        self.content_drag_active = false;
        self.drag_inside = false;
        self.inside
    }

    /// Re-evaluates the pointer against the current shapes without resetting an in-flight
    /// drag; returns whether the pointer is inside.
    pub fn sync_pointer(&mut self, x: f32, y: f32) -> bool {
        self.inside = self.contains_point(x, y, false);
        self.inside
    }

    /// Re-evaluates the pointer after a focus-shape change as a fresh entry check.
    ///
    /// Returns `Entered` when the pointer is inside the new shape even though it was already
    /// parked there (a click without prior movement must still reach the notch).
    pub fn recheck_pointer(&mut self, x: f32, y: f32) -> PresenceSignal {
        self.inside = false;
        self.step(PresenceEvent::Moved { x, y })
    }

    /// Applies one input event and returns the single boundary crossing it caused, if any.
    pub fn step(&mut self, event: PresenceEvent) -> PresenceSignal {
        match event {
            PresenceEvent::Moved { x, y } => {
                let inside = self.contains_point(x, y, self.inside);
                if inside == self.inside {
                    return PresenceSignal::None;
                }
                self.inside = inside;
                if inside {
                    PresenceSignal::Entered
                } else {
                    PresenceSignal::Left
                }
            }
            PresenceEvent::LeftMouseDown { drag_change_count } => {
                self.drag_baseline = Some(drag_change_count);
                self.content_drag_active = false;
                self.drag_inside = false;
                PresenceSignal::None
            }
            PresenceEvent::LeftMouseDragged {
                x,
                y,
                drag_change_count,
                has_valid_drag_types,
            } => {
                if !self.content_drag_active {
                    let Some(baseline) = self.drag_baseline else {
                        return PresenceSignal::None;
                    };
                    if drag_change_count == baseline {
                        return PresenceSignal::None;
                    }
                    if has_valid_drag_types {
                        self.content_drag_active = true;
                    } else {
                        // Unsupported drag payload for this drag session; avoid re-querying
                        // until mouse-up.
                        self.drag_baseline = Some(drag_change_count);
                        return PresenceSignal::None;
                    }
                }

                let inside = self.contains_point(x, y, self.drag_inside);
                if inside == self.drag_inside {
                    return PresenceSignal::None;
                }
                self.drag_inside = inside;
                if inside {
                    PresenceSignal::DragEntered
                } else {
                    PresenceSignal::DragLeft
                }
            }
            PresenceEvent::LeftMouseUp => {
                self.drag_baseline = None;
                self.content_drag_active = false;
                if self.drag_inside {
                    self.drag_inside = false;
                    PresenceSignal::DragLeft
                } else {
                    PresenceSignal::None
                }
            }
            PresenceEvent::ShapesChanged(next) => {
                let wake_changed = next.wake != self.shapes.wake || next.leave != self.shapes.leave;
                self.shapes.wake = next.wake;
                self.shapes.leave = next.leave;
                // Preserve the compact-pill focus unless the caller explicitly supplies a
                // new rect (or calls `set_focus(None)`), so unrelated screen notifications
                // can never silently wipe it.
                if let Some(focus) = next.focus {
                    self.shapes.focus = Some(focus);
                }
                if wake_changed {
                    // A genuinely retargeted display invalidates the old pointer/drag state
                    // silently, matching PassiveEdgeTracker's retarget semantics.
                    self.inside = false;
                    self.drag_inside = false;
                }
                PresenceSignal::None
            }
        }
    }

    /// Single-copy ownership inventory (always one copy of each presence fact).
    pub const fn inventory(&self) -> PresenceInventory {
        PresenceInventory {
            state_machines: 1,
            inside_copies: 1,
            drag_inside_copies: 1,
            content_drag_active_copies: 1,
            drag_baseline_copies: 1,
            shapes_copies: 1,
        }
    }

    fn contains_point(&self, x: f32, y: f32, already_inside: bool) -> bool {
        let rect = if let Some(focus) = self.shapes.focus {
            let extra = if already_inside { 4.0 } else { 2.0 };
            Some(Rect::new(
                focus.x - extra,
                focus.y,
                focus.width + 2.0 * extra,
                focus.height + extra,
            ))
        } else if already_inside {
            self.shapes.leave
        } else {
            self.shapes.wake
        };
        let Some(rect) = rect else {
            return false;
        };
        x >= rect.x
            && x < rect.x + rect.width
            && y >= rect.y - TOP_EDGE_TOLERANCE
            && y < rect.y + rect.height
    }
}
