//! Pure hidden-gate guard, wired into the virtual-session Settings matrix.
//!
//! The hidden tier may run while the user works. It is not enough that the Settings window ends
//! below the wallpaper: the run must add no user-visible window and must never make the test
//! process frontmost. A test-owned window is hidden only when its WindowServer layer sits inside
//! the virtual session's band `[base, lowest_wallpaper)`. This module decides those rules from
//! snapshots; the live capture lives in the matrix test.

use glance_core::focus::FrontmostApp;

/// The virtual session's below-wallpaper band. `lowest_wallpaper` is the lowest full-screen
/// wallpaper layer; a window at or above it would be visible to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HiddenBand {
    base: i32,
    lowest_wallpaper: i32,
}

impl HiddenBand {
    pub const fn new(base: i32, lowest_wallpaper: i32) -> Self {
        Self {
            base,
            lowest_wallpaper,
        }
    }

    pub const fn base(&self) -> i32 {
        self.base
    }

    pub const fn lowest_wallpaper(&self) -> i32 {
        self.lowest_wallpaper
    }

    /// True only for a layer strictly below the wallpaper and at/above the session base.
    pub const fn contains(&self, layer: i32) -> bool {
        layer >= self.base && layer < self.lowest_wallpaper
    }
}

impl std::fmt::Display for HiddenBand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}..{})", self.base, self.lowest_wallpaper)
    }
}

/// One on-screen window from `CGWindowListCopyWindowInfo(.optionOnScreenOnly)`.
///
/// A hidden-session window can still appear in the list; visibility is decided by its layer.
/// Size and alpha are recorded because a failure must say exactly what the user could have seen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OnScreenWindow {
    pub window_id: u64,
    pub pid: i32,
    pub layer: i32,
    pub width: f64,
    pub height: f64,
    pub alpha: f64,
}

impl OnScreenWindow {
    pub const fn new(
        window_id: u64,
        pid: i32,
        layer: i32,
        width: f64,
        height: f64,
        alpha: f64,
    ) -> Self {
        Self {
            window_id,
            pid,
            layer,
            width,
            height,
            alpha,
        }
    }
}

impl std::fmt::Display for OnScreenWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} pid={} layer={} size={:.0}x{:.0} alpha={:.2}",
            self.window_id, self.pid, self.layer, self.width, self.height, self.alpha
        )
    }
}

/// The WindowServer projection the hidden guard compares: who is frontmost, and which windows
/// are on screen. Off-screen windows are absent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HiddenGateSnapshot {
    pub frontmost: Option<FrontmostApp>,
    pub windows: Vec<OnScreenWindow>,
}

impl HiddenGateSnapshot {
    pub fn new(frontmost: Option<FrontmostApp>, mut windows: Vec<OnScreenWindow>) -> Self {
        windows.sort_by_key(|window| (window.layer, window.window_id));
        Self { frontmost, windows }
    }

    pub fn windows_owned_by(&self, pid: i32) -> impl Iterator<Item = &OnScreenWindow> {
        self.windows.iter().filter(move |window| window.pid == pid)
    }

    /// Stable one-line projection for gate logs and failure messages.
    pub fn label(&self) -> String {
        snapshot_label(self)
    }
}

/// When a snapshot was taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HiddenGatePhase {
    Before,
    During,
    After,
}

/// The first rule a snapshot broke.
#[derive(Clone, Debug, PartialEq)]
pub enum HiddenGateViolation {
    FrontmostUnknown {
        phase: HiddenGatePhase,
    },
    TestProcessFrontmost {
        phase: HiddenGatePhase,
        pid: i32,
    },
    /// Every test-owned window at the failing sample, with the layer that put it outside the
    /// virtual session's band.
    TestWindowOutsideBand {
        phase: HiddenGatePhase,
        band: HiddenBand,
        windows: Vec<OnScreenWindow>,
    },
}

impl std::fmt::Display for HiddenGateViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::FrontmostUnknown { phase } => {
                write!(f, "frontmost app unknown at {phase:?}")
            }
            Self::TestProcessFrontmost { phase, pid } => {
                write!(f, "test process {pid} was frontmost at {phase:?}")
            }
            Self::TestWindowOutsideBand {
                phase,
                band,
                windows,
            } => {
                let windows: Vec<String> = windows.iter().map(ToString::to_string).collect();
                write!(
                    f,
                    "test windows outside the hidden band {band} at {phase:?}: [{}]",
                    windows.join("; ")
                )
            }
        }
    }
}

/// Collected evidence for one hidden-gate run.
#[derive(Clone, Debug, PartialEq)]
pub struct HiddenGateReport {
    band: HiddenBand,
    baseline: HiddenGateSnapshot,
    after: HiddenGateSnapshot,
    samples: u64,
    violation: Option<HiddenGateViolation>,
}

impl HiddenGateReport {
    pub fn is_hidden(&self) -> bool {
        self.violation.is_none()
    }

    pub const fn violation(&self) -> Option<&HiddenGateViolation> {
        self.violation.as_ref()
    }

    pub const fn band(&self) -> HiddenBand {
        self.band
    }

    pub fn frontmost_changed(&self) -> bool {
        self.baseline.frontmost != self.after.frontmost
    }

    pub fn windows_changed(&self) -> bool {
        self.baseline.windows != self.after.windows
    }

    pub const fn samples(&self) -> u64 {
        self.samples
    }

    pub fn summary(&self) -> String {
        format!("{}", self)
    }
}

impl std::fmt::Display for HiddenGateReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "hidden={} band={} samples={} frontmost_changed={} windows_changed={} baseline={} after={}",
            self.is_hidden(),
            self.band,
            self.samples,
            self.frontmost_changed(),
            self.windows_changed(),
            snapshot_label(&self.baseline),
            snapshot_label(&self.after)
        )?;
        if let Some(violation) = &self.violation {
            write!(f, " violation={violation}")?;
        }
        Ok(())
    }
}

fn snapshot_label(snapshot: &HiddenGateSnapshot) -> String {
    let front = snapshot.frontmost.as_ref().map_or_else(
        || String::from("unknown"),
        |app| match app.bundle_id() {
            Some(bundle) => format!("{}:{bundle}", app.pid()),
            None => app.pid().to_string(),
        },
    );
    let windows: Vec<String> = snapshot.windows.iter().map(ToString::to_string).collect();
    format!("front={front} windows=[{}]", windows.join(","))
}

/// The hidden-gate guard for one process.
pub struct HiddenGate {
    pid: i32,
    band: HiddenBand,
    baseline: HiddenGateSnapshot,
    samples: u64,
    violation: Option<HiddenGateViolation>,
}

impl HiddenGate {
    pub fn new(pid: i32, band: HiddenBand, baseline: HiddenGateSnapshot) -> Self {
        let mut gate = Self {
            pid,
            band,
            baseline: baseline.clone(),
            samples: 0,
            violation: None,
        };
        gate.observe(HiddenGatePhase::Before, &baseline);
        gate
    }

    /// Records the first violation and returns it. Later calls still count samples for the
    /// report, but the first failure names the moment the gate went red.
    pub fn observe(
        &mut self,
        phase: HiddenGatePhase,
        snapshot: &HiddenGateSnapshot,
    ) -> Option<HiddenGateViolation> {
        self.samples += 1;
        let violation = self.check(phase, snapshot);
        if self.violation.is_none() {
            self.violation = violation.clone();
        }
        violation
    }

    fn check(
        &self,
        phase: HiddenGatePhase,
        snapshot: &HiddenGateSnapshot,
    ) -> Option<HiddenGateViolation> {
        let Some(frontmost) = &snapshot.frontmost else {
            return Some(HiddenGateViolation::FrontmostUnknown { phase });
        };
        if frontmost.pid() == self.pid {
            return Some(HiddenGateViolation::TestProcessFrontmost {
                phase,
                pid: self.pid,
            });
        }
        let windows: Vec<OnScreenWindow> = snapshot.windows_owned_by(self.pid).copied().collect();
        if windows
            .iter()
            .any(|window| !self.band.contains(window.layer))
        {
            return Some(HiddenGateViolation::TestWindowOutsideBand {
                phase,
                band: self.band,
                windows,
            });
        }
        None
    }

    pub fn finish(mut self, after: HiddenGateSnapshot) -> HiddenGateReport {
        self.observe(HiddenGatePhase::After, &after);
        HiddenGateReport {
            band: self.band,
            baseline: self.baseline,
            after,
            samples: self.samples,
            violation: self.violation,
        }
    }
}
