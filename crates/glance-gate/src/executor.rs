//! The executor seam. Everything that touches a process, a file or a real device sits behind
//! this trait; tests use a fake and Linux never needs macOS for planner/runner tests.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::preflight::{PreflightCheck, PreflightResult};
use crate::stage::{ArtifactCheck, CheckFinding, CommandSpec, Input, Stage};
use crate::stored::{EvidenceDigest, ResolvedInput};

/// How urgently a stage should run. During a Discord call hidden stages get background
/// priority; a visible stage never starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Normal,
    Background,
}

/// A stage process the executor started. The token is the executor's ownership handle; the pid
/// and process group are recorded for the journal and for exact-stop proof. A runner may only
/// stop a handle the executor returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessHandle {
    pub token: u64,
    pub pid: u32,
    pub pgid: Option<u32>,
}

/// How a stopped stage is terminated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopMode {
    /// Terminate the exact process id the executor started.
    ExactPid,
    /// Terminate the process group created for the exact child.
    ProcessGroup,
}

/// A process exit, typed so the journal does not depend on shell conventions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitStatus {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

impl ExitStatus {
    pub fn success(code: i32) -> Self {
        Self {
            code: Some(code),
            signal: None,
        }
    }

    pub fn is_success(self) -> bool {
        self.code == Some(0) && self.signal.is_none()
    }
}

impl fmt::Display for ExitStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.code, self.signal) {
            (Some(code), _) => write!(f, "exit {code}"),
            (None, Some(signal)) => write!(f, "signal {signal}"),
            (None, None) => write!(f, "unknown exit"),
        }
    }
}

/// Poll result for a started stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Poll {
    Running,
    Finished(ExitStatus),
}

/// A signal the runner received and must clean up from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interrupt {
    signal: i32,
}

impl Interrupt {
    pub fn new(signal: i32) -> Self {
        Self { signal }
    }

    pub fn name(self) -> &'static str {
        match self.signal {
            libc::SIGINT => "SIGINT",
            libc::SIGTERM => "SIGTERM",
            libc::SIGHUP => "SIGHUP",
            _ => "signal",
        }
    }
}

/// A preflight outcome or a stage observation that could not be produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutorError {
    pub message: String,
    /// True when the program is absent; an optional stage is then skipped rather than failed.
    pub missing_program: bool,
}

impl ExecutorError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            missing_program: false,
        }
    }

    pub fn missing_program(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            missing_program: true,
        }
    }
}

impl fmt::Display for ExecutorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ExecutorError {}

/// The process, preflight and input seam.
pub trait Executor {
    /// Run one typed preflight check.
    fn preflight(&mut self, check: &PreflightCheck) -> Result<PreflightResult, ExecutorError>;

    /// Resolve the declared inputs to content fingerprints. A path input also returns the literal
    /// path as a reference so the key can canonicalise it; an unreadable input returns no
    /// fingerprint and the stage runs without a stored verdict. `declared_env` is the stage's
    /// own environment, which wins over the allowlisted parent environment.
    fn resolve(
        &mut self,
        inputs: &[Input],
        declared_env: &BTreeMap<String, String>,
    ) -> Result<Vec<ResolvedInput>, ExecutorError>;

    /// Forget cached file fingerprints, so the next `resolve` reads the files again.
    fn forget_inputs(&mut self) {}

    /// Start a stage process. `priority` is the runner's call, not the stage's.
    fn start(
        &mut self,
        command: &CommandSpec,
        priority: Priority,
    ) -> Result<ProcessHandle, ExecutorError>;

    /// Observe a started stage without blocking.
    fn poll(&mut self, handle: &ProcessHandle) -> Result<Poll, ExecutorError>;

    /// Read the stage's captured output. Only Scenario stages call this.
    fn output(&mut self, handle: &ProcessHandle) -> Result<String, ExecutorError>;

    /// Read the documents a typed [`ArtifactCheck`] names and evaluate them. A missing document
    /// is an executor error: the check never treats absence as a pass.
    fn artifact(&mut self, check: &ArtifactCheck) -> Result<Vec<CheckFinding>, ExecutorError>;

    /// Write a stage's captured stdout to the artifact path the away bundle expects. This is the
    /// only file write the runner performs, and it goes through the executor seam.
    fn write_text(&mut self, path: &str, text: &str) -> Result<(), ExecutorError>;

    /// Digest the evidence files a stage produced. A missing file is an error: the stage must
    /// not be stored or kept.
    fn evidence(&mut self, paths: &[String]) -> Result<Vec<EvidenceDigest>, ExecutorError>;

    /// Prepare a stage's own output paths before it runs again: move any file a previous attempt
    /// left there aside, so a later check or record can never read the old document as this
    /// run's. Returns the paths that were moved. A stage that did not run leaves them alone.
    fn prepare_stage(&mut self, _stage: &Stage) -> Result<Vec<String>, ExecutorError> {
        Ok(Vec::new())
    }

    /// Stop a stage the executor started. Unknown handles are refused, never guessed.
    fn stop(&mut self, handle: &ProcessHandle, mode: StopMode) -> Result<(), ExecutorError>;

    /// Stop every process this executor still owns. Called on every runner exit path.
    fn cleanup_all(&mut self) -> Result<(), ExecutorError>;

    /// Give every stage the one user-input watch file. Adapters that do not run processes ignore
    /// it; the real executor adds `GLANCE_USER_INPUT_WATCH` to each stage environment.
    fn set_user_input_watch(&mut self, _watch: &std::path::Path) {}

    /// Clear any previously configured user-input watch file so a later stage cannot inherit a
    /// stale or dead detector's file.
    fn clear_user_input_watch(&mut self) {}

    /// Release a stage's captured output file once the runner has judged it. `keep` leaves the
    /// file for the user and returns its path; otherwise the executor removes it and still
    /// returns the path it owned. A nightly deletes; the normal Gate keeps a failed stage's log.
    /// Adapters with no file return `None`.
    fn retire(&mut self, _handle: &ProcessHandle, _keep: bool) -> Option<String> {
        None
    }

    /// End the current virtual session, if one was left behind. Adapters that do not manage
    /// sessions return `Ok(())`.
    fn session_stop(&mut self, _command: &CommandSpec) -> Result<(), ExecutorError> {
        Ok(())
    }

    /// A pending SIGINT/SIGTERM/SIGHUP, if the adapter installed handlers.
    fn interrupted(&mut self) -> Option<Interrupt> {
        None
    }

    /// Parent `GLANCE_*`/`VSESSION_*` names the executor denied to stages, sorted. Reported once
    /// in the run report and journal. Adapters that do not manage environments return none.
    fn dropped_environment(&mut self) -> Vec<String> {
        Vec::new()
    }
}
