//! Subsystem startup health (#119, audit 02-F2).
//!
//! Every startup subsystem reports its outcome once, and the report is written to the
//! diagnostic log as exactly one `subsystem.health` event per subsystem:
//!
//! ```text
//! lvl=info code=subsystem.health subsystem=tray status=healthy reason=
//! lvl=error code=subsystem.health subsystem=tray status=failed reason=install_returned_none
//! ```
//!
//! - **Emitted once.** [`HealthRegistry::record`] emits on the first record for a kind and
//!   returns `true`; a later record for the same kind refreshes the stored entry silently and
//!   returns `false`. Later transitions (the overlay becoming available, lazy calendar first
//!   use, a hotkey registration refusal) therefore stay visible in
//!   [`SubsystemHealthReport`] without ever writing a second startup line.
//! - **Levels.** Healthy and Disabled are `info`, Degraded is `warn`, Failed is `error`.
//! - **Reasons are stable public tokens**, bounded and single-line (see
//!   [`MAX_REASON_CHARS`]): `install_returned_none`, `lazy_until_first_use`, `live_e2e`.
//!   Never pass personal content (paths, titles, app names) as a reason.
//! - **Non-fatal by construction.** Recording never fails and never panics the caller; a
//!   failed subsystem is one Failed entry while the rest of startup proceeds.
//!
//! The process registry ([`record`], [`install_option`], [`report`]) is the registry the
//! composition root (`glance-app`) records into and the typed harness snapshot reads. Tests
//! use a local [`HealthRegistry`] to stay isolated; its first records still emit through
//! [`crate::diag`] like any other event.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::diag::{self, Level};

/// Longest stored reason, in characters. Longer reasons are cut on a character boundary;
/// control characters are replaced with spaces, so a stored reason is always one line.
pub const MAX_REASON_CHARS: usize = 256;

/// One startup subsystem Glance installs. [`SubsystemKind::ALL`] is startup order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubsystemKind {
    /// The notch overlay panel (Rune `OverlayHandle`).
    #[default]
    Overlay,
    /// The menu-bar status item.
    Tray,
    /// The passive global edge (hover wake) monitor.
    EdgeMonitor,
    /// The screen-parameters (display change) observer.
    DisplayObserver,
    /// The full-screen Space monitor.
    FullscreenMonitor,
    /// The system sleep/wake power observer.
    PowerObserver,
    /// The media (Now Playing / Apple Music / Spotify) monitor.
    Media,
    /// The EventKit calendar adapter (lazy until first use).
    Calendar,
    /// The Shelf store and its startup load.
    Shelf,
    /// The scoped Shelf paste hotkey (`Cmd+V` while the notch holds the pointer).
    Hotkey,
    /// The battery monitor.
    Battery,
}

impl SubsystemKind {
    /// Every subsystem, in the order the composition root installs them.
    pub const ALL: [Self; 11] = [
        Self::Overlay,
        Self::Tray,
        Self::EdgeMonitor,
        Self::DisplayObserver,
        Self::FullscreenMonitor,
        Self::PowerObserver,
        Self::Media,
        Self::Calendar,
        Self::Shelf,
        Self::Hotkey,
        Self::Battery,
    ];

    /// Stable snake-case name used in the `subsystem=` log field and on the wire.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Overlay => "overlay",
            Self::Tray => "tray",
            Self::EdgeMonitor => "edge_monitor",
            Self::DisplayObserver => "display_observer",
            Self::FullscreenMonitor => "fullscreen_monitor",
            Self::PowerObserver => "power_observer",
            Self::Media => "media",
            Self::Calendar => "calendar",
            Self::Shelf => "shelf",
            Self::Hotkey => "hotkey",
            Self::Battery => "battery",
        }
    }
}

/// One subsystem's startup outcome.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubsystemStatus {
    /// Installed and working.
    Healthy,
    /// Installed but impaired (for example the Shelf recovered from a corrupt file).
    Degraded {
        /// Stable public reason token.
        reason: String,
    },
    /// Installation failed; the app keeps running everything else it can.
    Failed {
        /// Stable public reason token.
        reason: String,
    },
    /// Deliberately not installed this run (quiet probe, live-e2e harness, lazy).
    Disabled {
        /// Stable public reason token.
        reason: String,
    },
}

impl SubsystemStatus {
    /// Diagnostic level for the `subsystem.health` event.
    pub const fn level(&self) -> Level {
        match self {
            Self::Healthy | Self::Disabled { .. } => Level::Info,
            Self::Degraded { .. } => Level::Warn,
            Self::Failed { .. } => Level::Error,
        }
    }

    /// Stable snake-case name used in the `status=` log field and on the wire.
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Degraded { .. } => "degraded",
            Self::Failed { .. } => "failed",
            Self::Disabled { .. } => "disabled",
        }
    }

    /// The reason token, when the status carries one.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Healthy => None,
            Self::Degraded { reason } | Self::Failed { reason } | Self::Disabled { reason } => {
                Some(reason)
            }
        }
    }

    /// Whether this status means the subsystem is up and working.
    pub const fn is_healthy(&self) -> bool {
        matches!(self, Self::Healthy)
    }

    fn sanitized(self) -> Self {
        match self {
            Self::Healthy => Self::Healthy,
            Self::Degraded { reason } => Self::Degraded {
                reason: sanitize_reason(&reason),
            },
            Self::Failed { reason } => Self::Failed {
                reason: sanitize_reason(&reason),
            },
            Self::Disabled { reason } => Self::Disabled {
                reason: sanitize_reason(&reason),
            },
        }
    }
}

/// Cuts a reason to [`MAX_REASON_CHARS`] characters and flattens control characters to
/// spaces, so a stored reason is bounded and always fits one log line.
fn sanitize_reason(reason: &str) -> String {
    reason
        .chars()
        .take(MAX_REASON_CHARS)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// One subsystem's recorded outcome.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubsystemHealthEntry {
    subsystem: SubsystemKind,
    status: SubsystemStatus,
}

impl SubsystemHealthEntry {
    /// A new entry; the status reason is sanitized to the stored bound.
    pub fn new(subsystem: SubsystemKind, status: SubsystemStatus) -> Self {
        Self {
            subsystem,
            status: status.sanitized(),
        }
    }

    pub const fn subsystem(&self) -> SubsystemKind {
        self.subsystem
    }

    pub fn status(&self) -> &SubsystemStatus {
        &self.status
    }

    /// The entry's reason token, when its status carries one.
    pub fn reason(&self) -> Option<&str> {
        self.status.reason()
    }
}

/// An immutable summary of every recorded subsystem, for diagnostics and the typed
/// harness snapshot. Entries keep startup (first-record) order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubsystemHealthReport {
    entries: Vec<SubsystemHealthEntry>,
}

impl SubsystemHealthReport {
    /// A report over `entries`; reasons are sanitized to the stored bound.
    pub fn new(entries: Vec<SubsystemHealthEntry>) -> Self {
        Self {
            entries: entries
                .into_iter()
                .map(|entry| SubsystemHealthEntry::new(entry.subsystem, entry.status))
                .collect(),
        }
    }

    pub fn entries(&self) -> &[SubsystemHealthEntry] {
        &self.entries
    }

    pub fn get(&self, kind: SubsystemKind) -> Option<&SubsystemHealthEntry> {
        self.entries.iter().find(|entry| entry.subsystem == kind)
    }

    pub fn healthy_count(&self) -> usize {
        self.count_status(SubsystemStatus::Healthy.label())
    }

    pub fn degraded_count(&self) -> usize {
        self.count_status(
            SubsystemStatus::Degraded {
                reason: String::new(),
            }
            .label(),
        )
    }

    pub fn failed_count(&self) -> usize {
        self.count_status(
            SubsystemStatus::Failed {
                reason: String::new(),
            }
            .label(),
        )
    }

    pub fn disabled_count(&self) -> usize {
        self.count_status(
            SubsystemStatus::Disabled {
                reason: String::new(),
            }
            .label(),
        )
    }

    fn count_status(&self, label: &str) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.status.label() == label)
            .count()
    }

    /// Whether every recorded subsystem is Healthy. Vacuously true for an empty report:
    /// startup completeness is the caller's `entries().len()` check, not this predicate's.
    pub fn all_healthy(&self) -> bool {
        self.entries.iter().all(|entry| entry.status.is_healthy())
    }
}

/// The collector the composition root records startup outcomes into.
///
/// The first [`record`](Self::record) per kind emits exactly one `subsystem.health` event;
/// later records refresh the entry silently. See the module docs.
#[derive(Clone, Debug, Default)]
pub struct HealthRegistry {
    entries: Vec<SubsystemHealthEntry>,
}

impl HealthRegistry {
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Records `status` for `kind`, emitting the one `subsystem.health` event on the first
    /// record for that kind. Returns `true` when the event was emitted; a later record
    /// updates the stored entry in place and returns `false`.
    pub fn record(&mut self, kind: SubsystemKind, status: SubsystemStatus) -> bool {
        let entry = SubsystemHealthEntry::new(kind, status);
        if let Some(existing) = self.entries.iter_mut().find(|e| e.subsystem == kind) {
            existing.status = entry.status;
            return false;
        }
        diag::event(entry.status.level(), "subsystem.health")
            .field("subsystem", kind.name())
            .field("status", entry.status.label())
            .field("reason", entry.status.reason().unwrap_or_default())
            .emit();
        self.entries.push(entry);
        true
    }

    /// Records an `Option`-shaped install: `Some` is Healthy and hands the value back,
    /// `None` is Failed with `missing_reason` and hands back `None`. Startup continues
    /// either way; the caller keeps whatever installed.
    pub fn install_option<T>(
        &mut self,
        kind: SubsystemKind,
        installed: Option<T>,
        missing_reason: impl Into<String>,
    ) -> Option<T> {
        match installed {
            Some(value) => {
                self.record(kind, SubsystemStatus::Healthy);
                Some(value)
            }
            None => {
                self.record(
                    kind,
                    SubsystemStatus::Failed {
                        reason: missing_reason.into(),
                    },
                );
                None
            }
        }
    }

    pub fn entries(&self) -> &[SubsystemHealthEntry] {
        &self.entries
    }

    pub fn get(&self, kind: SubsystemKind) -> Option<&SubsystemHealthEntry> {
        self.entries.iter().find(|entry| entry.subsystem == kind)
    }

    pub fn failed_count(&self) -> usize {
        self.report().failed_count()
    }

    pub fn all_healthy(&self) -> bool {
        self.report().all_healthy()
    }

    /// The current summary, in first-record (startup) order.
    pub fn report(&self) -> SubsystemHealthReport {
        SubsystemHealthReport {
            entries: self.entries.clone(),
        }
    }
}

static PROCESS_HEALTH: Mutex<HealthRegistry> = Mutex::new(HealthRegistry::new());

fn with_process<R>(f: impl FnOnce(&mut HealthRegistry) -> R) -> R {
    let mut registry = PROCESS_HEALTH
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    f(&mut registry)
}

/// Records a startup outcome in the process registry, emitting the subsystem's one
/// `subsystem.health` event on its first record. See [`HealthRegistry::record`].
pub fn record(kind: SubsystemKind, status: SubsystemStatus) -> bool {
    with_process(|registry| registry.record(kind, status))
}

/// [`HealthRegistry::install_option`] against the process registry.
pub fn install_option<T>(
    kind: SubsystemKind,
    installed: Option<T>,
    missing_reason: impl Into<String>,
) -> Option<T> {
    with_process(|registry| registry.install_option(kind, installed, missing_reason))
}

/// The process registry's current entry for `kind`, if recorded.
pub fn entry(kind: SubsystemKind) -> Option<SubsystemHealthEntry> {
    with_process(|registry| registry.get(kind).cloned())
}

/// The process registry's current summary, in startup order.
pub fn report() -> SubsystemHealthReport {
    with_process(|registry| registry.report())
}
