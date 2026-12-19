//! One motion vocabulary mapping semantic transitions to Core Animation spring parameters.

use std::f64::consts::TAU;

/// Duration and bounce of a semantic motion; bounce 0 is critically damped.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringPhysics {
    pub duration: f64,
    pub bounce: f64,
}

/// Core Animation `CASpringAnimation` inputs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaSpringParams {
    pub mass: f64,
    pub stiffness: f64,
    pub damping: f64,
    pub initial_velocity: f64,
}

impl SpringPhysics {
    /// Converts duration/bounce to exact physical spring constants with mass 1.
    ///
    /// `omega = 2*pi/duration`, `k = omega^2`, `zeta = 1 - bounce` (bounce >= 0),
    /// `c = 2*zeta*omega`.
    pub fn ca(&self) -> CaSpringParams {
        let duration = if self.duration.is_finite() && self.duration >= 1e-4 {
            self.duration
        } else {
            1e-4
        };
        let bounce = if self.bounce.is_finite() {
            self.bounce.clamp(-1.0, 0.95)
        } else {
            0.0
        };
        let omega = TAU / duration;
        let zeta = 1.0 - bounce;
        let mass = 1.0;
        CaSpringParams {
            mass,
            stiffness: omega * omega * mass,
            damping: 2.0 * zeta * omega * mass,
            initial_velocity: 0.0,
        }
    }
}

/// Reduced-motion feedback duration in seconds.
pub const REDUCED_MOTION_FEEDBACK_SECS: f64 = 0.12;

/// Per-tree resolved motion context (reduce-motion evaluated once at construction).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MotionContext {
    reduce_motion: bool,
}

impl MotionContext {
    pub const fn new(reduce_motion: bool) -> Self {
        Self { reduce_motion }
    }

    pub const fn reduce_motion(&self) -> bool {
        self.reduce_motion
    }
}

/// Semantic motion kinds shared by Notch (Core Animation) and Settings (AppKit).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MotionKind {
    NotchEnter,
    NotchExit,
    ContentReveal,
    CompactPill,
    TabCapsule,
    Control,
    Toggle,
    SettingsTab,
    DropZone,
    ShelfCard,
    CalendarSelection,
    Feedback,
}

impl MotionKind {
    pub const ALL: [MotionKind; 12] = [
        Self::NotchEnter,
        Self::NotchExit,
        Self::ContentReveal,
        Self::CompactPill,
        Self::TabCapsule,
        Self::Control,
        Self::Toggle,
        Self::SettingsTab,
        Self::DropZone,
        Self::ShelfCard,
        Self::CalendarSelection,
        Self::Feedback,
    ];

    /// Resolves duration, bounce and travel scale for this kind in the given motion context.
    pub fn spec(self, ctx: &MotionContext) -> MotionSpec {
        if ctx.reduce_motion() {
            return MotionSpec {
                spring: SpringPhysics {
                    duration: REDUCED_MOTION_FEEDBACK_SECS,
                    bounce: 0.0,
                },
                duration: REDUCED_MOTION_FEEDBACK_SECS,
                travel_scale: 0.0,
                reduced_motion: true,
            };
        }
        let (duration, bounce, travel_scale) = match self {
            Self::NotchEnter => (0.34, 0.18, 1.0),
            Self::NotchExit => (0.26, 0.0, 1.0),
            Self::ContentReveal => (0.22, 0.0, 0.6),
            Self::CompactPill => (0.32, 0.12, 1.0),
            Self::TabCapsule => (0.28, 0.10, 0.8),
            Self::Control => (0.20, 0.05, 0.5),
            Self::Toggle => (0.22, 0.15, 0.7),
            Self::SettingsTab => (0.18, 0.0, 0.4),
            Self::DropZone => (0.24, 0.12, 0.8),
            Self::ShelfCard => (0.26, 0.10, 0.8),
            Self::CalendarSelection => (0.20, 0.10, 0.5),
            Self::Feedback => (0.16, 0.08, 0.4),
        };
        MotionSpec {
            spring: SpringPhysics { duration, bounce },
            duration,
            travel_scale,
            reduced_motion: false,
        }
    }

    /// Core Animation spring parameters for this kind.
    pub fn ca_spring(self, ctx: &MotionContext) -> CaSpringParams {
        self.spec(ctx).spring.ca()
    }
}

/// Fully resolved motion for one transition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionSpec {
    pub spring: SpringPhysics,
    pub duration: f64,
    pub travel_scale: f64,
    pub reduced_motion: bool,
}

impl MotionSpec {
    pub fn ca(&self) -> CaSpringParams {
        self.spring.ca()
    }
}
