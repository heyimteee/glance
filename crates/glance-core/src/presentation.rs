//! Pure geometry and timing for the notch shell's entrance and collapse presentation.
//!
//! The shell is never rebuilt from an empty root for an entrance. The first visible commit
//! renders the previous notch geometry centered in the new overlay canvas; the next commit
//! retargets the same keyed shell to the expanded geometry so Rune's spring can grow it from
//! the shape the user was already looking at. The expanded body mounts on that first visible
//! frame and is clipped to the growing shell, so the user never sees a blank shell. Collapse
//! keeps the content in place while the shell shrinks, then asks the platform to resize or
//! hide the overlay once it has landed.

use crate::display::{NotchDimensions, Rect};
use crate::motion::MotionSpec;

/// One display frame; the priming commit schedules its retarget one frame later.
pub const PRIME_RETARGET_SECS: f64 = 1.0 / 120.0;

/// Visible stage of the shell presentation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellPresentationMode {
    /// No shell is visible (the machine is dormant or the overlay is parked).
    #[default]
    Idle,
    /// The first visible commit at the previous geometry; the next frame retargets.
    Priming,
    /// The shell is springing from `from` toward `to` and content may mount.
    Growing,
    /// The shell is shrinking into `to`; resize/hide is deferred until it lands.
    Collapsing,
}

/// Work completed by one presentation tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PresentationTick {
    /// The priming frame was committed; the next frame must be scheduled to retarget.
    pub priming_committed: bool,
    /// The priming frame was committed and the next frame retargets to the expanded shape.
    pub shape_advanced: bool,
    /// The expanded body became eligible to mount on this tick.
    pub content_mounted: bool,
    /// The collapse reached its target shape; deferred platform commands may run.
    pub collapse_finished: bool,
    /// The grow spring reached its nominal duration; content may animate normally again.
    pub growth_settled: bool,
}

/// Pure, allocation-free presentation state shared by the UI renderer and tests.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellPresentation {
    mode: ShellPresentationMode,
    from: NotchDimensions,
    to: NotchDimensions,
    started_at: f64,
    content_ready: bool,
    /// The first visible commit has not happened yet, so `advance` must not retarget.
    first_frame_pending: bool,
    /// The grow spring has run for its nominal duration; first-mount content may animate again.
    growth_settled: bool,
    /// Shared springs and presentation gates for the active speed / Reduce Motion setting.
    motion: MotionSpec,
}

impl Default for ShellPresentation {
    fn default() -> Self {
        Self {
            mode: ShellPresentationMode::Idle,
            from: NotchDimensions::closed(crate::display::NotchGeometry::fallback()),
            to: NotchDimensions::expanded(),
            started_at: 0.0,
            content_ready: false,
            first_frame_pending: false,
            growth_settled: true,
            motion: MotionSpec::STANDARD,
        }
    }
}

impl ShellPresentation {
    pub const fn mode(&self) -> ShellPresentationMode {
        self.mode
    }

    /// Replaces the shared motion language used for the content and collapse deadlines.
    pub fn set_motion(&mut self, motion: MotionSpec) {
        self.motion = motion;
    }

    /// The shared motion language currently in use.
    pub const fn motion(&self) -> MotionSpec {
        self.motion
    }

    pub const fn is_priming(&self) -> bool {
        matches!(self.mode, ShellPresentationMode::Priming)
    }

    pub const fn is_growing(&self) -> bool {
        matches!(self.mode, ShellPresentationMode::Growing)
    }

    pub const fn is_collapsing(&self) -> bool {
        matches!(self.mode, ShellPresentationMode::Collapsing)
    }

    pub const fn is_visible(&self) -> bool {
        !matches!(self.mode, ShellPresentationMode::Idle)
    }

    pub const fn content_ready(&self) -> bool {
        self.content_ready
    }

    /// Whether the grow spring has run for its nominal duration.
    ///
    /// Used to keep the body's first mount from playing per-node entrance fades (which would
    /// need offscreen layers) while still letting the settled notch animate tab/control motion
    /// normally.
    pub const fn growth_settled(&self) -> bool {
        self.growth_settled
    }

    /// Starts an entrance from the geometry that was on screen before the phase change.
    ///
    /// The first visible commit renders `from`; the following commit renders `to` and lets
    /// the shell spring between them. If a shell is already visible (for example reopening
    /// during a collapse), it retargets immediately instead of priming from a fresh root.
    pub fn begin_expand(&mut self, from: NotchDimensions, to: NotchDimensions, now: f64) {
        let already_visible = self.is_visible();
        self.from = from;
        self.to = to;
        self.started_at = now;
        // The v1.2 spec has no content gate: the body is eligible on the same visible commit
        // that starts the grow, and the shell's own clip reveals it. A non-zero gate is still
        // honoured for a custom spec, but never mounts content on a still-closed shell.
        self.content_ready = self.motion.content_mount_delay_secs <= 0.0;
        self.growth_settled = false;
        if already_visible {
            self.mode = ShellPresentationMode::Growing;
            self.first_frame_pending = false;
        } else {
            self.mode = ShellPresentationMode::Priming;
            self.first_frame_pending = true;
        }
    }

    /// Starts a collapse toward `to`, which is rendered immediately while the overlay keeps
    /// its current canvas. Returns false when there is no visible shell to collapse.
    pub fn begin_collapse(&mut self, from: NotchDimensions, to: NotchDimensions, now: f64) -> bool {
        if !self.is_visible() {
            return false;
        }
        self.from = from;
        self.to = to;
        self.started_at = now;
        // Keep the body mounted while the shell shrinks. It is laid out at the expanded size
        // and clipped to the shrinking core, so it stays put instead of sliding right.
        self.first_frame_pending = false;
        self.growth_settled = true;
        self.mode = ShellPresentationMode::Collapsing;
        true
    }

    /// Forgets any presentation, for example when the overlay is parked.
    pub fn reset(&mut self) {
        self.mode = ShellPresentationMode::Idle;
        self.content_ready = false;
        self.first_frame_pending = false;
        self.growth_settled = true;
    }

    /// Advances one frame and reports the work that became due.
    pub fn advance(&mut self, now: f64) -> PresentationTick {
        let mut tick = PresentationTick::default();
        match self.mode {
            ShellPresentationMode::Priming => {
                if self.first_frame_pending {
                    // The current commit is the first visible frame at `from`. The caller
                    // must schedule one more frame so the next poll can retarget.
                    self.first_frame_pending = false;
                    tick.priming_committed = true;
                } else {
                    self.mode = ShellPresentationMode::Growing;
                    tick.shape_advanced = true;
                }
            }
            ShellPresentationMode::Growing => {
                if !self.growth_settled
                    && let Some(due) = self.growth_settle_deadline()
                    && now >= due
                {
                    self.growth_settled = true;
                    tick.growth_settled = true;
                }
            }
            ShellPresentationMode::Collapsing => {
                if now >= self.started_at + self.motion.collapse_settle_secs {
                    self.mode = ShellPresentationMode::Idle;
                    tick.collapse_finished = true;
                    return tick;
                }
            }
            ShellPresentationMode::Idle => return tick,
        }

        // Content is only ever eligible once the shell is growing; a long stall during the
        // priming frame must not mount the body under a still-closed shell.
        if self.mode == ShellPresentationMode::Growing
            && !self.content_ready
            && now >= self.started_at + self.motion.content_mount_delay_secs
        {
            self.content_ready = true;
            tick.content_mounted = true;
        }
        tick
    }

    /// The single one-shot wake still needed by this presentation, if any.
    pub fn next_deadline(&self) -> Option<f64> {
        match self.mode {
            ShellPresentationMode::Priming => Some(self.started_at + PRIME_RETARGET_SECS),
            ShellPresentationMode::Growing
                if !self.content_ready && self.motion.content_mount_delay_secs > 0.0 =>
            {
                Some(self.started_at + self.motion.content_mount_delay_secs)
            }
            ShellPresentationMode::Collapsing => {
                Some(self.started_at + self.motion.collapse_settle_secs)
            }
            _ => None,
        }
    }

    /// When the grow spring is expected to have landed, for wake diagnostics.
    ///
    /// This is only read while a frame is already running; it never schedules its own wake.
    pub fn growth_settle_deadline(&self) -> Option<f64> {
        matches!(
            self.mode,
            ShellPresentationMode::Priming | ShellPresentationMode::Growing
        )
        .then(|| {
            self.started_at + PRIME_RETARGET_SECS + f64::from(self.motion.notch_enter.duration)
        })
    }

    /// Geometry the shell should render this commit.
    pub const fn dimensions(&self) -> Option<NotchDimensions> {
        match self.mode {
            ShellPresentationMode::Idle => None,
            ShellPresentationMode::Priming => Some(self.from),
            ShellPresentationMode::Growing | ShellPresentationMode::Collapsing => Some(self.to),
        }
    }

    /// Geometry to render under the user's motion preference.
    ///
    /// Reduced Motion skips the priming frame and settles directly on the expanded target.
    pub const fn dimensions_for_motion(&self, reduced_motion: bool) -> Option<NotchDimensions> {
        if reduced_motion
            && matches!(
                self.mode,
                ShellPresentationMode::Priming | ShellPresentationMode::Growing
            )
        {
            return Some(self.to);
        }
        self.dimensions()
    }

    /// Whether the expanded body should be mounted this commit.
    ///
    /// The body is present from the first visible grow frame (and stays mounted while the
    /// shell collapses in place). It is the shell's rectangular clip, not a delayed mount,
    /// that keeps it from spilling.
    pub const fn shows_content(&self, reduced_motion: bool) -> bool {
        matches!(
            self.mode,
            ShellPresentationMode::Priming
                | ShellPresentationMode::Growing
                | ShellPresentationMode::Collapsing
        ) && (reduced_motion || self.content_ready || self.is_collapsing())
    }

    /// Centered shell rect in an overlay canvas of `canvas_width`.
    pub fn shell_rect(&self, canvas_width: f32) -> Option<Rect> {
        self.dimensions()
            .map(|dims| dims.hit_rect_in_canvas(canvas_width))
    }

    /// Centered shell rect under the user's motion preference.
    pub fn shell_rect_for_motion(&self, canvas_width: f32, reduced_motion: bool) -> Option<Rect> {
        self.dimensions_for_motion(reduced_motion)
            .map(|dims| dims.hit_rect_in_canvas(canvas_width))
    }
}
