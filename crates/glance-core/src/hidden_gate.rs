//! Pure hidden-gate guard, wired into the virtual-session Settings matrix.
//!
//! The hidden tier may run while the user works. It is therefore not enough that the Settings
//! window ends below the wallpaper: the run must add no on-screen window and must never make the
//! test process frontmost. This module decides those rules from recorded snapshots; the live
//! capture lives in the matrix test.

use crate::focus::FrontmostApp;

/// One on-screen window from `CGWindowListCopyWindowInfo(.optionOnScreenOnly)`.
///
/// `layer` is WindowServer's level. A hidden-session window sits below the lowest full-screen
/// wallpaper layer; it can still appear in the list, but the user cannot see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OnScreenWindow {
    pub window_id: u64,
    pub pid: i32,
    pub layer: i32,
}

impl OnScreenWindow {
    pub const fn new(window_id: u64, pid: i32, layer: i32) -> Self {
        Self {
            window_id,
            pid,
            layer,
        }
    }
}

/// The WindowServer projection the hidden guard compares: who is frontmost, and which windows
/// are on screen. Off-screen and below-wallpaper windows are absent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HiddenGateSnapshot {
    pub frontmost: Option<FrontmostApp>,
    pub windows: Vec<OnScreenWindow>,
}

impl HiddenGateSnapshot {
    pub fn new(frontmost: Option<FrontmostApp>, mut windows: Vec<OnScreenWindow>) -> Self {
        windows.sort_unstable();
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenGateViolation {
    FrontmostUnknown {
        phase: HiddenGatePhase,
    },
    TestProcessFrontmost {
        phase: HiddenGatePhase,
    },
    TestWindowOnScreen {
        phase: HiddenGatePhase,
        window_id: u64,
    },
}

impl std::fmt::Display for HiddenGateViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::FrontmostUnknown { phase } => {
                write!(f, "frontmost app unknown at {phase:?}")
            }
            Self::TestProcessFrontmost { phase } => {
                write!(f, "the test process was frontmost at {phase:?}")
            }
            Self::TestWindowOnScreen { phase, window_id } => {
                write!(f, "test window {window_id} was on screen at {phase:?}")
            }
        }
    }
}

/// Collected evidence for one hidden-gate run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HiddenGateReport {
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
            "hidden={} samples={} frontmost_changed={} windows_changed={} baseline={} after={}",
            self.is_hidden(),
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
    let windows: Vec<String> = snapshot
        .windows
        .iter()
        .map(|window| format!("{}:{}@{}", window.window_id, window.pid, window.layer))
        .collect();
    format!("front={front} windows=[{}]", windows.join(","))
}

/// The hidden-gate guard for one process.
pub struct HiddenGate {
    pid: i32,
    wallpaper_layer: i32,
    baseline: HiddenGateSnapshot,
    samples: u64,
    violation: Option<HiddenGateViolation>,
}

impl HiddenGate {
    pub fn new(pid: i32, wallpaper_layer: i32, baseline: HiddenGateSnapshot) -> Self {
        let mut gate = Self {
            pid,
            wallpaper_layer,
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
            return Some(HiddenGateViolation::TestProcessFrontmost { phase });
        }
        if let Some(window) = snapshot
            .windows_owned_by(self.pid)
            .find(|window| window.layer >= self.wallpaper_layer)
        {
            return Some(HiddenGateViolation::TestWindowOnScreen {
                phase,
                window_id: window.window_id,
            });
        }
        None
    }

    pub fn finish(mut self, after: HiddenGateSnapshot) -> HiddenGateReport {
        self.observe(HiddenGatePhase::After, &after);
        HiddenGateReport {
            baseline: self.baseline,
            after,
            samples: self.samples,
            violation: self.violation,
        }
    }
}
