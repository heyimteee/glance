mod support;

use glance_gate::catalog::hidden_gate;
use glance_gate::plan::{HostOs, Mode, Request, plan};
use glance_gate::preflight::PreflightSpec;
use glance_gate::stage::{Action, Tier};

use support::host;

#[test]
fn the_hidden_gate_has_the_expected_stage_and_invocation_counts() {
    let host = host(HostOs::MacOs);
    let table = hidden_gate(&host);
    let plan = plan(&table, &Request::hidden("counts"), &host).expect("hidden plan");

    assert_eq!(plan.preflight.len(), 15);
    assert_eq!(plan.stages.len(), 37);
    assert_eq!(plan.invocation_count(), 46);
    assert_eq!(plan.deferred.len(), 2);
    assert_eq!(plan.deferred[0].stage.id, "release-gate.hidden-memory");
    assert_eq!(plan.deferred[1].stage.id, "script.quick-build-refusal");
    assert!(
        plan.deferred[1]
            .reason
            .contains("GlanceBuildKind is absent or not `quick`")
    );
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
fn the_deferred_memory_stage_is_typed_and_never_in_the_default_plan() {
    let host = host(HostOs::MacOs);
    let plan = plan(&hidden_gate(&host), &Request::hidden("memory"), &host).expect("hidden plan");
    assert!(plan.stage("release-gate.hidden-memory").is_none());
    let deferred = plan
        .deferred
        .iter()
        .find(|entry| entry.stage.id == "release-gate.hidden-memory")
        .expect("memory is deferred, not dropped");
    assert!(deferred.stage.evidence_only);
    assert!(deferred.reason.contains("no memory-only entry point"));
    let Action::Command { command } = &deferred.stage.action else {
        panic!("memory is a script stage");
    };
    assert_eq!(
        command.args,
        vec!["--functional".to_owned(), "--hidden".to_owned()]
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
fn scripts_that_build_from_the_tree_are_storable_and_the_live_probe_is_not() {
    use glance_gate::stage::{AppRole, Input, Storable};

    let host = host(HostOs::MacOs);
    let table = hidden_gate(&host);
    for id in [
        "hidden.consistency",
        "script.settings-seam",
        "script.settings-clipping",
        "script.settings-matrix",
        "soak.chained-10",
    ] {
        let stage = table
            .stages
            .iter()
            .find(|stage| stage.id == id)
            .unwrap_or_else(|| panic!("{id} is present"));
        assert!(stage.storable.is_storable(), "{id} is storable");
        assert!(
            stage.inputs.contains(&Input::SourceTree),
            "{id} keys the whole source tree"
        );
        assert!(
            stage.inputs.contains(&Input::Toolchain),
            "{id} keys the toolchain"
        );
    }
    let focus = table
        .stages
        .iter()
        .find(|stage| stage.id == "probe.focus.end")
        .expect("focus probe");
    match &focus.storable {
        Storable::Unstorable { reason } => assert!(reason.contains("live")),
        Storable::Storable => panic!("the live focus probe must not be storable"),
    }
    for stage in &table.stages {
        if stage.id == "probe.focus.end" {
            continue;
        }
        assert!(stage.storable.is_storable(), "{} is storable now", stage.id);
        assert!(
            matches!(stage.action, Action::Scenario { .. })
                || stage.inputs.contains(&Input::SourceTree)
        );
    }
    let memory = &table.deferred[0].stage;
    assert!(matches!(memory.storable, Storable::Unstorable { .. }));

    // Canary-only stages never keep the product app in the key; controls that run the product
    // app do.
    for stage in &table.stages {
        let app = stage.inputs.iter().find_map(|input| match input {
            Input::App(role) => Some(*role),
            _ => None,
        });
        let control = stage.id.contains("leak-canary") || stage.id.contains("off-canary");
        if stage.id.contains(".canary") && !control {
            assert_ne!(
                app,
                Some(AppRole::Fixed),
                "{} must not key the product app",
                stage.id
            );
        }
        if stage.id.contains("leak-canary") || stage.id.contains("off-canary") {
            assert_eq!(
                app,
                Some(AppRole::Fixed),
                "{} runs the product app and keeps it in the key",
                stage.id
            );
        }
    }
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
    assert_eq!(json["schema"], 2);
    assert_eq!(json["mode"], "hidden");
    assert_eq!(
        json["deferred"][0]["stage"]["id"],
        "release-gate.hidden-memory"
    );
}
