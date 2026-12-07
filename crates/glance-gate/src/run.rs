//! The runner: execute a plan through the executor, clock, guard and journal seams. It stops at
//! the first hard failure, classes it as product, harness or environment, and stops only the
//! processes it started.

use crate::clock::Clock;
use crate::executor::{Executor, ExitStatus, Poll, Priority, ProcessHandle, StopMode};
use crate::guard::{Guard, GuardSample, GuardSnapshot, WatcherHealth};
use crate::journal::{
    CheckObservation, JOURNAL_SCHEMA_VERSION, Journal, JournalError, JournalEvent, JournalHost,
};
use crate::plan::{DeferredStage, Mode, Plan};
use crate::preflight::{PreflightFailure, PreflightResult};
use crate::scenario;
use crate::stage::{Action, CommandSpec, InputValue, Stage, Tier, Tool};
use crate::verdict::{FailureClass, StageOutcome, Verdict};

/// How often the runner checks a started process.
pub const POLL_INTERVAL_MS: u64 = 50;
/// How often the runner samples the guard while a stage runs.
pub const GUARD_INTERVAL_MS: u64 = 1_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreflightOutcome {
    pub id: String,
    pub description: String,
    pub result: PreflightResult,
    pub verdict: Verdict,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageResult {
    pub stage_id: String,
    pub name: String,
    pub sequence: u32,
    pub tier: Tier,
    pub repeats: u32,
    pub status: StageOutcome,
    pub duration_ms: u64,
    pub inputs: Vec<InputValue>,
    pub checks: Vec<CheckObservation>,
    pub exit: Option<ExitStatus>,
    pub pid: Option<u32>,
    pub real_input: bool,
    pub cleanup: Option<String>,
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
    pub deferred: Vec<DeferredStage>,
    pub elapsed_ms: u64,
}

impl Report {
    fn new(run_id: String, deferred: Vec<DeferredStage>) -> Self {
        Self {
            schema: JOURNAL_SCHEMA_VERSION,
            run_id,
            verdict: Verdict::pass(),
            exit_code: 0,
            preflight: Vec::new(),
            stages: Vec::new(),
            deferred,
            elapsed_ms: 0,
        }
    }
}

/// Preflight and the first away guard sample are done; the user's Glance may now be quit.
/// Keeping this state separate lets the away runner prove the environment is safe before it
/// touches the user's app, while the hidden path still runs the same code through [`run`].
pub struct PreparedRun {
    report: Report,
    ready: bool,
    started_at: u64,
}

impl PreparedRun {
    pub fn ready(&self) -> bool {
        self.ready
    }

    pub fn report(&self) -> &Report {
        &self.report
    }
}

pub fn prepare(
    plan: &Plan,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    guard: &mut dyn Guard,
    journal: &mut dyn Journal,
) -> PreparedRun {
    let started_at = clock.now_ms();
    let mut report = Report::new(plan.run_id.clone(), plan.deferred.clone());

    if let Err(error) = journal.record(JournalEvent::RunStarted {
        schema: JOURNAL_SCHEMA_VERSION,
        run_id: plan.run_id.clone(),
        mode: plan.mode.as_str().to_owned(),
        host: JournalHost::from_host(&plan.host),
        stage_ids: plan
            .stages
            .iter()
            .map(|planned| planned.stage.id.clone())
            .collect(),
        preflight_ids: plan
            .preflight
            .iter()
            .map(|check| check.id.clone())
            .collect(),
        deferred: plan.deferred.clone(),
        approval: plan.approval.clone(),
        time_ms: clock.now_ms(),
    }) {
        report.verdict = journal_failure(&error);
        finish_report(&mut report, executor, clock, journal, started_at);
        return PreparedRun {
            report,
            ready: false,
            started_at,
        };
    }

    // Defence in depth: an away plan must carry the user's words and the time they approved,
    // even if a caller hand-built the Plan and only flipped the boolean.
    if plan.mode == Mode::Away
        && plan
            .approval
            .as_ref()
            .and_then(|approval| approval.approved_at_ms())
            .is_none()
    {
        report.verdict = Verdict::environment(
            "an away plan needs the user's words and the time they approved".to_owned(),
        );
        finish_report(&mut report, executor, clock, journal, started_at);
        return PreparedRun {
            report,
            ready: false,
            started_at,
        };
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
        return PreparedRun {
            report,
            ready: false,
            started_at,
        };
    }

    for check in &plan.preflight {
        let (result, verdict) = match executor.preflight(check) {
            Ok(result) if result.ok => (result, Verdict::pass()),
            Ok(result) => {
                let verdict = match check.failure {
                    PreflightFailure::Harness => {
                        Verdict::harness(format!("preflight {}: {}", check.id, result.detail))
                    }
                    PreflightFailure::Environment => {
                        Verdict::environment(format!("preflight {}: {}", check.id, result.detail))
                    }
                };
                (result, verdict)
            }
            Err(error) => (
                PreflightResult::failed(error.to_string()),
                Verdict::harness(format!("preflight {}: {error}", check.id)),
            ),
        };
        report.preflight.push(PreflightOutcome {
            id: check.id.clone(),
            description: check.description.clone(),
            result: result.clone(),
            verdict: verdict.clone(),
        });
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
            return PreparedRun {
                report,
                ready: false,
                started_at,
            };
        }
        if !verdict.is_pass() {
            report.verdict = verdict;
            finish_report(&mut report, executor, clock, journal, started_at);
            return PreparedRun {
                report,
                ready: false,
                started_at,
            };
        }
        if let Some(interrupted) = executor.interrupted() {
            report.verdict = Verdict::environment(format!("interrupted by {}", interrupted.name()));
            finish_report(&mut report, executor, clock, journal, started_at);
            return PreparedRun {
                report,
                ready: false,
                started_at,
            };
        }
    }

    // The away path must not quit the user's Glance when the machine is already busy. Discord,
    // a call, a locked screen or real input is refused here, before the user app is touched.
    if plan.mode == Mode::Away {
        match guard.sample(GuardSample::Visible) {
            Ok(snapshot) => {
                if let Some(first) = plan.stages.first()
                    && let Some(reason) =
                        blocked_reason(&first.stage, &snapshot, GuardSample::Visible, true)
                {
                    report.verdict = Verdict::environment(reason);
                    finish_report(&mut report, executor, clock, journal, started_at);
                    return PreparedRun {
                        report,
                        ready: false,
                        started_at,
                    };
                }
            }
            Err(error) => {
                report.verdict =
                    Verdict::environment(format!("guard sample before the away run: {error}"));
                finish_report(&mut report, executor, clock, journal, started_at);
                return PreparedRun {
                    report,
                    ready: false,
                    started_at,
                };
            }
        }
    }
    if plan.mode == Mode::Away
        && let Some(interrupted) = executor.interrupted()
    {
        report.verdict = Verdict::environment(format!("interrupted by {}", interrupted.name()));
        finish_report(&mut report, executor, clock, journal, started_at);
        return PreparedRun {
            report,
            ready: false,
            started_at,
        };
    }

    PreparedRun {
        report,
        ready: true,
        started_at,
    }
}

/// Finish a prepared run by starting its stages.
pub fn run_prepared(
    plan: &Plan,
    prepared: PreparedRun,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    guard: &mut dyn Guard,
    journal: &mut dyn Journal,
) -> Report {
    let PreparedRun {
        mut report,
        ready,
        started_at,
    } = prepared;
    if !ready {
        return report;
    }
    for planned in &plan.stages {
        if let Some(interrupted) = executor.interrupted() {
            report.verdict = Verdict::environment(format!("interrupted by {}", interrupted.name()));
            break;
        }
        let stage = &planned.stage;
        // Away mode is a full visible-guard run even for a hidden-tier stage: the user is away,
        // a call can start at any moment, and the hidden watcher is not part of this mode.
        let visible = plan.mode == Mode::Away || stage.requires_away_approval();
        let mut result = StageResult {
            stage_id: stage.id.clone(),
            name: stage.name.clone(),
            sequence: planned.sequence,
            tier: stage.tier,
            repeats: stage.repeats.max(1),
            status: StageOutcome::Pass,
            duration_ms: 0,
            inputs: Vec::new(),
            checks: Vec::new(),
            exit: None,
            pid: None,
            real_input: false,
            cleanup: None,
            note: None,
        };

        let first_sample = if visible {
            GuardSample::Visible
        } else {
            GuardSample::HiddenStart
        };
        let before = match guard.sample(first_sample) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                result.status = StageOutcome::Fail {
                    verdict: Verdict::environment(format!(
                        "guard sample before {}: {error}",
                        stage.id
                    )),
                };
                report.verdict = environment_from(&result);
                record_stage(&mut report, journal, clock, &result);
                break;
            }
        };
        result.real_input = before.real_input_since_last;
        if let Some(reason) = blocked_reason(stage, &before, first_sample, visible) {
            result.status = StageOutcome::Fail {
                verdict: Verdict::environment(reason),
            };
            report.verdict = environment_from(&result);
            record_stage(&mut report, journal, clock, &result);
            break;
        }
        let priority = if !visible && before.call_active() {
            Priority::Background
        } else {
            Priority::Normal
        };

        let inputs = match executor.resolve(&stage.inputs) {
            Ok(inputs) => inputs,
            Err(error) => {
                result.status = StageOutcome::Fail {
                    verdict: Verdict::harness(format!("resolve inputs for {}: {error}", stage.id)),
                };
                report.verdict = failure_from(&result);
                record_stage(&mut report, journal, clock, &result);
                break;
            }
        };
        result.inputs = inputs;

        if let Action::Check { check } = &stage.action {
            if let Err(error) = journal.record(JournalEvent::StageStarted {
                schema: JOURNAL_SCHEMA_VERSION,
                run_id: plan.run_id.clone(),
                stage_id: stage.id.clone(),
                sequence: planned.sequence,
                tier: stage.tier,
                priority,
                process: None,
                time_ms: clock.now_ms(),
            }) {
                result.status = StageOutcome::Fail {
                    verdict: journal_failure(&error),
                };
                report.verdict = failure_from(&result);
                record_stage(&mut report, journal, clock, &result);
                break;
            }
            let stage_started = clock.now_ms();
            let findings = match executor.artifact(check) {
                Ok(findings) => findings,
                Err(error) => {
                    result.note = Some(error.to_string());
                    result.status = StageOutcome::Fail {
                        verdict: Verdict::harness(format!("{}: {error}", stage.id)),
                    };
                    report.verdict = failure_from(&result);
                    record_stage(&mut report, journal, clock, &result);
                    break;
                }
            };
            result.checks = findings
                .iter()
                .map(|finding| CheckObservation {
                    id: finding.id.clone(),
                    ok: finding.ok,
                    detail: Some(serde_json::json!({ "detail": finding.detail })),
                })
                .collect();
            result.duration_ms = clock.now_ms().saturating_sub(stage_started);
            let mut verdict = if findings.iter().all(|finding| finding.ok) {
                Verdict::pass()
            } else {
                match stage.failure_class {
                    FailureClass::Product => Verdict::product(format!("{} failed", stage.id)),
                    FailureClass::Harness => Verdict::harness(format!("{} failed", stage.id)),
                    FailureClass::Environment => {
                        Verdict::environment(format!("{} failed", stage.id))
                    }
                }
            };
            if !verdict.is_pass() && only_safety_failures(&result.checks) {
                verdict = if result.real_input {
                    Verdict::environment(
                        "real input arrived during the stage; the cursor/front change is not a product verdict"
                            .to_owned(),
                    )
                } else {
                    Verdict::harness(
                        "cursor/front changed without real input; the harness may have moved it"
                            .to_owned(),
                    )
                };
            }
            let warning = findings.iter().find(|finding| finding.warn);
            result.status = if verdict.is_pass()
                && let Some(warning) = warning
            {
                StageOutcome::Warn {
                    verdict: Verdict::harness(warning.detail.clone()),
                }
            } else if verdict.is_pass() {
                StageOutcome::Pass
            } else if stage.warn_only {
                StageOutcome::Warn {
                    verdict: verdict.clone(),
                }
            } else {
                StageOutcome::Fail {
                    verdict: verdict.clone(),
                }
            };
            if !verdict.is_pass() && !stage.warn_only {
                report.verdict = failure_from(&result);
                cleanup_failed_stage(plan, executor, stage, &mut result);
                record_stage(&mut report, journal, clock, &result);
                break;
            }
            record_stage(&mut report, journal, clock, &result);
            continue;
        }

        let command = stage_command(stage)
            .expect("a non-check stage has a command")
            .clone();
        let handle = match executor.start(&command, priority) {
            Ok(handle) => handle,
            Err(error) if stage.optional && error.missing_program => {
                result.status = StageOutcome::Skipped {
                    reason: error.to_string(),
                };
                result.note = Some("optional stage skipped: program is absent".to_owned());
                record_stage(&mut report, journal, clock, &result);
                continue;
            }
            Err(error) => {
                result.status = StageOutcome::Fail {
                    verdict: Verdict::harness(format!("start {}: {error}", stage.id)),
                };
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
            drop(executor.stop(&handle, StopMode::ProcessGroup));
            result.status = StageOutcome::Fail {
                verdict: journal_failure(&error),
            };
            report.verdict = failure_from(&result);
            cleanup_failed_stage(plan, executor, stage, &mut result);
            record_stage(&mut report, journal, clock, &result);
            break;
        }

        let stage_started = clock.now_ms();
        let mut next_guard = stage_started.saturating_add(GUARD_INTERVAL_MS);
        let mut exit: Option<ExitStatus> = None;
        let mut stopped: Option<Verdict> = None;
        loop {
            clock.sleep_ms(POLL_INTERVAL_MS);
            if clock.now_ms().saturating_sub(stage_started) > stage.timeout_ms {
                let reason = match executor.stop(&handle, StopMode::ProcessGroup) {
                    Ok(()) => format!("stage {} timed out after {} ms", stage.id, stage.timeout_ms),
                    Err(error) => format!(
                        "stage {} timed out after {} ms and stop failed: {error}",
                        stage.id, stage.timeout_ms
                    ),
                };
                stopped = Some(Verdict::harness(reason));
                break;
            }
            if let Some(interrupted) = executor.interrupted() {
                drop(executor.stop(&handle, StopMode::ProcessGroup));
                stopped = Some(Verdict::environment(format!(
                    "interrupted by {}",
                    interrupted.name()
                )));
                break;
            }
            match executor.poll(&handle) {
                Ok(Poll::Finished(status)) => {
                    exit = Some(status);
                    break;
                }
                Ok(Poll::Running) => {}
                Err(error) => {
                    drop(executor.stop(&handle, StopMode::ProcessGroup));
                    stopped = Some(Verdict::harness(format!("poll {}: {error}", stage.id)));
                    break;
                }
            }
            if clock.now_ms() >= next_guard {
                next_guard = clock.now_ms().saturating_add(GUARD_INTERVAL_MS);
                let kind = if visible {
                    GuardSample::Visible
                } else {
                    GuardSample::HiddenWatch
                };
                match guard.sample(kind) {
                    Ok(snapshot) => {
                        if snapshot.real_input_since_last {
                            result.real_input = true;
                        }
                        if let Some(reason) = blocked_reason(stage, &snapshot, kind, visible) {
                            let reason = match executor.stop(&handle, StopMode::ProcessGroup) {
                                Ok(()) => reason,
                                Err(error) => format!("{reason}; stop failed: {error}"),
                            };
                            stopped = Some(Verdict::environment(reason));
                            break;
                        }
                    }
                    Err(error) => {
                        drop(executor.stop(&handle, StopMode::ProcessGroup));
                        stopped = Some(Verdict::environment(format!(
                            "guard sample during {}: {error}",
                            stage.id
                        )));
                        break;
                    }
                }
            }
        }
        result.exit = exit;
        result.duration_ms = clock.now_ms().saturating_sub(stage_started);

        if let Some(verdict) = stopped {
            result.status = StageOutcome::Fail { verdict };
            report.verdict = failure_from(&result);
            cleanup_failed_stage(plan, executor, stage, &mut result);
            record_stage(&mut report, journal, clock, &result);
            break;
        }

        if let Some(path) = &stage.stdout_path {
            let text = match executor.output(&handle) {
                Ok(text) => text,
                Err(error) => {
                    result.status = StageOutcome::Fail {
                        verdict: Verdict::harness(format!(
                            "read captured output for {}: {error}",
                            stage.id
                        )),
                    };
                    report.verdict = failure_from(&result);
                    cleanup_failed_stage(plan, executor, stage, &mut result);
                    record_stage(&mut report, journal, clock, &result);
                    break;
                }
            };
            if let Err(error) = executor.write_text(path, &text) {
                result.status = StageOutcome::Fail {
                    verdict: Verdict::harness(format!(
                        "write captured output for {}: {error}",
                        stage.id
                    )),
                };
                report.verdict = failure_from(&result);
                cleanup_failed_stage(plan, executor, stage, &mut result);
                record_stage(&mut report, journal, clock, &result);
                break;
            }
        }

        if !visible {
            match guard.sample(GuardSample::HiddenEnd) {
                Ok(snapshot) => {
                    if let Some(reason) =
                        blocked_reason(stage, &snapshot, GuardSample::HiddenEnd, visible)
                    {
                        result.status = StageOutcome::Fail {
                            verdict: Verdict::environment(reason),
                        };
                        report.verdict = failure_from(&result);
                        cleanup_failed_stage(plan, executor, stage, &mut result);
                        record_stage(&mut report, journal, clock, &result);
                        break;
                    }
                    // Idle shorter than the stage means input arrived during it. Comparing with
                    // the idle time at the start would miss input early in a long stage.
                    if let Some(idle_ns) = snapshot.hid_idle {
                        result.real_input |= idle_ns < result.duration_ms * 1_000_000;
                    }
                }
                Err(error) => {
                    result.note = Some(format!("hidden end input sample failed: {error}"));
                }
            }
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
        if judged.verdict.is_pass()
            && let Some(code) = result.exit.and_then(|exit| exit.code)
            && code != 0
            && stage.allowed_exit_codes.contains(&code)
        {
            result.note = Some(format!("allowed exit {code} (inconclusive)"));
        }
        result.checks = judged.checks;
        let mut verdict = judged.verdict;
        if !verdict.is_pass() && only_safety_failures(&result.checks) {
            verdict = if result.real_input {
                Verdict::environment(
                    "real input arrived during the stage; the cursor/front change is not a product verdict"
                        .to_owned(),
                )
            } else {
                Verdict::harness(
                    "cursor/front changed without real input; the harness may have moved it"
                        .to_owned(),
                )
            };
        }
        result.status = match verdict {
            Verdict::Pass => StageOutcome::Pass,
            verdict if stage.warn_only => StageOutcome::Warn { verdict },
            verdict => StageOutcome::Fail { verdict },
        };
        if matches!(
            result.status,
            StageOutcome::Fail { .. } | StageOutcome::Skipped { .. }
        ) {
            report.verdict = failure_from(&result);
            cleanup_failed_stage(plan, executor, stage, &mut result);
            record_stage(&mut report, journal, clock, &result);
            break;
        }
        record_stage(&mut report, journal, clock, &result);
    }

    // One last visible sample after the final stage: SystemGuard's detector stays alive between
    // stages and keeps its file offset, so this catches input that arrived in a gap, including
    // between the record stage and the report. A failing run is not overwritten.
    if plan.mode == Mode::Away && report.verdict.is_pass() {
        match guard.sample(GuardSample::Visible) {
            Ok(snapshot) => {
                if let Some(first) = plan.stages.first()
                    && let Some(reason) =
                        blocked_reason(&first.stage, &snapshot, GuardSample::Visible, true)
                {
                    report.verdict = Verdict::environment(reason);
                }
            }
            Err(error) => {
                report.verdict = Verdict::environment(format!(
                    "guard sample after the final away stage: {error}"
                ));
            }
        }
    }
    finish_report(&mut report, executor, clock, journal, started_at);
    report
}

/// Finish a prepared run without starting a stage: used when the user-app preconditions fail
/// after preflight (a refused quit or a stale approval).
pub fn finish_prepared(
    prepared: PreparedRun,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    journal: &mut dyn Journal,
    verdict: Verdict,
) -> Report {
    let PreparedRun {
        mut report,
        started_at,
        ..
    } = prepared;
    if report.verdict.is_pass() {
        report.verdict = verdict;
    }
    finish_report(&mut report, executor, clock, journal, started_at);
    report
}

/// Today's behaviour: prepare, then run every stage with no stored verdicts read.
pub fn run(
    plan: &Plan,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    guard: &mut dyn Guard,
    journal: &mut dyn Journal,
) -> Report {
    let prepared = prepare(plan, executor, clock, guard, journal);
    run_prepared(plan, prepared, executor, clock, guard, journal)
}

fn cleanup_failed_stage(
    plan: &Plan,
    executor: &mut dyn Executor,
    stage: &Stage,
    result: &mut StageResult,
) {
    if !stage.starts_session || plan.mode == Mode::Away {
        // Away mode stops the session once, after the plan, on every exit path; a per-stage
        // stop here would be a second stop for the same run.
        return;
    }
    let command = CommandSpec::new(plan.host.tool(Tool::Ctl)).args(["stop"]);
    result.cleanup = Some(match executor.session_stop(&command) {
        Ok(()) => "vsessionctl stop: ok".to_owned(),
        Err(error) => format!("vsessionctl stop failed: {error}"),
    });
}

fn blocked_reason(
    _stage: &Stage,
    snapshot: &GuardSnapshot,
    sample: GuardSample,
    visible: bool,
) -> Option<String> {
    match (visible, snapshot.hidden_watcher) {
        (false, WatcherHealth::Missing) => {
            return Some("the hidden watcher must be running for hidden stages".to_owned());
        }
        (false, WatcherHealth::Violation) => {
            return Some("the hidden watcher reported a violation".to_owned());
        }
        (true, WatcherHealth::Healthy) => {
            return Some(
                "the hidden watcher is running; visible stages need it stopped".to_owned(),
            );
        }
        (true, WatcherHealth::Violation) => {
            return Some("the hidden watcher reported a violation".to_owned());
        }
        _ => {}
    }
    if sample != GuardSample::Visible {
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

fn only_safety_failures(checks: &[CheckObservation]) -> bool {
    let failed: Vec<&str> = checks
        .iter()
        .filter(|check| !check.ok)
        .map(|check| check.id.as_str())
        .collect();
    !failed.is_empty()
        && failed
            .iter()
            .all(|id| matches!(*id, "real_cursor_unchanged" | "front_app_unchanged"))
}

struct Judged {
    verdict: Verdict,
    checks: Vec<CheckObservation>,
}

fn judge_stage(
    executor: &mut dyn Executor,
    stage: &Stage,
    handle: &ProcessHandle,
    exit: ExitStatus,
) -> Judged {
    match &stage.action {
        Action::Command { .. } => {
            let allowed = exit
                .code
                .is_some_and(|code| stage.allowed_exit_codes.contains(&code));
            if exit.is_success() || allowed {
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
                    FailureClass::Environment => {
                        Verdict::environment(format!("{} failed: {exit}", stage.id))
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
        Action::Check { .. } => Judged {
            verdict: Verdict::harness("a check has no process to judge".to_owned()),
            checks: Vec::new(),
        },
    }
}

fn environment_from(result: &StageResult) -> Verdict {
    match &result.status {
        StageOutcome::Fail { verdict } | StageOutcome::Warn { verdict } => verdict.clone(),
        _ => Verdict::environment("stage did not run".to_owned()),
    }
}

fn failure_from(result: &StageResult) -> Verdict {
    match &result.status {
        StageOutcome::Fail { verdict } => verdict.clone(),
        StageOutcome::Warn { .. } => Verdict::pass(),
        StageOutcome::Skipped { reason } => Verdict::harness(reason.clone()),
        StageOutcome::Pass => Verdict::pass(),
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
    report.stages.push(result.clone());
    if let Err(error) = journal.record(JournalEvent::StageFinished {
        schema: JOURNAL_SCHEMA_VERSION,
        run_id: report.run_id.clone(),
        stage_id: result.stage_id.clone(),
        sequence: result.sequence,
        tier: result.tier,
        repeats: result.repeats,
        inputs: result.inputs.clone(),
        outcome: result.status.clone(),
        duration_ms: result.duration_ms,
        exit: result.exit,
        checks: result.checks.clone(),
        real_input: result.real_input,
        cleanup: result.cleanup.clone(),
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
    report.exit_code = verdict.exit_code();
    if let Err(error) = journal.record(JournalEvent::RunFinished {
        schema: JOURNAL_SCHEMA_VERSION,
        run_id: report.run_id.clone(),
        verdict,
        exit_code: report.exit_code,
        duration_ms: report.elapsed_ms,
        time_ms: clock.now_ms(),
    }) {
        report.verdict = keep_unless_pass(&report.verdict, journal_failure(&error));
    }
    report.exit_code = report.verdict.exit_code();
}

/// The command a stage runs. Public so a dry run can show the exact invocation. A pure check
/// has no command.
pub fn stage_command(stage: &Stage) -> Option<&CommandSpec> {
    stage.action.command()
}
