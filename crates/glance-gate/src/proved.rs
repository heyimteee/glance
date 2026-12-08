//! `glance-gate proved`: the hidden tier is proved only by one complete run.
//!
//! Every storable hidden stage must have a stored pass for exactly the current inputs, and all
//! of those passes must name the same run. That run's journal must contain every planned stage
//! exactly once, every repeat, a Pass for every certifying stage and no stored pass (the run was
//! fresh, not assembled from earlier runs). `probe.focus.end` is not storable: it must have
//! passed in that same run's journal. A later failure of any stage with the same key, in any
//! journal in the directory, cancels the proof.
//!
//! It starts nothing. It reads the store, the journals and the input files.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::executor::{Executor, ExitStatus};
use crate::journal::JournalEvent;
use crate::plan::{Host, Plan, Request, plan};
use crate::run::{StageAttempt, USER_INPUT_INVALID, unexpected_user_safety_only};
use crate::stored::{StageKey, StoredVerdicts, stage_key};
use crate::verdict::{StageOutcome, Verdict};

/// One stage in a proof. Stored stages name their pass; journal-only stages name the run.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ProvedStage {
    pub stage_id: String,
    /// The stored-verdict key for the stage's current inputs.
    pub key: String,
    pub run_id: String,
    /// Wall-clock milliseconds for a stored pass, or a run-relative `+Nms` for a journal stage.
    pub time: String,
    /// A positive Unix millisecond timestamp for the proof checker.
    pub unix_ms: u64,
    pub stored: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Proof {
    pub schema: u32,
    pub run_id: String,
    /// The proving journal's SHA-256, recomputed by the release script.
    pub journal_sha256: String,
    /// The measured app executable's SHA-256, the same value as the record's app_code_sha256.
    pub app_sha256: Option<String>,
    /// The runner binary's SHA-256, for the script's `--expect-runner`.
    pub runner_sha256: Option<String>,
    pub lanes: u8,
    pub slots: u8,
    pub count: usize,
    pub stages: Vec<ProvedStage>,
}

impl Proof {
    pub fn render(&self) -> String {
        let mut lines = vec![format!(
            "proved: {} hidden stages from one complete fresh run {}",
            self.stages.len(),
            self.run_id
        )];
        for stage in &self.stages {
            lines.push(format!(
                "  {:<46} run={} {} at={} key={}",
                stage.stage_id,
                stage.run_id,
                if stage.stored { "stored" } else { "journal" },
                stage.time,
                stage.key
            ));
        }
        lines.join("\n")
    }

    /// The one-line machine-readable proof the release script parses.
    pub fn machine_line(&self) -> Result<String, String> {
        let stages: Vec<serde_json::Value> = self
            .stages
            .iter()
            .map(|stage| {
                serde_json::json!({
                    "id": stage.stage_id,
                    "key": stage.key,
                    "run_id": stage.run_id,
                    "unix_ms": stage.unix_ms,
                })
            })
            .collect();
        let payload = serde_json::json!({
            "schema": self.schema,
            "run_id": self.run_id,
            "journal_sha256": self.journal_sha256,
            "app_sha256": self.app_sha256,
            "runner_sha256": self.runner_sha256,
            "lanes": self.lanes,
            "slots": self.slots,
            "count": self.count,
            "stages": stages,
        });
        let json = serde_json::to_string(&payload).map_err(|error| error.to_string())?;
        Ok(format!("GLANCE_PROOF {json}"))
    }
}

/// The proof schema. A parser that does not know this number must refuse the line.
pub const PROOF_SCHEMA: u32 = 1;

/// The proof or every reason it is not one.
pub fn prove(
    host: &Host,
    store: &mut dyn StoredVerdicts,
    executor: &mut dyn Executor,
    journal_dir: &Path,
) -> Result<Proof, Vec<String>> {
    let hidden = match hidden_plan(host) {
        Ok(plan) => plan,
        Err(error) => return Err(vec![error]),
    };
    prove_plan(host, &hidden, store, executor, journal_dir)
}

/// The proof for an explicit plan. The hidden command calls it with the hidden gate; the tests
/// use one stage so a real file change can be attributed to exactly one input.
pub fn prove_plan(
    host: &Host,
    hidden: &Plan,
    store: &mut dyn StoredVerdicts,
    executor: &mut dyn Executor,
    journal_dir: &Path,
) -> Result<Proof, Vec<String>> {
    let mut problems = Vec::new();
    let mut keys: BTreeMap<String, StageKey> = BTreeMap::new();
    let mut passes: BTreeMap<String, (String, u64)> = BTreeMap::new();
    let mut runs: BTreeSet<String> = BTreeSet::new();

    for planned in &hidden.stages {
        let stage = &planned.stage;
        let declared_env = stage
            .action
            .command()
            .map(|command| command.env.clone())
            .unwrap_or_default();
        let inputs = match executor.resolve(&stage.inputs, &declared_env) {
            Ok(inputs) => inputs,
            Err(error) => {
                problems.push(format!(
                    "{}: current inputs are unreadable ({error})",
                    stage.id
                ));
                continue;
            }
        };
        let key = match stage_key(stage, &inputs) {
            Ok(key) => key,
            Err(error) => {
                problems.push(format!("{}: {error}", stage.id));
                continue;
            }
        };
        keys.insert(stage.id.clone(), key.clone());
        if !stage.storable.is_storable() {
            continue;
        }
        match store.lookup(&key) {
            Ok(found) => {
                for ignored in &found.ignored {
                    problems.push(format!(
                        "{}: unreadable stored pass at {} ({})",
                        stage.id, ignored.path, ignored.reason
                    ));
                }
                if let Some(pass) = found.pass {
                    runs.insert(pass.run_id.clone());
                    passes.insert(
                        stage.id.clone(),
                        (pass.run_id.clone(), pass.recorded_unix_ms),
                    );
                } else {
                    problems.push(format!(
                        "{}: no stored pass for the current inputs",
                        stage.id
                    ));
                }
            }
            Err(error) => problems.push(format!("{}: store lookup failed: {error}", stage.id)),
        }
    }

    if runs.len() > 1 {
        problems.push(format!(
            "the stored passes come from {} runs ({}); one complete run is required",
            runs.len(),
            runs.iter().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    let Some(run_id) = runs.iter().next().cloned() else {
        problems.push("no stored pass names a run".to_owned());
        return Err(problems);
    };

    let journal_path = journal_dir.join(format!("{run_id}.jsonl"));
    let journal = match read_journal(&journal_path) {
        Ok(journal) => journal,
        Err(error) => {
            problems.push(format!("read the proving run's journal: {error}"));
            return Err(problems);
        }
    };
    prove_journal(hidden, &journal, &keys, &mut problems);

    // A later failure with the same key cancels the proof, even when that run stored nothing.
    cancel_on_later_failure(journal_dir, &journal_path, hidden, &keys, &mut problems);

    if !problems.is_empty() {
        return Err(problems);
    }

    let journal_unix_ms = std::fs::metadata(&journal_path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .filter(|value| *value > 0)
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
                .unwrap_or(1)
        });
    let mut stages = Vec::new();
    for planned in &hidden.stages {
        let stage = &planned.stage;
        let key = keys
            .get(&stage.id)
            .map(|key| key.as_str().to_owned())
            .unwrap_or_default();
        if let Some((pass_run, recorded)) = passes.get(&stage.id) {
            stages.push(ProvedStage {
                stage_id: stage.id.clone(),
                key,
                run_id: pass_run.clone(),
                time: recorded.to_string(),
                unix_ms: *recorded,
                stored: true,
            });
        } else {
            let time = journal
                .stage_finished(&stage.id)
                .map(|finished| format!("+{}ms", finished.time_ms))
                .unwrap_or_else(|| "journal".to_owned());
            stages.push(ProvedStage {
                stage_id: stage.id.clone(),
                key,
                run_id: run_id.clone(),
                time,
                unix_ms: journal_unix_ms,
                stored: false,
            });
        }
    }
    Ok(Proof {
        schema: PROOF_SCHEMA,
        run_id,
        journal_sha256: sha256_file(&journal_path).unwrap_or_default(),
        app_sha256: app_executable_sha256(&host.app.fixed),
        runner_sha256: runner_sha256(),
        lanes: journal.lanes,
        slots: journal.session_slots,
        count: stages.len(),
        stages,
    })
}

fn hidden_plan(host: &Host) -> Result<Plan, String> {
    let table = crate::catalog::hidden_gate(host);
    plan(&table, &Request::hidden("prove"), host).map_err(|error| error.to_string())
}

#[derive(Clone, Debug)]
pub(crate) struct Finished {
    pub outcome: StageOutcome,
    pub repeats: u32,
    pub stored: bool,
    pub key: Option<String>,
    pub exit: Option<ExitStatus>,
    pub time_ms: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ParsedJournal {
    pub run_id: Option<String>,
    pub mode: Option<String>,
    pub stage_ids: Option<Vec<String>>,
    pub lanes: u8,
    pub session_slots: u8,
    pub finished: BTreeMap<String, Finished>,
    /// Invalid attempts before the final one. Only real user input may be here.
    pub invalid_attempts: BTreeMap<String, Vec<StageAttempt>>,
    pub verdict: Option<Verdict>,
}

impl ParsedJournal {
    pub(crate) fn stage_finished(&self, id: &str) -> Option<&Finished> {
        self.finished.get(id)
    }
}

pub(crate) fn read_journal(path: &Path) -> Result<ParsedJournal, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    let mut journal = ParsedJournal::default();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let event: JournalEvent = serde_json::from_str(line)
            .map_err(|error| format!("{}:{}: {error}", path.display(), index + 1))?;
        match event {
            JournalEvent::RunStarted {
                run_id,
                mode,
                stage_ids,
                lanes,
                session_slots,
                ..
            } => {
                journal.run_id = Some(run_id);
                journal.mode = Some(mode);
                journal.stage_ids = Some(stage_ids);
                journal.lanes = lanes;
                journal.session_slots = session_slots;
            }
            JournalEvent::StageAttempt {
                stage_id,
                attempt,
                outcome,
                checks,
                duration_ms,
                ..
            } => {
                journal
                    .invalid_attempts
                    .entry(stage_id)
                    .or_default()
                    .push(StageAttempt {
                        attempt,
                        outcome,
                        duration_ms,
                        checks,
                        reason: String::new(),
                    });
            }
            JournalEvent::StageFinished {
                stage_id,
                outcome,
                repeats,
                stored,
                key,
                exit,
                time_ms,
                ..
            } => {
                if !seen.insert(stage_id.clone()) {
                    return Err(format!(
                        "{}: stage {stage_id} finished more than once",
                        path.display()
                    ));
                }
                journal.finished.insert(
                    stage_id,
                    Finished {
                        outcome,
                        repeats,
                        stored: stored.is_some(),
                        key,
                        exit,
                        time_ms,
                    },
                );
            }
            JournalEvent::RunFinished { verdict, .. } => {
                journal.verdict = Some(verdict);
            }
            _ => {}
        }
    }
    if let Some(run_id) = &journal.run_id {
        let stem = path.file_stem().and_then(|stem| stem.to_str());
        if stem != Some(run_id.as_str()) {
            return Err(format!(
                "{}: the RunStarted run id {run_id} does not match the file name",
                path.display()
            ));
        }
    }
    Ok(journal)
}

fn prove_journal(
    plan: &Plan,
    journal: &ParsedJournal,
    keys: &BTreeMap<String, StageKey>,
    problems: &mut Vec<String>,
) {
    if journal.mode.as_deref() != Some("hidden") {
        problems.push("the proving run is not a hidden run".to_owned());
    }
    if journal.lanes != 1 || journal.session_slots != 1 {
        problems.push(format!(
            "the proving run used {} lanes and {} session slots; a proof needs 1/1",
            journal.lanes, journal.session_slots
        ));
    }
    let planned: BTreeSet<String> = plan
        .stages
        .iter()
        .map(|planned| planned.stage.id.clone())
        .collect();
    if let Some(ids) = &journal.stage_ids {
        let started: BTreeSet<String> = ids.iter().cloned().collect();
        if started != planned {
            problems.push(format!(
                "the proving run did not start this plan (started {}, planned {})",
                started.len(),
                planned.len()
            ));
        }
    } else {
        problems.push("the proving run has no RunStarted record".to_owned());
    }
    if !matches!(journal.verdict, Some(Verdict::Pass)) {
        problems.push("the proving run did not finish with a pass".to_owned());
    }
    for planned in &plan.stages {
        let stage = &planned.stage;
        let Some(finished) = journal.stage_finished(&stage.id) else {
            problems.push(format!("{}: no finish record in the proving run", stage.id));
            continue;
        };
        if finished.repeats != stage.repeats.max(1) {
            problems.push(format!(
                "{}: {} of {} repeats in the proving run",
                stage.id,
                finished.repeats,
                stage.repeats.max(1)
            ));
        }
        let acceptable = match &finished.outcome {
            StageOutcome::Pass => true,
            // Only a load-flagged, allowed inconclusive exit may be a warning. A structural
            // failure (exit 1) is never an accepted warning.
            StageOutcome::Warn { .. } => {
                stage.evidence_only
                    && finished
                        .exit
                        .and_then(|exit| exit.code)
                        .is_some_and(|code| stage.allowed_exit_codes.contains(&code))
            }
            _ => false,
        };
        if !acceptable {
            problems.push(format!(
                "{}: {:?} in the proving run; a certification needs a pass",
                stage.id, finished.outcome
            ));
        }
        if finished.stored {
            problems.push(format!(
                "{}: came from the store inside the proving run; one fresh run is required",
                stage.id
            ));
        }
        if let Some(attempts) = journal.invalid_attempts.get(&stage.id) {
            if attempts.len() > 2 {
                problems.push(format!(
                    "{}: {} invalid attempts; the runner allows two repeats (three attempts \
                     total) and then the stage is environment, never a pass",
                    stage.id,
                    attempts.len()
                ));
            }
            for attempt in attempts {
                let reason_ok = matches!(
                    &attempt.outcome,
                    StageOutcome::Invalid { reason } if reason == USER_INPUT_INVALID
                );
                if !reason_ok || !unexpected_user_safety_only(stage, &attempt.checks) {
                    problems.push(format!(
                        "{}: attempt {} is invalid for a reason other than real user input",
                        stage.id, attempt.attempt
                    ));
                }
            }
        }
        if let Some(key) = keys.get(&stage.id)
            && let Some(journal_key) = &finished.key
            && journal_key != key.as_str()
        {
            problems.push(format!(
                "{}: the journal key differs from the current inputs",
                stage.id
            ));
        }
    }
}

fn cancel_on_later_failure(
    journal_dir: &Path,
    proving: &Path,
    plan: &Plan,
    keys: &BTreeMap<String, StageKey>,
    problems: &mut Vec<String>,
) {
    let Ok(entries) = std::fs::read_dir(journal_dir) else {
        return;
    };
    let evidence_only: BTreeSet<&str> = plan
        .stages
        .iter()
        .filter(|planned| planned.stage.evidence_only)
        .map(|planned| planned.stage.id.as_str())
        .collect();
    for entry in entries.flatten() {
        let path = entry.path();
        if path == proving || path.extension().and_then(|value| value.to_str()) != Some("jsonl") {
            continue;
        }
        let journal = match read_journal(&path) {
            Ok(journal) => journal,
            Err(error) => {
                problems.push(format!(
                    "a later journal {} cannot be read, so it cannot be ruled out: {error}",
                    path.display()
                ));
                continue;
            }
        };
        for (stage_id, finished) in &journal.finished {
            let Some(key) = keys.get(stage_id) else {
                continue;
            };
            if finished.key.as_deref() != Some(key.as_str()) {
                continue;
            }
            let acceptable = match &finished.outcome {
                StageOutcome::Pass => true,
                StageOutcome::Warn { .. } => {
                    evidence_only.contains(stage_id.as_str())
                        && finished
                            .exit
                            .and_then(|exit| exit.code)
                            .is_some_and(|code| {
                                plan.stages
                                    .iter()
                                    .find(|planned| planned.stage.id == *stage_id)
                                    .is_some_and(|planned| {
                                        planned.stage.allowed_exit_codes.contains(&code)
                                    })
                            })
                }
                _ => false,
            };
            if !acceptable {
                problems.push(format!(
                    "{}: a later run {} failed this stage with the same inputs",
                    stage_id,
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default()
                ));
            }
        }
    }
}

/// SHA-256 of one file, as the release scripts compute it.
pub fn sha256_file(path: &Path) -> Option<String> {
    let output = std::process::Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .map(str::to_owned)
}

/// SHA-256 of the app's executable, the value the calibration record calls app_code_sha256.
pub fn app_executable_sha256(app: &Path) -> Option<String> {
    let plist = app.join("Contents/Info.plist");
    let executable = std::process::Command::new("/usr/bin/plutil")
        .args(["-convert", "json", "-o", "-"])
        .arg(&plist)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| serde_json::from_slice::<serde_json::Value>(&output.stdout).ok())
        .and_then(|value| {
            value
                .get("CFBundleExecutable")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .or_else(|| {
            ["Glance", "Glance Dev"]
                .into_iter()
                .find(|name| app.join("Contents/MacOS").join(name).is_file())
                .map(str::to_owned)
        })?;
    sha256_file(&app.join("Contents/MacOS").join(executable))
}

/// sha256 of the running binary, so the script can bind the proof to the runner that made the
/// store. `shasum` is the same tool the Gate already uses for the app executable.
pub fn runner_sha256() -> Option<String> {
    sha256_file(&std::env::current_exe().ok()?)
}

/// The journal directory the CLI uses, kept in one place.
pub fn journal_dir(host: &Host) -> PathBuf {
    host.root.join("target/glance-gate")
}

/// A hidden run must leave its journal at the name `proved` looks up. A custom `--journal`
/// outside the directory is copied there, so a later failure cannot hide from the proof.
pub fn keep_journal(host: &Host, run_id: &str, journal: &Path) -> Result<Option<PathBuf>, String> {
    let wanted = journal_dir(host).join(format!("{run_id}.jsonl"));
    if journal == wanted {
        return Ok(None);
    }
    crate::journal::ensure_parent(&wanted)
        .map_err(|error| format!("create {}: {error}", wanted.display()))?;
    std::fs::copy(journal, &wanted).map_err(|error| {
        format!(
            "copy the hidden journal {} to {}: {error}",
            journal.display(),
            wanted.display()
        )
    })?;
    Ok(Some(wanted))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_journal_line_that_is_not_json_is_refused() {
        let dir = std::env::temp_dir().join(format!(
            "glance-gate-proved-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("bad.jsonl");
        std::fs::write(&path, "not json\n").expect("write");
        assert!(read_journal(&path).is_err());
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn an_empty_journal_does_not_block_the_parser() {
        let journal = ParsedJournal::default();
        assert!(journal.stage_finished("x").is_none());
    }
}
