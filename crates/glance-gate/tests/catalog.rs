mod support;

use std::collections::BTreeMap;

use glance_gate::catalog::hidden_gate;
use glance_gate::plan::{HostOs, Mode, Request, plan};
use glance_gate::preflight::PreflightSpec;
use glance_gate::stage::{Action, AppRole, Input, Phase, ScenarioExpectation, Tier};
use serde::Deserialize;

use support::host;

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct Fixture {
    schema: u32,
    preflight: Vec<String>,
    stages: Vec<Entry>,
}

#[derive(Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
struct Entry {
    id: String,
    kind: String,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    scenario: Option<String>,
    #[serde(default)]
    app: Option<String>,
    #[serde(default)]
    id_arg: Option<String>,
    #[serde(default)]
    expect_fail: Vec<String>,
    #[serde(default)]
    activation_debug: bool,
    #[serde(default)]
    app_env: BTreeMap<String, String>,
    #[serde(default = "one")]
    repeats: u32,
    #[serde(default)]
    evidence_only: bool,
}

fn one() -> u32 {
    1
}

fn fixture() -> Fixture {
    serde_json::from_str(include_str!("fixtures/hidden-gate-coverage.json"))
        .expect("coverage fixture is valid JSON")
}

fn normalized(stage: &glance_gate::stage::Stage, host: &glance_gate::plan::Host) -> Entry {
    match &stage.action {
        Action::Command { command } => {
            let target = if command.program.ends_with("focusprobe") {
                "focusprobe".to_owned()
            } else {
                let root = host.root.to_string_lossy();
                command
                    .program
                    .strip_prefix(root.as_ref())
                    .map(|rest| rest.trim_start_matches('/').to_owned())
                    .unwrap_or_else(|| command.program.clone())
            };
            Entry {
                id: stage.id.clone(),
                kind: "script".to_owned(),
                target: Some(target),
                scenario: None,
                app: None,
                id_arg: None,
                expect_fail: Vec::new(),
                activation_debug: false,
                app_env: BTreeMap::new(),
                repeats: stage.repeats,
                evidence_only: stage.evidence_only,
            }
        }
        Action::Scenario {
            command,
            scenario,
            expectation,
        } => {
            let app = stage
                .inputs
                .iter()
                .find_map(|input| match input {
                    Input::App(role) => Some(match role {
                        AppRole::Fixed => "fixed",
                        AppRole::Canary027 => "canary027",
                        AppRole::Pre076 => "pre076",
                        AppRole::CanaryActivation => "canary_activation",
                        AppRole::Release => "release",
                    }),
                    _ => None,
                })
                .expect("scenario stage names an app")
                .to_owned();
            let id_arg = command
                .args
                .iter()
                .position(|arg| arg == "--id")
                .and_then(|index| command.args.get(index + 1))
                .cloned();
            let activation_debug = command
                .args
                .windows(2)
                .any(|pair| pair[0] == "--activation-debug" && pair[1] == "immediate");
            let mut app_env = BTreeMap::new();
            let mut index = 0;
            while index + 1 < command.args.len() {
                if command.args[index] == "--env" {
                    if let Some((key, value)) = command.args[index + 1].split_once('=') {
                        app_env.insert(key.to_owned(), value.to_owned());
                    }
                    index += 2;
                } else {
                    index += 1;
                }
            }
            let expect_fail = match expectation {
                ScenarioExpectation::Pass => Vec::new(),
                ScenarioExpectation::Canary { must_fail } => must_fail.clone(),
            };
            Entry {
                id: stage.id.clone(),
                kind: "scenario".to_owned(),
                target: None,
                scenario: Some(scenario.clone()),
                app: Some(app),
                id_arg,
                expect_fail,
                activation_debug,
                app_env,
                repeats: stage.repeats,
                evidence_only: stage.evidence_only,
            }
        }
    }
}

#[test]
fn the_hidden_gate_stage_list_matches_the_recorded_coverage_data() {
    let fixture = fixture();
    assert_eq!(fixture.schema, 1);
    let host = host(HostOs::MacOs);
    let table = hidden_gate(&host);
    let plan = plan(&table, &Request::hidden("coverage"), &host).expect("hidden plan");

    let preflight: Vec<String> = plan
        .preflight
        .iter()
        .map(|check| check.id.clone())
        .collect();
    assert_eq!(
        preflight, fixture.preflight,
        "a preflight check was dropped"
    );

    let mut actual: Vec<Entry> = plan
        .stages
        .iter()
        .map(|planned| normalized(&planned.stage, &host))
        .collect();
    actual.sort();
    let mut expected = fixture.stages;
    expected.sort();
    assert_eq!(
        actual, expected,
        "the planned hidden Gate differs from the recorded coverage"
    );
}

#[test]
fn the_hidden_gate_has_the_expected_stage_and_invocation_counts() {
    let host = host(HostOs::MacOs);
    let table = hidden_gate(&host);
    let plan = plan(&table, &Request::hidden("counts"), &host).expect("hidden plan");

    assert_eq!(plan.preflight.len(), 15);
    assert_eq!(plan.stages.len(), 37);
    assert_eq!(plan.invocation_count(), 46);
    assert!(
        plan.stages
            .iter()
            .all(|planned| planned.stage.tier == Tier::Hidden)
    );
    assert!(
        plan.stages
            .iter()
            .all(|planned| !planned.stage.requires_away_approval())
    );
}

#[test]
fn every_repeat_in_todays_gate_is_present() {
    let host = host(HostOs::MacOs);
    let plan = plan(&hidden_gate(&host), &Request::hidden("repeats"), &host).expect("hidden plan");
    let ids: Vec<&str> = plan
        .stages
        .iter()
        .map(|planned| planned.stage.id.as_str())
        .collect();

    for prefix in [
        "scenario.settings-scroll.fixed.",
        "scenario.settings-scroll.canary.",
        "scenario.shelf-hotkey.fixed.",
        "scenario.shelf-hotkey.leak-canary.",
        "scenario.shelf-hotkey.off-canary.",
        "scenario.reg157.negative.",
    ] {
        let count = ids.iter().filter(|id| id.starts_with(prefix)).count();
        assert_eq!(count, 3, "expected three runs of {prefix}");
    }
    let soak = plan
        .stage("soak.chained-10")
        .expect("soak stage is present");
    assert_eq!(soak.stage.repeats, 10);
}

#[test]
fn the_memory_stage_is_evidence_only_and_never_certifies() {
    let host = host(HostOs::MacOs);
    let plan = plan(&hidden_gate(&host), &Request::hidden("memory"), &host).expect("hidden plan");
    let memory = plan
        .stage("release-gate.hidden-memory")
        .expect("memory stage is present");
    assert!(memory.stage.evidence_only);
    assert_eq!(memory.stage.phase, Phase::Evidence);
    assert!(memory.stage.covers.iter().any(|cover| cover == "REG-187"));
    let Action::Command { command } = &memory.stage.action else {
        panic!("memory is a script stage");
    };
    assert_eq!(
        command.args,
        vec!["--functional".to_owned(), "--hidden".to_owned()]
    );
    assert_eq!(
        command.env.get("GLANCE_HIDDEN_DEV_APP").map(String::as_str),
        Some(host.app(AppRole::Fixed).as_str())
    );
}

#[test]
fn the_preflight_keeps_todays_refusals_as_typed_checks() {
    let host = host(HostOs::MacOs);
    let checks = hidden_gate(&host).preflight;

    let env: Vec<&str> = checks
        .iter()
        .filter_map(|check| match &check.spec {
            PreflightSpec::EnvUnset { name } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(env, vec!["GLANCE_SETTINGS_VISIBLE", "VSESSION_MATRIX_BIN"]);

    let production_path = checks
        .iter()
        .find(|check| check.id == "preflight.app.production-path")
        .expect("production path check");
    assert!(matches!(
        production_path.spec,
        PreflightSpec::PathPrefixRefused { ref prefix, .. } if prefix == "/Applications/"
    ));
    let bundle = checks
        .iter()
        .find(|check| check.id == "preflight.app.bundle-id")
        .expect("bundle id check");
    assert!(matches!(
        bundle.spec,
        PreflightSpec::BundleIdNot { ref forbidden, .. } if forbidden == "com.heyimteee.glance"
    ));

    let identity_keys: Vec<&str> = checks
        .iter()
        .filter_map(|check| match &check.spec {
            PreflightSpec::CanaryIdentity { key, .. } => Some(key.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(identity_keys, vec!["canary027", "e2e_pre076", "activation"]);

    let current = checks
        .iter()
        .find(|check| check.id == "preflight.current-session")
        .expect("current session check");
    assert!(matches!(
        current.spec,
        PreflightSpec::CurrentSessionAbsent { .. }
    ));
}

#[test]
fn a_hidden_plan_is_pure_and_serialises_with_the_schema() {
    let host = host(HostOs::Linux);
    let request = Request {
        mode: Mode::Hidden,
        approval: None,
        run_id: "dry".to_owned(),
    };
    let first = plan(&hidden_gate(&host), &request, &host).expect("plan");
    let second = plan(&hidden_gate(&host), &request, &host).expect("plan");
    assert_eq!(first, second);
    let json = serde_json::to_value(&first).expect("plan serialises");
    assert_eq!(json["schema"], 1);
    assert_eq!(json["mode"], "hidden");
}

#[test]
fn todays_exact_script_arguments_and_environment_are_preserved() {
    let host = host(HostOs::MacOs);
    let plan = plan(&hidden_gate(&host), &Request::hidden("exact"), &host).expect("hidden plan");

    let clipping = plan
        .stage("script.settings-clipping")
        .expect("clipping stage");
    let Action::Command { command } = &clipping.stage.action else {
        panic!("clipping is a script");
    };
    assert_eq!(
        command.args,
        Vec::<String>::new(),
        "clipping takes no positional arguments"
    );
    assert_eq!(
        command
            .env
            .get("VSESSION_REPRO_SEQUENCE")
            .map(String::as_str),
        Some("minimal")
    );
    assert_eq!(
        command.env.get("VSESSION_REPRO_CYCLES").map(String::as_str),
        Some("24")
    );
    assert_eq!(
        command.env.get("VSESSION_REPRO_SEED").map(String::as_str),
        Some("105")
    );

    let soak = plan.stage("soak.chained-10").expect("soak stage");
    let Action::Command { command } = &soak.stage.action else {
        panic!("soak is a script");
    };
    assert_eq!(command.args, vec!["10".to_owned()]);
    assert_eq!(
        command.env.get("VSESSION_SOAK_MODE").map(String::as_str),
        Some("chained")
    );
    assert_eq!(soak.stage.repeats, 10);

    let canary = plan
        .stage("scenario.reg027.canary")
        .expect("reg027 canary stage");
    let Action::Scenario {
        command,
        expectation,
        ..
    } = &canary.stage.action
    else {
        panic!("canary is a scenario");
    };
    assert_eq!(
        command.args,
        vec![
            "reg027".to_owned(),
            "--app".to_owned(),
            host.app(AppRole::Canary027),
            "--activation-debug".to_owned(),
            "immediate".to_owned(),
            "--id".to_owned(),
            "gate-reg027-canary".to_owned(),
            "--expect-fail=hover_opens_with_settings_behind_another_app".to_owned(),
        ]
    );
    assert_eq!(
        expectation,
        &ScenarioExpectation::Canary {
            must_fail: vec!["hover_opens_with_settings_behind_another_app".to_owned()],
        }
    );

    let close = plan
        .stage("scenario.settings-close-focus.fixed")
        .expect("close-focus stage");
    let Action::Scenario { command, .. } = &close.stage.action else {
        panic!("close-focus is a scenario");
    };
    assert!(
        !command.args.iter().any(|arg| arg == "--activation-debug"),
        "today's close-focus invocation does not pass --activation-debug"
    );

    let leak = plan
        .stage("scenario.shelf-hotkey.leak-canary.1")
        .expect("leak canary");
    let Action::Scenario { command, .. } = &leak.stage.action else {
        panic!("leak canary is a scenario");
    };
    let id = command
        .args
        .iter()
        .position(|arg| arg == "--id")
        .expect("--id");
    assert_eq!(command.args[id + 1], "gate-hotkey-leak-1");
    assert!(
        command
            .args
            .windows(2)
            .any(|pair| pair[0] == "--env" && pair[1] == "GLANCE_VHOTKEYLEAK=1")
    );
    assert!(
        command
            .args
            .iter()
            .any(|arg| arg == "--expect-fail=hotkey_released_after_reset")
    );
}
