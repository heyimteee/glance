//! #167: declarative Settings scenarios as data (`tools/vsession/scenarios/settings/*.json`).
//!
//! These tests are the Linux proof for the data-scenario contract: every committed JSON
//! file loads and validates, the pure mock executor passes it on a healthy simulated
//! state machine, and each named canary/mutation fault fails on exactly the check that
//! names the broken behaviour. The Swift interpreter
//! (`tools/vsession/scenario/Sources/DataScenario.swift`) is checked structurally here
//! because Linux has no `swiftc`; the Mac compile/run is still required (see the module
//! docs in `data_scenario.rs`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use glance_gate::data_scenario::{
    MockFault, Predicate, ScenarioSpec, Step, execute_mock, load_spec_json, validate_spec,
};

const EXPECTED_FILES: [&str; 8] = [
    "activation.json",
    "close-focus.json",
    "interaction-matrix.json",
    "keys.json",
    "menu.json",
    "open.json",
    "scroll.json",
    "size.json",
];

fn settings_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/vsession/scenarios/settings")
}

fn load_committed(file: &str) -> ScenarioSpec {
    let path = settings_dir().join(file);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    load_spec_json(&text).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

fn failed_ids(spec: &ScenarioSpec, fault: MockFault) -> BTreeSet<String> {
    let run = execute_mock(spec, fault).expect("valid spec executes");
    run.checks
        .iter()
        .filter(|check| !check.ok)
        .map(|check| check.id.clone())
        .collect()
}

fn failed_set(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

/// A minimal valid user-path spec that validator tests mutate one rule at a time.
fn minimal_spec() -> ScenarioSpec {
    ScenarioSpec {
        name: "open".to_owned(),
        description: "minimal user-path fixture".to_owned(),
        settings_qa: false,
        activation_debug: None,
        tests_time_itself: false,
        required_paths: vec!["notch-hover".to_owned()],
        steps: vec![
            Step::HoverNotch,
            Step::WaitFor {
                predicate: Predicate::NotchExpanded,
                timeout_ms: 1_000,
                check_id: "hover_expands_notch".to_owned(),
            },
        ],
        app_args: Vec::new(),
        env: BTreeMap::new(),
        config: BTreeMap::new(),
    }
}

fn errors_of(spec: &ScenarioSpec) -> Vec<String> {
    validate_spec(spec).err().unwrap_or_default()
}

fn assert_rejected(spec: &ScenarioSpec, needle: &str) {
    let errors = errors_of(spec);
    assert!(
        errors.iter().any(|error| error.contains(needle)),
        "expected a rejection mentioning {needle:?}, got {errors:?}"
    );
}

#[test]
fn every_committed_file_loads_validates_and_passes_the_healthy_mock() {
    let dir = settings_dir();
    let mut found: Vec<String> = std::fs::read_dir(&dir)
        .expect("settings scenarios dir")
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            name.ends_with(".json").then_some(name)
        })
        .collect();
    found.sort();
    let expected: Vec<String> = EXPECTED_FILES
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    assert_eq!(
        found, expected,
        "exactly the 8 committed Settings scenarios"
    );

    for file in EXPECTED_FILES {
        let spec = load_committed(file);
        assert_eq!(
            validate_spec(&spec),
            Ok(()),
            "{file} must validate: {:?}",
            errors_of(&spec)
        );
        let run = execute_mock(&spec, MockFault::Healthy).expect("healthy execution");
        assert!(!run.checks.is_empty(), "{file} produced no checks");
        let failed = failed_set(
            &run.checks
                .iter()
                .filter(|check| !check.ok)
                .map(|check| check.id.as_str())
                .collect::<Vec<_>>(),
        );
        assert_eq!(failed, failed_set(&[]), "{file} healthy mock must pass");
        for required in &spec.required_paths {
            assert!(
                run.exercised_paths.contains(required),
                "{file} required path {required} not exercised by its steps"
            );
        }
    }
}

#[test]
fn settings_qa_true_is_rejected_on_a_user_path_scenario() {
    let mut spec = minimal_spec();
    spec.settings_qa = true;
    assert_rejected(&spec, "settings_qa");
}

#[test]
fn activation_debug_immediate_without_the_activation_contract_is_rejected() {
    // --no-settings-qa combined with --activation-debug immediate (main.swift guard).
    let mut spec = minimal_spec();
    spec.activation_debug = Some("immediate".to_owned());
    assert_rejected(&spec, "activation_debug");

    // The activation contract is exactly: name `activation`, settings_qa true,
    // activation_debug immediate. The same debug value on a QA run of a
    // differently-named scenario is still a contradiction.
    let mut spec = minimal_spec();
    spec.name = "open".to_owned();
    spec.settings_qa = true;
    spec.activation_debug = Some("immediate".to_owned());
    assert_rejected(&spec, "activation_debug");

    // Any other activation_debug value is unsupported by the schema.
    let mut spec = minimal_spec();
    spec.activation_debug = Some("whenever".to_owned());
    assert_rejected(&spec, "activation_debug");
}

#[test]
fn the_activation_contract_itself_is_valid() {
    let mut spec = minimal_spec();
    spec.name = "activation".to_owned();
    spec.settings_qa = true;
    spec.activation_debug = Some("immediate".to_owned());
    spec.required_paths = vec!["notch-hover".to_owned(), "activation-request".to_owned()];
    spec.steps.push(Step::WaitFor {
        predicate: Predicate::AppActive,
        timeout_ms: 2_500,
        check_id: "settings_activation_grants_active".to_owned(),
    });
    assert_eq!(validate_spec(&spec), Ok(()), "{:?}", errors_of(&spec));
}

#[test]
fn timed_wait_requires_a_real_time_test_reason() {
    let timed = |ms: u32, reason: &str| Step::TimedWait {
        ms,
        reason: reason.to_owned(),
    };
    let with_step = |step: Step, tests_time_itself: bool| {
        let mut spec = minimal_spec();
        spec.tests_time_itself = tests_time_itself;
        spec.steps = vec![Step::HoverNotch, step];
        spec
    };

    assert_rejected(&with_step(timed(100, ""), false), "TimedWait");
    assert_rejected(
        &with_step(timed(100, "let the animation finish"), false),
        "TimedWait",
    );
    assert_rejected(&with_step(timed(100, ""), true), "TimedWait");
    assert_rejected(&with_step(timed(0, "fallback fires"), true), "timeout");
    assert_rejected(&with_step(timed(30_001, "fallback fires"), true), "timeout");

    let valid = with_step(
        timed(
            300,
            "tests that the 300 ms activation fallback fires after menu tracking",
        ),
        true,
    );
    assert_eq!(validate_spec(&valid), Ok(()), "{:?}", errors_of(&valid));
    assert!(
        execute_mock(&valid, MockFault::Healthy)
            .expect("a TimedWait with a time-test reason executes")
            .checks
            .iter()
            .all(|check| check.ok)
    );
}

#[test]
fn timeouts_must_be_in_the_open_closed_range() {
    for (timeout_ms, valid) in [(0_u32, false), (1, true), (30_000, true), (30_001, false)] {
        let mut spec = minimal_spec();
        spec.steps = vec![Step::WaitFor {
            predicate: Predicate::NotchExpanded,
            timeout_ms,
            check_id: "hover_expands_notch".to_owned(),
        }];
        spec.required_paths = vec!["notch-hover".to_owned()];
        // WaitFor alone does not exercise notch-hover; add the hover action whose
        // WaitFor this is, keeping the required path exercised in every case.
        spec.steps.insert(0, Step::HoverNotch);
        if valid {
            assert_eq!(validate_spec(&spec), Ok(()), "timeout {timeout_ms}");
        } else {
            assert_rejected(&spec, "timeout");
        }
    }
}

#[test]
fn duplicate_and_empty_check_ids_are_rejected() {
    let mut spec = minimal_spec();
    spec.steps.push(Step::Assert {
        check_id: "hover_expands_notch".to_owned(),
        predicate: Predicate::NotchExpanded,
    });
    assert_rejected(&spec, "duplicate check_id");

    let mut spec = minimal_spec();
    spec.steps.push(Step::CheckUnroutable {
        check_id: "hover_expands_notch".to_owned(),
    });
    assert_rejected(&spec, "duplicate check_id");

    let mut spec = minimal_spec();
    spec.steps[1] = Step::WaitFor {
        predicate: Predicate::NotchExpanded,
        timeout_ms: 1_000,
        check_id: "  ".to_owned(),
    };
    assert_rejected(&spec, "check_id");
}

#[test]
fn unexercised_and_unknown_required_paths_are_rejected() {
    let mut spec = minimal_spec();
    spec.required_paths = vec!["keyboard".to_owned()];
    assert_rejected(&spec, "keyboard");

    let mut spec = minimal_spec();
    spec.required_paths = vec!["not-a-real-path".to_owned()];
    assert_rejected(&spec, "not-a-real-path");

    let mut spec = minimal_spec();
    spec.required_paths = vec!["notch-hover".to_owned(), "notch-hover".to_owned()];
    assert_rejected(&spec, "duplicate");
}

#[test]
fn empty_name_and_empty_steps_are_rejected() {
    let mut spec = minimal_spec();
    spec.name = "  ".to_owned();
    assert_rejected(&spec, "name");

    let mut spec = minimal_spec();
    spec.steps = Vec::new();
    assert_rejected(&spec, "steps");
}

#[test]
fn unknown_json_fields_are_rejected_by_the_typed_schema() {
    let extra_top = r#"{
      "name": "open", "description": "x", "settings_qa": false,
      "activation_debug": null, "tests_time_itself": false,
      "required_paths": ["notch-hover"], "surprise": true,
      "steps": [{"kind": "hover-notch"}]
    }"#;
    assert!(
        load_spec_json(extra_top).is_err(),
        "unknown top-level field"
    );

    let extra_step = r#"{
      "name": "open", "description": "x", "settings_qa": false,
      "activation_debug": null, "tests_time_itself": false,
      "required_paths": ["notch-hover"],
      "steps": [{"kind": "hover-notch", "sleep_ms": 500}]
    }"#;
    assert!(
        load_spec_json(extra_step).is_err(),
        "unknown step field (a sleep in disguise)"
    );

    let extra_predicate = r#"{
      "name": "open", "description": "x", "settings_qa": false,
      "activation_debug": null, "tests_time_itself": false,
      "required_paths": ["notch-hover"],
      "steps": [{"kind": "assert", "check_id": "x",
                 "predicate": {"kind": "notch-expanded", "after_ms": 10}}]
    }"#;
    assert!(
        load_spec_json(extra_predicate).is_err(),
        "unknown predicate field"
    );
}

#[test]
fn the_mock_executor_refuses_an_invalid_spec() {
    let mut spec = minimal_spec();
    spec.settings_qa = true;
    assert!(
        execute_mock(&spec, MockFault::Healthy).is_err(),
        "an invalid spec must never execute as a pass"
    );
}

#[test]
fn exercised_paths_follow_the_real_harness_actions() {
    let mut spec = minimal_spec();
    spec.required_paths = Vec::new();
    spec.steps = vec![
        Step::HoverNotch,
        Step::ClickGear,
        Step::OpenStatusMenu,
        Step::ClickToggle,
        Step::ClickSidebarRow { row: 1 },
        Step::ClickSettingsBody,
        Step::Key {
            code: 48,
            flags: Vec::new(),
        },
        Step::Activate,
        Step::ScrollSettings { dy: -20 },
    ];
    let exercised: BTreeSet<String> = glance_gate::data_scenario::exercised_paths(&spec)
        .iter()
        .cloned()
        .collect();
    assert_eq!(
        exercised,
        failed_set(&[
            "activation-request",
            "keyboard",
            "notch-gear-click",
            "notch-hover",
            "routed-menu-item-click",
            "routed-settings-click",
            "settings-scroll",
            "status-item-press",
        ])
    );
}

// --- Canary / mutation faults: each fails on exactly its named check set. ---

#[test]
fn non_key_open_taking_the_keyboard_fails_exactly_the_non_key_check() {
    // 914edea-like: opening Settings while inactive must not activate or take key.
    let spec = load_committed("open.json");
    assert_eq!(
        failed_ids(&spec, MockFault::NonKeyOpenTakesKeyboard),
        failed_set(&["settings_open_stays_non_key"])
    );
}

#[test]
fn a_swallowed_toggle_click_fails_exactly_the_toggle_check() {
    // Pre076-like: the routed toggle click never reaches Settings.
    let spec = load_committed("open.json");
    assert_eq!(
        failed_ids(&spec, MockFault::ToggleClickSwallowed),
        failed_set(&["toggle_click_persisted"])
    );
    let matrix = load_committed("interaction-matrix.json");
    assert_eq!(
        failed_ids(&matrix, MockFault::ToggleClickSwallowed),
        failed_set(&["toggle_click_persisted"])
    );
}

#[test]
fn a_swallowed_scroll_fails_exactly_the_page_scroll_check() {
    let spec = load_committed("scroll.json");
    assert_eq!(
        failed_ids(&spec, MockFault::ScrollSwallowed),
        failed_set(&["page_scroll_moves_page"])
    );
}

#[test]
fn close_requesting_activation_fails_exactly_the_reg195_check() {
    let spec = load_committed("close-focus.json");
    assert_eq!(
        failed_ids(&spec, MockFault::CloseRequestsActivation),
        failed_set(&["close_requests_no_activation"])
    );
}

#[test]
fn a_sidebar_hover_that_never_arrives_fails_exactly_the_hover_check() {
    // Canary027-like: hover behind another app never changes the sidebar row.
    let spec = load_committed("interaction-matrix.json");
    assert_eq!(
        failed_ids(&spec, MockFault::SidebarHoverSwallowed),
        failed_set(&["sidebar_hover_changes"])
    );
}

#[test]
fn a_resize_that_is_not_persisted_fails_exactly_the_reopen_check() {
    let spec = load_committed("size.json");
    assert_eq!(
        failed_ids(&spec, MockFault::SizeNotPersisted),
        failed_set(&["user_size_survives_reopen"])
    );
}

#[test]
fn a_wrong_default_size_fails_exactly_the_default_check() {
    let spec = load_committed("size.json");
    assert_eq!(
        failed_ids(&spec, MockFault::DefaultSizeWrong),
        failed_set(&["default_size_is_720x620"])
    );
}

#[test]
fn a_status_menu_that_never_opens_settings_fails_exactly_the_menu_check() {
    let spec = load_committed("menu.json");
    assert_eq!(
        failed_ids(&spec, MockFault::StatusMenuFails),
        failed_set(&["menu_settings_is_key"])
    );
}

#[test]
fn an_inactive_keystroke_consumed_by_glance_fails_exactly_its_check() {
    // REG-T155: while another app owns the keyboard the keystroke must be dropped.
    let spec = load_committed("keys.json");
    assert_eq!(
        failed_ids(&spec, MockFault::InactiveKeystrokeConsumed),
        failed_set(&["inactive_keystroke_not_consumed"])
    );
}

#[test]
fn keying_before_the_page_changes_fails_exactly_the_page_first_check() {
    let spec = load_committed("keys.json");
    assert_eq!(
        failed_ids(&spec, MockFault::FirstClickKeysBeforePage),
        failed_set(&["first_click_changes_page_before_key"])
    );
}

#[test]
fn tab_not_moving_focus_fails_exactly_the_tab_check() {
    let spec = load_committed("keys.json");
    assert_eq!(
        failed_ids(&spec, MockFault::TabDoesNotMoveFocus),
        failed_set(&["tab_after_handover_moves_focus"])
    );
}

#[test]
fn activation_never_granting_fails_exactly_the_activation_checks() {
    let spec = load_committed("activation.json");
    assert_eq!(
        failed_ids(&spec, MockFault::ActivationNeverGrants),
        failed_set(&["settings_activation_grants_active", "settings_becomes_key"])
    );
}

#[test]
fn a_blank_capture_fails_exactly_the_capture_check() {
    let spec = load_committed("open.json");
    assert_eq!(
        failed_ids(&spec, MockFault::CaptureBlank),
        failed_set(&["hidden_settings_captured"])
    );
}

#[test]
fn regions_never_expanding_fails_exactly_the_regions_check() {
    let spec = load_committed("open.json");
    assert_eq!(
        failed_ids(&spec, MockFault::RegionsNotReady),
        failed_set(&["expanded_regions_ready"])
    );
}

#[test]
fn a_routable_hidden_window_fails_exactly_the_unroutable_check() {
    let spec = load_committed("interaction-matrix.json");
    assert_eq!(
        failed_ids(&spec, MockFault::UnroutableLeak),
        failed_set(&["settings_unroutable"])
    );
}

#[test]
fn a_window_at_or_above_wallpaper_fails_exactly_the_below_wallpaper_check() {
    let spec = load_committed("interaction-matrix.json");
    assert_eq!(
        failed_ids(&spec, MockFault::AboveWallpaper),
        failed_set(&["settings_below_wallpaper"])
    );
}

#[test]
fn settings_that_never_close_fail_exactly_the_close_check() {
    let spec = load_committed("close-focus.json");
    assert_eq!(
        failed_ids(&spec, MockFault::SettingsCloseFails),
        failed_set(&["settings_esc_closes"])
    );
}

#[test]
fn a_dead_notch_hover_still_fails_its_named_setup_check_first() {
    // A dead hover is a cascade (nothing downstream can open), so this asserts the
    // named setup check is the first failure rather than a single-check canary.
    let spec = load_committed("open.json");
    let run = execute_mock(&spec, MockFault::NotchHoverFails).expect("executes");
    let first_failed = run
        .checks
        .iter()
        .find(|check| !check.ok)
        .map(|check| check.id.as_str());
    assert_eq!(first_failed, Some("hover_expands_notch"));
}

#[test]
fn the_swift_interpreter_names_every_step_and_predicate_kind() {
    let swift_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/vsession/scenario/Sources/DataScenario.swift");
    let swift = std::fs::read_to_string(&swift_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", swift_path.display()));
    assert!(
        swift
            .contains("func runDataScenario(atPath path: String, runner: VSRunner) throws -> Bool"),
        "the Swift entry point keeps the dispatched signature"
    );
    // Every kind the Rust schema can decode must have a Swift case with the identical
    // JSON string, or the interpreter would silently skip a step on the Mac.
    for kind in [
        "\"resign\"",
        "\"activate\"",
        "\"hover-notch\"",
        "\"click-gear\"",
        "\"open-status-menu\"",
        "\"click-toggle\"",
        "\"click-sidebar-row\"",
        "\"click-settings-body\"",
        "\"hover-sidebar-row\"",
        "\"key\"",
        "\"scroll-settings\"",
        "\"resize-settings\"",
        "\"close-settings\"",
        "\"capture-settings\"",
        "\"check-unroutable\"",
        "\"check-below-wallpaper\"",
        "\"wait-for\"",
        "\"timed-wait\"",
        "\"assert\"",
        "\"app-inactive\"",
        "\"app-active\"",
        "\"notch-expanded\"",
        "\"notch-collapsed\"",
        "\"expanded-regions-ready\"",
        "\"settings-open\"",
        "\"settings-closed\"",
        "\"settings-non-key\"",
        "\"settings-key\"",
        "\"toggle-changed\"",
        "\"sidebar-hover-changed\"",
        "\"first-responder-is\"",
        "\"first-responder-moved\"",
        "\"page-scroll-moved\"",
        "\"page-scroll-unchanged\"",
        "\"page-at-top\"",
        "\"settings-size-matches\"",
        "\"no-activation-requests\"",
        "\"capture-has-content\"",
        "\"unroutable\"",
        "\"below-wallpaper\"",
        "\"inactive-keystroke-dropped\"",
        "\"first-click-page-before-key\"",
        "\"park-pointer\"",
        "\"hover-edge\"",
        "\"private-paste\"",
        "\"hotkey-paste\"",
        "\"capture-notch\"",
        "\"check-hotkey-active\"",
        "\"hotkey-registered\"",
        "\"hotkey-released\"",
        "\"shelf-text-staged\"",
        "\"notch-capture-has-content\"",
        "\"compact-time-row-present\"",
        "\"occlusion-override-applied\"",
    ] {
        assert!(
            swift.contains(kind),
            "DataScenario.swift must handle {kind}"
        );
    }
    // Real VSRunner helpers from this tree (#175), not invented signatures.
    for helper in [
        "ensureInactiveForUserOpen",
        "verifyNonKeySettingsOpen",
        "activateForHiddenRoute",
        "clickSettingsBodyToKey",
        "openSettingsViaStatusMenu",
        "scrollSettingsPage",
        "settingsWindowFrame",
        "captureHasContent",
        "privatePaste",
        "hotkeyPaste",
        "hotkeyActiveCount",
        "shelfTextStaged",
        "captureSettledNotch",
        "driver.move",
        "occlusion_override",
        "COMPACT_TIME_PROBE",
    ] {
        assert!(
            swift.contains(helper),
            "DataScenario.swift must use {helper}"
        );
    }
}

// --- #168: Notch scenarios as data (tools/vsession/scenarios/notch/*.json). ---

const EXPECTED_NOTCH_FILES: [&str; 5] = [
    "compact-time.json",
    "hidden-consistency.json",
    "hover.json",
    "shelf-hotkey.json",
    "wake.json",
];

fn notch_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/vsession/scenarios/notch")
}

fn load_notch_committed(file: &str) -> ScenarioSpec {
    let path = notch_dir().join(file);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    load_spec_json(&text).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

#[test]
fn every_committed_notch_file_loads_validates_and_passes_the_healthy_mock() {
    let dir = notch_dir();
    let found: Vec<String> = std::fs::read_dir(&dir)
        .expect("notch scenarios dir")
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            name.ends_with(".json").then_some(name)
        })
        .collect::<Vec<_>>()
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let expected: Vec<String> = EXPECTED_NOTCH_FILES
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    assert_eq!(found, expected, "exactly the 5 committed Notch scenarios");

    for file in EXPECTED_NOTCH_FILES {
        let spec = load_notch_committed(file);
        assert_eq!(
            validate_spec(&spec),
            Ok(()),
            "{file} must validate: {:?}",
            errors_of(&spec)
        );
        let run = execute_mock(&spec, MockFault::Healthy).expect("healthy execution");
        assert!(!run.checks.is_empty(), "{file} produced no checks");
        assert_eq!(run.failed_ids(), Vec::<&str>::new(), "{file} healthy mock");
        for required in &spec.required_paths {
            assert!(
                run.exercised_paths.contains(required),
                "{file} required path {required} not exercised by its steps"
            );
        }
    }
}

#[test]
fn notch_actions_map_to_the_real_harness_paths() {
    let mut spec = minimal_spec();
    spec.required_paths = Vec::new();
    spec.steps = vec![
        Step::HoverEdge { x: 900, y: 8 },
        Step::ParkPointer,
        Step::PrivatePaste {
            text: "hidden-shelf-probe-168".to_owned(),
        },
        Step::HotkeyPaste,
        Step::CaptureNotch {
            label: "expanded".to_owned(),
        },
        Step::CheckHotkeyActive {
            expected: true,
            check_id: "hotkey_active_when_expanded".to_owned(),
        },
    ];
    let exercised: BTreeSet<String> = glance_gate::data_scenario::exercised_paths(&spec)
        .iter()
        .cloned()
        .collect();
    assert_eq!(
        exercised,
        failed_set(&["notch-hover", "shelf-paste-hotkey"]),
        "HoverEdge is a notch hover; HotkeyPaste records shelf-paste-hotkey; the rest record no harness path"
    );
}

#[test]
fn notch_step_fields_are_validated_strictly() {
    // Empty private-paste text stages nothing; it must be rejected, not executed.
    let mut spec = minimal_spec();
    spec.steps.push(Step::PrivatePaste {
        text: "  ".to_owned(),
    });
    assert_rejected(&spec, "private-paste");

    // A capture label becomes a directory component in Swift; traversal is rejected.
    for label in ["", "a/b", "..", ".", "a b"] {
        let mut spec = minimal_spec();
        spec.steps.push(Step::CaptureNotch {
            label: label.to_owned(),
        });
        assert_rejected(&spec, "capture-notch");
    }

    // An empty ShelfTextStaged text can never be a real staged item.
    let mut spec = minimal_spec();
    spec.steps.push(Step::Assert {
        check_id: "shelf_cmd_v_stages_private_item".to_owned(),
        predicate: Predicate::ShelfTextStaged {
            text: String::new(),
        },
    });
    assert_rejected(&spec, "shelf-text-staged");

    // CheckHotkeyActive carries a check id, so duplicates are rejected too.
    let mut spec = minimal_spec();
    spec.steps.push(Step::CheckHotkeyActive {
        expected: true,
        check_id: "hover_expands_notch".to_owned(),
    });
    assert_rejected(&spec, "duplicate check_id");
}

#[test]
fn unknown_fields_on_notch_kinds_are_rejected_by_the_typed_schema() {
    let extra_park = r#"{
      "name": "hover", "description": "x", "settings_qa": false,
      "activation_debug": null, "tests_time_itself": false,
      "required_paths": [],
      "steps": [{"kind": "park-pointer", "sleep_ms": 500}]
    }"#;
    assert!(
        load_spec_json(extra_park).is_err(),
        "sleep in disguise on park-pointer"
    );

    let extra_predicate = r#"{
      "name": "shelf-hotkey", "description": "x", "settings_qa": false,
      "activation_debug": null, "tests_time_itself": false,
      "required_paths": [],
      "steps": [{"kind": "assert", "check_id": "x",
                 "predicate": {"kind": "shelf-text-staged", "text": "t", "after_ms": 10}}]
    }"#;
    assert!(
        load_spec_json(extra_predicate).is_err(),
        "unknown shelf-text-staged field"
    );

    let missing_expected = r#"{
      "name": "shelf-hotkey", "description": "x", "settings_qa": false,
      "activation_debug": null, "tests_time_itself": false,
      "required_paths": [],
      "steps": [{"kind": "check-hotkey-active", "check_id": "x"}]
    }"#;
    assert!(
        load_spec_json(missing_expected).is_err(),
        "check-hotkey-active requires expected"
    );
}

#[test]
fn occlusion_override_off_fails_exactly_the_reg157_named_checks() {
    // GLANCE_VOCCLUSION=0: the cold hover expands the frame but the regions stay
    // compact, the override never applies, and the gear stays dead (REG-157).
    let spec = load_notch_committed("wake.json");
    assert_eq!(
        failed_ids(&spec, MockFault::OcclusionOverrideOff),
        failed_set(&[
            "rune_regions_expanded_after_wake",
            "occlusion_override_applied",
            "gear_opens_settings_right_after_wake",
        ])
    );
}

#[test]
fn a_hotkey_that_never_registers_fails_exactly_its_named_checks() {
    // GLANCE_VHOTKEY=0: no registration, so the Cmd+V never stages the shelf item.
    let spec = load_notch_committed("shelf-hotkey.json");
    assert_eq!(
        failed_ids(&spec, MockFault::HotkeyNeverRegisters),
        failed_set(&[
            "hotkey_registered_when_expanded",
            "hotkey_active_when_expanded",
            "shelf_cmd_v_stages_private_item",
        ])
    );
}

#[test]
fn a_swallowed_hotkey_paste_fails_exactly_the_shelf_check() {
    let spec = load_notch_committed("shelf-hotkey.json");
    assert_eq!(
        failed_ids(&spec, MockFault::HotkeyPasteSwallowed),
        failed_set(&["shelf_cmd_v_stages_private_item"])
    );
}

#[test]
fn a_leaked_hotkey_registration_fails_exactly_the_release_checks() {
    // GLANCE_VHOTKEYLEAK=1 (REG-047): parking the pointer never releases it.
    let spec = load_notch_committed("shelf-hotkey.json");
    assert_eq!(
        failed_ids(&spec, MockFault::HotkeyLeak),
        failed_set(&["hotkey_released_after_reset", "hotkey_inactive_after_reset",])
    );
}

#[test]
fn hidden_leaks_fail_every_hidden_band_check_and_nothing_else() {
    let spec = load_notch_committed("hidden-consistency.json");
    assert_eq!(
        failed_ids(&spec, MockFault::UnroutableLeak),
        failed_set(&[
            "dormant_notch_unroutable",
            "expanded_notch_unroutable",
            "collapsed_notch_unroutable",
        ])
    );
    assert_eq!(
        failed_ids(&spec, MockFault::AboveWallpaper),
        failed_set(&[
            "dormant_notch_below_wallpaper",
            "expanded_notch_below_wallpaper",
            "collapsed_notch_below_wallpaper",
        ])
    );
}

#[test]
fn a_blank_notch_capture_fails_exactly_the_capture_checks() {
    let spec = load_notch_committed("hover.json");
    assert_eq!(
        failed_ids(&spec, MockFault::NotchCaptureBlank),
        failed_set(&[
            "hidden_notch_expanded_captured",
            "hidden_notch_collapsed_captured",
        ])
    );
}

#[test]
fn a_missing_compact_time_row_fails_exactly_the_compact_checks() {
    let spec = load_notch_committed("compact-time.json");
    assert_eq!(
        failed_ids(&spec, MockFault::CompactTimeRowMissing),
        failed_set(&[
            "compact_time_row_present",
            "compact_time_row_present_confirmed",
        ])
    );
}

#[test]
fn launch_env_and_args_are_strict_and_default_empty() {
    // No launch contract: empty by default, as every pre-existing spec is.
    let spec = minimal_spec();
    assert!(spec.app_args.is_empty(), "app_args defaults empty");
    assert!(spec.env.is_empty(), "env defaults empty");
    assert_eq!(validate_spec(&spec), Ok(()), "{:?}", errors_of(&spec));

    // The compact-time probe contract validates.
    let mut spec = minimal_spec();
    spec.app_args = vec!["--glance-harness=compact-time".to_owned()];
    spec.env
        .insert("GLANCE_COMPACT_TIME_PROBE".to_owned(), "1".to_owned());
    spec.env.insert(
        "GLANCE_MEDIAREMOTE_ADAPTER_DIR".to_owned(),
        "{tmp}/adapter".to_owned(),
    );
    assert_eq!(validate_spec(&spec), Ok(()), "{:?}", errors_of(&spec));

    // An empty or NUL-bearing launch arg can never be passed verbatim.
    for bad in ["", "a\0b"] {
        let mut spec = minimal_spec();
        spec.app_args = vec![bad.to_owned()];
        assert_rejected(&spec, "app_args");
    }

    // Env keys the harness owns (VSSession.swift `safetyReserved`) are
    // rejected, not silently dropped by startSession.
    for key in [
        "HOME",
        "DYLD_INSERT_LIBRARIES",
        "GLANCE_VHIDDEN",
        "GLANCE_VTRACK",
    ] {
        let mut spec = minimal_spec();
        spec.env.insert(key.to_owned(), "x".to_owned());
        assert_rejected(&spec, "env");
    }
    // Keys startSession would drop (not GLANCE_* / RUNE_OVERLAY_TRACE_INPUT).
    for key in ["PATH", "EDITOR"] {
        let mut spec = minimal_spec();
        spec.env.insert(key.to_owned(), "x".to_owned());
        assert_rejected(&spec, "env");
    }
    // Malformed keys and empty/NUL values are rejected.
    for (key, value) in [
        ("GLANCE-BAD", "x"),
        ("1GLANCE", "x"),
        ("GLANCE_EMPTY", ""),
        ("GLANCE_NUL", "a\0b"),
    ] {
        let mut spec = minimal_spec();
        spec.env.insert(key.to_owned(), value.to_owned());
        assert_rejected(&spec, "env");
    }
}

#[test]
fn the_compact_time_contract_itself_is_valid_and_narrow() {
    // scripts/vsession-compact-time-hidden.sh launches via vsessionctl
    // with its defaults: settings QA on and --activation-debug
    // immediate. The compact-time spec mirrors that exact launch shape;
    // no other name may combine settings_qa with immediate.
    let mut spec = minimal_spec();
    spec.name = "compact-time".to_owned();
    spec.settings_qa = true;
    spec.activation_debug = Some("immediate".to_owned());
    spec.required_paths = Vec::new();
    spec.steps = vec![
        Step::ParkPointer,
        Step::WaitFor {
            predicate: Predicate::CompactTimeRowPresent,
            timeout_ms: 30_000,
            check_id: "compact_time_row_present".to_owned(),
        },
    ];
    assert_eq!(validate_spec(&spec), Ok(()), "{:?}", errors_of(&spec));

    // Same debug value without the QA half of the contract is rejected,
    // as is immediate on any other name with QA on.
    let mut spec = minimal_spec();
    spec.name = "compact-time".to_owned();
    spec.activation_debug = Some("immediate".to_owned());
    assert_rejected(&spec, "activation_debug");

    let mut spec = minimal_spec();
    spec.name = "hover".to_owned();
    spec.settings_qa = true;
    spec.activation_debug = Some("immediate".to_owned());
    assert_rejected(&spec, "activation_debug");
}

#[test]
fn launch_config_is_strict_and_default_empty() {
    // config.toml lines are written verbatim by startSession
    // (`key = value`), so keys must be TOML bare keys and values must
    // be single-line; anything else would inject extra config lines.
    let spec = minimal_spec();
    assert!(spec.config.is_empty(), "config defaults empty");
    assert_eq!(validate_spec(&spec), Ok(()), "{:?}", errors_of(&spec));

    let mut spec = minimal_spec();
    spec.config
        .insert("fullscreen_auto_hide".to_owned(), "\"never\"".to_owned());
    assert_eq!(validate_spec(&spec), Ok(()), "{:?}", errors_of(&spec));

    for (key, value) in [
        ("bad key", "1"),
        ("bad.key", "1"),
        ("", "1"),
        ("ok_key", ""),
        ("ok_key", "a\nb"),
        ("ok_key", "a\rb"),
        ("ok_key", "a\0b"),
    ] {
        let mut spec = minimal_spec();
        spec.config.insert(key.to_owned(), value.to_owned());
        assert_rejected(&spec, "config");
    }
}

#[test]
fn the_scroll_contract_itself_is_valid_and_narrow() {
    // Swift's scenarioSettingsScroll runs in the default QA session
    // (window bottom-left at x=0); the data scroll spec mirrors that
    // exact launch shape (settings_qa=true, no activation debug) so
    // the wheel point and window placement match the proven canary.
    let mut spec = minimal_spec();
    spec.name = "scroll".to_owned();
    spec.settings_qa = true;
    assert_eq!(validate_spec(&spec), Ok(()), "{:?}", errors_of(&spec));

    // scroll + immediate is not a contract (immediate stays
    // activation/compact-time only).
    let mut spec = minimal_spec();
    spec.name = "scroll".to_owned();
    spec.settings_qa = true;
    spec.activation_debug = Some("immediate".to_owned());
    assert_rejected(&spec, "activation_debug");

    // The committed spec declares the QA launch shape.
    let committed = load_committed("scroll.json");
    assert!(committed.settings_qa, "scroll mirrors Swift QA placement");
    assert_eq!(committed.activation_debug, None);
    assert_eq!(
        validate_spec(&committed),
        Ok(()),
        "{:?}",
        errors_of(&committed)
    );

    // Swift mirror names the same narrow pairing.
    let swift_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/vsession/scenario/Sources/DataScenario.swift");
    let swift = std::fs::read_to_string(&swift_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", swift_path.display()));
    assert!(
        swift.contains("spec.name == \"scroll\""),
        "DataScenario.swift must mirror the scroll contract"
    );
}

#[test]
fn compact_time_spec_declares_the_probe_launch_contract() {
    // scripts/vsession-compact-time-hidden.sh launches with
    // --arg --glance-harness=compact-time plus GLANCE_COMPACT_TIME_PROBE,
    // the synthetic-adapter dir and the advance/out paths; the data spec
    // must declare the identical contract ({tmp} is expanded per run).
    let spec = load_notch_committed("compact-time.json");
    // The script's launch shape: vsessionctl defaults (settings QA on)
    // plus --activation-debug immediate.
    assert!(
        spec.settings_qa,
        "compact-time mirrors the script's QA-on launch"
    );
    assert_eq!(spec.activation_debug.as_deref(), Some("immediate"));
    // The isolated test session opts out of fullscreen auto-hide: with
    // a fullscreen app on the active display the product correctly
    // suppresses the automatic pill (machine.rs
    // should_show_compact_pill), which would make the probe's compact
    // captures impossible for environment reasons unrelated to the
    // time row under test. Written as raw TOML (quoted string).
    assert_eq!(
        spec.config.get("fullscreen_auto_hide").map(String::as_str),
        Some("\"never\"")
    );
    assert_eq!(spec.app_args, vec!["--glance-harness=compact-time"]);
    assert_eq!(
        spec.env
            .get("GLANCE_COMPACT_TIME_PROBE")
            .map(String::as_str),
        Some("1")
    );
    for key in [
        "GLANCE_MEDIAREMOTE_ADAPTER_DIR",
        "GLANCE_COMPACT_TIME_ADVANCE",
        "GLANCE_COMPACT_TIME_OUT",
    ] {
        let value = spec
            .env
            .get(key)
            .unwrap_or_else(|| panic!("compact-time env must declare {key}"));
        assert!(
            value.contains("{tmp}"),
            "{key} must expand under the per-run temp root, got {value:?}"
        );
    }
    assert_eq!(validate_spec(&spec), Ok(()), "{:?}", errors_of(&spec));
}

#[test]
fn data_interpreter_selects_the_page_shell_by_window_local_x() {
    // VSRunner.settingsPageShell() filters scroll-state entries by SCREEN
    // x > 240 (Scenarios.swift), which only separates sidebar from page
    // when Settings sits at the QA bottom-left (window x ~= 0). Data
    // scenarios run the user path (window centred, x ~= 396), where the
    // sidebar shell also passes > 240 and is walked first — the page
    // predicates then read the sidebar (max_y == 0) and can never move.
    // The interpreter must select by window-local x instead.
    let data_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/vsession/scenario/Sources/DataScenario.swift");
    let swift = std::fs::read_to_string(&data_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", data_path.display()));
    assert!(
        swift.contains("func dataPageShell()"),
        "DataScenario.swift must select the page shell itself, window-locally"
    );
    assert!(
        swift.contains("frameX + 240"),
        "page-shell selection must offset the screen-x filter by the window frame x"
    );
    for helper in ["runner.settingsPageShell()", "runner.settingsPageScroll()"] {
        assert!(
            !swift.contains(helper),
            "page predicates must not use {helper} (screen-x filter assumes QA placement)"
        );
    }
}

#[test]
fn data_interpreter_wheels_at_the_swift_relative_point_after_overflow_ready() {
    // Round-3 centre-of-shell point still failed on the Mac: at the
    // shell centre the wheel hits page controls (the hit view), which
    // consume the wheel without scrolling the page. Swift's proven
    // point is relative (250 from window left, 181 from window top)
    // over the page margin/header area. The interpreter must use that
    // Swift-relative point (now that the predicate reads the correct
    // window-local shell) and wait until the shell actually overflows
    // (max_y > 0) before posting, mirroring Swift's shell-ready wait.
    let data_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/vsession/scenario/Sources/DataScenario.swift");
    let swift = std::fs::read_to_string(&data_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", data_path.display()));
    assert!(
        !swift.contains("sx + sw / 2"),
        "scroll-settings must not wheel at the shell centre (controls swallow the wheel)"
    );
    assert!(
        swift.contains("top + 181"),
        "scroll-settings must wheel at the Swift-relative point (top + 181)"
    );
    assert!(
        swift.contains("self.dataPageScroll() != nil"),
        "scroll-settings must wait for page overflow before posting the wheel"
    );
}

#[test]
fn swift_main_wires_spec_launch_env_and_args_into_start_session() {
    let main_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/vsession/scenario/Sources/main.swift");
    let main_swift = std::fs::read_to_string(&main_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", main_path.display()));
    for needle in [
        "appArgs",
        "prepareDataLaunchEnv",
        "GLANCE_MEDIAREMOTE_ADAPTER_DIR",
        "mediaremote-adapter.pl",
        "{tmp}",
    ] {
        assert!(
            main_swift.contains(needle),
            "main.swift must wire {needle} for data-scenario launches"
        );
    }
    let data_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/vsession/scenario/Sources/DataScenario.swift");
    let data_swift = std::fs::read_to_string(&data_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", data_path.display()));
    for needle in ["\"app_args\"", "\"env\"", "appArgs"] {
        assert!(
            data_swift.contains(needle),
            "DataScenario.swift must decode {needle} identically to Rust"
        );
    }
}
