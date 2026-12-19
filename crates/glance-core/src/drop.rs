//! Shared File Shelf / AirDrop drop geometry and the single pointer-driven drop state.
//!
//! Rendering (Rune) and native hit-testing (AppKit `NSDraggingDestination`) both consume
//! [`DropLayout`], so the drawn zones and the routed zones cannot drift apart. [`DropState`]
//! holds the only drop truth: whether a drag is over the notch and which explicit zone (if any)
//! is under the pointer. Entering the notch alone never highlights a zone.

use std::sync::Mutex;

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
    /// Full-height AirDrop drop column on the left.
    pub airdrop: Rect,
    /// File Shelf tray on the right with four 88 pt tiles per page.
    pub shelf: Rect,
}

impl DropLayout {
    /// Width of the full-height AirDrop drop column.
    pub const AIRDROP_WIDTH: f32 = 154.0;
    /// Width of the right-hand File Shelf tray.
    pub const SHELF_WIDTH: f32 = 400.0;
    /// Horizontal gap between the AirDrop and File Shelf columns.
    pub const ZONE_GAP: f32 = 12.0;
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
        let airdrop = Rect::new(
            content_x,
            Self::CONTENT_TOP,
            Self::AIRDROP_WIDTH,
            content_height,
        );
        let shelf_x = content_x + Self::AIRDROP_WIDTH + Self::ZONE_GAP;
        let shelf = Rect::new(
            shelf_x,
            Self::CONTENT_TOP,
            content_width - Self::AIRDROP_WIDTH - Self::ZONE_GAP,
            content_height,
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

/// A rejected attempt to register a second drag destination on the same window registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DragDestinationConflict {
    pub current_owner: String,
}

/// Process/window-local registry enforcing one registered drag destination (#137).
///
/// AppKit resolves a drop to one registered view; a second destination (for example winit's
/// window delegate) can silently swallow drops before Glance's view sees them. The macOS
/// overlay calls [`Self::register`] before adding its drop view and drops the guard when the
/// view is removed; any second registration while one is alive is rejected structurally.
#[derive(Debug)]
pub struct DragDestinationRegistry {
    owner: Mutex<Option<String>>,
}

impl Default for DragDestinationRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl DragDestinationRegistry {
    pub const fn new() -> Self {
        Self {
            owner: Mutex::new(None),
        }
    }

    /// Registers `owner` as the only drag destination. The registration is released when the
    /// returned guard drops.
    pub fn register(
        &self,
        owner: impl Into<String>,
    ) -> Result<DragDestinationRegistration<'_>, DragDestinationConflict> {
        let owner = owner.into();
        let mut guard = self
            .owner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(current_owner) = guard.as_ref() {
            return Err(DragDestinationConflict {
                current_owner: current_owner.clone(),
            });
        }
        *guard = Some(owner.clone());
        Ok(DragDestinationRegistration {
            registry: self,
            owner,
        })
    }

    pub fn registered_owner(&self) -> Option<String> {
        self.owner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn registered_count(&self) -> usize {
        usize::from(self.registered_owner().is_some())
    }
}

/// Live single-destination registration; dropping it releases the destination slot.
#[derive(Debug)]
pub struct DragDestinationRegistration<'a> {
    registry: &'a DragDestinationRegistry,
    owner: String,
}

impl Drop for DragDestinationRegistration<'_> {
    fn drop(&mut self) {
        let mut guard = self
            .registry
            .owner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.as_deref() == Some(self.owner.as_str()) {
            *guard = None;
        }
    }
}

/// The only drop truth on [`crate::machine::NotchMachine`].
///
/// `revision` changes when the visible drop target (active/zone) or the shown rejection
/// changes, so grounded `rune::memo` subtrees only rebuild on real highlight/outcome
/// transitions. `drop_epoch` advances on every core reset/clear so queued hover updates from
/// an older epoch are rejected instead of re-lighting a cleared highlight.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DropState {
    active: bool,
    zone: Option<DropZone>,
    rejection: Option<DropRejection>,
    revision: u64,
    drop_epoch: u64,
}

impl DropState {
    pub const fn new() -> Self {
        Self {
            active: false,
            zone: None,
            rejection: None,
            revision: 0,
            drop_epoch: 0,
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

    /// Monotonic epoch advanced by every core reset/clear of the drop state.
    pub const fn drop_epoch(&self) -> u64 {
        self.drop_epoch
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

    /// Applies a hover update produced at `epoch`, rejecting stale epochs from before a core
    /// reset/clear. Returns `true` when visible state changed.
    pub fn apply_at_epoch(&mut self, target: DropTarget, epoch: u64) -> bool {
        if epoch != self.drop_epoch {
            return false;
        }
        self.apply(target)
    }

    /// Clears the drag session and advances [`Self::drop_epoch`]. Returns `true` when it was
    /// active.
    pub fn clear(&mut self) -> bool {
        self.drop_epoch = self.drop_epoch.saturating_add(1);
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
