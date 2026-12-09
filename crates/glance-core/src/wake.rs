//! Bounded wake trace from pointer entry through to a settled notch.
//!
//! One wake records six stages: the pointer entering the wake band, the overlay surface being
//! requested (prewarm), that surface actually existing, the first visible grow frame, the
//! expanded content on that frame, and the shell settling. The trace keeps a small fixed ring
//! of samples and allocates nothing on the idle path; the diagnostics line is only formatted
//! when `GLANCE_WAKE_TRACE` is set and a wake settles.

use std::collections::VecDeque;
use std::time::Duration;

use crate::machine::NotchPhase;

/// Duplicate wake notifications arriving without an intervening `SystemWillSleep` within this
/// window (in seconds) are coalesced into one resync.
pub const WAKE_RESYNC_DEDUP_WINDOW_SECS: f64 = 1.0;

/// Why the core notch machine is re-deriving cached world state (displays, calendar, media,
/// pending deadlines, and retained surfaces).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResyncReason {
    /// The host woke from system sleep (`NSWorkspaceDidWakeNotification`).
    Wake,
}

impl ResyncReason {
    /// Stable diagnostic field label for `power.wake_resync`.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Wake => "wake",
        }
    }
}

/// Structured outcome of a single wake resync.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WakeResyncOutcome {
    pub reason: ResyncReason,
    pub phase_before: NotchPhase,
    pub phase_after: NotchPhase,
    pub cleared_deadlines: u32,
    pub calendar_refreshed: bool,
    pub media_probed: bool,
    pub displays_reconciled: bool,
    pub deduplicated: bool,
}

/// Pure sleep/wake lifecycle tracker owned by [`crate::machine::NotchMachine`].
///
/// Tracks whether the system is currently asleep, how long it slept, whether a `DeepDormant`
/// deadline was armed at sleep entry, and when the last wake resync ran so duplicate
/// back-to-back wake notifications are deduplicated cleanly.
#[derive(Clone, Debug, Default)]
pub struct PowerLifecycle {
    asleep: bool,
    slept_at: Option<f64>,
    deep_dormant_pending_at_sleep: bool,
    last_wake_resync_at: Option<f64>,
    wake_resync_count: u64,
    last_outcome: Option<WakeResyncOutcome>,
}

impl PowerLifecycle {
    /// Whether the machine last observed `SystemWillSleep` without a matching wake yet.
    pub const fn is_asleep(&self) -> bool {
        self.asleep
    }

    /// Number of non-deduplicated wake resyncs completed in this session.
    pub const fn wake_resync_count(&self) -> u64 {
        self.wake_resync_count
    }

    /// Outcome of the most recent wake resync (including deduplicated wakes), if any.
    pub const fn last_outcome(&self) -> Option<WakeResyncOutcome> {
        self.last_outcome
    }

    /// Records a `SystemWillSleep` notification. Returns `true` if already asleep.
    pub fn record_will_sleep(&mut self, now: f64, deep_dormant_pending: bool) -> bool {
        let already_asleep = self.asleep;
        self.asleep = true;
        if !already_asleep {
            self.slept_at = Some(now);
            self.deep_dormant_pending_at_sleep = deep_dormant_pending;
        } else {
            self.deep_dormant_pending_at_sleep |= deep_dormant_pending;
        }
        already_asleep
    }

    /// Returns `true` when a wake notification at `now` is a duplicate of a just-completed
    /// wake with no intervening `SystemWillSleep`.
    pub fn should_deduplicate_wake(&self, now: f64) -> bool {
        if self.asleep {
            return false;
        }
        self.last_wake_resync_at
            .is_some_and(|last| now >= last && (now - last) < WAKE_RESYNC_DEDUP_WINDOW_SECS)
    }

    /// Consumes the active sleep interval, returning `(elapsed, deep_dormant_was_pending)` if
    /// the machine was asleep.
    pub fn consume_sleep_window(&mut self, now: Option<f64>) -> Option<(Duration, bool)> {
        if !self.asleep {
            return None;
        }
        self.asleep = false;
        let slept_at = self.slept_at.take();
        let deep_dormant_pending = self.deep_dormant_pending_at_sleep;
        self.deep_dormant_pending_at_sleep = false;
        let elapsed = match (slept_at, now) {
            (Some(start), Some(end)) if end.is_finite() && start.is_finite() && end >= start => {
                Duration::from_secs_f64(end - start)
            }
            _ => Duration::ZERO,
        };
        Some((elapsed, deep_dormant_pending))
    }

    /// Records the outcome of a completed (or deduplicated) wake resync.
    pub fn record_wake_outcome(&mut self, now: Option<f64>, outcome: WakeResyncOutcome) {
        if !outcome.deduplicated {
            self.wake_resync_count = self.wake_resync_count.saturating_add(1);
            if let Some(at) = now.filter(|v| v.is_finite()) {
                self.last_wake_resync_at = Some(at);
            }
        }
        self.last_outcome = Some(outcome);
    }
}

/// Number of wakes retained for diagnostics. Old samples are dropped from the front.
pub const WAKE_TRACE_CAPACITY: usize = 16;

/// One stage reached by a wake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeStage {
    /// The pointer entered the notch/wake band.
    Entered,
    /// The overlay surface was asked to warm before the hover delay expired.
    Prewarm,
    /// The native overlay surface exists (Rune's `on_created`).
    Surface,
    /// The first visible grow frame was committed.
    FirstFrame,
    /// The expanded body was visible on the first grow frame.
    Content,
    /// The shell reached its expanded geometry.
    Settled,
}

impl WakeStage {
    /// Short label used by the diagnostics line.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Entered => "entered",
            Self::Prewarm => "prewarm",
            Self::Surface => "surface",
            Self::FirstFrame => "first_frame",
            Self::Content => "content",
            Self::Settled => "settled",
        }
    }
}

/// One bounded wake sample. Every timestamp is the Rune app clock in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WakeSample {
    /// Phase the notch was in when the wake began.
    pub origin: NotchPhase,
    /// Pointer entry / wake-band arming.
    pub entered_at: f64,
    /// Surface prewarm requested.
    pub prewarm_at: Option<f64>,
    /// Native surface created.
    pub surface_at: Option<f64>,
    /// First visible grow frame.
    pub first_frame_at: Option<f64>,
    /// Expanded content visible.
    pub content_at: Option<f64>,
    /// Shell settled at the expanded geometry.
    pub settled_at: Option<f64>,
    /// The pointer left before the notch opened; no content was shown.
    pub cancelled_at: Option<f64>,
}

impl Default for WakeSample {
    fn default() -> Self {
        Self {
            origin: NotchPhase::WarmDormant,
            entered_at: 0.0,
            prewarm_at: None,
            surface_at: None,
            first_frame_at: None,
            content_at: None,
            settled_at: None,
            cancelled_at: None,
        }
    }
}

impl WakeSample {
    /// Whether this wake has finished, either settled or cancelled.
    pub const fn is_complete(&self) -> bool {
        self.settled_at.is_some() || self.cancelled_at.is_some()
    }

    /// Whether the wake is still in flight.
    pub const fn is_pending(&self) -> bool {
        !self.is_complete()
    }

    /// Seconds from entry to the native surface existing.
    pub fn enter_to_surface_secs(&self) -> Option<f64> {
        self.surface_at.map(|at| at - self.entered_at)
    }

    /// Seconds from entry to the first visible grow frame.
    pub fn enter_to_first_frame_secs(&self) -> Option<f64> {
        self.first_frame_at.map(|at| at - self.entered_at)
    }

    /// Seconds from entry to content being visible (normally the first grow frame).
    pub fn enter_to_content_secs(&self) -> Option<f64> {
        self.content_at.map(|at| at - self.entered_at)
    }

    /// Seconds from entry to the expanded shell settling.
    pub fn enter_to_settled_secs(&self) -> Option<f64> {
        self.settled_at.map(|at| at - self.entered_at)
    }

    /// Seconds the prewarm surface had before the first grow frame, when both are known.
    pub fn prewarm_lead_secs(&self) -> Option<f64> {
        self.prewarm_at
            .zip(self.first_frame_at)
            .map(|(prewarm, first)| first - prewarm)
    }

    /// Stable diagnostics label for the origin phase.
    pub const fn origin_label(&self) -> &'static str {
        match self.origin {
            NotchPhase::WarmDormant => "warm_dormant",
            NotchPhase::DeepDormant => "deep_dormant",
            NotchPhase::CompactPill => "compact_pill",
            NotchPhase::ExpandedNotch => "expanded_notch",
        }
    }

    /// One line of `key=value` diagnostics in seconds. No allocation until a wake settles.
    pub fn diagnostics_line(&self) -> String {
        let mut line = String::with_capacity(180);
        line.push_str(&format!(
            "GLANCE_WAKE_TRACE origin={} enter={:.3}",
            self.origin_label(),
            self.entered_at
        ));
        for (stage, at) in [
            (WakeStage::Prewarm, self.prewarm_at),
            (WakeStage::Surface, self.surface_at),
            (WakeStage::FirstFrame, self.first_frame_at),
            (WakeStage::Content, self.content_at),
            (WakeStage::Settled, self.settled_at),
        ] {
            line.push_str(&match at {
                Some(at) => format!(" {}={:.3}", stage.label(), at),
                None => format!(" {}=none", stage.label()),
            });
        }
        if let Some(at) = self.cancelled_at {
            line.push_str(&format!(" cancelled={at:.3}"));
        }
        line
    }
}

/// Fixed-capacity ring of recent wakes.
#[derive(Clone, Debug)]
pub struct WakeTrace {
    samples: VecDeque<WakeSample>,
}

impl Default for WakeTrace {
    fn default() -> Self {
        Self {
            samples: VecDeque::with_capacity(WAKE_TRACE_CAPACITY),
        }
    }
}

impl WakeTrace {
    /// Maximum retained samples.
    pub const fn capacity(&self) -> usize {
        WAKE_TRACE_CAPACITY
    }

    /// Samples oldest to newest.
    pub fn samples(&self) -> impl DoubleEndedIterator<Item = &WakeSample> + ExactSizeIterator {
        self.samples.iter()
    }

    /// Most recent sample, complete or in flight.
    pub fn latest(&self) -> Option<&WakeSample> {
        self.samples.back()
    }

    /// Whether a wake is in flight.
    pub fn is_pending(&self) -> bool {
        self.samples.back().is_some_and(WakeSample::is_pending)
    }

    /// Starts a sample unless one is already in flight.
    pub fn begin_if_idle(&mut self, origin: NotchPhase, now: f64) -> bool {
        if self.is_pending() {
            return false;
        }
        if self.samples.len() == WAKE_TRACE_CAPACITY {
            self.samples.pop_front();
        }
        self.samples.push_back(WakeSample {
            origin,
            entered_at: now,
            ..WakeSample::default()
        });
        true
    }

    /// Starts a sample unconditionally, dropping the oldest when full.
    pub fn begin(&mut self, origin: NotchPhase, now: f64) {
        if self.samples.len() == WAKE_TRACE_CAPACITY {
            self.samples.pop_front();
        }
        self.samples.push_back(WakeSample {
            origin,
            entered_at: now,
            ..WakeSample::default()
        });
    }

    /// Marks the first occurrence of a monotonic stage on the in-flight wake.
    pub fn mark(&mut self, stage: WakeStage, now: f64) -> bool {
        let Some(sample) = self.samples.back_mut().filter(|s| s.is_pending()) else {
            return false;
        };
        let slot: Option<&mut Option<f64>> = match stage {
            WakeStage::Entered => None,
            WakeStage::Prewarm => Some(&mut sample.prewarm_at),
            WakeStage::Surface => Some(&mut sample.surface_at),
            WakeStage::FirstFrame => Some(&mut sample.first_frame_at),
            WakeStage::Content => Some(&mut sample.content_at),
            WakeStage::Settled => Some(&mut sample.settled_at),
        };
        let Some(slot) = slot else {
            return false;
        };
        if slot.is_some() {
            return false;
        }
        *slot = Some(now);
        true
    }

    /// Marks a wake cancelled before it opened (the pointer left during the hover delay).
    pub fn cancel_if_pending(&mut self, now: f64) -> bool {
        let Some(sample) = self.samples.back_mut().filter(|s| s.is_pending()) else {
            return false;
        };
        sample.cancelled_at = Some(now);
        true
    }

    /// Forgets the newest sample, for a wake that turned out not to happen.
    pub fn discard_latest(&mut self) {
        self.samples.pop_back();
    }

    /// Removes every retained sample.
    pub fn clear(&mut self) {
        self.samples.clear();
    }

    /// Diagnostics line for the newest complete wake, when its first frame and settle exist.
    pub fn settled_diagnostics(&self) -> Option<String> {
        let sample = self.samples.back()?;
        sample.settled_at?;
        Some(sample.diagnostics_line())
    }
}
