//! Release engine tests (#174): pure, fail-closed planning. Every refusal must carry ZERO
//! publish actions: planning never writes a file, so a refusal (and a success) leaves the
//! Downloads directory exactly as it was.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use glance_gate::release::{
    PublishAction, ReleaseError, ReleaseInput, StepOutcomes, StepStatus, plan_release,
    render_release_notes, render_tag_message, verify_downloads_target,
};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

type StepMutator = fn(&mut StepOutcomes, StepStatus);
type InputMutator = fn(&mut ReleaseInput);

fn cleanup(dir: &std::path::Path) {
    match fs::remove_dir_all(dir) {
        Ok(()) | Err(_) => {}
    }
}

fn temp_downloads() -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("glance-release-test-{}-{n}", std::process::id()));
    cleanup(&dir);
    fs::create_dir_all(&dir).expect("create downloads temp dir");
    dir
}

fn sha(c: char) -> String {
    c.to_string().repeat(64)
}

fn commit() -> String {
    "a".repeat(40)
}

fn happy(downloads: PathBuf) -> ReleaseInput {
    ReleaseInput {
        version: "v1.3.5".to_owned(),
        certified_commit: commit(),
        git_head: commit(),
        working_tree_clean: true,
        prepared_binary_sha256: sha('b'),
        certified_record_app_code_sha256: sha('b'),
        dmg_embedded_binary_sha256: sha('b'),
        steps: StepOutcomes::all_passed(),
        open_ms: Some(812),
        first_frame_ms: Some(640),
        memory_open_mb: Some(28.0),
        close10_mb: Some(24.4),
        graphics_mb: Some(0.0),
        real_cursor_rounds: Some(10),
        required_real_cursor_rounds: Some(10),
        hidden_proof_run: Some("run-123".to_owned()),
        dmg_sha256: Some(sha('c')),
        binary_sha256: Some(sha('b')),
        dmg_size_bytes: Some(12_345_678),
        release_date: "2026-12-10".to_owned(),
        rune_rev: Some("deadbeefcafe".to_owned()),
        downloads_dir: downloads,
    }
}

fn dir_entries(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read downloads")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn happy_plan_has_exact_actions_and_writes_nothing() {
    let downloads = temp_downloads();
    let input = happy(downloads.clone());
    let plan = plan_release(&input).expect("happy input must plan");
    assert_eq!(plan.version, "v1.3.5");
    assert_eq!(plan.dmg_name, "Glance-v1.3.5-arm64.dmg");
    assert_eq!(plan.dmg_path, downloads.join("Glance-v1.3.5-arm64.dmg"));
    assert_eq!(
        plan.dmg_sha256_path,
        downloads.join("Glance-v1.3.5-arm64.dmg.sha256")
    );
    assert_eq!(plan.publish_actions.len(), 4);
    assert!(matches!(
        &plan.publish_actions[0],
        PublishAction::TagAnnotated { name, message }
            if name == "v1.3.5" && message == &plan.tag_message
    ));
    assert_eq!(
        plan.publish_actions[1],
        PublishAction::PushTag {
            name: "v1.3.5".to_owned()
        }
    );
    assert_eq!(
        plan.publish_actions[2],
        PublishAction::InstallDmg {
            to: downloads.join("Glance-v1.3.5-arm64.dmg"),
            sha256: sha('c'),
        }
    );
    assert_eq!(
        plan.publish_actions[3],
        PublishAction::InstallDmgSha256 {
            to: downloads.join("Glance-v1.3.5-arm64.dmg.sha256"),
            sha256: sha('c'),
            dmg_name: "Glance-v1.3.5-arm64.dmg".to_owned(),
        }
    );
    // ADR 0008 tag record: version, date, gate commit, DMG SHA-256/size, Rune rev.
    for needle in [
        "Glance v1.3.5",
        "Date: 2026-12-10",
        "Gate commit:",
        &commit(),
        "DMG SHA-256:",
        &sha('c'),
        "DMG size: 12345678 bytes",
        "Rune rev: deadbeefcafe",
    ] {
        assert!(
            plan.tag_message.contains(needle),
            "tag missing {needle:?}:\n{}",
            plan.tag_message
        );
    }
    // Certified numbers in the release notes, under their real dispatch names.
    for needle in [
        "open_ms=812",
        "first_frame_ms=640",
        "memory_open_mb=28",
        "close10_mb=24.4",
        "graphics_mb=0",
        "real_cursor_rounds=10/10",
        "hidden_proof_run=run-123",
        "dmg_sha256=",
        &sha('c'),
        "binary_sha256=",
        &sha('b'),
    ] {
        assert!(
            plan.release_notes.contains(needle),
            "notes missing {needle:?}:\n{}",
            plan.release_notes
        );
    }
    // Pure planner: nothing was written.
    assert_eq!(dir_entries(&downloads), Vec::<String>::new());
    cleanup(&downloads);
}

#[test]
fn version_without_v_normalizes_identically() {
    let downloads = temp_downloads();
    let mut input = happy(downloads.clone());
    input.version = "1.3.5".to_owned();
    let plan = plan_release(&input).expect("bare version must plan");
    assert_eq!(plan.version, "v1.3.5");
    assert_eq!(plan.dmg_name, "Glance-v1.3.5-arm64.dmg");
    cleanup(&downloads);
}

#[test]
fn invalid_versions_are_refused() {
    for version in [
        "", "v1.3", "1.3.5.4", "vx.y.z", "v1.3.x", " v1.3.5", "v1.3.5 ",
    ] {
        let downloads = temp_downloads();
        let mut input = happy(downloads.clone());
        input.version = version.to_owned();
        assert_eq!(
            plan_release(&input),
            Err(ReleaseError::InvalidVersion {
                version: version.to_owned()
            }),
            "version {version:?}"
        );
        assert_eq!(dir_entries(&downloads), Vec::<String>::new());
        cleanup(&downloads);
    }
}

#[test]
fn every_prior_step_must_have_passed() {
    let steps: [(&str, StepMutator); 5] = [
        ("prepare", |s, v| s.prepare = v),
        ("away", |s, v| s.away = v),
        ("check-release", |s, v| s.check_release = v),
        ("final", |s, v| s.final_ = v),
        ("package-dmg", |s, v| s.package_dmg = v),
    ];
    for status in [
        StepStatus::Failed,
        StepStatus::Interrupted,
        StepStatus::Cancelled,
        StepStatus::Missing,
    ] {
        for (name, set) in &steps {
            let downloads = temp_downloads();
            let mut input = happy(downloads.clone());
            set(&mut input.steps, status);
            assert_eq!(
                plan_release(&input),
                Err(ReleaseError::PriorStepNotPassed { step: name, status }),
                "step {name} status {status:?}"
            );
            assert_eq!(dir_entries(&downloads), Vec::<String>::new());
            cleanup(&downloads);
        }
    }
}

#[test]
fn first_failing_step_in_order_is_named() {
    let downloads = temp_downloads();
    let mut input = happy(downloads.clone());
    input.steps.final_ = StepStatus::Failed;
    input.steps.prepare = StepStatus::Interrupted;
    assert_eq!(
        plan_release(&input),
        Err(ReleaseError::PriorStepNotPassed {
            step: "prepare",
            status: StepStatus::Interrupted,
        })
    );
    cleanup(&downloads);
}

#[test]
fn dirty_tree_is_refused() {
    let downloads = temp_downloads();
    let mut input = happy(downloads.clone());
    input.working_tree_clean = false;
    assert_eq!(plan_release(&input), Err(ReleaseError::DirtyTree));
    cleanup(&downloads);
}

#[test]
fn head_must_equal_certified_commit() {
    let downloads = temp_downloads();
    let mut input = happy(downloads.clone());
    input.git_head = "b".repeat(40);
    assert_eq!(
        plan_release(&input),
        Err(ReleaseError::HeadMismatch {
            certified_commit: commit(),
            git_head: "b".repeat(40),
        })
    );
    cleanup(&downloads);
}

#[test]
fn malformed_certified_commit_is_refused() {
    for bad in [String::new(), "xyz".to_owned(), "a".repeat(41)] {
        let downloads = temp_downloads();
        let mut input = happy(downloads.clone());
        input.certified_commit = bad.clone();
        input.git_head = bad.clone();
        assert_eq!(
            plan_release(&input),
            Err(ReleaseError::InvalidCommit {
                certified_commit: bad.clone(),
            }),
            "commit {bad:?}"
        );
        cleanup(&downloads);
    }
}

#[test]
fn any_binary_sha_mismatch_is_refused() {
    let cases: [(&str, InputMutator); 3] = [
        ("prepared_binary_sha256", |i| {
            i.prepared_binary_sha256 = sha('d')
        }),
        ("dmg_embedded_binary_sha256", |i| {
            i.dmg_embedded_binary_sha256 = sha('d')
        }),
        ("binary_sha256", |i| i.binary_sha256 = Some(sha('d'))),
    ];
    for (field, mutate) in cases {
        let downloads = temp_downloads();
        let mut input = happy(downloads.clone());
        mutate(&mut input);
        assert_eq!(
            plan_release(&input),
            Err(ReleaseError::ShaMismatch {
                field,
                expected: sha('b'),
                actual: sha('d'),
            }),
            "field {field}"
        );
        assert_eq!(dir_entries(&downloads), Vec::<String>::new());
        cleanup(&downloads);
    }
}

#[test]
fn malformed_sha256_is_refused() {
    for (field, mutate) in [
        (
            "prepared_binary_sha256",
            &(|i: &mut ReleaseInput| i.prepared_binary_sha256 = "short".to_owned())
                as &dyn Fn(&mut ReleaseInput),
        ),
        (
            "certified_record_app_code_sha256",
            &(|i: &mut ReleaseInput| i.certified_record_app_code_sha256 = "zz".repeat(32))
                as &dyn Fn(&mut ReleaseInput),
        ),
        (
            "dmg_sha256",
            &(|i: &mut ReleaseInput| i.dmg_sha256 = Some("C".repeat(64)))
                as &dyn Fn(&mut ReleaseInput),
        ),
    ] {
        let downloads = temp_downloads();
        let mut input = happy(downloads.clone());
        mutate(&mut input);
        match plan_release(&input) {
            Err(ReleaseError::InvalidSha256 { field: f, .. }) => assert_eq!(f, field),
            other => panic!("expected InvalidSha256 for {field}, got {other:?}"),
        }
        cleanup(&downloads);
    }
}

#[test]
fn every_missing_metric_is_refused_by_name() {
    let cases: [(&str, InputMutator); 11] = [
        ("open_ms", |i| i.open_ms = None),
        ("first_frame_ms", |i| i.first_frame_ms = None),
        ("memory_open_mb", |i| i.memory_open_mb = None),
        ("close10_mb", |i| i.close10_mb = None),
        ("graphics_mb", |i| i.graphics_mb = None),
        ("real_cursor_rounds", |i| i.real_cursor_rounds = None),
        ("required_real_cursor_rounds", |i| {
            i.required_real_cursor_rounds = None
        }),
        ("hidden_proof_run", |i| i.hidden_proof_run = None),
        ("dmg_sha256", |i| i.dmg_sha256 = None),
        ("binary_sha256", |i| i.binary_sha256 = None),
        ("dmg_size_bytes", |i| i.dmg_size_bytes = None),
    ];
    for (field, mutate) in cases {
        let downloads = temp_downloads();
        let mut input = happy(downloads.clone());
        mutate(&mut input);
        assert_eq!(
            plan_release(&input),
            Err(ReleaseError::MissingMetric { field }),
            "field {field}"
        );
        assert_eq!(dir_entries(&downloads), Vec::<String>::new());
        cleanup(&downloads);
    }
}

#[test]
fn invalid_metric_values_are_refused() {
    let cases: [(&str, InputMutator); 5] = [
        ("memory_open_mb", |i| i.memory_open_mb = Some(f64::NAN)),
        ("close10_mb", |i| i.close10_mb = Some(f64::INFINITY)),
        ("graphics_mb", |i| i.graphics_mb = Some(-1.0)),
        ("memory_open_mb", |i| i.memory_open_mb = Some(-0.5)),
        ("dmg_size_bytes", |i| i.dmg_size_bytes = Some(0)),
    ];
    for (field, mutate) in cases {
        let downloads = temp_downloads();
        let mut input = happy(downloads.clone());
        mutate(&mut input);
        match plan_release(&input) {
            Err(ReleaseError::InvalidMetric { field: f, .. }) => assert_eq!(f, field),
            other => panic!("expected InvalidMetric {field}, got {other:?}"),
        }
        cleanup(&downloads);
    }
}

#[test]
fn real_cursor_rounds_must_meet_the_required_count() {
    // Below the recorded requirement.
    let downloads = temp_downloads();
    let mut input = happy(downloads.clone());
    input.real_cursor_rounds = Some(9);
    match plan_release(&input) {
        Err(ReleaseError::InvalidMetric { field, .. }) => {
            assert_eq!(field, "real_cursor_rounds")
        }
        other => panic!("expected rounds refusal, got {other:?}"),
    }
    // Requirement itself below the schema-6 floor of 3.
    let mut input = happy(downloads.clone());
    input.real_cursor_rounds = Some(2);
    input.required_real_cursor_rounds = Some(2);
    match plan_release(&input) {
        Err(ReleaseError::InvalidMetric { field, .. }) => {
            assert_eq!(field, "required_real_cursor_rounds")
        }
        other => panic!("expected required-rounds refusal, got {other:?}"),
    }
    // Explicit 3-round record verifies when required is 3 (calibration check rule),
    // while the 10-round default refuses a 3-round record.
    let mut input = happy(downloads.clone());
    input.real_cursor_rounds = Some(3);
    input.required_real_cursor_rounds = Some(3);
    assert!(plan_release(&input).is_ok());
    cleanup(&downloads);
}

#[test]
fn empty_proof_run_or_date_is_refused() {
    let downloads = temp_downloads();
    let mut input = happy(downloads.clone());
    input.hidden_proof_run = Some(String::new());
    assert_eq!(
        plan_release(&input),
        Err(ReleaseError::EmptyField {
            field: "hidden_proof_run"
        })
    );
    let mut input = happy(downloads.clone());
    input.release_date = String::new();
    assert_eq!(
        plan_release(&input),
        Err(ReleaseError::EmptyField {
            field: "release_date"
        })
    );
    cleanup(&downloads);
}

#[test]
fn existing_downloads_dmg_is_never_overwritten() {
    let downloads = temp_downloads();
    let dmg = downloads.join("Glance-v1.3.5-arm64.dmg");
    fs::write(&dmg, b"user file").expect("seed dmg");
    let input = happy(downloads.clone());
    assert_eq!(
        plan_release(&input),
        Err(ReleaseError::DownloadsCollision { path: dmg.clone() })
    );
    assert_eq!(fs::read(&dmg).expect("read dmg"), b"user file");
    assert_eq!(dir_entries(&downloads), ["Glance-v1.3.5-arm64.dmg"]);
    cleanup(&downloads);
}

#[test]
fn existing_downloads_sha256_is_never_overwritten() {
    let downloads = temp_downloads();
    let sidecar = downloads.join("Glance-v1.3.5-arm64.dmg.sha256");
    fs::write(&sidecar, b"user file").expect("seed sidecar");
    let input = happy(downloads.clone());
    assert_eq!(
        plan_release(&input),
        Err(ReleaseError::DownloadsCollision { path: sidecar })
    );
    cleanup(&downloads);
}

#[test]
fn verify_downloads_target_names_both_destinations() {
    let downloads = temp_downloads();
    let (dmg, sidecar) = verify_downloads_target(&downloads, "v1.3.5").expect("empty dir ok");
    assert_eq!(dmg, downloads.join("Glance-v1.3.5-arm64.dmg"));
    assert_eq!(sidecar, downloads.join("Glance-v1.3.5-arm64.dmg.sha256"));
    // Bare version names the same destinations.
    assert_eq!(
        verify_downloads_target(&downloads, "1.3.5"),
        Ok((dmg.clone(), sidecar.clone()))
    );
    fs::write(&sidecar, b"x").expect("seed");
    assert_eq!(
        verify_downloads_target(&downloads, "v1.3.5"),
        Err(ReleaseError::DownloadsCollision { path: sidecar })
    );
    assert_eq!(
        verify_downloads_target(&downloads, "not-a-version"),
        Err(ReleaseError::InvalidVersion {
            version: "not-a-version".to_owned(),
        })
    );
    cleanup(&downloads);
}

#[test]
fn render_helpers_share_the_same_fail_closed_validation() {
    let downloads = temp_downloads();
    let input = happy(downloads.clone());
    let notes = render_release_notes(&input).expect("notes");
    assert!(notes.contains("hidden_proof_run=run-123"));
    let tag = render_tag_message(&input).expect("tag");
    assert!(tag.contains("Gate commit:"));
    let mut bad = happy(downloads.clone());
    bad.steps.away = StepStatus::Cancelled;
    assert_eq!(
        render_release_notes(&bad),
        Err(ReleaseError::PriorStepNotPassed {
            step: "away",
            status: StepStatus::Cancelled,
        })
    );
    assert!(render_tag_message(&bad).is_err());
    cleanup(&downloads);
}

#[test]
fn rune_rev_is_optional_in_the_tag_message() {
    let downloads = temp_downloads();
    let mut input = happy(downloads.clone());
    input.rune_rev = None;
    let plan = plan_release(&input).expect("no Rune rev still plans (ADR 0008: while it exists)");
    assert!(!plan.tag_message.contains("Rune rev:"));
    assert!(plan.tag_message.contains("DMG SHA-256:"));
    cleanup(&downloads);
}
