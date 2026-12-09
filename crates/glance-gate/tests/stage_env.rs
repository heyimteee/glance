//! Every script or tool the runner starts gets its app and tool paths in the declared
//! environment. A script's own `~/dev/glance-v13/t84/...` fallback must never be reachable.

mod support;

use std::path::PathBuf;

use glance_gate::away::{AwayFacts, AwayRequest, AwaySettings, plan_away};
use glance_gate::catalog::hidden_gate;
use glance_gate::plan::{AwayApproval, HostOs, Request, plan};
use glance_gate::stage::Action;

use support::host_with;

fn request() -> AwayRequest {
    AwayRequest {
        approval: AwayApproval::new_at("the user said away", 1_766_000_000_000).expect("approval"),
        settings: AwaySettings {
            out_dir: PathBuf::from("/tmp/glance-away"),
            prepared_dir: PathBuf::from("/tmp/glance-prepared"),
            ..AwaySettings::default()
        },
        facts: AwayFacts {
            app_commit: "abc123".to_owned(),
            app_code_sha256: "fixed-sha".to_owned(),
            app_bundle_id: "com.heyimteee.glance.dev".to_owned(),
            settings_open_mb: "28.0".to_owned(),
            settings_closed_mb: "24.4".to_owned(),
        },
        run_id: "stage-env".to_owned(),
        require_facts: true,
        now_ms: 1_766_000_000_000,
    }
}

fn script_like(program: &str) -> bool {
    program.ends_with(".sh")
        || program.ends_with(".py")
        || program.ends_with("settings-level-order")
        || program.ends_with("real-input-gate")
        || program.ends_with("verify-release-gate.sh")
}

#[test]
fn every_hidden_script_gets_its_app_and_tools_explicitly() {
    let root = PathBuf::from("/repo");
    let host = host_with(root.clone(), PathBuf::from("/Users/test"), HostOs::MacOs);
    let hidden =
        plan(&hidden_gate(&host), &Request::hidden("stage-env"), &host).expect("hidden plan");
    for planned in &hidden.stages {
        let Action::Command { command } = &planned.stage.action else {
            continue;
        };
        if !script_like(&command.program) {
            continue;
        }
        assert!(
            command.env.contains_key("VSESSION_FIXED")
                || command.env.contains_key("GLANCE_GATE_APP"),
            "{} starts {} without an explicit app",
            planned.stage.id,
            command.program
        );
        for key in ["VSESSION_CTL", "VSESSION_DYLIB"] {
            assert!(
                command.env.contains_key(key) || command.args.iter().any(|arg| arg.contains(key)),
                "{} starts {} without an explicit {key}",
                planned.stage.id,
                command.program
            );
        }
    }
}

#[test]
fn every_away_script_gets_its_app_and_tools_explicitly() {
    let root = PathBuf::from("/repo");
    let host = host_with(root.clone(), PathBuf::from("/Users/test"), HostOs::MacOs);
    let away = plan_away(&host, &request()).expect("away plan");
    for planned in &away.plan.stages {
        let Action::Command { command } = &planned.stage.action else {
            continue;
        };
        if !script_like(&command.program) {
            continue;
        }
        assert!(
            command.env.contains_key("VSESSION_FIXED")
                || command.env.contains_key("GLANCE_GATE_APP"),
            "{} starts {} without an explicit app",
            planned.stage.id,
            command.program
        );
        assert!(
            command.env.contains_key("VSESSION_CTL")
                && command.env.contains_key("VSESSION_DYLIB")
                && command.env.contains_key("VSESSION_SCENARIO"),
            "{} starts {} without explicit tool paths",
            planned.stage.id,
            command.program
        );
    }
}

#[test]
fn a_plan_without_a_fixed_app_is_an_error_not_a_t84_default() {
    let root = PathBuf::from("/repo");
    let mut host = host_with(root, PathBuf::from("/Users/test"), HostOs::MacOs);
    host.app.fixed = PathBuf::new();
    let error = plan(&hidden_gate(&host), &Request::hidden("missing-app"), &host)
        .expect_err("a missing app must be refused");
    assert!(
        matches!(error, glance_gate::plan::PlanError::MissingApp(_)),
        "{error:?}"
    );
}

#[test]
fn the_final_stage_environment_carries_every_non_default_host_input() {
    let root = PathBuf::from("/repo");
    let host = host_with(root, PathBuf::from("/Users/test"), HostOs::MacOs);
    let env: std::collections::BTreeMap<_, _> =
        glance_gate::away::final_stage_env(&host, "the user said away")
            .into_iter()
            .collect();
    for key in [
        "VSESSION_FIXED",
        "GLANCE_HIDDEN_DEV_APP",
        "VSESSION_CANARY027",
        "VSESSION_PRE076",
        "VSESSION_CANARY_ACT",
        "GLANCE_GATE_RELEASE_APP",
        "VSESSION_CLIPPING_CYCLES",
        "VSESSION_CLIPPING_SEED",
        "VSESSION_CTL",
        "VSESSION_DYLIB",
        "VSESSION_SCENARIO",
        "GLANCE_PEER_APP",
        "GLANCE_GATE_BIN",
    ] {
        assert!(env.contains_key(key), "the final stage misses {key}");
    }
}
