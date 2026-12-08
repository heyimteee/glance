//! Resume through the journal at the runner interface: a fresh pass with identical inputs is
//! kept, its evidence must still match, and a changed file makes the stage run again.

mod support;

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use glance_gate::away::{AwayRun, run_away, run_away_with};
use glance_gate::journal::FileJournal;
use glance_gate::plan::{AwayApproval, HostOs, Mode, Request, StageTable, plan};
use glance_gate::resume::JournalResume;
use glance_gate::run::{RunOptions, StoredPolicy, run_with};
use glance_gate::stage::{Phase, Tier};
use glance_gate::stored::VerdictStore;
use glance_gate::verdict::Verdict;

use support::{
    FakeExecution, FakeExecutor, FakeUserGlance, ScriptedGuard, VirtualClock, host, stage,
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
