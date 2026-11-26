//! Shared File Shelf / AirDrop drop geometry and the single pointer-driven drop state.
//!
//! Rendering (Rune) and native hit-testing (AppKit `NSDraggingDestination`) both consume
//! [`DropLayout`], so the drawn zones and the routed zones cannot drift apart. [`DropState`]
//! holds the only drop truth: whether a drag is over the notch and which explicit zone (if any)
//! is under the pointer. Entering the notch alone never highlights a zone.

use crate::display::{NotchDimensions, Rect};

/// Explicit drop destination under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DropZone {
    Shelf,
    AirDrop,
}

/// Result of mapping one pointer position onto the shared drop layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DropTarget {
    /// `true` while a file drag is over the notch shell (drop-ready).
    pub active: bool,
    /// Explicit zone under the pointer; `None` means the neutral drop-ready shell.
    pub zone: Option<DropZone>,
}

impl DropTarget {
    pub const fn zone(zone: DropZone) -> Self {
        Self {
            active: true,
            zone: Some(zone),
        }
    }
}

/// Expanded-notch drop geometry in overlay-canvas top-down logical points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DropLayout {
    /// The full overlay canvas (`680 × 220`).
    pub canvas: Rect,
    /// The visible expanded shell (`640 × 190`, centered at the top edge).
    pub shell: Rect,
    /// Padding-inset content row below the notch header.
    pub content: Rect,
    /// AirDrop action in the Shelf's top action row.
    pub airdrop: Rect,
    /// The full-width File Shelf list below the action row.
    pub shelf: Rect,
}

impl DropLayout {
    /// Width of the compact AirDrop action in the top action row.
    pub const AIRDROP_WIDTH: f32 = 120.0;
    /// Horizontal padding inside the shell core.
    pub const CONTENT_PADDING: f32 = 18.0;
    /// Top padding of the expanded shell body.
    pub const INNER_TOP_PADDING: f32 = 14.0;
    /// Bottom padding of the expanded shell body.
    pub const INNER_BOTTOM_PADDING: f32 = 16.0;
    /// Fixed header row height shared by the UI and the drop layout.
    pub const HEADER_HEIGHT: f32 = 24.0;
    /// Vertical gap between header, hairline, and content.
    pub const INNER_GAP: f32 = 5.0;
    /// Height of the header/content rule.
    pub const HAIRLINE_HEIGHT: f32 = 1.0;
    /// Height of the Shelf's top action row.
    pub const SHELF_ACTION_HEIGHT: f32 = 22.0;
    /// Vertical gap between the Shelf action row and its list.
    pub const SHELF_ACTION_GAP: f32 = 6.0;

    /// Top of the content row relative to the shell top.
    pub const CONTENT_TOP: f32 = Self::INNER_TOP_PADDING
        + Self::HEADER_HEIGHT
        + Self::INNER_GAP
        + Self::HAIRLINE_HEIGHT
        + Self::INNER_GAP;

    /// Const-constructible standard layout used by both the core and Rune.
    pub const fn standard() -> Self {
        let canvas = Rect::new(
            0.0,
            0.0,
            NotchDimensions::OVERLAY_CANVAS_WIDTH,
            NotchDimensions::OVERLAY_CANVAS_HEIGHT,
        );
        let dims = NotchDimensions::expanded();
        let shell_width = dims.total_width();
        let shell_x = (canvas.width - shell_width) * 0.5;
        let core_x = shell_x + dims.top_corner_radius;
        let content_x = core_x + Self::CONTENT_PADDING;
        let content_width = dims.core_width - 2.0 * Self::CONTENT_PADDING;
        let content_height = dims.height - Self::CONTENT_TOP - Self::INNER_BOTTOM_PADDING;
        let content = Rect::new(content_x, Self::CONTENT_TOP, content_width, content_height);
        // The action is laid out at the right edge of the Shelf header, so the hit target must
        // follow the rendered slot rather than the old left-aligned action rect.
        let airdrop = Rect::new(
            content_x + content_width - Self::AIRDROP_WIDTH,
            Self::CONTENT_TOP,
            Self::AIRDROP_WIDTH,
            Self::SHELF_ACTION_HEIGHT,
        );
        let shelf_y = Self::CONTENT_TOP + Self::SHELF_ACTION_HEIGHT + Self::SHELF_ACTION_GAP;
        let shelf = Rect::new(
            content_x,
            shelf_y,
            content_width,
            (content_height - Self::SHELF_ACTION_HEIGHT - Self::SHELF_ACTION_GAP).max(0.0),
        );
        Self {
            canvas,
            shell: Rect::new(shell_x, 0.0, shell_width, dims.height),
            content,
            airdrop,
            shelf,
        }
    }

    /// Maps one overlay-canvas point (top-down logical points) to its drop target.
    ///
    /// Explicit zones win; the rest of the shell is a neutral drop-ready surface. Anything
    /// outside the shell is not a drop destination at all.
    pub fn target_at(&self, x: f32, y: f32) -> DropTarget {
        if self.airdrop.contains(x, y) {
            return DropTarget::zone(DropZone::AirDrop);
        }
        if self.shelf.contains(x, y) {
            return DropTarget::zone(DropZone::Shelf);
        }
        if self.shell.contains(x, y) {
            return DropTarget {
                active: true,
                zone: None,
            };
        }
        DropTarget::default()
    }
}

impl Default for DropLayout {
    fn default() -> Self {
        Self::standard()
    }
}

/// User-facing reason a materialized drop payload was refused.
///
/// The message is bounded so the notch never lays out an unbounded error string, and it
/// remains visible until the next drag enters the notch or a drop succeeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropRejection {
    zone: DropZone,
    message: String,
}

impl DropRejection {
    pub const fn zone(&self) -> DropZone {
        self.zone
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

/// Maximum characters retained from a platform rejection reason.
pub const DROP_REJECTION_MAX_CHARS: usize = 96;

/// The only drop truth on [`crate::machine::NotchMachine`].
///
/// `revision` changes when the visible drop target (active/zone) or the shown rejection
/// changes, so grounded `rune::memo` subtrees only rebuild on real highlight/outcome
/// transitions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DropState {
    active: bool,
    zone: Option<DropZone>,
    rejection: Option<DropRejection>,
    revision: u64,
}

impl DropState {
    pub const fn new() -> Self {
        Self {
            active: false,
            zone: None,
            rejection: None,
            revision: 0,
        }
    }

    /// `true` while a file drag is over the notch shell (neutral drop-ready or a zone).
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// Explicit zone under the pointer, if any.
    pub const fn zone(&self) -> Option<DropZone> {
        self.zone
    }

    pub const fn is_shelf_highlighted(&self) -> bool {
        matches!(self.zone, Some(DropZone::Shelf))
    }

    pub const fn is_airdrop_highlighted(&self) -> bool {
        matches!(self.zone, Some(DropZone::AirDrop))
    }

    /// Monotonic revision bumped only when the visible drop target changes.
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Most recent payload rejection, if its message should still be shown.
    pub fn rejection(&self) -> Option<&DropRejection> {
        self.rejection.as_ref()
    }

    /// Stores a bounded rejection outcome. Returns `true` when the visible state changed.
    pub fn reject(&mut self, zone: DropZone, message: &str) -> bool {
        let message: String = message
            .trim()
            .chars()
            .take(DROP_REJECTION_MAX_CHARS)
            .collect();
        let message = if message.is_empty() {
            String::from("That drop wasn’t accepted")
        } else {
            message
        };
        let next = DropRejection { zone, message };
        if self.rejection.as_ref() == Some(&next) {
            return false;
        }
        self.rejection = Some(next);
        self.bump_revision();
        true
    }

    /// Dismisses a previous rejection (successful drop or explicit reset).
    pub fn clear_rejection(&mut self) -> bool {
        if self.rejection.take().is_none() {
            return false;
        }
        self.bump_revision();
        true
    }

    /// Applies a pointer hit-test result. Returns `true` when visible state changed.
    pub fn apply(&mut self, target: DropTarget) -> bool {
        if !target.active {
            return self.clear();
        }
        let mut changed = self.rejection.take().is_some();
        if !(self.active && self.zone == target.zone) {
            self.active = true;
            self.zone = target.zone;
            changed = true;
        }
        if changed {
            self.bump_revision();
        }
        changed
    }

    /// Clears the drag session. Returns `true` when it was active.
    pub fn clear(&mut self) -> bool {
        if !self.active {
            return false;
        }
        self.active = false;
        self.zone = None;
        self.bump_revision();
        true
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}
