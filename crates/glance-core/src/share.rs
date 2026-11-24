//! Pure lazy AirDrop & Quick Share state machine embedded in [`crate::machine::NotchMachine`].
//!
//! Zero OS or AppKit dependencies; macOS `NSSharingService` / `NSSharingServicePicker`
//! instantiation is deferred strictly until [`PlatformCommand::ShareItems`] crosses the
//! `PlatformBridge` seam, and every share session is fenced with a monotonic `session_id`
//! so stale or out-of-order delegate completions can never prematurely clear auto-close
//! fencing for a newer session.

use std::collections::HashSet;
use std::path::PathBuf;

use rune_core::machine::Effects;

use crate::platform::PlatformCommand;
use crate::shelf::normalize_path;

/// Native macOS sharing target invoked lazily across the `PlatformBridge` seam.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShareTarget {
    /// Direct macOS AirDrop (`NSSharingServiceNameSendViaAirDrop`), falling back to
    /// `NSSharingServicePicker` if AirDrop is unavailable for the items.
    AirDrop,
    /// Native macOS System Share picker (`NSSharingServicePicker`).
    SystemShare,
}

/// File payload passed across the `PlatformBridge` seam for sharing, preserving any
/// persisted security-scoped `NSURL` bookmark so macOS can grant scoped access during share.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareFileSpec {
    pub path: PathBuf,
    pub bookmark_b64: Option<String>,
}

/// Optional logical anchor point inside the overlay window (top-down points) used to
/// position `NSSharingServicePicker` directly beside a clicked Shelf card or button.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShareAnchor {
    pub x: f32,
    pub y: f32,
}

/// Active sharing interaction fenced against notch auto-collapse until completion,
/// cancellation, failure, or explicit teardown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveShareSession {
    pub session_id: u64,
    pub target: ShareTarget,
    pub item_count: usize,
}

/// Most recent non-fencing completion or failure outcome shown as subtle transient feedback
/// inside the AirDrop zone (cleared automatically on collapse or next interaction; zero timers).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShareOutcome {
    Completed {
        target: ShareTarget,
        item_count: usize,
    },
    Failed {
        target: ShareTarget,
        reason: String,
    },
}

/// Pure, event-driven AirDrop & Quick Share state machine.
#[derive(Clone, Debug, Default)]
pub struct ShareState {
    active: Option<ActiveShareSession>,
    last_outcome: Option<ShareOutcome>,
    drop_hovered: bool,
    next_session_id: u64,
    revision: u64,
}

impl ShareState {
    pub fn new() -> Self {
        Self::default()
    }

    /// `true` while a native AirDrop sheet or System Share picker session is open.
    pub const fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub const fn active(&self) -> Option<&ActiveShareSession> {
        self.active.as_ref()
    }

    pub fn active_session_id(&self) -> Option<u64> {
        self.active.as_ref().map(|s| s.session_id)
    }

    /// `true` strictly while a file drag is hovering directly over the AirDrop drop zone.
    pub const fn is_drop_hovered(&self) -> bool {
        self.drop_hovered
    }

    pub const fn last_outcome(&self) -> Option<&ShareOutcome> {
        self.last_outcome.as_ref()
    }

    /// Monotonic revision counter bumped on every visible share state change for `rune::memo`.
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Directly configures AirDrop hover/sharing state for deterministic headless `--scene`
    /// snapshots and UI tests.
    pub fn set_for_scene(
        &mut self,
        drop_hovered: bool,
        active: Option<ActiveShareSession>,
        last_outcome: Option<ShareOutcome>,
    ) {
        self.drop_hovered = drop_hovered;
        self.active = active;
        self.last_outcome = last_outcome;
        self.bump_revision();
    }

    pub(crate) fn on_drop_hover_changed(&mut self, hovering: bool) {
        let cleared_outcome = hovering && self.last_outcome.take().is_some();
        if self.drop_hovered != hovering || cleared_outcome {
            self.drop_hovered = hovering;
            self.bump_revision();
        }
    }

    /// Starts a lazy sharing session for `items` (normalized & deduplicated).
    ///
    /// If another session was already active, allocates a fresh monotonic `session_id`
    /// so stale callbacks from the superseded session are safely ignored.
    pub(crate) fn begin_share(
        &mut self,
        target: ShareTarget,
        raw_items: Vec<ShareFileSpec>,
        anchor: Option<ShareAnchor>,
    ) -> Effects<PlatformCommand> {
        let was_hovered = self.drop_hovered;
        self.drop_hovered = false;

        let items = deduplicate_share_items(raw_items);
        if items.is_empty() {
            if was_hovered {
                self.bump_revision();
            }
            return Effects::none();
        }

        let mut effects = Effects::none();
        if let Some(prev) = self.active.take() {
            effects.push(PlatformCommand::CancelShare {
                session_id: prev.session_id,
            });
        }

        self.next_session_id = self.next_session_id.wrapping_add(1).max(1);
        let session_id = self.next_session_id;
        let item_count = items.len();

        self.active = Some(ActiveShareSession {
            session_id,
            target,
            item_count,
        });
        self.last_outcome = None;
        self.bump_revision();

        effects.push(PlatformCommand::ShareItems {
            session_id,
            target,
            items,
            anchor,
        });
        effects
    }

    /// Marks `session_id` completed if it matches the currently active session.
    /// Returns `true` when the active session cleared and auto-close fencing may resume.
    pub(crate) fn on_completed(&mut self, session_id: u64) -> bool {
        let Some(active) = self.active.as_ref() else {
            return false;
        };
        if active.session_id != session_id {
            return false;
        }
        let finished = self.active.take();
        if let Some(sess) = finished {
            self.last_outcome = Some(ShareOutcome::Completed {
                target: sess.target,
                item_count: sess.item_count,
            });
        }
        self.bump_revision();
        true
    }

    /// Marks `session_id` cancelled/dismissed if it matches the currently active session.
    /// Returns `true` when the active session cleared and auto-close fencing may resume.
    pub(crate) fn on_cancelled(&mut self, session_id: u64) -> bool {
        let Some(active) = self.active.as_ref() else {
            return false;
        };
        if active.session_id != session_id {
            return false;
        }
        self.active = None;
        self.last_outcome = None;
        self.bump_revision();
        true
    }

    /// Marks `session_id` failed if it matches the currently active session.
    /// Returns `true` when the active session cleared and auto-close fencing may resume.
    pub(crate) fn on_failed(&mut self, session_id: u64, reason: String) -> bool {
        let Some(active) = self.active.as_ref() else {
            return false;
        };
        if active.session_id != session_id {
            return false;
        }
        let finished = self.active.take();
        if let Some(sess) = finished {
            self.last_outcome = Some(ShareOutcome::Failed {
                target: sess.target,
                reason,
            });
        }
        self.bump_revision();
        true
    }

    /// Unconditionally cancels any active sharing session (e.g., on Quit or ForceDeepDormant),
    /// emitting [`PlatformCommand::CancelShare`] so macOS releases native handles immediately.
    pub(crate) fn cancel_active(&mut self) -> Effects<PlatformCommand> {
        let had_hover = self.drop_hovered;
        let had_outcome = self.last_outcome.take().is_some();
        self.drop_hovered = false;
        if let Some(sess) = self.active.take() {
            self.bump_revision();
            Effects::one(PlatformCommand::CancelShare {
                session_id: sess.session_id,
            })
        } else {
            if had_hover || had_outcome {
                self.bump_revision();
            }
            Effects::none()
        }
    }

    /// Clears transient hover & outcome status on collapse or tab reset without touching
    /// an active session.
    pub(crate) fn clear_transient_on_collapse(&mut self) {
        let changed = self.drop_hovered || self.last_outcome.take().is_some();
        self.drop_hovered = false;
        if changed {
            self.bump_revision();
        }
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

fn deduplicate_share_items(raw_items: Vec<ShareFileSpec>) -> Vec<ShareFileSpec> {
    let mut seen = HashSet::with_capacity(raw_items.len());
    let mut out = Vec::with_capacity(raw_items.len());
    for item in raw_items {
        if item.path.as_os_str().is_empty() {
            continue;
        }
        let normalized = normalize_path(&item.path);
        let key = normalized.to_string_lossy().into_owned();
        if seen.insert(key) {
            out.push(ShareFileSpec {
                path: normalized,
                bookmark_b64: item.bookmark_b64,
            });
        }
    }
    out
}
