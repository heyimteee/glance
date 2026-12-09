//! A rehearsal walks the whole release path with a fake executor and checks everything a Mac run
//! would only discover after the user has left: missing scripts and variables, paths that no
//! earlier stage produces, stale tools, version labels, locks, approvals, disk and app paths.
//!
//! It never starts an app or a Gate tool. Shell syntax is checked with `sh -n`/`bash -n` and
//! Python with `compile`, because those are the checks the ticket asks for and they start no app.
//!
//! The host facts a Linux host cannot read sit behind [`HostFacts`]; they are reported as "not
//! checked here", and a rehearsal that left any of them unchecked writes a token that cannot
//! unlock a real run.

pub mod facts;
mod path;
mod release;
mod scripts;
mod token;
mod versions;
mod walk;

use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::away::AwaySettings;
use crate::plan::{AwayApproval, Plan};
use crate::schedule::ScheduleOptions;

pub use facts::{CalibrationRecord, Fact, HostEnvironment, HostFacts, ProcessFact, SystemFacts};
pub use path::{BuiltPath, PathRequest, build as build_path};
pub use release::release_plan;
pub use token::{Token, TokenError, key, require_start, verify};

/// Which release path a rehearsal covers. The scope is part of the token, so an away rehearsal
/// cannot unlock a release command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Away,
    Release,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Away => "away",
            Self::Release => "release",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Away => "away run",
            Self::Release => "release",
        }
    }
}

/// One problem, with the fix, on one line in the report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// Stable id, e.g. `script.env` or `version.gate-banner`.
    pub code: String,
    /// What is wrong.
    pub problem: String,
    /// What to do about it.
    pub fix: String,
    /// The recorded mistake this replay covers, when it covers one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incident: Option<String>,
}

impl Finding {
    pub fn new(
        code: impl Into<String>,
        problem: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            problem: problem.into(),
            fix: fix.into(),
            incident: None,
        }
    }

    pub fn incident(mut self, incident: impl Into<String>) -> Self {
        self.incident = Some(incident.into());
        self
    }

    pub fn line(&self) -> String {
        let incident = self
            .incident
            .as_ref()
            .map(|incident| format!(" [{incident}]"))
            .unwrap_or_default();
        format!(
            "{}: {}; fix: {}{incident}",
            self.code, self.problem, self.fix
        )
    }
}

/// A fact this host could not answer. It is never a pass.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub code: String,
    pub detail: String,
}

impl Note {
    pub fn new(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            detail: detail.into(),
        }
    }

    pub fn line(&self) -> String {
        if self.code.starts_with("host.") {
            format!("{}: not checked here ({})", self.code, self.detail)
        } else {
            format!("{}: {}", self.code, self.detail)
        }
    }
}

/// The result of one rehearsal. Every problem is present; the walk never stops at the first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub scope: Scope,
    pub elapsed_ms: u64,
    pub findings: Vec<Finding>,
    pub notes: Vec<Note>,
    /// Written only when there were no findings. `host_verified` says whether every host fact was
    /// checked; a false token is written for inspection but never unlocks a run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<Token>,
    /// The stages the fake executor walked, and the document checks it visited.
    pub stages: usize,
    pub checks: usize,
}

impl Outcome {
    pub fn passed(&self) -> bool {
        self.findings.is_empty()
    }
}

/// What to rehearse and how.
pub struct Request<'a> {
    pub scope: Scope,
    pub plan: &'a Plan,
    pub settings: &'a AwaySettings,
    pub approval: &'a AwayApproval,
    pub root: &'a Path,
    /// Default: `<root>/target/glance-gate/rehearsal-<scope>.json`.
    pub token_path: Option<&'a Path>,
    /// Injected wall clock, Unix milliseconds, for approval freshness.
    pub now_ms: u64,
    /// The host facts a Linux box cannot answer; the real adapter on the Mac, a fixture in tests.
    pub facts: &'a dyn HostFacts,
    /// Lane settings: lanes, session slots and the run-directory pointer switch. They change
    /// what can run beside what, so the token covers them.
    pub schedule: ScheduleOptions,
}

impl Request<'_> {
    pub fn token_path(&self) -> PathBuf {
        self.token_path
            .map(PathBuf::from)
            .unwrap_or_else(|| default_token_path(self.root, self.scope))
    }
}

/// Walk the plan, check the path, and write a token when nothing is wrong.
pub fn rehearse(request: &Request<'_>) -> Outcome {
    let started = Instant::now();
    let mut findings = Vec::new();
    let mut notes = Vec::new();

    let walked = walk::walk(request, &mut findings, &mut notes);
    versions::check(request, &mut findings, &mut notes);
    walk::check_host_facts(request, &mut findings, &mut notes);

    let token_path = request.token_path();
    let mut token = if findings.is_empty() {
        let unchecked = notes
            .iter()
            .filter(|note| note.code.starts_with("host."))
            .count();
        let host_verified = unchecked == 0;
        let token = Token::new(
            request.scope,
            token::key(
                request.scope,
                request.plan,
                request.settings,
                request.schedule,
                request.root,
            ),
            host_verified,
            request.now_ms,
            unchecked,
        );
        token::write(&token_path, &token);
        Some(token)
    } else {
        remove_token(&token_path);
        None
    };
    if findings.is_empty() {
        match token::read(&token_path) {
            Ok(read_back) if token.as_ref() == Some(&read_back) => {}
            Ok(_) => {
                findings.push(Finding::new(
                    "token.write",
                    "the token on disk differs from the one just written".to_owned(),
                    format!("remove {} and rehearse again", token_path.display()),
                ));
                token = None;
            }
            Err(error) => {
                findings.push(Finding::new(
                    "token.write",
                    format!("the rehearsal passed but its token cannot be read back: {error}"),
                    format!("remove {} and rehearse again", token_path.display()),
                ));
                token = None;
            }
        }
    }
    if token.is_none() {
        remove_token(&token_path);
    }

    Outcome {
        scope: request.scope,
        elapsed_ms: elapsed_at(started),
        findings,
        notes,
        token,
        stages: walked.stages,
        checks: walked.checks,
    }
}

pub(crate) fn default_token_path(root: &Path, scope: Scope) -> PathBuf {
    root.join("target/glance-gate")
        .join(format!("rehearsal-{}.json", scope.as_str()))
}

fn elapsed_at(started: Instant) -> u64 {
    started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
}

fn remove_token(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => eprintln!(
            "could not remove rehearsal token {}: {error}",
            path.display()
        ),
    }
}
