//! One motion language for Glance.
//!
//! Every surface that moves — the notch shell, its content reveal, the compact pill, the tab
//! capsule, Settings controls and tabs, drop zones, Shelf cards, calendar selection and the media
//! spectrum — reads its spring from this one [`MotionSpec`]. The persisted
//! [`MotionSpeed`] preference scales every duration together, and Reduce Motion replaces travel
//! with instant or short, non-moving feedback.

use std::hash::{Hash, Hasher};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Lowest supported animation-speed multiplier (`Calm`).
pub const MOTION_SPEED_MIN: f32 = 0.5;
/// Highest supported animation-speed multiplier (`Snappy`).
pub const MOTION_SPEED_MAX: f32 = 2.0;
/// Default animation-speed multiplier (`Balanced`).
pub const MOTION_SPEED_DEFAULT: f32 = 1.0;

/// Short spring used for colour/opacity feedback under Reduce Motion.
pub const REDUCED_MOTION_FEEDBACK_SECS: f32 = 0.12;

/// The three named animation-speed detents exposed in Settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MotionSpeedTier {
    /// Half speed: the notch takes twice as long to settle.
    Calm,
    /// The shipped default.
    #[default]
    Balanced,
    /// Double speed.
    Snappy,
}

impl MotionSpeedTier {
    /// All detents in display order.
    pub const ALL: [Self; 3] = [Self::Calm, Self::Balanced, Self::Snappy];

    /// The multiplier this detent selects.
    pub const fn speed(self) -> f32 {
        match self {
            Self::Calm => 0.5,
            Self::Balanced => 1.0,
            Self::Snappy => 2.0,
        }
    }

    /// The label shown on the Settings detent.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Calm => "Calm",
            Self::Balanced => "Balanced",
            Self::Snappy => "Snappy",
        }
    }
}

/// Persisted animation-speed multiplier, always held inside [`MOTION_SPEED_MIN`]..=
/// [`MOTION_SPEED_MAX`].
///
/// A clamped newtype keeps [`AppConfig`](crate::config::AppConfig) `Eq` while still persisting the
/// value as a plain TOML float (`motion_speed = 1.0`).
#[derive(Clone, Copy, Debug)]
pub struct MotionSpeed(f32);

impl Default for MotionSpeed {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl MotionSpeed {
    /// The Balanced default (`1.0×`).
    pub const DEFAULT: Self = Self(MOTION_SPEED_DEFAULT);

    /// Clamps `speed` into the supported range; a non-finite value falls back to Balanced.
    pub const fn new(speed: f32) -> Self {
        if !speed.is_finite() {
            return Self::DEFAULT;
        }
        if speed < MOTION_SPEED_MIN {
            Self(MOTION_SPEED_MIN)
        } else if speed > MOTION_SPEED_MAX {
            Self(MOTION_SPEED_MAX)
        } else {
            Self(speed)
        }
    }

    /// The raw multiplier.
    pub const fn get(self) -> f32 {
        self.0
    }

    /// The nearest named detent.
    pub fn tier(self) -> MotionSpeedTier {
        let mut best = MotionSpeedTier::Balanced;
        let mut best_delta = f32::INFINITY;
        for tier in MotionSpeedTier::ALL {
            let delta = (tier.speed() - self.0).abs();
            if delta < best_delta {
                best_delta = delta;
                best = tier;
            }
        }
        best
    }

    /// Scales one base duration (seconds) by this speed.
    pub fn scale_secs(self, base_secs: f64) -> f64 {
        base_secs / f64::from(self.0)
    }
}

impl PartialEq for MotionSpeed {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl Eq for MotionSpeed {}

impl Hash for MotionSpeed {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.to_bits().hash(state);
    }
}

impl From<f32> for MotionSpeed {
    fn from(speed: f32) -> Self {
        Self::new(speed)
    }
}

impl From<MotionSpeed> for f32 {
    fn from(speed: MotionSpeed) -> Self {
        speed.get()
    }
}

impl From<MotionSpeedTier> for MotionSpeed {
    fn from(tier: MotionSpeedTier) -> Self {
        Self::new(tier.speed())
    }
}

impl Serialize for MotionSpeed {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_f32(self.0)
    }
}

impl<'de> Deserialize<'de> for MotionSpeed {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        f32::deserialize(deserializer).map(Self::new)
    }
}

/// A critically/under/over-damped spring with mass 1, described by perceptual duration and
/// bounce.
///
/// `Spring::new(duration, bounce)` maps exactly like SwiftUI's `Spring(duration:bounce:)`:
///
/// ```text
/// ω = 2π / duration          stiffness k = ω²   (mass 1)
/// ζ = 1 − bounce             (bounce ≥ 0)       damping   c = 2ζω
/// ζ = 1 / (1 + bounce)       (bounce < 0, overdamped)
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    /// Perceptual duration in seconds (the undamped period).
    pub duration: f32,
    /// −1 < bounce < 1. 0 is critically damped, > 0 overshoots, < 0 is overdamped.
    pub bounce: f32,
}

impl Spring {
    /// `Spring(duration:bounce:)`. Panics (also in `const` contexts) on a non-positive duration
    /// or a bounce outside (−1, 1).
    pub const fn new(duration: f32, bounce: f32) -> Spring {
        assert!(
            duration > 0.0 && duration < 1e4,
            "spring duration must be positive seconds"
        );
        assert!(
            bounce > -1.0 && bounce < 1.0,
            "spring bounce must be in (-1, 1)"
        );
        Spring { duration, bounce }
    }

    /// No motion: enters and leaves in the frame it starts.
    pub const NONE: Spring = Spring::new(1e-6, 0.0);
}

/// Every named spring and duration in Glance's motion language.
///
/// Build it with [`MotionSpec::standard`] / [`MotionSpec::from_speed`] and override it with
/// [`MotionSpec::resolved`] for Reduce Motion. Consumers must not define their own animation
/// durations.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionSpec {
    /// The notch shell growing open (the hero motion).
    pub notch_enter: Spring,
    /// The notch shell shrinking closed.
    pub notch_exit: Spring,
    /// The expanded body's own reveal/colour feedback.
    pub content_reveal: Spring,
    /// The compact live-activity pill appearing.
    pub compact_pill: Spring,
    /// The single matched Home/Shelf capsule flight.
    pub tab_capsule: Spring,
    /// Buttons, segmented controls and nav pills.
    pub control: Spring,
    /// Toggle-switch thumbs.
    pub toggle: Spring,
    /// Settings tab content entering/leaving.
    pub settings_tab: Spring,
    /// Drop-zone highlight and rejection feedback.
    pub drop_zone: Spring,
    /// Shelf cards and thumbnails.
    pub shelf_card: Spring,
    /// Calendar day selection.
    pub calendar_selection: Spring,
    /// The compact media equalizer's burst.
    pub media_spectrum: Spring,
    /// Legacy delay before the expanded body mounts while the shell grows, in seconds.
    ///
    /// The v1.2 first-frame content path mounts the body on the first visible grow frame and
    /// clips it to the shell, so this gate is zero at every speed (and under Reduce Motion).
    pub content_mount_delay_secs: f64,
    /// Time the shell may take to land before a deferred collapse command runs, in seconds.
    pub collapse_settle_secs: f64,
    /// Length of the media equalizer's intro burst, in seconds.
    pub spectrum_burst_secs: f64,
    /// Final blend from the equalizer burst into its poised equilibrium, in seconds.
    pub spectrum_settle_blend_secs: f64,
    speed: MotionSpeed,
    reduced_motion: bool,
}

impl MotionSpec {
    /// The shipped `1.0×` motion language.
    pub const STANDARD: Self = Self {
        notch_enter: Spring::new(0.36, 0.0),
        notch_exit: Spring::new(0.24, 0.0),
        content_reveal: Spring::new(0.20, 0.0),
        compact_pill: Spring::new(0.30, 0.04),
        tab_capsule: Spring::new(0.22, 0.0),
        control: Spring::new(0.20, 0.0),
        toggle: Spring::new(0.20, 0.04),
        settings_tab: Spring::new(0.22, 0.0),
        drop_zone: Spring::new(0.18, 0.0),
        shelf_card: Spring::new(0.20, 0.0),
        calendar_selection: Spring::new(0.18, 0.0),
        media_spectrum: Spring::new(0.24, 0.0),
        content_mount_delay_secs: 0.0,
        collapse_settle_secs: 0.26,
        spectrum_burst_secs: 1.8,
        spectrum_settle_blend_secs: 0.35,
        speed: MotionSpeed::DEFAULT,
        reduced_motion: false,
    };

    /// The shipped `1.0×` motion language.
    pub const fn standard() -> Self {
        Self::STANDARD
    }

    /// Every named duration divided by `speed`; bounce is preserved.
    pub fn from_speed(speed: MotionSpeed) -> Self {
        let speed = MotionSpeed::new(speed.get());
        let multiplier = speed.get();
        Self {
            notch_enter: scale_spring(Self::STANDARD.notch_enter, multiplier),
            notch_exit: scale_spring(Self::STANDARD.notch_exit, multiplier),
            content_reveal: scale_spring(Self::STANDARD.content_reveal, multiplier),
            compact_pill: scale_spring(Self::STANDARD.compact_pill, multiplier),
            tab_capsule: scale_spring(Self::STANDARD.tab_capsule, multiplier),
            control: scale_spring(Self::STANDARD.control, multiplier),
            toggle: scale_spring(Self::STANDARD.toggle, multiplier),
            settings_tab: scale_spring(Self::STANDARD.settings_tab, multiplier),
            drop_zone: scale_spring(Self::STANDARD.drop_zone, multiplier),
            shelf_card: scale_spring(Self::STANDARD.shelf_card, multiplier),
            calendar_selection: scale_spring(Self::STANDARD.calendar_selection, multiplier),
            media_spectrum: scale_spring(Self::STANDARD.media_spectrum, multiplier),
            content_mount_delay_secs: speed.scale_secs(Self::STANDARD.content_mount_delay_secs),
            collapse_settle_secs: speed.scale_secs(Self::STANDARD.collapse_settle_secs),
            spectrum_burst_secs: speed.scale_secs(Self::STANDARD.spectrum_burst_secs),
            spectrum_settle_blend_secs: speed.scale_secs(Self::STANDARD.spectrum_settle_blend_secs),
            speed,
            reduced_motion: false,
        }
    }

    /// The active motion language, honouring Reduce Motion over the speed preference.
    pub fn resolved(speed: MotionSpeed, reduced_motion: bool) -> Self {
        if reduced_motion {
            Self::reduced_from_speed(MotionSpeed::new(speed.get()))
        } else {
            Self::from_speed(speed)
        }
    }

    /// Reduce Motion: no large travel, only instant or short non-moving feedback.
    pub const fn reduced() -> Self {
        Self::reduced_from_speed(MotionSpeed::DEFAULT)
    }

    const fn reduced_from_speed(speed: MotionSpeed) -> Self {
        let feedback = Spring::new(REDUCED_MOTION_FEEDBACK_SECS, 0.0);
        Self {
            notch_enter: Spring::NONE,
            notch_exit: Spring::NONE,
            content_reveal: feedback,
            compact_pill: Spring::NONE,
            tab_capsule: Spring::NONE,
            control: feedback,
            toggle: feedback,
            settings_tab: feedback,
            drop_zone: Spring::NONE,
            shelf_card: feedback,
            calendar_selection: feedback,
            media_spectrum: feedback,
            content_mount_delay_secs: 0.0,
            collapse_settle_secs: 0.0,
            spectrum_burst_secs: REDUCED_MOTION_FEEDBACK_SECS as f64,
            spectrum_settle_blend_secs: 0.0,
            speed,
            reduced_motion: true,
        }
    }

    /// The configured speed multiplier.
    pub const fn speed(&self) -> MotionSpeed {
        self.speed
    }

    /// Whether this spec is the Reduce Motion override.
    pub const fn is_reduced(&self) -> bool {
        self.reduced_motion
    }

    /// The Settings speed control is disabled while Reduce Motion is on.
    pub const fn speed_control_enabled(&self) -> bool {
        !self.reduced_motion
    }
}

fn scale_spring(spring: Spring, multiplier: f32) -> Spring {
    Spring::new(spring.duration / multiplier, spring.bounce)
}
