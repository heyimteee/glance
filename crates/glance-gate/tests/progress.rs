//! The live progress line and the one final verdict block.

mod support;

use glance_gate::away::{AwayFacts, AwayReport, render_final_block};
use glance_gate::journal::{JOURNAL_SCHEMA_VERSION, Journal, JournalEvent, VecJournal};
use glance_gate::plan::{AwayApproval, HostOs, Mode, Plan, Request, StageTable, plan};
use glance_gate::progress::{ProgressJournal, ProgressWriter, duration};
use glance_gate::verdict::{StageOutcome, Verdict};

use support::{host, stage};

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "glance-gate-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

fn away_plan() -> Plan {
    plan(
        &StageTable {
            preflight: Vec::new(),
            stages: vec![
                stage(
                    "one",
                    glance_gate::stage::Tier::Visible,
                    glance_gate::stage::Phase::Normal,
                    5,
                    1_000,
                ),
                stage(
                    "two",
                    glance_gate::stage::Tier::Visible,
                    glance_gate::stage::Phase::Normal,
                    5,
                    2_000,
                ),
            ],
            deferred: Vec::new(),
        },
        &Request {
            mode: Mode::Away,
            approval: Some(
                AwayApproval::new_at("the user said away", 1_766_000_000_000).expect("approval"),
            ),
            run_id: "progress".to_owned(),
        },
        &host(HostOs::MacOs),
    )
    .expect("plan")
}

#[test]
fn one_line_per_stage_is_written_to_stdout_and_the_progress_file() {
    let dir = temp_dir("progress");
    let path = dir.join("progress.log");
    let plan = away_plan();
    let mut writer = ProgressWriter::silent(&path, &plan).expect("writer");
    writer.header("progress-run");
    writer.stage_started("one");
    writer.stage_finished("one", &StageOutcome::Pass, 1_000);
    writer.stage_started("two");
    writer.stage_finished(
        "two",
        &StageOutcome::Warn {
            verdict: Verdict::harness("peer tie warned"),
        },
        2_000,
    );
    writer.footer("pass", 0);
    let text = std::fs::read_to_string(&path).expect("progress file");
    assert!(text.contains("run progress-run: 2 stages, estimate 0:03"));
    assert!(text.contains("[1/2] one start  elapsed"));
    assert!(text.contains("[1/2] one PASS 0:01  elapsed"));
    assert!(text.contains("[2/2] two WARN 0:02  elapsed"));
    assert!(text.contains("run finished: pass (exit 0)"));
    assert_eq!(writer.reported(), ["one".to_owned(), "two".to_owned()]);
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn the_journal_decorator_forwards_every_event_unchanged() {
    let dir = temp_dir("progress-journal");
    let path = dir.join("progress.log");
    let plan = away_plan();
    let writer = ProgressWriter::silent(&path, &plan).expect("writer");
    let mut inner = VecJournal::default();
    {
        let mut journal = ProgressJournal::new(&mut inner, writer);
        journal
            .record(JournalEvent::RunStarted {
                schema: JOURNAL_SCHEMA_VERSION,
                run_id: "progress-run".to_owned(),
                mode: "away".to_owned(),
                host: glance_gate::journal::JournalHost::from_host(&host(HostOs::MacOs)),
                stage_ids: vec!["one".to_owned(), "two".to_owned()],
                preflight_ids: Vec::new(),
                deferred: Vec::new(),
                approval: None,
                out_dir: None,
                lanes: 1,
                session_slots: 1,
                time_ms: 0,
            })
            .expect("start");
        journal
            .record(JournalEvent::StageFinished {
                schema: JOURNAL_SCHEMA_VERSION,
                run_id: "progress-run".to_owned(),
                stage_id: "one".to_owned(),
                sequence: 1,
                tier: glance_gate::stage::Tier::Visible,
                repeats: 1,
                inputs: Vec::new(),
                key: None,
                stored: None,
                recorded: false,
                keepable: false,
                unstorable: None,
                evidence: Vec::new(),
                outcome: StageOutcome::Pass,
                duration_ms: 1_000,
                exit: None,
                checks: Vec::new(),
                real_input: false,
                cleanup: None,
                note: None,
                time_ms: 1_000,
            })
            .expect("finish");
    }
    assert_eq!(inner.events.len(), 2);
    let text = std::fs::read_to_string(&path).expect("progress file");
    assert!(text.contains("one PASS"));
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn the_final_block_names_the_numbers_warnings_and_the_time_away() {
    let dir = temp_dir("final-block");
    std::fs::write(
        dir.join("settings-visible.log"),
        "GATE done\nGATE memory_open_mb=27.1\nGATE close10_mb=23.9\nGATE fail=target5 pane=idle\n",
    )
    .expect("settings log");
    std::fs::write(
        dir.join("real-current.txt"),
        "REAL_SUMMARY runs=10 key=10 click=10 row2=10 row0=10 popup=10 tab=10 esc=10 gear=10 menu=10\nfront=com.test.front\n",
    )
    .expect("real log");
    let report = AwayReport {
        report: glance_gate::run::Report {
            schema: JOURNAL_SCHEMA_VERSION,
            run_id: "final".to_owned(),
            verdict: Verdict::product("not certified: away.peer.tie warned"),
            exit_code: 1,
            preflight: Vec::new(),
            stages: Vec::new(),
            deferred: Vec::new(),
            ignored: Vec::new(),
            dropped_env: Vec::new(),
            lanes: 1,
            session_slots: 1,
            elapsed_ms: 0,
            bundle_digest: Some("blake3:the-measured-app".to_owned()),
        },
        approval: AwayApproval::new_at("the user said away", 1_766_000_000_000).expect("approval"),
        facts: AwayFacts {
            app_commit: "abc".to_owned(),
            app_code_sha256: "sha".to_owned(),
            app_bundle_id: "com.heyimteee.glance.dev".to_owned(),
            settings_open_mb: "28.0".to_owned(),
            settings_closed_mb: "24.4".to_owned(),
        },
        out_dir: dir.clone(),
        estimate_ms: 0,
        user_glance: Vec::new(),
        restore_failure: None,
        away_ms: 9 * 60 * 1_000 + 12_000,
        certified: false,
        diagnostic: false,
        stage_host: false,
        warnings: vec!["away.peer.tie: peer failed".to_owned()],
        not_run: vec![
            "away.record.calibration (not a certification: away.peer.tie warned)".to_owned(),
        ],
        not_judged: vec!["away.settings.compare: not judged (exit 75)".to_owned()],
        certification_problems: vec!["away.record.calibration: did not run".to_owned()],
    };
    let block = render_final_block(&report);
    assert!(block.contains("FINAL: FAILED"), "{block}");
    assert!(block.contains("user away 9:12"), "{block}");
    assert!(
        block.contains("open 27.1 MB <= 28.0 MB; closed 23.9 MB <= 24.4 MB"),
        "{block}"
    );
    assert!(
        block.contains("known (v1.3.4, not blocking): fail=target5 pane=idle"),
        "{block}"
    );
    assert!(block.contains("real cursor: runs=10"), "{block}");
    assert!(
        block.contains("settings level: shipped"),
        "the record must say the visible Settings stage used the shipped levels: {block}"
    );
    assert!(
        block.contains("bundle: blake3:the-measured-app"),
        "the final block must name the measured bundle: {block}"
    );
    assert!(block.contains("warnings: away.peer.tie"), "{block}");
    assert!(
        block.contains("not judged: away.settings.compare"),
        "{block}"
    );
    assert!(
        block.contains("certification problems: away.record.calibration"),
        "{block}"
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn a_diagnostic_resume_is_named_in_the_final_block() {
    let dir = temp_dir("final-diagnostic");
    let mut report = AwayReport {
        report: glance_gate::run::Report {
            schema: JOURNAL_SCHEMA_VERSION,
            run_id: "diagnostic".to_owned(),
            verdict: Verdict::pass(),
            exit_code: 0,
            preflight: Vec::new(),
            stages: Vec::new(),
            deferred: Vec::new(),
            ignored: Vec::new(),
            dropped_env: Vec::new(),
            lanes: 1,
            session_slots: 1,
            elapsed_ms: 0,
            bundle_digest: None,
        },
        approval: AwayApproval::new_at("the user said away", 1_766_000_000_000).expect("approval"),
        facts: AwayFacts::default(),
        out_dir: dir.clone(),
        estimate_ms: 0,
        user_glance: Vec::new(),
        restore_failure: None,
        away_ms: 1_000,
        certified: false,
        diagnostic: true,
        stage_host: false,
        warnings: Vec::new(),
        not_run: Vec::new(),
        not_judged: Vec::new(),
        certification_problems: Vec::new(),
    };
    report.report.verdict = Verdict::pass();
    let block = render_final_block(&report);
    assert!(block.contains("diagnostic resume"), "{block}");
    assert!(block.contains("certification: no"), "{block}");
    drop(std::fs::remove_dir_all(&dir));
}

fn process_report(
    stage_host: bool,
    diagnostic: bool,
    verdict: Verdict,
    exit_code: i32,
) -> AwayReport {
    AwayReport {
        report: glance_gate::run::Report {
            schema: JOURNAL_SCHEMA_VERSION,
            run_id: "process-exit".to_owned(),
            verdict,
            exit_code,
            preflight: Vec::new(),
            stages: Vec::new(),
            deferred: Vec::new(),
            ignored: Vec::new(),
            dropped_env: Vec::new(),
            lanes: 1,
            session_slots: 1,
            elapsed_ms: 0,
            bundle_digest: None,
        },
        approval: AwayApproval::new_at("the user said away", 1_766_000_000_000).expect("approval"),
        facts: AwayFacts::default(),
        out_dir: std::env::temp_dir(),
        estimate_ms: 0,
        user_glance: Vec::new(),
        restore_failure: None,
        away_ms: 1_000,
        certified: false,
        diagnostic,
        stage_host,
        warnings: Vec::new(),
        not_run: Vec::new(),
        not_judged: Vec::new(),
        certification_problems: Vec::new(),
    }
}

#[test]
fn stage_host_regression_passes_exit_zero_without_certifying() {
    let reference = process_report(false, false, Verdict::pass(), 0);
    assert_eq!(
        reference.process_exit_code(),
        glance_gate::verdict::EXIT_HARNESS
    );
    assert!(
        render_final_block(&reference).contains("FINAL: DIAGNOSTIC ONLY (not certified)"),
        "{}",
        render_final_block(&reference)
    );

    let stage = process_report(true, false, Verdict::pass(), 0);
    assert_eq!(stage.process_exit_code(), 0);
    let block = render_final_block(&stage);
    assert!(
        block.contains("FINAL: STAGE REGRESSION PASS (not certified)"),
        "{block}"
    );

    let diagnostic = process_report(true, true, Verdict::pass(), 0);
    assert_eq!(
        diagnostic.process_exit_code(),
        glance_gate::verdict::EXIT_HARNESS
    );
    let block = render_final_block(&diagnostic);
    assert!(
        block.contains("FINAL: DIAGNOSTIC ONLY (not certified)"),
        "{block}"
    );

    let failure = process_report(true, false, Verdict::product("a stage failed"), 1);
    assert_eq!(failure.process_exit_code(), 1);
    let block = render_final_block(&failure);
    assert!(block.contains("FINAL: FAILED"), "{block}");
}

#[test]
fn durations_are_minutes_and_seconds() {
    assert_eq!(duration(0), "0:00");
    assert_eq!(duration(61_000), "1:01");
    assert_eq!(duration(600_000), "10:00");
}
