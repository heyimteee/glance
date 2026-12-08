//! Resume through the journal at the runner interface: a fresh pass with identical inputs is
//! kept, its evidence must still match, and a changed file makes the stage run again.

mod support;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use glance_gate::away::{AwayRun, run_away, run_away_with};
use glance_gate::journal::{
    CheckObservation, FileJournal, JOURNAL_SCHEMA_VERSION, JournalEvent, JournalHost,
};
use glance_gate::plan::{AwayApproval, HostOs, Mode, Request, StageTable, plan};
use glance_gate::resume::JournalResume;
use glance_gate::run::{RunOptions, StoredPolicy, USER_INPUT_INVALID, run_with};
use glance_gate::stage::{Action, CommandSpec, Phase, ScenarioExpectation, Tier};
use glance_gate::stored::VerdictStore;
use glance_gate::verdict::{StageOutcome, Verdict};

use support::{
    FakeExecution, FakeExecutor, FakeUserGlance, RecordingJournal, ScriptedGuard, VirtualClock,
    host, stage,
};

fn temp_journal(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "glance-gate-resume-run-{}-{}-{name}.jsonl",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ))
}

fn away_plan(stages: Vec<glance_gate::stage::Stage>) -> glance_gate::plan::Plan {
    plan(
        &StageTable {
            preflight: Vec::new(),
            stages,
            deferred: Vec::new(),
        },
        &Request {
            mode: Mode::Away,
            approval: Some(
                AwayApproval::new_at("user said away", 1_766_000_000_000).expect("approval"),
            ),
            run_id: "first".to_owned(),
        },
        &host(HostOs::MacOs),
    )
    .expect("away plan")
}

#[test]
fn the_away_commands_default_run_leaves_a_pass_resume_can_keep() {
    // The away command with no --stored-verdicts/--fresh is the normal first run: store policy
    // Off. That run still proves the stage, so its journal line must be usable by --resume.
    let mut first_stage = stage("first", Tier::Visible, Phase::Normal, 5, 100);
    first_stage.evidence = vec!["out.bin".to_owned()];
    let first_plan = away_plan(vec![first_stage]);
    let journal_path = temp_journal("away-default");
    let mut journal = FileJournal::create(&journal_path).expect("journal");
    let mut first_executor = FakeExecutor::default()
        .with_execution(FakeExecution::pass(""))
        .with_evidence("out.bin", "blake3:first");
    let mut user = FakeUserGlance::not_running();
    let approval = AwayApproval::new_at("user said away", 1_766_000_000_000).expect("approval");
    let first = run_away(
        AwayRun {
            plan: &first_plan,
            approval: &approval,
            facts: glance_gate::away::AwayFacts::default(),
            out_dir: std::path::PathBuf::from("/tmp/glance-away-resume"),
            estimate_ms: 0,
            now_ms: 1_766_000_000_000,
            diagnostic: false,
            watch: None,
        },
        &mut first_executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
        &mut user,
    );
    assert_eq!(first.report.verdict, Verdict::pass());
    assert!(
        !first.report.stages[0].recorded,
        "the default policy writes no cross-run store entry"
    );

    let mut resume = JournalResume::read(&journal_path).expect("resume journal");
    let mut second_journal =
        FileJournal::create(&temp_journal("away-default-second")).expect("second journal");
    let mut second_executor = FakeExecutor::default().with_evidence("out.bin", "blake3:first");
    let second = run_away_with(
        AwayRun {
            plan: &first_plan,
            approval: &approval,
            facts: glance_gate::away::AwayFacts::default(),
            out_dir: std::path::PathBuf::from("/tmp/glance-away-resume"),
            estimate_ms: 0,
            now_ms: 1_766_000_000_000,
            diagnostic: false,
            watch: None,
        },
        &mut second_executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut second_journal,
        &mut FakeUserGlance::not_running(),
        RunOptions {
            stored: Some(&mut resume),
            policy: StoredPolicy::On,
        },
    );
    assert_eq!(second.report.verdict, Verdict::pass());
    assert!(
        second.report.stages[0].stored.is_some(),
        "the default run's fresh pass must be keepable from its journal"
    );
    assert_eq!(
        second_executor.start_priority.len(),
        0,
        "a kept stage starts no process"
    );
    drop(std::fs::remove_file(&journal_path));
}

#[test]
fn a_fresh_pass_is_kept_on_resume_without_starting_the_process() {
    let mut first_stage = stage("first", Tier::Visible, Phase::Normal, 5, 100);
    first_stage.evidence = vec!["out.bin".to_owned()];
    let first_plan = away_plan(vec![first_stage]);
    let journal_path = temp_journal("kept");
    let store_dir = temp_journal("store");
    let mut store = VerdictStore::new(&store_dir);
    let mut journal = FileJournal::create(&journal_path).expect("journal");
    let mut executor = FakeExecutor::default()
        .with_execution(FakeExecution::pass(""))
        .with_evidence("out.bin", "blake3:first");
    let first = run_with(
        &first_plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
        RunOptions {
            stored: Some(&mut store),
            policy: StoredPolicy::On,
        },
    );
    assert_eq!(first.verdict, Verdict::pass());
    assert!(first.stages[0].recorded);
    assert_eq!(executor.start_priority.len(), 1);

    let mut resume = JournalResume::read(&journal_path).expect("resume journal");
    let mut second_journal = FileJournal::create(&temp_journal("second")).expect("journal");
    let mut second_executor = FakeExecutor::default().with_evidence("out.bin", "blake3:first");
    let second_plan = plan(
        &StageTable {
            preflight: Vec::new(),
            stages: vec![{
                let mut stage = stage("first", Tier::Visible, Phase::Normal, 5, 100);
                stage.evidence = vec!["out.bin".to_owned()];
                stage
            }],
            deferred: Vec::new(),
        },
        &Request {
            mode: Mode::Away,
            approval: Some(
                AwayApproval::new_at("user said away", 1_766_000_000_000).expect("approval"),
            ),
            run_id: "second".to_owned(),
        },
        &host(HostOs::MacOs),
    )
    .expect("second plan");
    let second = run_with(
        &second_plan,
        &mut second_executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut second_journal,
        RunOptions {
            stored: Some(&mut resume),
            policy: StoredPolicy::On,
        },
    );
    assert_eq!(second.verdict, Verdict::pass());
    assert!(
        second.stages[0].stored.is_some(),
        "the stage was kept from the journal"
    );
    assert_eq!(
        second.stages[0].stored.as_ref().expect("stored").run_id,
        "first"
    );
    assert_eq!(
        second_executor.start_priority.len(),
        0,
        "a kept stage starts no process"
    );
    drop(std::fs::remove_file(&journal_path));
    drop(std::fs::remove_dir_all(&store_dir));
}

#[test]
fn a_kept_stage_runs_again_when_its_evidence_digest_changed() {
    let mut first_stage = stage("first", Tier::Visible, Phase::Normal, 5, 100);
    first_stage.evidence = vec!["out.bin".to_owned()];
    let first_plan = away_plan(vec![first_stage]);
    let journal_path = temp_journal("changed");
    let mut journal = FileJournal::create(&journal_path).expect("journal");
    let mut first_executor = FakeExecutor::default().with_evidence("out.bin", "blake3:first");
    let first = run_with(
        &first_plan,
        &mut first_executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
        RunOptions::default(),
    );
    assert_eq!(first.verdict, Verdict::pass());
    // The first run does not record a pass with the default policy. Re-run it with a store so
    // the journal has a recorded pass and evidence.
    let journal_path = temp_journal("changed-recorded");
    let mut journal = FileJournal::create(&journal_path).expect("journal");
    let store_dir = temp_journal("store-changed");
    let mut store = VerdictStore::new(&store_dir);
    let mut first_executor = FakeExecutor::default().with_evidence("out.bin", "blake3:first");
    let first = run_with(
        &first_plan,
        &mut first_executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
        RunOptions {
            stored: Some(&mut store),
            policy: StoredPolicy::On,
        },
    );
    assert!(first.stages[0].recorded);

    let mut resume = JournalResume::read(&journal_path).expect("resume journal");
    let mut second_journal = FileJournal::create(&temp_journal("changed-second")).expect("journal");
    let mut second_executor = FakeExecutor::default().with_evidence("out.bin", "blake3:second");
    let second = run_with(
        &first_plan,
        &mut second_executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut second_journal,
        RunOptions {
            stored: Some(&mut resume),
            policy: StoredPolicy::On,
        },
    );
    assert_eq!(second.verdict, Verdict::pass());
    assert!(second.stages[0].stored.is_none());
    assert_eq!(
        second_executor.start_priority.len(),
        1,
        "changed evidence must run the stage again"
    );
    drop(std::fs::remove_file(&journal_path));
    drop(std::fs::remove_dir_all(&store_dir));
}

#[test]
fn a_live_state_stage_has_no_key_and_always_runs() {
    let mut live = stage("quiet", Tier::Hidden, Phase::Prepare, 5, 100);
    live.storable = glance_gate::stage::Storable::Unstorable {
        reason: "one quiet window per attempt".to_owned(),
    };
    let plan = away_plan(vec![live]);
    let mut journal = FileJournal::create(&temp_journal("live")).expect("journal");
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(""));
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
        RunOptions::default(),
    );
    assert_eq!(report.stages[0].key, None);
    assert_eq!(executor.start_priority.len(), 1);
}

#[test]
fn a_resumed_run_does_not_mix_two_app_builds() {
    let mut first_stage = stage("first", Tier::Visible, Phase::Normal, 5, 100);
    first_stage.inputs = vec![glance_gate::stage::Input::Constant("app=v1".to_owned())];
    let first_plan = away_plan(vec![first_stage.clone()]);
    let journal_path = temp_journal("app-build");
    let store_dir = temp_journal("app-build-store");
    let mut store = VerdictStore::new(&store_dir);
    let mut journal = FileJournal::create(&journal_path).expect("journal");
    let mut first_executor = FakeExecutor::default();
    let first = run_with(
        &first_plan,
        &mut first_executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
        RunOptions {
            stored: Some(&mut store),
            policy: StoredPolicy::On,
        },
    );
    assert!(first.stages[0].recorded);

    let mut second_stage = first_stage;
    second_stage.inputs = vec![glance_gate::stage::Input::Constant("app=v2".to_owned())];
    let second_plan = away_plan(vec![second_stage]);
    let mut resume = JournalResume::read(&journal_path).expect("resume");
    let mut second_journal =
        FileJournal::create(&temp_journal("app-build-second")).expect("journal");
    let mut second_executor = FakeExecutor::default();
    let second = run_with(
        &second_plan,
        &mut second_executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut second_journal,
        RunOptions {
            stored: Some(&mut resume),
            policy: StoredPolicy::On,
        },
    );
    assert!(second.stages[0].stored.is_none());
    assert_eq!(
        second_executor.start_priority.len(),
        1,
        "a different app input must run the stage again"
    );
    drop(std::fs::remove_file(&journal_path));
    drop(std::fs::remove_dir_all(&store_dir));
}

#[test]
fn the_away_report_names_each_kept_stage_and_its_run() {
    let mut first_stage = stage("first", Tier::Visible, Phase::Normal, 5, 100);
    first_stage.evidence = vec!["out.bin".to_owned()];
    let first_plan = away_plan(vec![first_stage]);
    let journal_path = temp_journal("away-report");
    let store_dir = temp_journal("away-report-store");
    let mut store = VerdictStore::new(&store_dir);
    let mut journal = FileJournal::create(&journal_path).expect("journal");
    let mut first_executor = FakeExecutor::default().with_evidence("out.bin", "blake3:same");
    let first = run_with(
        &first_plan,
        &mut first_executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
        RunOptions {
            stored: Some(&mut store),
            policy: StoredPolicy::On,
        },
    );
    assert!(first.stages[0].recorded);

    let mut resume = JournalResume::read(&journal_path).expect("resume");
    let mut second_journal =
        FileJournal::create(&temp_journal("away-report-second")).expect("journal");
    let mut second_executor = FakeExecutor::default().with_evidence("out.bin", "blake3:same");
    let mut user = FakeUserGlance::not_running();
    let report = glance_gate::away::run_away_with(
        glance_gate::away::AwayRun {
            plan: &first_plan,
            approval: &AwayApproval::new_at("user said away", 1_766_000_000_000).expect("approval"),
            facts: glance_gate::away::AwayFacts::default(),
            out_dir: std::path::PathBuf::from("/tmp/glance-away-resume"),
            estimate_ms: 0,
            now_ms: 1_766_000_000_000,
            diagnostic: true,
            watch: None,
        },
        &mut second_executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut second_journal,
        &mut user,
        RunOptions {
            stored: Some(&mut resume),
            policy: StoredPolicy::On,
        },
    );
    assert_eq!(
        report.report.stages[0]
            .stored
            .as_ref()
            .expect("kept")
            .run_id,
        "first"
    );
    assert!(
        report
            .user_glance
            .iter()
            .any(|note| note.contains("kept first from run first"))
    );
    assert!(
        report
            .user_glance
            .iter()
            .any(|note| note.contains("earlier attempt"))
    );
    drop(std::fs::remove_file(&journal_path));
    drop(std::fs::remove_dir_all(&store_dir));
}

fn resumed_journal_host() -> JournalHost {
    JournalHost {
        os: "macos".to_owned(),
        macos_build: Some("15.2".to_owned()),
        display: Some("Retina".to_owned()),
        hardware: Some("Mac16,1".to_owned()),
        harness_protocol: 4,
        ceilings_digest: "release.toml".to_owned(),
    }
}

/// One detector-proven user-input invalid attempt in the prior journal. The prior journal had two
/// of these for `b-scenario`, then the blocker failed and the run stopped before a third attempt.
fn prior_invalid_attempt(stage_id: &str, sequence: u32, attempt: u32) -> JournalEvent {
    JournalEvent::StageAttempt {
        schema: JOURNAL_SCHEMA_VERSION,
        run_id: "prior".to_owned(),
        stage_id: stage_id.to_owned(),
        sequence,
        attempt,
        outcome: StageOutcome::Invalid {
            reason: USER_INPUT_INVALID.to_owned(),
        },
        checks: vec![CheckObservation {
            id: "real_cursor_unchanged".to_owned(),
            ok: false,
            detail: Some(serde_json::json!({
                "attribution": "user",
                "user_input_source": "detector",
                "real_events": 2,
                "hid_idle": 1.5,
            })),
        }],
        duration_ms: 5,
        time_ms: 10 + u64::from(attempt),
    }
}

fn prior_blocker_failure() -> JournalEvent {
    JournalEvent::StageFinished {
        schema: JOURNAL_SCHEMA_VERSION,
        run_id: "prior".to_owned(),
        stage_id: "a-blocker".to_owned(),
        sequence: 1,
        tier: Tier::Hidden,
        repeats: 1,
        inputs: Vec::new(),
        key: None,
        stored: None,
        recorded: false,
        keepable: false,
        unstorable: None,
        evidence: Vec::new(),
        outcome: StageOutcome::Fail {
            verdict: Verdict::product("the blocker failed in the prior run"),
        },
        duration_ms: 10,
        exit: None,
        checks: Vec::new(),
        real_input: false,
        cleanup: None,
        note: None,
        time_ms: 20,
    }
}

fn user_safety_output() -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "ok": false,
        "scenario": "fixture",
        "pass": 0,
        "fail": 1,
        "checks": [{
            "id": "real_cursor_unchanged",
            "ok": false,
            "detail": {"attribution": "user", "user_input_source": "detector",
                       "real_events": 2, "hid_idle": 1.5}
        }]
    }))
    .expect("fixture JSON")
}

fn resumed_attempt_plan() -> glance_gate::plan::Plan {
    let blocker = stage("a-blocker", Tier::Hidden, Phase::Normal, 5, 100);
    let mut scenario = stage("b-scenario", Tier::Hidden, Phase::Normal, 5, 100);
    scenario.action = Action::Scenario {
        command: CommandSpec {
            program: "/bin/vsession-scenario".to_owned(),
            args: vec!["fixture".to_owned()],
            env: BTreeMap::new(),
            cwd: None,
        },
        scenario: "fixture".to_owned(),
        expectation: ScenarioExpectation::Pass,
    };
    away_plan(vec![blocker, scenario])
}

#[test]
fn a_stage_skipped_by_a_stop_keeps_its_two_prior_attempts_across_a_resume() {
    // SHOULD-4: the prior journal has two invalid attempts for `b-scenario` and no StageFinished
    // for it: the blocker failed and the run stopped before the third attempt. Resume must seed
    // the attempt counter, so the first invalid attempt after the resume is attempt 3, and the
    // stage is environment immediately instead of buying another retry.
    let source = temp_journal("attempt-cap-prior");
    let prior = [
        JournalEvent::RunStarted {
            schema: JOURNAL_SCHEMA_VERSION,
            run_id: "prior".to_owned(),
            mode: "away".to_owned(),
            host: resumed_journal_host(),
            stage_ids: vec!["a-blocker".to_owned(), "b-scenario".to_owned()],
            preflight_ids: Vec::new(),
            deferred: Vec::new(),
            approval: None,
            out_dir: None,
            lanes: 1,
            session_slots: 1,
            time_ms: 0,
        },
        prior_invalid_attempt("b-scenario", 2, 1),
        prior_invalid_attempt("b-scenario", 2, 2),
        prior_blocker_failure(),
    ];
    std::fs::write(
        &source,
        prior
            .iter()
            .map(|event| serde_json::to_string(event).expect("event"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .expect("prior journal");
    let mut resume = JournalResume::read(&source).expect("resume journal");

    let plan = resumed_attempt_plan();
    let invalid = user_safety_output();
    let mut executor = FakeExecutor::default()
        .with_execution(FakeExecution::pass(""))
        .with_execution(FakeExecution::pass(invalid.clone()))
        .with_execution(FakeExecution::pass(invalid.clone()))
        .with_execution(FakeExecution::pass(invalid));
    let mut journal = RecordingJournal::default();
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
        RunOptions {
            stored: Some(&mut resume),
            policy: StoredPolicy::On,
        },
    );

    let scenario = report
        .stages
        .iter()
        .find(|item| item.stage_id == "b-scenario")
        .expect("the scenario result");
    assert!(
        matches!(&scenario.status, StageOutcome::Fail { verdict } if verdict.is_environment()),
        "{:?}",
        scenario.status
    );
    assert!(report.verdict.is_environment(), "{:?}", report.verdict);
    assert_eq!(
        executor.commands.len(),
        2,
        "only the blocker and one scenario attempt may start; a resume must not grant 3 more"
    );
    assert_eq!(
        scenario.attempts.len(),
        1,
        "the converted third attempt is the only attempt this run made: {:?}",
        scenario.attempts
    );
    assert_eq!(scenario.attempts[0].attempt, 3, "{:?}", scenario.attempts);
    let recorded_attempts: Vec<u32> = journal
        .events
        .iter()
        .filter_map(|event| match event {
            JournalEvent::StageAttempt {
                stage_id, attempt, ..
            } if stage_id == "b-scenario" => Some(*attempt),
            _ => None,
        })
        .collect();
    assert_eq!(
        recorded_attempts,
        vec![3],
        "the resumed journal must record attempt 3, never a reset to 1"
    );
    drop(std::fs::remove_file(&source));
}
