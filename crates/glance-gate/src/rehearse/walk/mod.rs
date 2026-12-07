//! The walk: preflight, every stage command, the checks between stages, the report and the
//! record. It is a fake execution: no stage process is started. Outputs are tracked as produced
//! paths, so a check or a later command that reads something no earlier stage wrote is a finding.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use crate::clock::Clock;
use crate::executor::{
    Executor, ExecutorError, ExitStatus, Poll, Priority, ProcessHandle, StopMode,
};
use crate::guard::{DeviceUse, Guard, GuardError, GuardSample, GuardSnapshot, WatcherHealth};
use crate::journal::{JournalEvent, VecJournal};
use crate::plan::Plan;
use crate::preflight::{PreflightCheck, PreflightResult, PreflightSpec};
use crate::run::{RunOptions, run_with_lanes};
use crate::stage::{Action, AppRole, ArtifactCheck, CheckFinding, CommandSpec, Input, Stage};
use crate::stored::ResolvedInput;
use crate::verdict::StageOutcome;

use super::facts::{Fact, HostFacts};
use super::scripts::{self, Script};
use super::{Finding, Note, Request, Scope};

/// The calibration writer's evidence list. The record reads these documents; the rehearsal must
/// see an earlier producer for each, exactly as the writer will.
const CALIBRATION_EVIDENCE: &[&str] = &[
    "real-current.txt",
    "real-reg154.txt",
    "settings-visible.log",
    "settings-hidden/gate.log",
    "settings-hidden/load.log",
    "settings-hidden/summary.json",
    "settings-compare.json",
    "hidden-chain.json",
];

const MIN_FREE_DISK_BYTES: u64 = 2 * 1024 * 1024 * 1024;

pub(crate) struct Walked {
    pub stages: usize,
    pub checks: usize,
}

mod approvals;
mod apps;
mod host;
mod stages;
mod support;
mod tools;

pub(crate) use host::{check_host_facts, check_runtime};

pub(crate) fn walk(
    request: &Request<'_>,
    findings: &mut Vec<Finding>,
    notes: &mut Vec<Note>,
) -> Walked {
    let mut walk = Walk {
        request,
        facts: request.facts,
        findings,
        notes,
        produced: BTreeMap::new(),
        scripts: BTreeMap::new(),
        reported_syntax: BTreeSet::new(),
        checked_sessions: BTreeSet::new(),
        reported_env: BTreeSet::new(),
        reported_bash32: BTreeSet::new(),
        reported_source: BTreeSet::new(),
        checks: 0,
    };
    walk.plan_basics();
    walk.preflight();
    walk.stages();
    walk.record_and_report();
    support::dedupe_notes(walk.notes);
    Walked {
        stages: walk.request.plan.stages.len(),
        checks: walk.checks,
    }
}

struct Walk<'a> {
    request: &'a Request<'a>,
    facts: &'a dyn HostFacts,
    findings: &'a mut Vec<Finding>,
    notes: &'a mut Vec<Note>,
    /// Paths produced by an earlier preflight or stage, with the producer's id.
    produced: BTreeMap<PathBuf, String>,
    scripts: BTreeMap<PathBuf, Result<Script, String>>,
    reported_syntax: BTreeSet<PathBuf>,
    checked_sessions: BTreeSet<PathBuf>,
    reported_env: BTreeSet<(PathBuf, String)>,
    reported_bash32: BTreeSet<(PathBuf, String)>,
    reported_source: BTreeSet<(PathBuf, PathBuf)>,
    checks: usize,
}

impl Walk<'_> {
    fn finding(&mut self, code: &str, problem: String, fix: String) {
        self.findings.push(Finding::new(code, problem, fix));
    }

    fn note(&mut self, code: &str, detail: impl Into<String>) {
        self.notes.push(Note::new(code, detail));
    }
}
