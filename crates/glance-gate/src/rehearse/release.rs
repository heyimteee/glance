//! The release path for `rehearse --for release`: the prepared hidden Gate, the away run that
//! writes the calibration record, then the record verification, the visible final gate and the
//! DMG. The exact publish step (#174) will call [`super::require_start`] with [`Scope::Release`];
//! until it exists, the rehearsal walks the commands the release procedure names today.

use std::collections::BTreeSet;

use crate::away::AwayPlan;
use crate::catalog::hidden_gate;
use crate::plan::{
    AwayApproval, DeferredStage, Host, Mode, Plan, PlannedStage, Request, StageTable, plan,
};
use crate::stage::{
    Action, AppRole, CommandSpec, Exclusivity, Input, Phase, Resources, Stage, StageGroup,
    Storable, Tier, Tool,
};
use crate::verdict::FailureClass;

/// Build the release path. Order is prescribed: hidden Gate, away run, record verification, the
/// visible final gate, the DMG. The tag and publish are checks, not stages.
pub fn release_plan(host: &Host, away: &AwayPlan, approval: &AwayApproval) -> Plan {
    let hidden = plan(
        &hidden_gate(host),
        &Request {
            mode: Mode::Hidden,
            approval: None,
            run_id: away.plan.run_id.clone(),
        },
        host,
    )
    .expect("the hidden Gate table plans on every host");

    let mut preflight = hidden.preflight.clone();
    let mut ids: BTreeSet<String> = preflight.iter().map(|check| check.id.clone()).collect();
    for check in &away.plan.preflight {
        if ids.insert(check.id.clone()) {
            preflight.push(check.clone());
        }
    }
    let mut deferred = hidden.deferred.clone();
    let mut deferred_ids: BTreeSet<String> = deferred
        .iter()
        .map(|entry: &DeferredStage| entry.stage.id.clone())
        .collect();
    for entry in &away.plan.deferred {
        if deferred_ids.insert(entry.stage.id.clone()) {
            deferred.push(entry.clone());
        }
    }

    let mut stages: Vec<Stage> = hidden
        .stages
        .iter()
        .map(|planned| planned.stage.clone())
        .chain(away.plan.stages.iter().map(|planned| planned.stage.clone()))
        .collect();
    stages.extend(release_stages(host, approval));
    let planned = stages
        .into_iter()
        .enumerate()
        .map(|(index, stage)| PlannedStage {
            sequence: (index + 1) as u32,
            stage,
        })
        .collect();

    Plan {
        schema: away.plan.schema,
        run_id: format!("{}-release", away.plan.run_id),
        mode: Mode::Away,
        host: host.clone(),
        away_approved: true,
        approval: Some(approval.clone()),
        out_dir: away.plan.out_dir.clone(),
        artifact_dirs: Vec::new(),
        preflight,
        stages: planned,
        deferred,
    }
}

fn release_stages(host: &Host, approval: &AwayApproval) -> Vec<Stage> {
    let root = &host.root;
    vec![
        stage(
            "release.record.verify",
            "verify the bound calibration record",
            StageGroup::AwayRecord,
            1,
            Tier::Hidden,
            command(
                &root.join("scripts/check-release.sh").to_string_lossy(),
                &["--root", &root.to_string_lossy()],
                &[],
            ),
            vec![
                Input::Script("scripts/check-release.sh".to_owned()),
                Input::Script("scripts/vsession-calibration.py".to_owned()),
                Input::Script("scripts/release_ceilings.py".to_owned()),
                Input::Ceilings,
                Input::Constant("release.record.verify".to_owned()),
            ],
            "the environment-bound record matches release.toml, macOS, hardware, display, tools and app provenance",
            "the record is valid for this environment before anything is published",
            FailureClass::Harness,
            60_000,
            false,
        ),
        stage(
            "release.final",
            "visible final gate",
            StageGroup::AwayVisible,
            2,
            Tier::Visible,
            command(
                &root
                    .join("scripts/verify-release-gate.sh")
                    .to_string_lossy(),
                &["--final", "--user-approved-away", approval.words()],
                &[],
            ),
            vec![
                Input::Script("scripts/verify-release-gate.sh".to_owned()),
                Input::Script("scripts/check-regressions.sh".to_owned()),
                Input::Script("scripts/release_ceilings.py".to_owned()),
                Input::Script("scripts/vsession-load.py".to_owned()),
                Input::Script("scripts/bundle-macos.sh".to_owned()),
                Input::App(AppRole::Release),
                Input::Tool(Tool::VsSessionLoad),
                Input::Tool(Tool::Footprint),
                Input::Ceilings,
                Input::Constant("verify-release-gate:--final".to_owned()),
            ],
            "every visible memory, latency and focus check passes on the certified binary and the record verifies",
            "the shipped binary passed the visible acceptance for these ceilings",
            FailureClass::Product,
            1_800_000,
            true,
        ),
        stage(
            "release.package",
            "package the DMG from the prepared build",
            StageGroup::AwayRecord,
            3,
            Tier::Headless,
            command(
                &root.join("scripts/package-dmg.sh").to_string_lossy(),
                &["--skip-build"],
                &[],
            ),
            vec![
                Input::Script("scripts/package-dmg.sh".to_owned()),
                Input::App(AppRole::Release),
                Input::Constant("package-dmg:--skip-build".to_owned()),
            ],
            "the DMG is built from the certified app bundle, never from a rebuild",
            "the published disk image contains the app the final gate certified",
            FailureClass::Harness,
            180_000,
            false,
        ),
    ]
}

#[allow(clippy::too_many_arguments)]
fn stage(
    id: &str,
    name: &str,
    group: StageGroup,
    order: u32,
    tier: Tier,
    command: CommandSpec,
    inputs: Vec<Input>,
    proves: &str,
    why: &str,
    failure_class: FailureClass,
    cost_ms: u64,
    starts_session: bool,
) -> Stage {
    Stage {
        id: id.to_owned(),
        name: name.to_owned(),
        tier,
        group,
        phase: Phase::Normal,
        order: Some(order),
        inputs,
        cost_ms,
        likelihood: 1,
        exclusivity: if matches!(tier, Tier::Visible) {
            Exclusivity::VISIBLE_SERIAL
        } else {
            Exclusivity::HIDDEN_SERIAL
        },
        timeout_ms: cost_ms.saturating_mul(2).max(60_000),
        repeats: 1,
        starts_session,
        proves: format!("{proves}; {why}"),
        failure_class,
        exit_classes: Vec::new(),
        covers: Vec::new(),
        optional: false,
        evidence_only: false,
        resources: Resources::NONE,
        storable: Storable::Unstorable {
            reason: "release path; always runs".to_owned(),
        },
        evidence: Vec::new(),
        warn_only: false,
        allowed_exit_codes: Vec::new(),
        stdout_path: None,
        action: Action::Command { command },
    }
}

fn command(program: &str, args: &[&str], env: &[(&str, &str)]) -> CommandSpec {
    let mut command = CommandSpec::new(program).args(args.iter().map(|arg| (*arg).to_owned()));
    for (key, value) in env {
        command = command.env(*key, (*value).to_owned());
    }
    command
}

#[allow(dead_code)]
fn _stage_table_type(_table: StageTable) {}
