//! Typed preflight checks. They are the refusals and setup steps today's shell Gate performs
//! before it starts a Test Session. A failed check stops the run before any stage starts.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::stage::CommandSpec;

/// Which verdict a failed preflight produces. A tool build or canary identity mismatch is a
/// Harness failure; a leaked visible-mode variable, a production app path or an occupied Test
/// Session is an Environment refusal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreflightFailure {
    Harness,
    Environment,
}

/// The mechanical check. The executor adapters interpret these; the planner only orders them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum PreflightSpec {
    /// The named environment variable must be unset or empty.
    EnvUnset { name: String },
    /// The path must not begin with the refused prefix (`/Applications`).
    PathPrefixRefused { path: String, prefix: String },
    /// The path must exist.
    PathExists { path: String },
    /// The app's `CFBundleIdentifier` must not be the production id.
    BundleIdNot { app: String, forbidden: String },
    /// The app must not be a quick-marked bundle. A memory, latency, calibration, packaging or
    /// release stage must never measure a quick build.
    AppNotQuick { app: String },
    /// The preparation manifest must exist and be readable. The away command additionally
    /// checks its key and every recorded digest before it starts.
    PreparedAway { manifest: String },
    /// No process may be running from this app's `Contents/MacOS/`. A dev Glance the gate did
    /// not start would take the front or the keyboard from the test app.
    NoRunningAppUnder { app: String },
    /// The canary app must match the named entry in the identity file (bundle id and sha256).
    CanaryIdentity {
        app: String,
        identity: String,
        key: String,
    },
    /// The virtual-session current marker must be absent or empty.
    CurrentSessionAbsent { marker: String },
    /// A Python source check kept from today's Gate (the user-path no-direct-action guard).
    Python {
        program: String,
        code: String,
        args: Vec<String>,
    },
    /// A build or setup command. A non-zero exit fails preflight.
    Command { command: CommandSpec },
    /// Build a tool only when its executable is absent (today's `[ -x ... ] || build.sh`).
    CommandIfMissing { probe: String, command: CommandSpec },
    /// A probe that runs only when its program exists; absent is not a failure.
    OptionalCommand { command: CommandSpec },
}

/// One typed precondition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightCheck {
    pub id: String,
    pub description: String,
    pub failure: PreflightFailure,
    pub spec: PreflightSpec,
}

/// The result the executor reports for one preflight check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightResult {
    pub ok: bool,
    /// A short reason; for a command, its exit status and the tail of its output.
    pub detail: String,
    /// True only for an `OptionalCommand` whose program is absent.
    pub skipped: bool,
}

impl PreflightResult {
    pub fn ok(detail: impl Into<String>) -> Self {
        Self {
            ok: true,
            detail: detail.into(),
            skipped: false,
        }
    }

    pub fn failed(detail: impl Into<String>) -> Self {
        Self {
            ok: false,
            detail: detail.into(),
            skipped: false,
        }
    }

    pub fn skipped(detail: impl Into<String>) -> Self {
        Self {
            ok: true,
            detail: detail.into(),
            skipped: true,
        }
    }
}

/// Build a shell-command preflight check.
pub fn command_check(
    id: &str,
    description: &str,
    failure: PreflightFailure,
    command: CommandSpec,
) -> PreflightCheck {
    PreflightCheck {
        id: id.to_owned(),
        description: description.to_owned(),
        failure,
        spec: PreflightSpec::Command { command },
    }
}

/// Build a check that runs only when the probe executable is absent.
pub fn command_if_missing_check(
    id: &str,
    description: &str,
    failure: PreflightFailure,
    probe: &str,
    command: CommandSpec,
) -> PreflightCheck {
    PreflightCheck {
        id: id.to_owned(),
        description: description.to_owned(),
        failure,
        spec: PreflightSpec::CommandIfMissing {
            probe: probe.to_owned(),
            command,
        },
    }
}

/// Build an optional-probe preflight check.
pub fn optional_command_check(
    id: &str,
    description: &str,
    failure: PreflightFailure,
    command: CommandSpec,
) -> PreflightCheck {
    PreflightCheck {
        id: id.to_owned(),
        description: description.to_owned(),
        failure,
        spec: PreflightSpec::OptionalCommand { command },
    }
}

/// A command with no environment. Kept for the catalog to stay terse.
pub fn command(program: &str, args: &[&str]) -> CommandSpec {
    CommandSpec {
        program: program.to_owned(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        env: BTreeMap::new(),
        cwd: None,
    }
}
