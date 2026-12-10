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
use crate::platform::PlatformCommand;

/// One display frame; the priming commit schedules its retarget one frame later.
pub const PRIME_RETARGET_SECS: f64 = 1.0 / 120.0;

/// Open progress at which the compact pill has fully faded out.
///
/// The compact wings fade in place over the first 35% of the shell grow (about 126 ms at
/// Balanced speed on the 0.36 s `notch_enter` spring); the expanded body only becomes visible
/// after that point, so the two contents never paint at the same time.
pub const COMPACT_FADE_END_PROGRESS: f32 = 0.35;

/// Collapse progress at which the expanded body has fully faded out.
///
/// On the reverse transition the expanded body fades over the first half of the collapse
/// settle and the compact wings fade in over the second half, again never overlapping.
pub const COLLAPSE_EXPANDED_FADE_END_PROGRESS: f32 = 0.5;

/// Opacities of the compact wings and the expanded body at one transition instant.
///
/// Neither value ever translates its content: positions come from the fixed compact and
/// expanded rects, and only these fades change during a transition. At every progress value
/// at least one of the two opacities is exactly `0.0`, so the contents cannot collide.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellCrossfade {
    /// Opacity of the compact left/right wings (Rune elements and the native layer alike).
    pub compact_opacity: f32,
    /// Opacity of the expanded body.
    pub expanded_opacity: f32,
}

impl ShellCrossfade {
    /// Compact -> expanded at open `progress` (`0` = compact settled, `1` = expanded settled).
    ///
    /// Compact fades monotonically `1 -> 0` over `0..=COMPACT_FADE_END_PROGRESS`; expanded
    /// stays at `0` until compact is gone, then fades monotonically `0 -> 1` to the end.
    /// Under Reduce Motion the switch is immediate at every progress value.
    pub fn open(progress: f32, reduced_motion: bool) -> Self {
        if reduced_motion {
            return Self {
                compact_opacity: 0.0,
                expanded_opacity: 1.0,
            };
        }
        let progress = clamp01(progress);
        let compact_opacity = 1.0 - clamp01(progress / COMPACT_FADE_END_PROGRESS);
        let expanded_opacity = if progress <= COMPACT_FADE_END_PROGRESS {
            0.0
        } else {
            clamp01((progress - COMPACT_FADE_END_PROGRESS) / (1.0 - COMPACT_FADE_END_PROGRESS))
        };
        Self {
            compact_opacity,
            expanded_opacity,
        }
    }

    /// Expanded -> compact at collapse `progress` (`0` = expanded settled, `1` = compact landed).
    ///
    /// Expanded fades monotonically `1 -> 0` over the first half; compact stays at `0` until
    /// expanded has cleared, then fades monotonically `0 -> 1` to the landing instant.
    /// Under Reduce Motion the switch is immediate at every progress value.
    pub fn close(progress: f32, reduced_motion: bool) -> Self {
        if reduced_motion {
            return Self {
                compact_opacity: 1.0,
                expanded_opacity: 0.0,
            };
        }
        let progress = clamp01(progress);
        let expanded_opacity = 1.0 - clamp01(progress / COLLAPSE_EXPANDED_FADE_END_PROGRESS);
        let compact_opacity = clamp01(
            (progress - COLLAPSE_EXPANDED_FADE_END_PROGRESS)
                / (1.0 - COLLAPSE_EXPANDED_FADE_END_PROGRESS),
        );
        Self {
            compact_opacity,
            expanded_opacity,
        }
    }
}

fn clamp01(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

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
    /// The priming frame is still owed a render; the caller must schedule one more frame.
    ///
    /// This is reported until a view has actually rendered `from`, so it cannot be consumed by
    /// a poll that runs before the commit (a resting wake, a hidden surface, a slow cold wake).
    pub prime_pending: bool,
    /// The priming frame had been rendered and this tick retargets to the expanded shape.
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
    /// When the grow actually started, after the priming frame was rendered. Content and the
    /// settle evidence measure from here, not from `begin_expand` (a cold wake may spend longer
    /// than one frame creating the surface).
    grow_started_at: f64,
    /// The grow spring has run for its nominal duration; first-mount content may animate again.
    growth_settled: bool,
    /// Shared springs and presentation gates for the active speed / Reduce Motion setting.
    motion: MotionSpec,
    /// The grow started from the compact pill (music wings on screen), so the open crossfade
    /// applies. Dormant/closed entrances keep the immediate body mount.
    from_compact_pill: bool,
}

impl Default for ShellPresentation {
    fn default() -> Self {
        Self {
            mode: ShellPresentationMode::Idle,
            from: NotchDimensions::closed(crate::display::NotchGeometry::fallback()),
            to: NotchDimensions::expanded(),
            started_at: 0.0,
            content_ready: false,
            grow_started_at: 0.0,
            growth_settled: true,
            motion: MotionSpec::STANDARD,
            from_compact_pill: false,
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
        self.grow_started_at = now;
        // The v1.2 spec has no content gate: the body is eligible on the same visible commit
        // that starts the grow, and the shell's own clip reveals it. A non-zero gate is still
        // honoured for a custom spec, but never mounts content on a still-closed shell.
        self.content_ready = self.motion.content_mount_delay_secs <= 0.0;
        self.growth_settled = false;
        self.from_compact_pill = false;
        if already_visible {
            self.mode = ShellPresentationMode::Growing;
        } else {
            // `advance` will not retarget until a view has rendered `from`; see `advance`.
            self.mode = ShellPresentationMode::Priming;
        }
    }

    /// Starts an entrance from the compact pill: like [`Self::begin_expand`], but the compact
    /// wings stay on screen at their exact steady rect while they fade out in place, and the
    /// expanded body only becomes visible once they have cleared (see [`ShellCrossfade`]).
    pub fn begin_expand_from_compact_pill(
        &mut self,
        from: NotchDimensions,
        to: NotchDimensions,
        now: f64,
    ) {
        self.begin_expand(from, to, now);
        self.from_compact_pill = true;
    }

    /// Whether the current entrance started from the compact pill.
    pub const fn from_compact_pill(&self) -> bool {
        self.from_compact_pill
    }

    /// Open progress (`0..=1`) of the current grow at `now`, measured from the frame that
    /// actually started the spring (after the priming frame, exactly like the settle deadline).
    ///
    /// Priming is progress `0` (the grow has not started); a zero-duration spring (Reduce
    /// Motion) is already at `1`.
    pub fn open_progress(&self, now: f64) -> f32 {
        match self.mode {
            ShellPresentationMode::Priming => 0.0,
            ShellPresentationMode::Growing => {
                let duration = f64::from(self.motion.notch_enter.duration);
                if duration <= 0.0 {
                    1.0
                } else {
                    clamp01(((now - self.grow_started_at) / duration) as f32)
                }
            }
            ShellPresentationMode::Collapsing | ShellPresentationMode::Idle => 1.0,
        }
    }

    /// Collapse progress (`0..=1`) at `now`; a zero settle (Reduce Motion) is already at `1`.
    pub fn collapse_progress(&self, now: f64) -> f32 {
        if self.motion.collapse_settle_secs <= 0.0 {
            1.0
        } else {
            clamp01(((now - self.started_at) / self.motion.collapse_settle_secs) as f32)
        }
    }

    /// Compact/expanded opacities at `now` under the user's motion preference.
    ///
    /// Entrances that did not start from the compact pill keep the established behaviour
    /// (expanded body visible from the first frame, no compact content to fade).
    pub fn crossfade(&self, now: f64, reduced_motion: bool) -> ShellCrossfade {
        match self.mode {
            ShellPresentationMode::Priming | ShellPresentationMode::Growing => {
                if self.from_compact_pill {
                    ShellCrossfade::open(self.open_progress(now), reduced_motion)
                } else {
                    ShellCrossfade {
                        compact_opacity: 0.0,
                        expanded_opacity: 1.0,
                    }
                }
            }
            ShellPresentationMode::Collapsing => {
                ShellCrossfade::close(self.collapse_progress(now), reduced_motion)
            }
            ShellPresentationMode::Idle => ShellCrossfade {
                compact_opacity: 0.0,
                expanded_opacity: 1.0,
            },
        }
    }

    /// The compact core rect (shoulders excluded) in a canvas of `canvas_width`, at the exact
    /// screen position the compact wings occupy in steady state.
    ///
    /// During a compact-sourced grow this is the `from` rect for the whole transition; during
    /// a collapse it is the `to` (landing) rect. It never depends on `now`, so wing elements
    /// pinned inside it cannot shift while the shell springs around them.
    pub fn compact_core_rect(&self, canvas_width: f32) -> Option<Rect> {
        let dims = match self.mode {
            ShellPresentationMode::Priming | ShellPresentationMode::Growing
                if self.from_compact_pill =>
            {
                self.from
            }
            ShellPresentationMode::Collapsing => self.to,
            _ => return None,
        };
        let hit = dims.hit_rect_in_canvas(canvas_width);
        Some(Rect::new(
            hit.x + dims.top_corner_radius,
            hit.y,
            dims.core_width,
            dims.height,
        ))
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
        self.grow_started_at = now;
        // Keep the body mounted while the shell shrinks. It is laid out at the expanded size
        // and clipped to the shrinking core, so it stays put instead of sliding right.
        self.growth_settled = true;
        self.from_compact_pill = false;
        self.mode = ShellPresentationMode::Collapsing;
        true
    }

    /// Forgets any presentation, for example when the overlay is parked.
    pub fn reset(&mut self) {
        self.mode = ShellPresentationMode::Idle;
        self.content_ready = false;
        self.growth_settled = true;
        self.from_compact_pill = false;
    }

    /// Advances one frame and reports the work that became due.
    ///
    /// `priming_frame_rendered` is the caller's evidence that a view has rendered the priming
    /// frame since `begin_expand`. `advance` must not retarget `Priming -> Growing` until then:
    /// the poll can run many times before a commit (a resting wake on a hidden or slow cold
    /// surface, an update before the next frame), and retargeting early would paint the first
    /// visible frame already at `to`, skipping the spring.
    pub fn advance(&mut self, now: f64, priming_frame_rendered: bool) -> PresentationTick {
        let mut tick = PresentationTick::default();
        match self.mode {
            ShellPresentationMode::Priming => {
                if priming_frame_rendered {
                    self.mode = ShellPresentationMode::Growing;
                    // The grow starts on the frame that renders `to`, not when the phase changed:
                    // a cold wake can spend longer than PRIME_RETARGET_SECS creating the surface.
                    self.grow_started_at = now;
                    tick.shape_advanced = true;
                } else {
                    // The priming commit is still owed a render; ask for the frame that shows it.
                    tick.prime_pending = true;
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
            && now >= self.grow_started_at + self.motion.content_mount_delay_secs
        {
            self.content_ready = true;
            tick.content_mounted = true;
        }
        tick
    }

    /// The single one-shot wake still needed by this presentation, if any.
    pub fn next_deadline(&self) -> Option<f64> {
        match self.mode {
            // Until a frame renders `from`, the caller keeps waking on the prime cadence; the
            // retarget happens on the first wake after that render (see `advance`).
            ShellPresentationMode::Priming => Some(self.started_at + PRIME_RETARGET_SECS),
            ShellPresentationMode::Growing
                if !self.content_ready && self.motion.content_mount_delay_secs > 0.0 =>
            {
                Some(self.grow_started_at + self.motion.content_mount_delay_secs)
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
        match self.mode {
            ShellPresentationMode::Priming => Some(
                self.started_at + PRIME_RETARGET_SECS + f64::from(self.motion.notch_enter.duration),
            ),
            ShellPresentationMode::Growing => {
                Some(self.grow_started_at + f64::from(self.motion.notch_enter.duration))
            }
            _ => None,
        }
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

/// Whether a platform command must wait until the shell has shrunk into its target shape.
///
/// The passive edge monitor is deliberately **not** deferred: a collapsing shell publishes no
/// hit region, so the native monitor is the only pointer source during the shrink. Holding its
/// arm until the spring lands adds the whole collapse plus the synthetic debounce and the hover
/// delay to every re-entry, and drops an entry made while the shrink was still running (07-F12).
/// Resizing/showing the overlay and the warm handoff still wait, because they change the surface
/// the shrinking shell is drawn into.
pub fn defer_until_collapse_lands(cmd: &PlatformCommand) -> bool {
    matches!(
        cmd,
        PlatformCommand::ResizeOverlay { .. }
            | PlatformCommand::ShowOverlay
            | PlatformCommand::EnterWarmDormant
    )
}
