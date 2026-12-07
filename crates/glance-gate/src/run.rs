//! The runner: execute a plan through the executor, clock, guard and journal seams. It stops at
//! the first hard failure, classes it as product, harness or environment, and stops only the
//! processes it started.

use crate::clock::Clock;
use crate::executor::{Executor, ExitStatus, Poll, Priority, ProcessHandle, StopMode};
use crate::guard::{Guard, GuardSnapshot, WatcherHealth};
use crate::journal::{JOURNAL_SCHEMA_VERSION, Journal, JournalError, JournalEvent, JournalHost};
use crate::plan::Plan;
use crate::preflight::{PreflightFailure, PreflightResult};
use crate::scenario;
use crate::stage::{Action, CommandSpec, InputValue, ScenarioExpectation, Stage, Tier};
use crate::verdict::{FailureClass, Verdict};

/// How often the runner checks a started process and samples the guard.
pub const POLL_INTERVAL_MS: u64 = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreflightOutcome {
    pub id: String,
    pub description: String,
    pub result: PreflightResult,
    pub verdict: Verdict,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StageStatus {
    Pass,
    Fail(Verdict),
    Skipped(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageResult {
    pub stage_id: String,
    pub name: String,
    pub sequence: u32,
    pub tier: Tier,
    pub repeats: u32,
    pub status: StageStatus,
    pub duration_ms: u64,
    pub inputs: Vec<InputValue>,
    pub checks: Vec<crate::journal::CheckObservation>,
    pub exit: Option<ExitStatus>,
    pub pid: Option<u32>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub schema: u32,
    pub run_id: String,
    pub verdict: Verdict,
    pub exit_code: i32,
    pub preflight: Vec<PreflightOutcome>,
    pub stages: Vec<StageResult>,
    pub elapsed_ms: u64,
}

impl Report {
    fn new(run_id: String, verdict: Verdict) -> Self {
        let exit_code = verdict.exit_code();
        Self {
            schema: JOURNAL_SCHEMA_VERSION,
            run_id,
            verdict,
            exit_code,
            preflight: Vec::new(),
            stages: Vec::new(),
            elapsed_ms: 0,
        }
    }
}

/// Run a plan. Cleanup is attempted on every return path; a process the executor did not start
/// cannot be named or stopped through this interface.
pub fn run(
    plan: &Plan,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    guard: &mut dyn Guard,
    journal: &mut dyn Journal,
) -> Report {
    let started_at = clock.now_ms();
    let mut report = Report::new(plan.run_id.clone(), Verdict::pass());

    let preflight_ids: Vec<String> = plan
        .preflight
        .iter()
        .map(|check| check.id.clone())
        .collect();
    let stage_ids: Vec<String> = plan
        .stages
        .iter()
        .map(|planned| planned.stage.id.clone())
        .collect();
    if let Err(error) = journal.record(JournalEvent::RunStarted {
        schema: JOURNAL_SCHEMA_VERSION,
        run_id: plan.run_id.clone(),
        mode: plan.mode.as_str().to_owned(),
        host: JournalHost::from_host(&plan.host),
        stage_ids,
        preflight_ids,
        time_ms: clock.now_ms(),
    }) {
        report.verdict = journal_failure(&error);
        finish_report(&mut report, executor, clock, journal, started_at);
        return report;
    }

    // Defence in depth: `plan` refuses this, but a hand-built Plan must not start an
    // unapproved visible or real-cursor stage either.
    if !plan.away_approved
        && plan
            .stages
            .iter()
            .any(|planned| planned.stage.requires_away_approval())
    {
        report.verdict = Verdict::environment(
            "a visible or real-cursor stage requires a typed away approval".to_owned(),
        );
        finish_report(&mut report, executor, clock, journal, started_at);
        return report;
    }

    // Preflight: stop before any stage starts when a refusal or a missing tool is found.
    for check in &plan.preflight {
        let (result, verdict) = match executor.preflight(check) {
            Ok(result) => {
                let verdict = if result.ok {
                    Verdict::pass()
                } else {
                    match check.failure {
                        PreflightFailure::Harness => {
                            Verdict::harness(format!("preflight {}: {}", check.id, result.detail))
                        }
                        PreflightFailure::Environment => Verdict::environment(format!(
                            "preflight {}: {}",
                            check.id, result.detail
                        )),
                    }
                };
                (result, verdict)
            }
            Err(error) => (
                PreflightResult::failed(error.to_string()),
                Verdict::harness(format!("preflight {}: {error}", check.id)),
            ),
        };
        let outcome = PreflightOutcome {
            id: check.id.clone(),
            description: check.description.clone(),
            result: result.clone(),
            verdict: verdict.clone(),
        };
        report.preflight.push(outcome);
        if let Err(error) = journal.record(JournalEvent::PreflightFinished {
            schema: JOURNAL_SCHEMA_VERSION,
            run_id: plan.run_id.clone(),
            id: check.id.clone(),
            description: check.description.clone(),
            result,
            verdict: verdict.clone(),
            time_ms: clock.now_ms(),
        }) {
            report.verdict = journal_failure(&error);
            finish_report(&mut report, executor, clock, journal, started_at);
            return report;
        }
        if !verdict.is_pass() {
            report.verdict = verdict;
            finish_report(&mut report, executor, clock, journal, started_at);
            return report;
        }
    }

    for planned in &plan.stages {
        let stage = &planned.stage;
        let mut result = StageResult {
            stage_id: stage.id.clone(),
            name: stage.name.clone(),
            sequence: planned.sequence,
            tier: stage.tier,
            repeats: stage.repeats.max(1),
            status: StageStatus::Pass,
            duration_ms: 0,
            inputs: Vec::new(),
            checks: Vec::new(),
            exit: None,
            pid: None,
            note: None,
        };

        // A guard failure before start blocks the stage. A hidden stage is allowed to run during
        // a call, with background priority; the watcher health still applies.
        let before = match guard.sample() {
            Ok(snapshot) => snapshot,
            Err(error) => {
                result.status = StageStatus::Fail(Verdict::environment(format!(
                    "guard sample before {}: {error}",
                    stage.id
                )));
                report.verdict = environment_from(&result);
                record_stage(&mut report, journal, clock, &result);
                break;
            }
        };
        if let Some(reason) = blocked_reason(stage, &before) {
            result.status = StageStatus::Fail(Verdict::environment(reason));
            report.verdict = environment_from(&result);
            record_stage(&mut report, journal, clock, &result);
            break;
        }
        let priority = if hidden_with_background(stage) && before.call_active() {
            Priority::Background
        } else {
            Priority::Normal
        };

        let inputs = match executor.resolve(&stage.inputs) {
            Ok(inputs) => inputs,
            Err(error) => {
                result.status = StageStatus::Fail(Verdict::harness(format!(
                    "resolve inputs for {}: {error}",
                    stage.id
                )));
                report.verdict = failure_from(&result);
                record_stage(&mut report, journal, clock, &result);
                break;
            }
        };
        result.inputs = inputs;

        let command = match stage.action {
            Action::Command { ref command } => command.clone(),
            Action::Scenario { ref command, .. } => command.clone(),
        };
        let handle = match executor.start(&command, priority) {
            Ok(handle) => handle,
            Err(error) if stage.optional && error.missing_program => {
                result.status = StageStatus::Skipped(error.to_string());
                result.note = Some("optional stage skipped: program is absent".to_owned());
                record_stage(&mut report, journal, clock, &result);
                continue;
            }
            Err(error) => {
                result.status =
                    StageStatus::Fail(Verdict::harness(format!("start {}: {error}", stage.id)));
                report.verdict = failure_from(&result);
                record_stage(&mut report, journal, clock, &result);
                break;
            }
        };
        result.pid = Some(handle.pid);
        if let Err(error) = journal.record(JournalEvent::StageStarted {
            schema: JOURNAL_SCHEMA_VERSION,
            run_id: plan.run_id.clone(),
            stage_id: stage.id.clone(),
            sequence: planned.sequence,
            tier: stage.tier,
            priority,
            process: Some(handle),
            time_ms: clock.now_ms(),
        }) {
            let _stopped = executor.stop(&handle, StopMode::ProcessGroup);
            result.status = StageStatus::Fail(journal_failure(&error));
            report.verdict = failure_from(&result);
            record_stage(&mut report, journal, clock, &result);
            break;
        }

        let stage_started = clock.now_ms();
        let mut exit: Option<ExitStatus> = None;
        let mut stopped: Option<Verdict> = None;
        loop {
            clock.sleep_ms(POLL_INTERVAL_MS);
            if clock.now_ms().saturating_sub(stage_started) > stage.timeout_ms {
                let stop = executor.stop(&handle, StopMode::ProcessGroup);
                stopped = Some(match stop {
                    Ok(()) => Verdict::harness(format!(
                        "stage {} timed out after {} ms",
                        stage.id, stage.timeout_ms
                    )),
                    Err(error) => Verdict::harness(format!(
                        "stage {} timed out and stop failed: {error}",
                        stage.id
                    )),
                });
                break;
            }
            match executor.poll(&handle) {
                Ok(Poll::Finished(status)) => {
                    exit = Some(status);
                    break;
                }
                Ok(Poll::Running) => {}
                Err(error) => {
                    let _stopped = executor.stop(&handle, StopMode::ProcessGroup);
                    stopped = Some(Verdict::harness(format!("poll {}: {error}", stage.id)));
                    break;
                }
            }
            match guard.sample() {
                Ok(snapshot) => {
                    if let Some(reason) = blocked_reason(stage, &snapshot) {
                        let stop = executor.stop(&handle, StopMode::ProcessGroup);
                        let reason = match stop {
                            Ok(()) => reason,
                            Err(error) => format!("{reason}; stop failed: {error}"),
                        };
                        stopped = Some(Verdict::environment(reason));
                        break;
                    }
                }
                Err(error) => {
                    let _stopped = executor.stop(&handle, StopMode::ProcessGroup);
                    stopped = Some(Verdict::environment(format!(
                        "guard sample during {}: {error}",
                        stage.id
                    )));
                    break;
                }
            }
        }
        result.exit = exit;
        result.duration_ms = clock.now_ms().saturating_sub(stage_started);

        if let Some(verdict) = stopped {
            result.status = StageStatus::Fail(verdict);
            report.verdict = failure_from(&result);
            record_stage(&mut report, journal, clock, &result);
            break;
        }

        let judged = judge_stage(
            executor,
            stage,
            &handle,
            exit.unwrap_or(ExitStatus {
                code: None,
                signal: None,
            }),
        );
        result.checks = judged.checks;
        match judged.verdict {
            Verdict::Pass => result.status = StageStatus::Pass,
            verdict => {
                result.status = StageStatus::Fail(verdict);
                report.verdict = failure_from(&result);
                record_stage(&mut report, journal, clock, &result);
                break;
            }
        }
        record_stage(&mut report, journal, clock, &result);
        if !report.verdict.is_pass() {
            break;
        }
    }

    finish_report(&mut report, executor, clock, journal, started_at);
    report
}

/// What a typed scenario judgement carries.
struct Judged {
    verdict: Verdict,
    checks: Vec<crate::journal::CheckObservation>,
}

fn judge_stage(
    executor: &mut dyn Executor,
    stage: &Stage,
    handle: &ProcessHandle,
    exit: ExitStatus,
) -> Judged {
    match &stage.action {
        Action::Command { .. } => {
            if exit.is_success() {
                Judged {
                    verdict: Verdict::pass(),
                    checks: Vec::new(),
                }
            } else {
                let verdict = match stage.failure_class {
                    FailureClass::Product => {
                        Verdict::product(format!("{} failed: {exit}", stage.id))
                    }
                    FailureClass::Harness => {
                        Verdict::harness(format!("{} failed: {exit}", stage.id))
                    }
                };
                Judged {
                    verdict,
                    checks: Vec::new(),
                }
            }
        }
        Action::Scenario {
            scenario: name,
            expectation,
            ..
        } => {
            let output = match executor.output(handle) {
                Ok(output) => output,
                Err(error) => {
                    return Judged {
                        verdict: Verdict::harness(format!(
                            "read typed output for {}: {error}",
                            stage.id
                        )),
                        checks: Vec::new(),
                    };
                }
            };
            let report = match scenario::parse_output(&output) {
                Ok(report) => report,
                Err(error) => {
                    return Judged {
                        verdict: Verdict::harness(format!(
                            "scenario {} produced no typed verdict: {error}",
                            name
                        )),
                        checks: Vec::new(),
                    };
                }
            };
            let judged = scenario::judge(&report, expectation);
            if judged.verdict.is_pass() && !exit.is_success() {
                return Judged {
                    verdict: Verdict::harness(format!(
                        "scenario {} typed pass contradicted {exit}",
                        name
                    )),
                    checks: judged.checks,
                };
            }
            Judged {
                verdict: judged.verdict,
                checks: judged.checks,
            }
        }
    }
}

fn blocked_reason(stage: &Stage, snapshot: &GuardSnapshot) -> Option<String> {
    match snapshot.hidden_watcher {
        WatcherHealth::Violation => {
            return Some("the hidden watcher reported a violation".to_owned());
        }
        WatcherHealth::Missing => {
            return Some("the hidden watcher is not running".to_owned());
        }
        WatcherHealth::Healthy | WatcherHealth::NotRequired => {}
    }
    if !stage.requires_away_approval() {
        return None;
    }
    if let Some(pid) = snapshot.discord_process {
        return Some(format!("Discord is running (pid {pid})"));
    }
    if snapshot.microphone.blocks_visible() {
        return Some("the microphone is in use or its state is unknown".to_owned());
    }
    if snapshot.camera.blocks_visible() {
        return Some("the camera is in use or its state is unknown".to_owned());
    }
    if snapshot.screen_locked {
        return Some("the screen is locked".to_owned());
    }
    if snapshot.real_input_since_last {
        return Some("real input arrived during an away run".to_owned());
    }
    None
}

fn hidden_with_background(stage: &Stage) -> bool {
    !stage.requires_away_approval() && stage.tier == Tier::Hidden
}

fn environment_from(result: &StageResult) -> Verdict {
    match &result.status {
        StageStatus::Fail(verdict) => verdict.clone(),
        _ => Verdict::environment("stage did not run".to_owned()),
    }
}

fn failure_from(result: &StageResult) -> Verdict {
    match &result.status {
        StageStatus::Fail(verdict) => verdict.clone(),
        StageStatus::Skipped(reason) => Verdict::harness(reason.clone()),
        StageStatus::Pass => Verdict::pass(),
    }
}

fn journal_failure(error: &JournalError) -> Verdict {
    Verdict::harness(format!("journal: {error}"))
}

fn keep_unless_pass(current: &Verdict, replacement: Verdict) -> Verdict {
    if current.is_pass() {
        replacement
    } else {
        current.clone()
    }
}

fn record_stage(
    report: &mut Report,
    journal: &mut dyn Journal,
    clock: &mut dyn Clock,
    result: &StageResult,
) {
    let verdict = match &result.status {
        StageStatus::Pass => Verdict::pass(),
        StageStatus::Fail(verdict) => verdict.clone(),
        StageStatus::Skipped(reason) => Verdict::harness(reason.clone()),
    };
    report.stages.push(result.clone());
    if let Err(error) = journal.record(JournalEvent::StageFinished {
        schema: JOURNAL_SCHEMA_VERSION,
        run_id: report.run_id.clone(),
        stage_id: result.stage_id.clone(),
        sequence: result.sequence,
        tier: result.tier,
        repeats: result.repeats,
        inputs: result.inputs.clone(),
        verdict,
        duration_ms: result.duration_ms,
        exit: result.exit,
        checks: result.checks.clone(),
        note: result.note.clone(),
        time_ms: clock.now_ms(),
    }) {
        report.verdict = keep_unless_pass(&report.verdict, journal_failure(&error));
    }
}

fn finish_report(
    report: &mut Report,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    journal: &mut dyn Journal,
    started_at: u64,
) {
    if let Err(error) = executor.cleanup_all() {
        report.verdict = keep_unless_pass(
            &report.verdict,
            Verdict::harness(format!("cleanup after the run: {error}")),
        );
    }
    report.elapsed_ms = clock.now_ms().saturating_sub(started_at);
    let verdict = report.verdict.clone();
    let exit_code = verdict.exit_code();
    report.exit_code = exit_code;
    if let Err(error) = journal.record(JournalEvent::RunFinished {
        schema: JOURNAL_SCHEMA_VERSION,
        run_id: report.run_id.clone(),
        verdict,
        exit_code,
        duration_ms: report.elapsed_ms,
        time_ms: clock.now_ms(),
    }) {
        report.verdict = keep_unless_pass(&report.verdict, journal_failure(&error));
    }
    report.exit_code = report.verdict.exit_code();
}

/// The command a stage runs. Public so a dry run can show the exact invocation.
pub fn stage_command(stage: &Stage) -> &CommandSpec {
    match &stage.action {
        Action::Command { command } => command,
        Action::Scenario { command, .. } => command,
    }
}

/// The expectation label for the result table.
pub fn scenario_label(expectation: &ScenarioExpectation) -> String {
    match expectation {
        ScenarioExpectation::Pass => "pass".to_owned(),
        ScenarioExpectation::Canary { must_fail } => {
            format!("canary: must fail {}", must_fail.join(","))
        }
    }
}
