//! The runner: execute a plan through the executor, clock, guard and journal seams. It stops at
//! the first hard failure, classes it as product, harness or environment, and stops only the
//! processes it started.

use std::collections::BTreeSet;
use std::path::Path;

use crate::checks;
use crate::clock::Clock;
use crate::executor::{Executor, ExitStatus, Poll, Priority, ProcessHandle, StopMode};
use crate::guard::{Guard, GuardSample, GuardSnapshot, WatcherHealth};
use crate::journal::{
    CheckObservation, JOURNAL_SCHEMA_VERSION, Journal, JournalError, JournalEvent, JournalHost,
};
use crate::plan::{DeferredStage, Mode, Plan, PlannedStage};
use crate::preflight::{PreflightFailure, PreflightResult};
use crate::scenario;
use crate::schedule::{Held, Holdings, ScheduleOptions, Scheduler};
use crate::stage::{Action, CommandSpec, InputValue, Stage, Storable, Tier, Tool};
use crate::stored::{
    EvidenceDigest, IgnoredEntry, ResolvedInput, StageKey, StoredPass, StoredProof, StoredVerdicts,
    stage_key,
};
use crate::verdict::{FailureClass, StageOutcome, Verdict};

/// How often the runner checks a started process.
pub const POLL_INTERVAL_MS: u64 = 50;
/// How often the runner samples the guard while a stage runs. The lead's morning script checks
/// Discord and the devices twice a second, so a call is noticed within about a second.
pub const GUARD_INTERVAL_MS: u64 = 500;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreflightOutcome {
    pub id: String,
    pub description: String,
    pub result: PreflightResult,
    pub verdict: Verdict,
}

/// One attempt at a stage. Invalid attempts are kept for the report and journal; the final
/// attempt is the one that decides the stage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageAttempt {
    pub attempt: u32,
    pub outcome: StageOutcome,
    pub duration_ms: u64,
    pub checks: Vec<CheckObservation>,
    pub reason: String,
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
    /// The key over the stage definition and resolved inputs. `None` when the stage is not
    /// storable or an input could not be read; the journal carries it for #161's resume.
    pub key: Option<String>,
    /// Set when this result came from the store rather than a process this run started.
    pub stored: Option<StoredProof>,
    /// This run proved the stage and wrote (or refreshed) its stored pass. A store policy of
    /// Off leaves this false even when the pass is keepable from the journal.
    pub recorded: bool,
    /// This run proved a fresh, keyed pass with readable evidence. Resume may keep it from this
    /// journal whatever the cross-run store policy was.
    pub keepable: bool,
    /// Why no stored verdict covers this stage. Always present when `key` is `None`.
    pub unstorable: Option<String>,
    /// Evidence files produced by this stage, with the content digest recorded at finish.
    pub evidence: Vec<EvidenceDigest>,
    pub checks: Vec<CheckObservation>,
    pub exit: Option<ExitStatus>,
    pub pid: Option<u32>,
    pub real_input: bool,
    pub cleanup: Option<String>,
    /// The kept output file for a failed stage, when the executor owns one. Printed in the
    /// result table so a failure's output stays available to the user.
    pub output_path: Option<String>,
    pub note: Option<String>,
    /// Every attempt, including this one. More than one only for user-input invalid attempts.
    pub attempts: Vec<StageAttempt>,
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
    /// Corrupt or old-schema store entries encountered during this run. Reported, never used.
    pub ignored: Vec<IgnoredEntry>,
    /// Parent `GLANCE_*`/`VSESSION_*` names no stage was allowed to inherit.
    pub dropped_env: Vec<String>,
    /// The lane plan this run used.
    pub lanes: u8,
    pub session_slots: u8,
    pub elapsed_ms: u64,
    /// The measured app's whole-bundle digest, when the plan names one.
    pub bundle_digest: Option<String>,
}

/// How a run treats stored verdicts. The default is today's behaviour: every stage runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StoredPolicy {
    /// No explicit option: passes are neither read nor recorded.
    #[default]
    Off,
    /// The user asked for stored verdicts: read, record and invalidate.
    On,
    /// `--fresh`: ignore stored passes, re-run everything, refresh what this run proves.
    Fresh,
    /// A release run. Every check runs until the user approves stored verdicts; the store is
    /// still refreshed so a later hidden run can use the release proof.
    Release,
}

impl StoredPolicy {
    /// Only an explicit request reads a stored pass. `--fresh` and release always re-run.
    pub fn looks_up(self) -> bool {
        matches!(self, Self::On)
    }

    /// Off records nothing. A failure removes an older pass under every policy.
    pub fn records(self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// The stored-verdict seam plus its policy. `RunOptions::default()` is today's run.
pub struct RunOptions<'a> {
    pub stored: Option<&'a mut dyn StoredVerdicts>,
    pub policy: StoredPolicy,
}

impl Default for RunOptions<'_> {
    fn default() -> Self {
        Self {
            stored: None,
            policy: StoredPolicy::Off,
        }
    }
}

impl Report {
    /// The reason a failed or environment verdict carries; `None` for a pass.
    pub fn verdict_reason(&self) -> Option<&str> {
        match &self.verdict {
            Verdict::Fail { reason, .. } | Verdict::Environment { reason } => Some(reason),
            Verdict::Pass => None,
        }
    }

    fn new(run_id: String, deferred: Vec<DeferredStage>) -> Self {
        Self {
            schema: JOURNAL_SCHEMA_VERSION,
            run_id,
            verdict: Verdict::pass(),
            exit_code: 0,
            preflight: Vec::new(),
            stages: Vec::new(),
            deferred,
            ignored: Vec::new(),
            dropped_env: Vec::new(),
            lanes: 1,
            session_slots: 1,
            elapsed_ms: 0,
            bundle_digest: None,
        }
    }
}

/// Preflight and the first away guard sample are done; the user's Glance may now be quit.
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

/// Run with today's behaviour: no stored verdict is read or written.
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

/// Run with an explicit stored-verdict policy.
pub fn run_with(
    plan: &Plan,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    guard: &mut dyn Guard,
    journal: &mut dyn Journal,
    options: RunOptions<'_>,
) -> Report {
    let prepared = prepare(plan, executor, clock, guard, journal);
    run_prepared_with(plan, prepared, executor, clock, guard, journal, options)
}

/// Stop every virtual session the plan says one session belongs to. One command copy for the
/// runner and the away runner; callers format their own error word.
pub fn stop_all(plan: &Plan, executor: &mut dyn Executor) -> Result<(), String> {
    let command = CommandSpec::new(plan.host.tool(Tool::Ctl)).args(["stop"]);
    match executor.session_stop(&command) {
        Ok(()) => Ok(()),
        // A failed scenario can end its own session. `vsessionctl stop` then says there is no
        // current session; that is the desired state, not an error.
        Err(error) if error.message.contains("no current session") => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

/// Finish a prepared run that never starts a stage.
fn refuse_before_stages(
    mut report: Report,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    journal: &mut dyn Journal,
    started_at: u64,
    verdict: Verdict,
) -> PreparedRun {
    report.verdict = verdict;
    finish_report(&mut report, executor, clock, journal, started_at);
    PreparedRun {
        report,
        ready: false,
        started_at,
    }
}

/// Preflight and the first away guard sample, without starting a stage or touching the user's
/// app. The away runner calls this first, then quits the user's Glance, then runs the stages.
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
        out_dir: plan
            .out_dir
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned()),
        lanes: plan.lanes,
        session_slots: plan.session_slots,
        time_ms: clock.now_ms(),
    }) {
        return refuse_before_stages(
            report,
            executor,
            clock,
            journal,
            started_at,
            journal_failure(&error),
        );
    }

    // Defence in depth: `plan` refuses this, but a hand-built Plan must not start an
    // unapproved visible or real-cursor stage either.
    if !plan.away_approved
        && plan
            .stages
            .iter()
            .any(|planned| planned.stage.requires_away_approval())
    {
        return refuse_before_stages(
            report,
            executor,
            clock,
            journal,
            started_at,
            Verdict::environment(
                "a visible or real-cursor stage requires a typed away approval".to_owned(),
            ),
        );
    }

    // A staged plan that carries a quick-marked app must not reach a memory, latency,
    // calibration, packaging or release stage. The refusal is typed on the stage, not the id.
    if let Some(refusal) = crate::quick::quick_build_refusal(plan) {
        return refuse_before_stages(
            report,
            executor,
            clock,
            journal,
            started_at,
            Verdict::environment(refusal),
        );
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
            return refuse_before_stages(
                report,
                executor,
                clock,
                journal,
                started_at,
                journal_failure(&error),
            );
        }
        if !verdict.is_pass() {
            return refuse_before_stages(report, executor, clock, journal, started_at, verdict);
        }
        if let Some(interrupted) = executor.interrupted() {
            return refuse_before_stages(
                report,
                executor,
                clock,
                journal,
                started_at,
                Verdict::environment(format!("interrupted by {}", interrupted.name())),
            );
        }
    }

    // The away path must not quit the user's Glance when the machine is already busy. Discord,
    // a call, a locked screen or real input is refused here, before the user app is touched.
    if plan.mode == Mode::Away {
        match guard.sample(GuardSample::AwayStart) {
            Ok(snapshot) => {
                if let Some(first) = plan.stages.first()
                    && let Some(reason) =
                        blocked_reason(&first.stage, &snapshot, GuardSample::AwayStart, true)
                {
                    return refuse_before_stages(
                        report,
                        executor,
                        clock,
                        journal,
                        started_at,
                        Verdict::environment(reason),
                    );
                }
            }
            Err(error) => {
                return refuse_before_stages(
                    report,
                    executor,
                    clock,
                    journal,
                    started_at,
                    Verdict::environment(format!("guard sample before the away run: {error}")),
                );
            }
        }
    }
    if plan.mode == Mode::Away
        && let Some(interrupted) = executor.interrupted()
    {
        return refuse_before_stages(
            report,
            executor,
            clock,
            journal,
            started_at,
            Verdict::environment(format!("interrupted by {}", interrupted.name())),
        );
    }

    PreparedRun {
        report,
        ready: true,
        started_at,
    }
}

/// Run the prepared stages with today's behaviour: one serial lane.
pub fn run_prepared(
    plan: &Plan,
    prepared: PreparedRun,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    guard: &mut dyn Guard,
    journal: &mut dyn Journal,
) -> Report {
    run_prepared_with(
        plan,
        prepared,
        executor,
        clock,
        guard,
        journal,
        RunOptions::default(),
    )
}

/// Run the prepared stages with an explicit stored-verdict policy, one serial lane.
pub fn run_prepared_with(
    plan: &Plan,
    prepared: PreparedRun,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    guard: &mut dyn Guard,
    journal: &mut dyn Journal,
    options: RunOptions<'_>,
) -> Report {
    run_prepared_with_lanes(
        plan,
        prepared,
        executor,
        clock,
        guard,
        journal,
        options,
        ScheduleOptions::default(),
    )
}

/// Run with an explicit stored-verdict policy and lane plan.
pub fn run_with_lanes(
    plan: &Plan,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    guard: &mut dyn Guard,
    journal: &mut dyn Journal,
    options: RunOptions<'_>,
    schedule_options: ScheduleOptions,
) -> Report {
    let prepared = prepare(plan, executor, clock, guard, journal);
    run_prepared_with_lanes(
        plan,
        prepared,
        executor,
        clock,
        guard,
        journal,
        options,
        schedule_options,
    )
}

/// One live stage: a process the runner started and has not judged yet.
struct ActiveStage {
    index: usize,
    lane: u8,
    stage: Stage,
    visible: bool,
    result: StageResult,
    key: Option<StageKey>,
    inputs: Vec<ResolvedInput>,
    command: CommandSpec,
    handle: ProcessHandle,
    stage_started: u64,
    /// The start sample saw a call; new stages then get the background priority.
    /// The stage overlapped another running stage at some point.
    overlapped: bool,
    /// Set by the timeout, interrupt or guard branch; judged as that verdict.
    stopped: Option<Verdict>,
}

/// A start either produced a running process or finished synchronously.
enum Start {
    /// A process is running.
    Running(Box<ActiveStage>),
    /// The stage finished before (or instead of) a process: a check, a stored pass, a skip, a
    /// guard refusal or a start failure. `hard` means it is a failure that stops the run.
    Recorded {
        result: Box<StageResult>,
        hard: bool,
    },
}

fn empty_result(planned: &PlannedStage) -> StageResult {
    StageResult {
        stage_id: planned.stage.id.clone(),
        name: planned.stage.name.clone(),
        sequence: planned.sequence,
        tier: planned.stage.tier,
        repeats: planned.stage.repeats.max(1),
        status: StageOutcome::Pass,
        duration_ms: 0,
        inputs: Vec::new(),
        key: None,
        stored: None,
        recorded: false,
        keepable: false,
        unstorable: None,
        evidence: Vec::new(),
        checks: Vec::new(),
        exit: None,
        pid: None,
        real_input: false,
        cleanup: None,
        output_path: None,
        note: None,
        attempts: Vec::new(),
    }
}

/// The pre-start sample, the store lookup and the process start, exactly as the serial runner
/// did them. A synchronous result is returned unrecorded; the caller owns the journal and report.
#[allow(clippy::too_many_arguments)]
fn start_stage(
    plan: &Plan,
    planned: &PlannedStage,
    lane: u8,
    index: usize,
    report: &mut Report,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    guard: &mut dyn Guard,
    journal: &mut dyn Journal,
    options: &mut RunOptions<'_>,
) -> Start {
    let stage = &planned.stage;
    let mut result = empty_result(planned);
    // Away mode is a full visible-guard run even for a hidden-tier stage.
    let visible = plan.mode == Mode::Away || stage.requires_away_approval();
    let first_sample = if visible {
        if index == 0 {
            GuardSample::VisibleStart
        } else {
            GuardSample::Visible
        }
    } else {
        GuardSample::HiddenStart
    };
    let before = match guard.sample(first_sample) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            result.status = StageOutcome::Fail {
                verdict: Verdict::environment(format!("guard sample before {}: {error}", stage.id)),
            };
            return Start::Recorded {
                result: Box::new(result),
                hard: true,
            };
        }
    };
    // The listen-only detector is the authoritative source: it sees untagged user events and
    // drops them. HIDIdleTime is not used here because our own synthetic events reset it.
    result.real_input = before.real_input_since_last;
    if let Some(reason) = blocked_reason(stage, &before, first_sample, visible) {
        result.status = StageOutcome::Fail {
            verdict: Verdict::environment(reason),
        };
        return Start::Recorded {
            result: Box::new(result),
            hard: true,
        };
    }
    // Hidden work always runs at the background priority: the user may be in a call, and the
    // approved behaviour is to keep going low, not to stop.
    let priority = if visible {
        Priority::Normal
    } else {
        Priority::Background
    };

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
            return Start::Recorded {
                result: Box::new(result),
                hard: true,
            };
        }
        let stage_started = clock.now_ms();
        let findings = match executor.artifact(check) {
            Ok(findings) => findings,
            Err(error) => {
                result.note = Some(error.to_string());
                result.status = StageOutcome::Fail {
                    verdict: Verdict::harness(format!("{}: {error}", stage.id)),
                };
                return Start::Recorded {
                    result: Box::new(result),
                    hard: true,
                };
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
                FailureClass::Environment => Verdict::environment(format!("{} failed", stage.id)),
            }
        };
        if !verdict.is_pass() && only_safety_failures(&result.checks) {
            verdict = if attributed_user_input(&result.checks) {
                Verdict::environment(
                    "the tool attributed the cursor/front change to real user input; it is not a product verdict"
                        .to_owned(),
                )
            } else {
                Verdict::harness(
                    "cursor/front changed and the tool attributed no real user input; the harness moved it"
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
        let hard = !verdict.is_pass() && !stage.warn_only;
        return Start::Recorded {
            result: Box::new(result),
            hard,
        };
    }

    let command = stage_command(stage)
        .expect("a non-check stage has a command")
        .clone();
    let inputs = match executor.resolve(&stage.inputs, &command.env) {
        Ok(inputs) => inputs,
        Err(error) => {
            result.status = StageOutcome::Fail {
                verdict: Verdict::harness(format!("resolve inputs for {}: {error}", stage.id)),
            };
            return Start::Recorded {
                result: Box::new(result),
                hard: true,
            };
        }
    };
    result.inputs = inputs.iter().map(ResolvedInput::record).collect();

    let key = if stage.storable.is_storable() {
        match stage_key(stage, &inputs) {
            Ok(key) => {
                result.key = Some(key.as_str().to_owned());
                Some(key)
            }
            Err(error) => {
                result.unstorable = Some(error.to_string());
                None
            }
        }
    } else {
        if let Storable::Unstorable { reason } = &stage.storable {
            result.unstorable = Some(reason.clone());
        }
        None
    };

    if options.policy.looks_up()
        && let (Some(key), Some(store)) = (key.as_ref(), options.stored.as_deref_mut())
    {
        match store.lookup(key) {
            Ok(found) => {
                for ignored in found.ignored {
                    report.ignored.push(ignored.clone());
                    if let Err(error) = journal.record(JournalEvent::StoredIgnored {
                        schema: JOURNAL_SCHEMA_VERSION,
                        run_id: plan.run_id.clone(),
                        path: ignored.path,
                        reason: ignored.reason,
                        time_ms: clock.now_ms(),
                    }) {
                        report.verdict = keep_unless_pass(&report.verdict, journal_failure(&error));
                    }
                }
                if let Some(pass) = found.pass {
                    let evidence_ok = match executor.evidence(&stage.evidence) {
                        Ok(now) => now == pass.evidence,
                        Err(_) => false,
                    };
                    if evidence_ok {
                        result.stored = Some(StoredProof::from(&pass));
                        result.status = StageOutcome::Pass;
                        result.duration_ms = 0;
                        return Start::Recorded {
                            result: Box::new(result),
                            hard: false,
                        };
                    }
                    result.note = Some(
                        "stored pass ignored: its evidence files changed or are missing".to_owned(),
                    );
                    if let Err(error) = store.remove(key) {
                        append_note(
                            &mut result.note,
                            format!("stored verdict removal failed: {error}"),
                        );
                    }
                }
            }
            Err(error) => {
                result.note = Some(format!("stored verdict lookup failed: {error}"));
            }
        }
    }

    // A stage that runs again must not leave a previous attempt's document at a path a later
    // check, compare or record reads. Move the stage's own evidence aside first.
    match executor.prepare_stage(stage) {
        Ok(moved) if !moved.is_empty() => append_note(
            &mut result.note,
            format!(
                "moved old evidence aside before the stage: {}",
                moved.join(", ")
            ),
        ),
        Ok(_) => {}
        Err(error) => {
            result.status = StageOutcome::Fail {
                verdict: Verdict::harness(format!("prepare {}: {error}", stage.id)),
            };
            return Start::Recorded {
                result: Box::new(result),
                hard: true,
            };
        }
    }
    let handle = match executor.start(&command, priority) {
        Ok(handle) => handle,
        Err(error) if stage.optional && error.missing_program => {
            result.status = StageOutcome::Skipped {
                reason: error.to_string(),
            };
            result.note = Some("optional stage skipped: program is absent".to_owned());
            return Start::Recorded {
                result: Box::new(result),
                hard: false,
            };
        }
        Err(error) => {
            result.status = StageOutcome::Fail {
                verdict: Verdict::harness(format!("start {}: {error}", stage.id)),
            };
            discard_stored(options, key.as_ref(), &mut result.note);
            return Start::Recorded {
                result: Box::new(result),
                hard: true,
            };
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
        discard_stored(options, key.as_ref(), &mut result.note);
        cleanup_failed_stage(plan, executor, stage, &handle, &mut result);
        return Start::Recorded {
            result: Box::new(result),
            hard: true,
        };
    }
    let stage_started = clock.now_ms();
    Start::Running(Box::new(ActiveStage {
        index,
        lane,
        stage: stage.clone(),
        visible,
        result,
        key,
        inputs,
        command,
        handle,
        stage_started,
        overlapped: false,
        stopped: None,
    }))
}

/// The post-process work: captured output, the hidden end sample, the typed verdict, the store
/// and the session cleanup. This is the serial runner's tail, unchanged.
#[allow(clippy::too_many_arguments)]
fn finish_stage(
    plan: &Plan,
    mut active: ActiveStage,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    guard: &mut dyn Guard,
    options: &mut RunOptions<'_>,
    ambiguous: Option<String>,
) -> StageResult {
    let stage = &active.stage;
    let handle = active.handle;
    let key = active.key.clone();
    if let Some(verdict) = active.stopped.take() {
        active.result.status = StageOutcome::Fail { verdict };
        discard_stored(options, key.as_ref(), &mut active.result.note);
        cleanup_failed_stage(plan, executor, stage, &handle, &mut active.result);
        return active.result;
    }
    active.result.duration_ms = clock.now_ms().saturating_sub(active.stage_started);

    if let Some(path) = &stage.stdout_path {
        let text = match executor.output(&handle) {
            Ok(text) => text,
            Err(error) => {
                active.result.status = StageOutcome::Fail {
                    verdict: Verdict::harness(format!(
                        "read captured output for {}: {error}",
                        stage.id
                    )),
                };
                discard_stored(options, key.as_ref(), &mut active.result.note);
                cleanup_failed_stage(plan, executor, stage, &handle, &mut active.result);
                return active.result;
            }
        };
        if let Err(error) = executor.write_text(path, &text) {
            active.result.status = StageOutcome::Fail {
                verdict: Verdict::harness(format!(
                    "write captured output for {}: {error}",
                    stage.id
                )),
            };
            discard_stored(options, key.as_ref(), &mut active.result.note);
            cleanup_failed_stage(plan, executor, stage, &handle, &mut active.result);
            return active.result;
        }
    }

    if !active.visible {
        match guard.sample(GuardSample::HiddenEnd) {
            Ok(snapshot) => {
                if let Some(reason) =
                    blocked_reason(stage, &snapshot, GuardSample::HiddenEnd, active.visible)
                {
                    active.result.status = StageOutcome::Fail {
                        verdict: Verdict::environment(reason),
                    };
                    discard_stored(options, key.as_ref(), &mut active.result.note);
                    cleanup_failed_stage(plan, executor, stage, &handle, &mut active.result);
                    return active.result;
                }
            }
            Err(error) => {
                active.result.note = Some(format!("hidden end input sample failed: {error}"));
            }
        }
    }

    let judged = judge_stage(
        executor,
        stage,
        &handle,
        active.result.exit.unwrap_or(ExitStatus {
            code: None,
            signal: None,
        }),
    );
    let inconclusive = active
        .result
        .exit
        .and_then(|exit| exit.code)
        .filter(|code| *code != 0 && stage.allowed_exit_codes.contains(code));
    if judged.verdict.is_pass()
        && let Some(code) = inconclusive
    {
        active.result.note = Some(format!("allowed exit {code} (inconclusive)"));
    }
    active.result.checks = judged.checks;
    let mut soak_invalid_over_cap = false;
    let mut soak_invalid_replaced = 0_u32;
    if stage.group == crate::stage::StageGroup::Soak
        && let Ok(output) = executor.output(&handle)
        && let Some(line) = output.lines().find(|line| line.starts_with("SOAK "))
        && let Some(count) = line
            .split("invalid_user_runs=")
            .nth(1)
            .and_then(|value| value.split_whitespace().next())
            .and_then(|value| value.parse::<u32>().ok())
    {
        // Two invalid repeats are allowed; the third ends the stage as environment. The script
        // enforces this itself, and the runner checks the reported count so an older or replaced
        // script cannot hand the gate a fourth attempt.
        soak_invalid_replaced = count;
        soak_invalid_over_cap = count > 2;
        active.result.checks.push(CheckObservation {
            id: "soak.invalid-user-runs".to_owned(),
            ok: !soak_invalid_over_cap,
            detail: Some(serde_json::json!({ "invalid_user_runs": count })),
        });
        active.result.note = Some(format!(
            "soak invalid user runs: {count}; {USER_INPUT_WARP_LIMIT}"
        ));
    }
    let mut verdict = judged.verdict;
    if soak_invalid_over_cap && verdict.is_pass() {
        verdict = Verdict::environment(
            "soak reported more than two invalid user repeats; the stage is not proven".to_owned(),
        );
    }
    // The soak's invalid repeats are only honest while the detector that attributed them is
    // still running. A detector that died cannot vouch for the missing event, so the stage is
    // not proven even when the script exited 0 after replacing the disturbed run.
    if soak_invalid_replaced > 0 && !guard.user_input_alive() && verdict.is_pass() {
        active.result.checks.push(CheckObservation {
            id: "soak.user-input-alive".to_owned(),
            ok: false,
            detail: Some(serde_json::json!({
                "invalid_user_runs": soak_invalid_replaced,
                "problem": "the user-input detector is not running",
            })),
        });
        verdict = Verdict::environment(
            "the soak replaced a run as invalid but the user-input detector is not running; \
             the repeat is not proof"
                .to_owned(),
        );
    }
    if !verdict.is_pass() && unexpected_user_safety_only(stage, &active.result.checks) {
        if !guard.user_input_alive() {
            // The attempt claims detector proof, but the detector is gone. A failure it would
            // have excused counts; fall through to the harness verdict, never an invalid retry.
            append_note(
                &mut active.result.note,
                "the user-input detector is not running; the failure counts".to_owned(),
            );
        } else {
            // This attempt is invalid, not a failure: only the user moved the cursor or changed
            // the front app. The lane loop repeats the same stage; nothing is stored or blamed.
            active.result.status = StageOutcome::Invalid {
                reason: USER_INPUT_INVALID.to_owned(),
            };
            discard_stored(options, key.as_ref(), &mut active.result.note);
            cleanup_failed_stage(plan, executor, stage, &handle, &mut active.result);
            return active.result;
        }
    }
    if !verdict.is_pass() && only_safety_failures(&active.result.checks) {
        verdict = if let Some(context) = &ambiguous {
            Verdict::harness(format!(
                "cursor/front changed while stages ran concurrently ({context}); this cannot be \
                 blamed on one stage; repeat the gate serially"
            ))
        } else {
            Verdict::harness(
                "cursor/front changed and the tool attributed no real user input; the harness moved it"
                    .to_owned(),
            )
        };
    }
    active.result.status = match verdict {
        Verdict::Pass if inconclusive.is_some() => StageOutcome::Warn {
            verdict: Verdict::harness(format!(
                "exit {} (inconclusive)",
                inconclusive.unwrap_or_default()
            )),
        },
        Verdict::Pass => StageOutcome::Pass,
        verdict if stage.warn_only => StageOutcome::Warn { verdict },
        verdict => StageOutcome::Fail { verdict },
    };
    if matches!(
        active.result.status,
        StageOutcome::Fail { .. } | StageOutcome::Skipped { .. }
    ) {
        discard_stored(options, key.as_ref(), &mut active.result.note);
        cleanup_failed_stage(plan, executor, stage, &handle, &mut active.result);
        return active.result;
    }
    // A pass no longer needs its output. A warning keeps it, like a failure, so the user can
    // read what produced the finding; a warning is not stored as a pass.
    if matches!(active.result.status, StageOutcome::Warn { .. }) {
        active.result.output_path = executor.retire(&handle, true);
    } else {
        executor.retire(&handle, false);
    }
    // Files can change while a stage runs. A pass belongs to a key only when the inputs are
    // the same before and after; otherwise neither the store nor a resume may reuse it.
    if let Some(before) = &key {
        executor.forget_inputs();
        let after = executor
            .resolve(&stage.inputs, &active.command.env)
            .ok()
            .and_then(|inputs| stage_key(stage, &inputs).ok());
        if after.as_ref() != Some(before) {
            active.result.key = None;
            active.result.unstorable = Some("an input changed while the stage ran".to_owned());
        }
    }
    if let Some(key) = key.as_ref().filter(|_| active.result.key.is_some())
        && matches!(active.result.status, StageOutcome::Pass)
    {
        match executor.evidence(&stage.evidence) {
            Ok(evidence) => {
                active.result.evidence = evidence;
                active.result.keepable = true;
                let evidence = active.result.evidence.clone();
                record_pass(
                    options,
                    plan,
                    stage,
                    key,
                    &active.inputs,
                    &evidence,
                    clock,
                    &mut active.result,
                );
            }
            Err(error) => {
                active.result.key = None;
                active.result.unstorable = Some(format!(
                    "evidence could not be recorded: {error}; the stage will run again"
                ));
                discard_stored(options, Some(key), &mut active.result.note);
            }
        }
    }
    active.result
}

/// Stop a running stage the runner no longer owns and record it as not finished. It is neither
/// a pass nor a failure, and no stored verdict is written or removed.
fn not_finished(
    plan: &Plan,
    mut active: ActiveStage,
    reason: &str,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
) -> StageResult {
    drop(executor.stop(&active.handle, StopMode::ProcessGroup));
    active.result.exit = None;
    active.result.duration_ms = clock.now_ms().saturating_sub(active.stage_started);
    active.result.status = StageOutcome::NotFinished {
        reason: reason.to_owned(),
    };
    cleanup_failed_stage(
        plan,
        executor,
        &active.stage,
        &active.handle,
        &mut active.result,
    );
    active.result
}

/// A rough remaining time for the environment message. The plan's own costs are the estimate
/// the dry run prints; a minute is the minimum the user is asked to leave the mouse alone.
fn estimate_remaining(plan: &Plan, pending: &BTreeSet<usize>) -> String {
    let ms: u64 = plan
        .stages
        .iter()
        .filter(|planned| pending.contains(&(planned.sequence as usize - 1)))
        .map(|planned| planned.stage.cost_ms)
        .sum();
    let seconds = ms.div_ceil(1_000).max(60);
    if seconds >= 120 {
        format!("about {} minutes", seconds.div_ceil(60))
    } else {
        "about 1 minute".to_owned()
    }
}

fn stage_names(stages: impl Iterator<Item = String>) -> String {
    stages.collect::<Vec<_>>().join(", ")
}

/// End every running stage as not finished and record it. Used when the run is stopping.
#[allow(clippy::too_many_arguments)]
fn end_running(
    plan: &Plan,
    running: &mut Vec<ActiveStage>,
    held: &mut std::collections::BTreeMap<usize, Vec<Held>>,
    holdings: &mut Holdings,
    reason: &str,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    report: &mut Report,
    journal: &mut dyn Journal,
) {
    let ended: Vec<ActiveStage> = std::mem::take(running);
    for active in ended {
        let index = active.index;
        let result = not_finished(plan, active, reason, executor, clock);
        if let Some(item) = held.remove(&index) {
            holdings.release(&item, index as u32);
        }
        record_stage(plan, report, journal, clock, &result);
    }
}

/// The lane loop. One event loop polls every child; one guard sample covers every lane. A
/// failure stops new starts, ends the other running stages as not finished, and never records
/// their verdicts.
#[allow(clippy::too_many_arguments)]
pub fn run_prepared_with_lanes(
    plan: &Plan,
    prepared: PreparedRun,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    guard: &mut dyn Guard,
    journal: &mut dyn Journal,
    mut options: RunOptions<'_>,
    schedule_options: ScheduleOptions,
) -> Report {
    let PreparedRun {
        mut report,
        ready,
        started_at,
    } = prepared;
    if !ready {
        return report;
    }
    report.lanes = schedule_options.lanes;
    report.session_slots = schedule_options.session_slots;
    // One listen-only detector for the whole hidden run. It posts nothing and needs no window;
    // every stage gets its JSONL path. If it cannot start, no stage gets a path and attribution
    // stays exactly as strict as today.
    if plan.mode == Mode::Hidden {
        // The listen-only detector writes JSON, not journal records. It must never sit directly
        // in the journal directory: `proved` and the release checker read every `*.jsonl` there
        // as a run journal and refuse an unreadable one rather than skip it.
        let watch = plan
            .host
            .root
            .join("target/glance-gate/watch")
            .join(format!("user-input-{}.jsonl", plan.run_id));
        // A Stage host (hidden macOS test session, `GLANCE_STAGE=1`) has no user at its input:
        // the console user's hardware input never reaches it, and the listen-only detector would
        // only raise an Input Monitoring prompt there. Stage watches the console instead.
        let stage_host = std::env::var_os("GLANCE_STAGE").is_some_and(|v| v == "1");
        if !stage_host
            && crate::journal::ensure_parent(&watch).is_ok()
            && guard.start_user_input(&watch).is_ok()
            && watch.is_file()
        {
            executor.set_user_input_watch(&watch);
        }
    } else if plan.mode == Mode::Away
        && let Some(watch) = guard.user_input_watch()
        && watch.is_file()
    {
        // The away guard's listen-only detector is started by the pre-start `AwayStart` sample,
        // not by a stage: there is no second detector and no `start_user_input` here. Every away
        // stage gets that one file, so `away.window-order` may leave the user's cursor alone when
        // the detector saw hardware input. The file is a per-run temp path and stays out of the
        // stage definition, so it changes no stage key, retry or verdict.
        executor.set_user_input_watch(watch);
    }
    if !plan.host.app.fixed.as_os_str().is_empty() {
        report.bundle_digest = crate::digest::bundle_whole(&plan.host.app.fixed);
    }
    let scheduler = match Scheduler::new(plan, schedule_options) {
        Ok(scheduler) => scheduler,
        Err(error) => {
            report.verdict = Verdict::environment(format!("cannot schedule the plan: {error}"));
            finish_report(&mut report, executor, clock, journal, started_at);
            return report;
        }
    };
    let lanes = scheduler.options().lanes;
    let mut holdings = Holdings::new(schedule_options.session_slots);
    let mut pending: BTreeSet<usize> = (0..plan.stages.len()).collect();
    let mut running: Vec<ActiveStage> = Vec::new();
    let mut held: std::collections::BTreeMap<usize, Vec<Held>> = std::collections::BTreeMap::new();
    let mut next_guard = clock.now_ms().saturating_add(GUARD_INTERVAL_MS);
    let mut watch_tick = 0u32;
    let mut stopping: Option<Verdict> = None;
    // A resumed run continues the same attempt sequence: the journal's invalid user-input
    // attempts are already spent. Seeding the per-stage counter keeps the three-attempt cap
    // across `--resume`; a stage with two prior attempts turns its next invalid attempt into
    // environment (attempt 3 of 3) instead of buying another retry. The cross-run store has no
    // attempt history, so its default is empty.
    let mut attempts: std::collections::BTreeMap<usize, u32> = options
        .stored
        .as_ref()
        .map(|stored| stored.prior_attempts())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(stage_id, count)| {
            plan.stages
                .iter()
                .position(|planned| planned.stage.id == stage_id)
                .map(|index| (index, count))
        })
        .collect();
    let mut invalid_attempts: std::collections::BTreeMap<usize, Vec<StageAttempt>> =
        std::collections::BTreeMap::new();

    loop {
        // Start every stage that fits a free lane and its resources, lowest lane first.
        if stopping.is_none() {
            let lane_limit = usize::from(lanes);
            for lane in 0..lanes {
                if running.iter().any(|active| active.lane == lane) {
                    continue;
                }
                if running.len() >= lane_limit {
                    break;
                }
                loop {
                    let running_indices: BTreeSet<usize> =
                        running.iter().map(|active| active.index).collect();
                    let Some(index) = scheduler.choose(&pending, &running_indices, &holdings, lane)
                    else {
                        break;
                    };
                    if let Some(signal) = executor.interrupted() {
                        stopping = Some(Verdict::environment(format!(
                            "interrupted by {}",
                            signal.name()
                        )));
                        break;
                    }
                    let needs = scheduler.needs(index).clone();
                    let Some(assignment) = holdings.take(&needs, index as u32) else {
                        break;
                    };
                    let planned = &plan.stages[index];
                    match start_stage(
                        plan,
                        planned,
                        lane,
                        index,
                        &mut report,
                        executor,
                        clock,
                        guard,
                        journal,
                        &mut options,
                    ) {
                        Start::Running(mut active) => {
                            if !running.is_empty() {
                                for other in &mut running {
                                    other.overlapped = true;
                                }
                                active.overlapped = true;
                            }
                            running.push(*active);
                            held.insert(index, assignment);
                            pending.remove(&index);
                            break;
                        }
                        Start::Recorded { result, hard } => {
                            let result = *result;
                            holdings.release(&assignment, index as u32);
                            pending.remove(&index);
                            if hard {
                                report.verdict = failure_from(&result);
                                record_stage(plan, &mut report, journal, clock, &result);
                                stopping = Some(report.verdict.clone());
                                break;
                            }
                            record_stage(plan, &mut report, journal, clock, &result);
                        }
                    }
                }
                if stopping.is_some() {
                    break;
                }
            }
        }

        if let Some(verdict) = stopping.clone() {
            report.verdict = keep_unless_pass(&report.verdict, verdict.clone());
            let reason = match &verdict {
                Verdict::Environment { reason } | Verdict::Fail { reason, .. } => reason.clone(),
                Verdict::Pass => "stopped".to_owned(),
            };
            end_running(
                plan,
                &mut running,
                &mut held,
                &mut holdings,
                &reason,
                executor,
                clock,
                &mut report,
                journal,
            );
            break;
        }

        if running.is_empty() {
            if pending.is_empty() {
                break;
            }
            // Every lane and resource is free, so a candidate must exist. A phase barrier with
            // nothing running is a scheduler bug; stop instead of spinning.
            stopping = Some(Verdict::harness(
                "the scheduler could not start the next stage".to_owned(),
            ));
            report.verdict = keep_unless_pass(
                &report.verdict,
                stopping.clone().unwrap_or_else(Verdict::pass),
            );
            break;
        }

        clock.sleep_ms(POLL_INTERVAL_MS);
        let now = clock.now_ms();

        // Timeouts first, as the serial loop does.
        let mut timed_out = false;
        for active in &mut running {
            if now.saturating_sub(active.stage_started) > active.stage.timeout_ms {
                let reason = match executor.stop(&active.handle, StopMode::ProcessGroup) {
                    Ok(()) => format!(
                        "stage {} timed out after {} ms",
                        active.stage.id, active.stage.timeout_ms
                    ),
                    Err(error) => format!(
                        "stage {} timed out after {} ms and stop failed: {error}",
                        active.stage.id, active.stage.timeout_ms
                    ),
                };
                active.stopped = Some(Verdict::harness(reason));
                timed_out = true;
            }
        }

        // One interrupt check for every lane, in the same place the serial loop checks it.
        let mut interrupted = false;
        if !timed_out && let Some(signal) = executor.interrupted() {
            interrupted = true;
            let reason = format!("interrupted by {}", signal.name());
            if running.len() == 1 {
                drop(executor.stop(&running[0].handle, StopMode::ProcessGroup));
                running[0].stopped = Some(Verdict::environment(reason));
            } else {
                let names = stage_names(running.iter().map(|active| active.stage.id.clone()));
                stopping = Some(Verdict::environment(format!(
                    "{reason}; stopped stages: {names}"
                )));
            }
        }

        // Poll every child once.
        let mut finished: Vec<usize> = Vec::new();
        if !interrupted {
            for active in &mut running {
                if active.stopped.is_some() {
                    finished.push(active.index);
                    continue;
                }
                match executor.poll(&active.handle) {
                    Ok(Poll::Finished(status)) => {
                        active.result.exit = Some(status);
                        finished.push(active.index);
                    }
                    Ok(Poll::Running) => {}
                    Err(error) => {
                        drop(executor.stop(&active.handle, StopMode::ProcessGroup));
                        active.stopped = Some(Verdict::harness(format!(
                            "poll {}: {error}",
                            active.stage.id
                        )));
                        finished.push(active.index);
                    }
                }
            }
        } else if running.len() == 1 {
            finished.push(running[0].index);
        }

        // One guard sampler for all lanes. The serial runner skips the between-stage sample when
        // its only stage has just finished; keep that exactly.
        let finished_set: BTreeSet<usize> = finished.iter().copied().collect();
        let remaining = running
            .iter()
            .filter(|active| !finished_set.contains(&active.index))
            .count();
        let mut guard_stop: Option<String> = None;
        if remaining > 0 && now >= next_guard {
            next_guard = now.saturating_add(GUARD_INTERVAL_MS);
            let any_visible = running.iter().any(|active| active.visible);
            let kind = if any_visible {
                GuardSample::Visible
            } else if watch_tick.is_multiple_of(5) {
                // A call starting mid-stage must be noticed even with one lane. The cheap watch
                // sample only reads the watcher; every fifth tick (2.5 s at 500 ms) takes the
                // full Discord/device sample. Hidden work then continues at the background
                // priority, as approved.
                GuardSample::HiddenStart
            } else {
                GuardSample::HiddenWatch
            };
            watch_tick = watch_tick.wrapping_add(1);
            match guard.sample(kind) {
                Ok(snapshot) => {
                    if snapshot.real_input_since_last {
                        for active in &mut running {
                            active.result.real_input = true;
                        }
                    }
                    let first = running.first().map(|active| active.stage.clone());
                    if let Some(stage) = first
                        && let Some(reason) = blocked_reason(
                            &stage,
                            &snapshot,
                            kind,
                            running.iter().any(|active| active.visible),
                        )
                    {
                        if running.len() == 1 {
                            let reason =
                                match executor.stop(&running[0].handle, StopMode::ProcessGroup) {
                                    Ok(()) => reason,
                                    Err(error) => format!("{reason}; stop failed: {error}"),
                                };
                            running[0].stopped = Some(Verdict::environment(reason));
                            finished = vec![running[0].index];
                        } else {
                            let names =
                                stage_names(running.iter().map(|active| active.stage.id.clone()));
                            guard_stop = Some(format!("{reason}; stopped stages: {names}"));
                        }
                    }
                }
                Err(error) => {
                    if running.len() == 1 {
                        drop(executor.stop(&running[0].handle, StopMode::ProcessGroup));
                        running[0].stopped = Some(Verdict::environment(format!(
                            "guard sample during {}: {error}",
                            running[0].stage.id
                        )));
                        finished = vec![running[0].index];
                    } else {
                        let names =
                            stage_names(running.iter().map(|active| active.stage.id.clone()));
                        guard_stop = Some(format!(
                            "guard sample during the lanes: {error}; stopped stages: {names}"
                        ));
                    }
                }
            }
        }

        // Finish the stages whose process ended or which a stop marked. They are processed in
        // start order, so the first failure is deterministic. Stages that finished on their own
        // are judged normally even if a sibling fails in the same tick; only the still-running
        // ones are ended as not finished.
        let finished_set: BTreeSet<usize> = finished.iter().copied().collect();
        let all_names = stage_names(running.iter().map(|active| active.stage.id.clone()));
        let mut to_finish: Vec<ActiveStage> = Vec::new();
        let mut still: Vec<ActiveStage> = Vec::new();
        for active in running.drain(..) {
            if finished_set.contains(&active.index) {
                to_finish.push(active);
            } else {
                still.push(active);
            }
        }
        to_finish.sort_by_key(|active| active.index);
        let mut hard_failure: Option<(usize, Verdict)> = None;
        for active in to_finish {
            let index = active.index;
            let ambiguous = active.overlapped.then(|| all_names.clone());
            let mut result = finish_stage(
                plan,
                active,
                executor,
                clock,
                guard,
                &mut options,
                ambiguous,
            );
            if let Some(item) = held.remove(&index) {
                holdings.release(&item, index as u32);
            }
            let mut converted_invalid = false;
            if let StageOutcome::Invalid { reason } = &result.status {
                let attempt = attempts.entry(index).or_insert(0);
                *attempt += 1;
                let attempt_number = *attempt;
                let record = StageAttempt {
                    attempt: attempt_number,
                    outcome: result.status.clone(),
                    duration_ms: result.duration_ms,
                    checks: result.checks.clone(),
                    reason: reason.clone(),
                };
                invalid_attempts.entry(index).or_default().push(record);
                if let Err(error) = journal.record(JournalEvent::StageAttempt {
                    schema: JOURNAL_SCHEMA_VERSION,
                    run_id: plan.run_id.clone(),
                    stage_id: result.stage_id.clone(),
                    sequence: result.sequence,
                    attempt: attempt_number,
                    outcome: result.status.clone(),
                    checks: result.checks.clone(),
                    duration_ms: result.duration_ms,
                    time_ms: clock.now_ms(),
                }) {
                    let verdict = journal_failure(&error);
                    report.verdict = keep_unless_pass(&report.verdict, verdict.clone());
                    hard_failure = Some((index, verdict));
                }
                if hard_failure.is_none() && attempt_number < 3 {
                    // Invalid, not passed and not failed. Repeat exactly this stage; every
                    // other stage waits, so the user's next movement has one window to blame.
                    pending.insert(index);
                    continue;
                }
                if hard_failure.is_none() {
                    let message = format!(
                        "real user input moved the cursor or changed the front app in all 3 \
                         attempts; leave the mouse alone for a minute and rerun; {} remain",
                        estimate_remaining(plan, &pending)
                    );
                    result.status = StageOutcome::Fail {
                        verdict: Verdict::environment(message),
                    };
                    converted_invalid = true;
                }
            }
            let mut records = invalid_attempts.remove(&index).unwrap_or_default();
            if !converted_invalid {
                let final_attempt = records.len() as u32 + 1;
                records.push(StageAttempt {
                    attempt: final_attempt,
                    outcome: result.status.clone(),
                    duration_ms: result.duration_ms,
                    checks: result.checks.clone(),
                    reason: String::new(),
                });
            }
            let invalid_count = records
                .iter()
                .filter(|attempt| matches!(attempt.outcome, StageOutcome::Invalid { .. }))
                .count();
            if invalid_count > 0 {
                // The record names the detector's blind spot beside every excuse it grants.
                append_note(
                    &mut result.note,
                    format!(
                        "{invalid_count} invalid attempt(s) for real user input; \
                         {USER_INPUT_WARP_LIMIT}"
                    ),
                );
            }
            result.attempts = records;
            if matches!(result.status, StageOutcome::Fail { .. }) && hard_failure.is_none() {
                let verdict = failure_from(&result);
                // Set the run verdict before the stage is journaled, as the serial runner did,
                // so a journal failure while recording the failing stage cannot replace it.
                report.verdict = keep_unless_pass(&report.verdict, verdict.clone());
                hard_failure = Some((index, verdict));
            }
            record_stage(plan, &mut report, journal, clock, &result);
        }
        running = still;

        if let Some((failing_index, verdict)) = hard_failure {
            let failing = plan.stages[failing_index].stage.id.clone();
            report.verdict = keep_unless_pass(&report.verdict, verdict);
            if !running.is_empty() {
                let reason = format!("stopped after the failure of {failing}");
                end_running(
                    plan,
                    &mut running,
                    &mut held,
                    &mut holdings,
                    &reason,
                    executor,
                    clock,
                    &mut report,
                    journal,
                );
            }
            break;
        }

        if let Some(reason) = guard_stop {
            let verdict = Verdict::environment(reason.clone());
            report.verdict = keep_unless_pass(&report.verdict, verdict);
            end_running(
                plan,
                &mut running,
                &mut held,
                &mut holdings,
                &reason,
                executor,
                clock,
                &mut report,
                journal,
            );
            break;
        }

        if let Some(verdict) = stopping.clone() {
            // An interrupt with several lanes is not one stage's verdict.
            report.verdict = keep_unless_pass(&report.verdict, verdict.clone());
            let reason = match &verdict {
                Verdict::Environment { reason } | Verdict::Fail { reason, .. } => reason.clone(),
                Verdict::Pass => "stopped".to_owned(),
            };
            end_running(
                plan,
                &mut running,
                &mut held,
                &mut holdings,
                &reason,
                executor,
                clock,
                &mut report,
                journal,
            );
            break;
        }

        if running.is_empty() && pending.is_empty() {
            break;
        }
    }

    // One last visible sample after the final stage: SystemGuard's detector stays alive between
    // stages and keeps its file offset, so this catches input from a gap, including between the
    // record stage and the report. A failing run is not overwritten.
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
    report.stages.sort_by_key(|stage| stage.sequence);
    // The certified bundle is an input to the whole run: a stage that changes it (or a bundle
    // that vanishes) means the verdict does not describe the app that was measured. Re-read it
    // after every stage and record the end state, so the report can never claim a stale digest.
    if !plan.host.app.fixed.as_os_str().is_empty() {
        let end_digest = crate::digest::bundle_whole(&plan.host.app.fixed);
        if end_digest != report.bundle_digest {
            report.verdict = keep_unless_pass(
                &report.verdict,
                Verdict::harness(format!(
                    "app bundle changed during the run: {} was {} at the start and {} at the end",
                    plan.host.app.fixed.display(),
                    report.bundle_digest.as_deref().unwrap_or("unreadable"),
                    end_digest.as_deref().unwrap_or("unreadable"),
                )),
            );
            report.bundle_digest = end_digest;
        }
    }
    finish_report(&mut report, executor, clock, journal, started_at);
    report
}

/// Finish a prepared run without starting a stage: used when the user-app preconditions fail
/// after preflight.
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

fn cleanup_failed_stage(
    plan: &Plan,
    executor: &mut dyn Executor,
    stage: &Stage,
    handle: &ProcessHandle,
    result: &mut StageResult,
) {
    // A failed stage's log stays for the user who reads the result table. A nightly executor
    // ignores `keep` and deletes it after capturing the output for its own evidence.
    result.output_path = executor.retire(handle, true);
    if !stage.starts_session || plan.mode == Mode::Away {
        // Away mode stops the session once, after the plan, on every exit path.
        return;
    }
    result.cleanup = Some(match stop_all(plan, executor) {
        Ok(()) => "vsessionctl stop: ok".to_owned(),
        Err(error) => format!("vsessionctl stop failed: {error}"),
    });
}

/// A stage that ran and did not pass invalidates any stored pass for its key, whatever the
/// policy: a known failure must not leave an older pass behind. The removal error
/// is reported on the stage, never turned into a pass.
fn discard_stored(options: &mut RunOptions<'_>, key: Option<&StageKey>, note: &mut Option<String>) {
    let (Some(key), Some(store)) = (key, options.stored.as_deref_mut()) else {
        return;
    };
    if let Err(error) = store.remove(key) {
        append_note(note, format!("stored verdict removal failed: {error}"));
    }
}

/// Record a pass only after the runner judged the stage a pass. Tool fingerprints are copied into
/// their own map so a report can name the tools without re-reading the store entry.
#[allow(clippy::too_many_arguments)]
fn record_pass(
    options: &mut RunOptions<'_>,
    plan: &Plan,
    stage: &Stage,
    key: &StageKey,
    inputs: &[ResolvedInput],
    evidence: &[EvidenceDigest],
    clock: &mut dyn Clock,
    result: &mut StageResult,
) {
    if !options.policy.records() {
        return;
    }
    let Some(store) = options.stored.as_deref_mut() else {
        return;
    };
    let tools = inputs
        .iter()
        .filter_map(|input| {
            input
                .key
                .strip_prefix("tool.")
                .map(|tool| (tool.to_owned(), input.record().value))
        })
        .collect();
    let pass = StoredPass {
        schema: crate::stored::STORE_SCHEMA_VERSION,
        key: key.as_str().to_owned(),
        stage_id: stage.id.clone(),
        run_id: plan.run_id.clone(),
        recorded_unix_ms: clock.unix_ms(),
        inputs: inputs.iter().map(ResolvedInput::record).collect(),
        tools,
        evidence: evidence.to_vec(),
        harness_protocol: plan.host.harness_protocol,
        gate_version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    match store.record(pass) {
        Ok(()) => result.recorded = true,
        Err(error) => {
            let mut note = result.note.take();
            append_note(&mut note, format!("stored verdict record failed: {error}"));
            result.note = note;
        }
    }
}

fn append_note(note: &mut Option<String>, message: String) {
    *note = Some(match note.take() {
        Some(existing) => format!("{existing}; {message}"),
        None => message,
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
        (true, WatcherHealth::Healthy) if sample != GuardSample::AwayStart => {
            return Some(
                "the hidden watcher is running; visible stages need it stopped".to_owned(),
            );
        }
        (true, WatcherHealth::Violation) => {
            return Some("the hidden watcher reported a violation".to_owned());
        }
        _ => {}
    }
    if !matches!(
        sample,
        GuardSample::AwayStart | GuardSample::VisibleStart | GuardSample::Visible
    ) {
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
    // The screen lock and a playing video are the morning script's pre-start checks. Its
    // half-second in-flight loop checks Discord and the devices only, so the runner does too.
    if matches!(sample, GuardSample::AwayStart | GuardSample::VisibleStart) {
        if snapshot.screen_locked {
            return Some("the screen is locked".to_owned());
        }
        if snapshot.video_playing {
            return Some(
                "a video is playing (another process holds a display assertion)".to_owned(),
            );
        }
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

fn attributed_user_input(checks: &[CheckObservation]) -> bool {
    checks.iter().filter(|check| !check.ok).any(|check| {
        check
            .detail
            .as_ref()
            .and_then(|detail| detail.get("attribution"))
            .and_then(serde_json::Value::as_str)
            == Some("user")
    })
}

/// The reason an invalid attempt carries. `proved` accepts earlier attempts only with this
/// exact reason, so a new retry cause cannot slip into a proof.
pub const USER_INPUT_INVALID: &str = "real user input moved the cursor or changed the front app";

/// The detector's blind spot, recorded beside every excuse it grants: a warp is a cursor move
/// with no posted movement event, so the listen-only detector cannot see it. A warp back to the
/// start is therefore invisible, and a harness warp that ends within 3 px of a user movement
/// looks like that movement.
pub const USER_INPUT_WARP_LIMIT: &str = "cursor warps that post no event are invisible to the user-input detector and are not attributed";

/// The only unexpected failures in this attempt are the safety checks, and the listen-only
/// detector attributed every one of them to real user input. A `dylib`/HIDIdleTime attribution is
/// not positive proof: our own synthetic events reset it. Expected canary failures are not
/// unexpected.
pub(crate) fn unexpected_user_safety_only(stage: &Stage, checks: &[CheckObservation]) -> bool {
    let expected: BTreeSet<&str> = match &stage.action {
        Action::Scenario {
            expectation: crate::stage::ScenarioExpectation::Canary { must_fail },
            ..
        } => must_fail.iter().map(String::as_str).collect(),
        _ => BTreeSet::new(),
    };
    let unexpected: Vec<&CheckObservation> = checks
        .iter()
        .filter(|check| !check.ok && !expected.contains(check.id.as_str()))
        .collect();
    // Every expected canary failure must still be present and failing in this attempt. An
    // attempt that silently drops a target did not fail that target, so a user move must not
    // excuse it and buy a retry.
    let expected_failed = expected
        .iter()
        .all(|id| checks.iter().any(|check| check.id == *id && !check.ok));
    expected_failed
        && !unexpected.is_empty()
        && unexpected.iter().all(|check| {
            matches!(
                check.id.as_str(),
                "real_cursor_unchanged" | "front_app_unchanged"
            ) && check.detail.as_ref().is_some_and(|detail| {
                detail
                    .get("attribution")
                    .and_then(serde_json::Value::as_str)
                    == Some("user")
                    && detail
                        .get("user_input_source")
                        .and_then(serde_json::Value::as_str)
                        == Some("detector")
            })
        })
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
                let class = stage
                    .exit_classes
                    .iter()
                    .find(|rule| Some(rule.code) == exit.code)
                    .map(|rule| rule.class)
                    .unwrap_or(stage.failure_class);
                let verdict = match class {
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

fn failure_from(result: &StageResult) -> Verdict {
    match &result.status {
        StageOutcome::Fail { verdict } => verdict.clone(),
        StageOutcome::Warn { .. } => Verdict::pass(),
        StageOutcome::Skipped { reason } => Verdict::harness(reason.clone()),
        StageOutcome::NotFinished { .. } => Verdict::pass(),
        StageOutcome::Invalid { reason } => Verdict::environment(reason.clone()),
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

/// Whether this stage reads `path` as an input: a check names its documents, a command or
/// scenario names a path on its command line or in its declared environment. A run directory
/// counts as a prefix of every document under it (the calibration record).
fn stage_reads(stage: &Stage, path: &str) -> bool {
    match &stage.action {
        Action::Check { check } => checks::paths(check).contains(&path),
        Action::Command { command } | Action::Scenario { command, .. } => command
            .args
            .iter()
            .chain(command.env.values())
            .any(|argument| {
                argument == path
                    || (argument.len() > 1
                        && argument != ".."
                        && (Path::new(path).starts_with(argument)
                            || Path::new(argument).starts_with(path)))
            }),
    }
}

/// Name every input this stage reads that an earlier Warn or failed stage produced. The stage
/// still judges the tool's own document; it must not read as a fresh proof of that stage.
fn upstream_note(plan: &Plan, report: &Report, stage: &Stage) -> Option<String> {
    let sequence = plan
        .stages
        .iter()
        .find(|planned| planned.stage.id == stage.id)
        .map(|planned| planned.sequence)
        .unwrap_or(0);
    let mut notes = BTreeSet::new();
    for producer in plan
        .stages
        .iter()
        .filter(|planned| planned.sequence < sequence)
    {
        let label = report
            .stages
            .iter()
            .find(|result| result.stage_id == producer.stage.id)
            .and_then(|result| match result.status {
                StageOutcome::Warn { .. } => Some("warned"),
                StageOutcome::Fail { .. } => Some("failed"),
                _ => None,
            });
        let Some(label) = label else {
            continue;
        };
        for evidence in &producer.stage.evidence {
            if stage_reads(stage, evidence) {
                notes.insert(format!(
                    "input {evidence} came from {} which {label}; this stage judges that                      document, not a fresh run",
                    producer.stage.id
                ));
            }
        }
    }
    (!notes.is_empty()).then(|| notes.into_iter().collect::<Vec<_>>().join("; "))
}

fn record_stage(
    plan: &Plan,
    report: &mut Report,
    journal: &mut dyn Journal,
    clock: &mut dyn Clock,
    result: &StageResult,
) {
    let mut result = result.clone();
    if let Some(stage) = plan
        .stages
        .iter()
        .find(|planned| planned.stage.id == result.stage_id)
        .map(|planned| &planned.stage)
        && let Some(note) = upstream_note(plan, report, stage)
    {
        append_note(&mut result.note, note);
    }
    report.stages.push(result.clone());
    if let Err(error) = journal.record(JournalEvent::StageFinished {
        schema: JOURNAL_SCHEMA_VERSION,
        run_id: report.run_id.clone(),
        stage_id: result.stage_id.clone(),
        sequence: result.sequence,
        tier: result.tier,
        repeats: result.repeats,
        inputs: result.inputs.clone(),
        key: result.key.clone(),
        stored: result.stored.clone(),
        recorded: result.recorded,
        keepable: result.keepable,
        unstorable: result.unstorable.clone(),
        evidence: result.evidence.clone(),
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
    report.dropped_env = executor.dropped_environment();
    let verdict = report.verdict.clone();
    report.exit_code = verdict.exit_code();
    if let Err(error) = journal.record(JournalEvent::RunFinished {
        schema: JOURNAL_SCHEMA_VERSION,
        run_id: report.run_id.clone(),
        verdict,
        exit_code: report.exit_code,
        duration_ms: report.elapsed_ms,
        dropped_env: report.dropped_env.clone(),
        bundle_digest: report.bundle_digest.clone(),
        time_ms: clock.now_ms(),
    }) {
        report.verdict = keep_unless_pass(&report.verdict, journal_failure(&error));
    }
    report.exit_code = report.verdict.exit_code();
}

/// The command a stage runs. Public so a dry run can show the exact invocation.
pub fn stage_command(stage: &Stage) -> Option<&CommandSpec> {
    stage.action.command()
}
