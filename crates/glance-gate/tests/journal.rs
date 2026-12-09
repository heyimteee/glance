use std::io::Read;
use std::time::{SystemTime, UNIX_EPOCH};

use glance_gate::journal::{
    FileJournal, JOURNAL_SCHEMA_VERSION, Journal, JournalEvent, JournalHost,
};
use glance_gate::verdict::StageOutcome;

fn temp_journal() -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "glance-gate-journal-{}-{nanos}.jsonl",
        std::process::id()
    ))
}

#[test]
fn the_file_journal_is_json_lines_and_flushed_after_every_record() {
    let path = temp_journal();
    let mut journal = FileJournal::create(&path).expect("create journal");
    journal
        .record(JournalEvent::RunStarted {
            schema: JOURNAL_SCHEMA_VERSION,
            run_id: "fixture".to_owned(),
            mode: "hidden".to_owned(),
            host: JournalHost {
                os: "linux".to_owned(),
                macos_build: None,
                display: None,
                hardware: None,
                harness_protocol: 4,
                ceilings_digest: "release.toml".to_owned(),
            },
            stage_ids: vec!["one".to_owned()],
            preflight_ids: Vec::new(),
            deferred: Vec::new(),
            approval: None,
            out_dir: None,
            lanes: 1,
            session_slots: 1,
            time_ms: 0,
        })
        .expect("record one");

    let after_one = read(&path);
    assert_eq!(after_one.lines().count(), 1);
    let first: serde_json::Value =
        serde_json::from_str(after_one.lines().next().expect("line")).expect("valid JSON line");
    assert_eq!(first["schema"], JOURNAL_SCHEMA_VERSION);
    assert_eq!(first["kind"], "run_started");

    journal
        .record(JournalEvent::StageFinished {
            schema: JOURNAL_SCHEMA_VERSION,
            run_id: "fixture".to_owned(),
            stage_id: "one".to_owned(),
            sequence: 1,
            tier: glance_gate::stage::Tier::Hidden,
            repeats: 1,
            inputs: vec![glance_gate::stage::InputValue {
                key: "app.fixed".to_owned(),
                value: "/tmp/Glance.app".to_owned(),
            }],
            key: Some("abc".to_owned()),
            stored: None,
            recorded: true,
            keepable: true,
            unstorable: None,
            evidence: Vec::new(),
            outcome: StageOutcome::Pass,
            duration_ms: 12,
            exit: None,
            checks: Vec::new(),
            real_input: false,
            cleanup: None,
            note: None,
            time_ms: 12,
        })
        .expect("record two");

    let after_two = read(&path);
    let lines: Vec<&str> = after_two.lines().collect();
    assert_eq!(lines.len(), 2);
    let second: serde_json::Value = serde_json::from_str(lines[1]).expect("valid second line");
    assert_eq!(second["kind"], "stage_finished");
    assert_eq!(second["inputs"][0]["key"], "app.fixed");
    assert_eq!(second["outcome"]["outcome"], "pass");
    std::fs::remove_file(&path).expect("remove temp journal");
}

fn read(path: &std::path::Path) -> String {
    let mut text = String::new();
    std::fs::File::open(path)
        .and_then(|mut file| file.read_to_string(&mut text))
        .expect("read journal");
    text
}
