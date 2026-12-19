//! A fresh checkout has no `target/glance-gate` parent. Every writer the runner owns must
//! create it: the journal, the rehearsal token, the store, the progress file and the preparation
//! manifest. The binary test runs in a fresh directory, not in the checkout.

mod fixture;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use glance_gate::journal::{FileJournal, Journal};
use glance_gate::prepare::PreparedManifest;
use glance_gate::progress::ProgressWriter;
use glance_gate::stored::{STORE_SCHEMA_VERSION, StoredPass, VerdictStore};
use glance_gate::verdict::StageOutcome;

fn fresh(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "glance-gate-fresh-{name}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).expect("fresh dir");
    dir
}

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_glance-gate")
}

#[test]
fn the_file_journal_creates_a_missing_parent() {
    let dir = fresh("journal");
    let path = dir.join("nested/deeper/journal.jsonl");
    let mut journal = FileJournal::create(&path).expect("journal");
    drop(journal.record(glance_gate::JournalEvent::RunNote {
        schema: glance_gate::journal::JOURNAL_SCHEMA_VERSION,
        run_id: "fresh".to_owned(),
        note: "written".to_owned(),
        time_ms: 0,
    }));
    assert!(path.is_file());
    assert!(
        std::fs::read_to_string(&path)
            .expect("read")
            .contains("written")
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn the_binary_rehearsal_writes_its_token_into_a_fresh_directory() {
    let fixture = fixture::Fixture::mac();
    let dir = fresh("binary-token");
    let token = dir.join("nested/deeper/rehearsal-away.json");
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().to_string())
        .unwrap_or_else(|_| "1766000000000".to_owned());
    let out = fixture.settings().out_dir.clone();
    std::fs::create_dir_all(&out).expect("away out");
    let output = Command::new(bin())
        .args([
            "rehearse",
            "--for",
            "away",
            "--root",
            fixture.root.to_string_lossy().as_ref(),
            "--prepared-dir",
            fixture.settings().prepared_dir.to_string_lossy().as_ref(),
            "--token",
            token.to_string_lossy().as_ref(),
            "--away-out",
            out.to_string_lossy().as_ref(),
            "--away-words",
            "coffee break",
            "--away-at-ms",
            &now_ms,
        ])
        .env("HOME", &fixture.home)
        .env(
            "VSESSION_FIXED",
            fixture.home.join("dev/glance-v13/t84/dist/Glance.app"),
        )
        .env(
            "VSESSION_CANARY027",
            fixture
                .home
                .join("dev/glance-v13/canary027/dist/GlanceCanary027.app"),
        )
        .env(
            "VSESSION_PRE076",
            fixture
                .home
                .join("dev/glance-v13/e2e-pre076/dist/GlanceE2EPre076.app"),
        )
        .env(
            "VSESSION_CANARY_ACT",
            fixture
                .home
                .join("dev/glance-v13/t85-canary-activation/GlanceActivationCanary.app"),
        )
        .output()
        .expect("run glance-gate rehearse");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        token.is_file(),
        "the token's missing parent must be created: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn the_progress_file_creates_a_missing_parent() {
    let dir = fresh("progress");
    let path = dir.join("nested/progress.log");
    let plan = glance_gate::plan::plan(
        &glance_gate::plan::StageTable {
            preflight: Vec::new(),
            stages: vec![fixture::stage(
                "one",
                1,
                glance_gate::stage::Action::Command {
                    command: glance_gate::stage::CommandSpec::new(fixture::true_program()),
                },
                None,
            )],
            deferred: Vec::new(),
        },
        &glance_gate::plan::Request::hidden("progress"),
        &fixture::host(
            dir.clone(),
            dir.join("home"),
            glance_gate::plan::HostOs::Linux,
        ),
    )
    .expect("plan");
    let mut writer = ProgressWriter::silent(&path, &plan).expect("progress");
    writer.stage_finished("one", &StageOutcome::Pass, 1);
    assert!(path.is_file());
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn the_store_creates_its_directory() {
    use glance_gate::stored::StoredVerdicts;
    let dir = fresh("store");
    let mut store = VerdictStore::new(dir.join("nested/verdicts"));
    let pass = StoredPass {
        schema: STORE_SCHEMA_VERSION,
        key: "key".to_owned(),
        stage_id: "stage".to_owned(),
        run_id: "run".to_owned(),
        recorded_unix_ms: 0,
        inputs: Vec::new(),
        tools: Default::default(),
        evidence: Vec::new(),
        harness_protocol: 4,
        gate_version: "test".to_owned(),
    };
    store.record(pass).expect("record");
    assert!(dir.join("nested/verdicts").is_dir());
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn the_manifest_creates_a_missing_parent() {
    let dir = fresh("manifest");
    let path = dir.join("nested/prepared-away.json");
    let manifest = PreparedManifest {
        schema: 1,
        key: "blake3:test".to_owned(),
        created_ms: 0,
        run_id: "run".to_owned(),
        hidden_run_id: "run-hidden".to_owned(),
        prepared_dir: dir.to_string_lossy().into_owned(),
        out_dir: dir.to_string_lossy().into_owned(),
        quit_helper: String::new(),
        hidden_chain: String::new(),
        hidden_fidelity: String::new(),
        tools: Default::default(),
        evidence: Default::default(),
        rehearsal_token: String::new(),
    };
    glance_gate::prepare::write_manifest(&path, &manifest).expect("manifest");
    assert!(path.is_file());
    drop(std::fs::remove_dir_all(&dir));
}

fn _path_exists(path: &Path) -> bool {
    path.exists()
}

#[test]
fn a_hidden_journal_outside_the_default_directory_is_copied_where_proved_looks() {
    let dir = fresh("hidden-journal");
    let root = dir.join("root");
    std::fs::create_dir_all(&root).expect("root");
    let host = glance_gate::plan::Host::for_repo(root.clone());
    let elsewhere = dir.join("elsewhere/custom.jsonl");
    FileJournal::create(&elsewhere).expect("custom journal");
    let copied = glance_gate::proved::keep_journal(&host, "run-42", &elsewhere)
        .expect("copy")
        .expect("a copy");
    assert_eq!(
        copied,
        glance_gate::proved::journal_dir(&host).join("run-42.jsonl")
    );
    assert!(copied.is_file());
    drop(std::fs::remove_dir_all(&dir));
}
