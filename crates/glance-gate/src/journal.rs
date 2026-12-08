//! The typed journal: JSON Lines, one record per line, schema-versioned, flushed as stages
//! finish. #160 (stored verdicts) and #161 (resume) build on this shape; this ticket does not
//! store or resume.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::executor::{ExitStatus, Priority, ProcessHandle};
use crate::plan::{AwayApproval, DeferredStage, Host};
use crate::preflight::PreflightResult;
use crate::stage::{InputValue, Tier};
use crate::stored::{EvidenceDigest, StoredProof};
use crate::verdict::{StageOutcome, Verdict};

/// The journal schema. A reader refuses a version it does not know. Schema 2 adds the stored
/// verdict key, the proving run, the ignored-entry record and evidence digests; schema 3 adds
/// the away approval, out directory, notes and evidence required by resume; schema 4 adds the
/// `not_finished` stage outcome a stopped lane records; schema 5 separates `keepable` (this run
/// proved a fresh pass this journal can resume) from `recorded` (the cross-run store has it).
pub const JOURNAL_SCHEMA_VERSION: u32 = 5;

/// One typed scenario check, copied from the typed scenario output rather than a log line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckObservation {
    pub id: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<serde_json::Value>,
}

/// The host facts recorded with a run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalHost {
    pub os: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub macos_build: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hardware: Option<String>,
    pub harness_protocol: u32,
    pub ceilings_digest: String,
}

impl JournalHost {
    pub fn from_host(host: &Host) -> Self {
        Self {
            os: host.os.as_str().to_owned(),
            macos_build: host.macos_build.clone(),
            display: host.display.clone(),
            hardware: host.hardware.clone(),
            harness_protocol: host.harness_protocol,
            ceilings_digest: host.ceilings_digest.clone(),
        }
    }
}

/// One journal record. `schema` is repeated on every line so a reader never guesses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JournalEvent {
    RunStarted {
        schema: u32,
        run_id: String,
        mode: String,
        host: JournalHost,
        stage_ids: Vec<String>,
        preflight_ids: Vec<String>,
        deferred: Vec<DeferredStage>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval: Option<AwayApproval>,
        /// The shared away evidence directory, used by resume.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        out_dir: Option<String>,
        /// The lanes this run used. A proof needs one.
        #[serde(default)]
        lanes: u8,
        /// The session slots this run used. A proof needs one.
        #[serde(default)]
        session_slots: u8,
        time_ms: u64,
    },
    PreflightFinished {
        schema: u32,
        run_id: String,
        id: String,
        description: String,
        result: PreflightResult,
        verdict: Verdict,
        time_ms: u64,
    },
    StageStarted {
        schema: u32,
        run_id: String,
        stage_id: String,
        sequence: u32,
        tier: Tier,
        priority: Priority,
        #[serde(skip_serializing_if = "Option::is_none")]
        process: Option<ProcessHandle>,
        time_ms: u64,
    },
    /// An attempt the runner rejected before the final one. Today this is only an invalid
    /// attempt caused by real user input; `proved` accepts earlier attempts only for that reason.
    StageAttempt {
        schema: u32,
        run_id: String,
        stage_id: String,
        sequence: u32,
        attempt: u32,
        outcome: StageOutcome,
        checks: Vec<CheckObservation>,
        duration_ms: u64,
        time_ms: u64,
    },
    StageFinished {
        schema: u32,
        run_id: String,
        stage_id: String,
        sequence: u32,
        tier: Tier,
        repeats: u32,
        inputs: Vec<InputValue>,
        /// The stored-verdict key. #161 answers a resume lookup from this field, so it is
        /// present even when the stage was not stored this run.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        /// Present only when the verdict was read from the store; names the run that proved it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stored: Option<StoredProof>,
        /// True when this run wrote the stored pass (policy On, Fresh or Release).
        #[serde(default)]
        recorded: bool,
        /// True when this run proved a fresh keyed pass with readable evidence, whatever the
        /// store policy. Resume keeps only these.
        #[serde(default)]
        keepable: bool,
        /// Why this stage has no stored verdict.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unstorable: Option<String>,
        /// Evidence files and their content digests at finish. A resumed run checks these
        /// before keeping a pass.
        #[serde(default)]
        evidence: Vec<EvidenceDigest>,
        outcome: StageOutcome,
        duration_ms: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        exit: Option<ExitStatus>,
        checks: Vec<CheckObservation>,
        real_input: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        cleanup: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        time_ms: u64,
    },
    /// A store entry was corrupt or from another schema. It was not used.
    StoredIgnored {
        schema: u32,
        run_id: String,
        path: String,
        reason: String,
        time_ms: u64,
    },
    RunFinished {
        schema: u32,
        run_id: String,
        verdict: Verdict,
        exit_code: i32,
        duration_ms: u64,
        /// Parent `GLANCE_*`/`VSESSION_*` names denied to every stage, reported once.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        dropped_env: Vec<String>,
        /// The measured app's whole-bundle digest at the end of the run.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bundle_digest: Option<String>,
        time_ms: u64,
    },
    /// A post-run note (user-app restore, session cleanup). It never changes a stage verdict.
    RunNote {
        schema: u32,
        run_id: String,
        note: String,
        time_ms: u64,
    },
}

impl JournalEvent {
    pub fn schema(&self) -> u32 {
        match self {
            Self::RunStarted { schema, .. }
            | Self::PreflightFinished { schema, .. }
            | Self::StageStarted { schema, .. }
            | Self::StageAttempt { schema, .. }
            | Self::StageFinished { schema, .. }
            | Self::StoredIgnored { schema, .. }
            | Self::RunFinished { schema, .. }
            | Self::RunNote { schema, .. } => *schema,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalError {
    pub message: String,
}

impl JournalError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for JournalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for JournalError {}

/// The journal seam.
pub trait Journal {
    fn record(&mut self, event: JournalEvent) -> Result<(), JournalError>;
}

/// Create the directory a writer needs before it can create its file. Every writer the runner
/// owns (journal, token, store, progress, prepared manifest) goes through this one function, so a
/// fresh checkout never fails on a missing `target/glance-gate` parent.
pub fn ensure_parent(path: &Path) -> std::io::Result<()> {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => std::fs::create_dir_all(parent),
        _ => Ok(()),
    }
}

/// Append-only JSON Lines. Every record is flushed before the runner starts the next stage.
pub struct FileJournal {
    writer: BufWriter<File>,
}

impl FileJournal {
    pub fn create(path: &Path) -> Result<Self, JournalError> {
        ensure_parent(path).map_err(|error| {
            JournalError::new(format!(
                "create journal directory for {}: {error}",
                path.display()
            ))
        })?;
        let file = File::create(path).map_err(|error| {
            JournalError::new(format!("create journal {}: {error}", path.display()))
        })?;
        Ok(Self {
            writer: BufWriter::new(file),
        })
    }
}

impl Journal for FileJournal {
    fn record(&mut self, event: JournalEvent) -> Result<(), JournalError> {
        serde_json::to_writer(&mut self.writer, &event)
            .map_err(|error| JournalError::new(format!("serialise journal: {error}")))?;
        self.writer
            .write_all(b"\n")
            .map_err(|error| JournalError::new(format!("write journal: {error}")))?;
        self.writer
            .flush()
            .map_err(|error| JournalError::new(format!("flush journal: {error}")))
    }
}

/// An in-memory journal for tests and for a dry inspection of the event stream.
#[derive(Default)]
pub struct VecJournal {
    pub events: Vec<JournalEvent>,
}

impl Journal for VecJournal {
    fn record(&mut self, event: JournalEvent) -> Result<(), JournalError> {
        self.events.push(event);
        Ok(())
    }
}
