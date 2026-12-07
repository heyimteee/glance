//! Today's hidden Gate as data. Every invocation, argument, environment variable and
//! expected-failure target is copied from `scripts/vsession-mac-gate.sh`,
//! `scripts/vsession-soak.sh` and the hidden memory stage of `scripts/verify-release-gate.sh`.
//! The scripts themselves stay untouched.

use crate::plan::{Host, StageTable};
use crate::preflight::{
    PreflightCheck, PreflightFailure, PreflightSpec, command, command_check, optional_command_check,
};
use crate::stage::{
    Action, AppRole, CommandSpec, Exclusivity, Input, Phase, ScenarioExpectation, Stage,
    StageGroup, Tier, Tool,
};
use crate::verdict::FailureClass;

/// The Python source guard carried by `scripts/vsession-mac-gate.sh` (REG-155 path guard).
const USER_PATH_GUARD: &str = r#"import re, sys
source = open(sys.argv[1]).read()
for name in ["scenarioHiddenFlow", "scenarioReg027", "scenarioReg076", "scenarioMenuSettings"]:
    match = re.search(r"func " + name + r"\(.*?\n}\n", source, re.S)
    if not match:
        raise SystemExit(f"missing {name}")
    body = match.group(0)
    if "menuAction(" in body or "axPressMenuItem(" in body:
        raise SystemExit(f"{name} uses a direct action for a declared user path")
"#;

/// The full hidden Gate table: preflight checks and stages.
pub fn hidden_gate(host: &Host) -> StageTable {
    StageTable {
        preflight: preflight(host),
        stages: stages(host),
    }
}

/// The typed preflight checks, in today's order. These stop the run before any stage starts.
pub fn preflight(host: &Host) -> Vec<PreflightCheck> {
    let fixed = host.app(AppRole::Fixed);
    let identity = host.app.identity.to_string_lossy().into_owned();
    let mut checks = vec![
        PreflightCheck {
            id: "preflight.env.visible".to_owned(),
            description: "refuse a hidden Gate with GLANCE_SETTINGS_VISIBLE set".to_owned(),
            failure: PreflightFailure::Environment,
            spec: PreflightSpec::EnvUnset {
                name: "GLANCE_SETTINGS_VISIBLE".to_owned(),
            },
        },
        PreflightCheck {
            id: "preflight.env.matrix-fixture".to_owned(),
            description: "refuse a hidden Gate with the matrix fixture binary".to_owned(),
            failure: PreflightFailure::Environment,
            spec: PreflightSpec::EnvUnset {
                name: "VSESSION_MATRIX_BIN".to_owned(),
            },
        },
        PreflightCheck {
            id: "preflight.current-session".to_owned(),
            description: "refuse to start with a current virtual session".to_owned(),
            failure: PreflightFailure::Environment,
            spec: PreflightSpec::CurrentSessionAbsent {
                marker: host.tools.current_session.to_string_lossy().into_owned(),
            },
        },
        PreflightCheck {
            id: "preflight.user-paths".to_owned(),
            description: "the user-path scenarios do not fall back to a direct menu action"
                .to_owned(),
            failure: PreflightFailure::Harness,
            spec: PreflightSpec::Python {
                program: "python3".to_owned(),
                code: USER_PATH_GUARD.to_owned(),
                args: vec![
                    host.root
                        .join("tools/vsession/scenario/Sources/Scenarios.swift")
                        .to_string_lossy()
                        .into_owned(),
                ],
            },
        },
        PreflightCheck {
            id: "preflight.app.production-path".to_owned(),
            description: "refuse a fixed app under /Applications".to_owned(),
            failure: PreflightFailure::Environment,
            spec: PreflightSpec::PathPrefixRefused {
                path: fixed.clone(),
                prefix: "/Applications/".to_owned(),
            },
        },
        PreflightCheck {
            id: "preflight.app.exists".to_owned(),
            description: "the fixed app exists".to_owned(),
            failure: PreflightFailure::Environment,
            spec: PreflightSpec::PathExists {
                path: fixed.clone(),
            },
        },
        canary_check(
            "preflight.canary.reg027",
            "the REG-027 canary matches its recorded identity",
            &identity,
            "canary027",
            host,
        ),
        canary_check(
            "preflight.canary.reg076",
            "the REG-076 canary matches its recorded identity",
            &identity,
            "e2e_pre076",
            host,
        ),
        canary_check(
            "preflight.canary.activation",
            "the activation canary matches its recorded identity",
            &identity,
            "activation",
            host,
        ),
        PreflightCheck {
            id: "preflight.app.bundle-id".to_owned(),
            description: "the fixed app is not the production bundle".to_owned(),
            failure: PreflightFailure::Environment,
            spec: PreflightSpec::BundleIdNot {
                app: fixed,
                forbidden: "com.heyimteee.glance".to_owned(),
            },
        },
    ];
    checks.extend([
        command_check(
            "preflight.build.dylib",
            "build the virtual-session dylib from this checkout",
            PreflightFailure::Harness,
            command(&host.tool(Tool::DylibBuild), &[]),
        ),
        command_check(
            "preflight.build.dylib-tests",
            "run the dylib build's own tests",
            PreflightFailure::Harness,
            command(&host.tool(Tool::DylibBuild), &["test"]),
        ),
        command_check(
            "preflight.build.ctl",
            "build vsessionctl",
            PreflightFailure::Harness,
            command(&host.tool(Tool::CtlBuild), &[]),
        ),
        command_check(
            "preflight.build.scenario",
            "build vsession-scenario",
            PreflightFailure::Harness,
            command(&host.tool(Tool::ScenarioBuild), &[]),
        ),
        optional_command_check(
            "preflight.focusprobe.start",
            "run the focus probe before the scenarios when it exists",
            PreflightFailure::Harness,
            command(&host.tool(Tool::FocusProbe), &[]),
        ),
    ]);
    checks
}

fn canary_check(
    id: &str,
    description: &str,
    identity: &str,
    key: &str,
    host: &Host,
) -> PreflightCheck {
    let app = match key {
        "canary027" => host.app(AppRole::Canary027),
        "e2e_pre076" => host.app(AppRole::Pre076),
        _ => host.app(AppRole::CanaryActivation),
    };
    PreflightCheck {
        id: id.to_owned(),
        description: description.to_owned(),
        failure: PreflightFailure::Harness,
        spec: PreflightSpec::CanaryIdentity {
            app,
            identity: identity.to_owned(),
            key: key.to_owned(),
        },
    }
}

/// The stage list, in source order. The planner reorders it by likelihood divided by cost.
pub fn stages(host: &Host) -> Vec<Stage> {
    let mut stages = vec![
        Draft::hidden(
            "hidden.consistency",
            "hidden all-vs-minimal self-consistency",
        )
        .group(StageGroup::HiddenGate)
        .phase(Phase::Prepare)
        .inputs(script_inputs(
            Tool::HiddenConsistency,
            "scripts/vsession-hidden-consistency.sh",
        ))
        .cost(20_000)
        .likelihood(5)
        .timeout(120_000)
        .proves("the rebuilt dylib does not change Rune regions or click delivery (REG-156, REG-T151-1)")
        .covers(["REG-156", "REG-T151-1"])
        .build(Action::Command {
            command: script_command(
                host,
                "scripts/vsession-hidden-consistency.sh",
                &[],
                &[("VSESSION_FIXED", host.app(AppRole::Fixed))],
            ),
        }),
    ];

    stages.push(scenario_stage(
        host,
        "scenario.preflight.fixed",
        "scenario preflight (hidden, routing self-test)",
        AppRole::Fixed,
        "preflight",
        "gate-preflight",
        true,
        ScenarioExpectation::Pass,
        5,
        4_000,
        "the virtual-session preflight and hidden-leak checks pass",
        &[],
    ));
    stages.push(scenario_stage(
        host,
        "scenario.hidden-flow.fixed",
        "hidden flow (fixed build)",
        AppRole::Fixed,
        "hidden-flow",
        "gate-hidden-flow",
        true,
        ScenarioExpectation::Pass,
        5,
        6_000,
        "the user path hover -> gear -> Settings -> keys works below the wallpaper",
        &["REG-156", "REG-167", "REG-T104-1"],
    ));
    stages.push(scenario_stage(
        host,
        "scenario.reg027.fixed",
        "REG-027 hover with Settings behind another app (fixed)",
        AppRole::Fixed,
        "reg027",
        "gate-reg027-fixed",
        true,
        ScenarioExpectation::Pass,
        4,
        5_000,
        "hover is suspended while Settings is open behind another app",
        &["REG-027"],
    ));
    stages.push(scenario_stage(
        host,
        "scenario.reg027.canary",
        "REG-027 canary (must fail the named check)",
        AppRole::Canary027,
        "reg027",
        "gate-reg027-canary",
        true,
        canary(&["hover_opens_with_settings_behind_another_app"]),
        1,
        5_000,
        "the REG-027 check can still fail (canary)",
        &["REG-027"],
    ));
    stages.push(scenario_stage(
        host,
        "scenario.reg076.fixed",
        "REG-076 routed click (fixed)",
        AppRole::Fixed,
        "reg076",
        "gate-reg076-fixed",
        true,
        ScenarioExpectation::Pass,
        4,
        5_000,
        "a hidden placeholder never swallows a routed Settings click",
        &["REG-076"],
    ));
    stages.push(scenario_stage(
        host,
        "scenario.reg076.canary",
        "REG-076 canary (must fail the named check)",
        AppRole::Pre076,
        "reg076",
        "gate-reg076-canary",
        true,
        canary(&["routed_click_changes_toggle"]),
        1,
        5_000,
        "the REG-076 routed-click check can still fail (canary)",
        &["REG-076"],
    ));
    stages.push(scenario_stage(
        host,
        "scenario.menu-settings.fixed",
        "status menu to Settings (fixed)",
        AppRole::Fixed,
        "menu-settings",
        "gate-menu",
        true,
        ScenarioExpectation::Pass,
        3,
        4_000,
        "the real status-menu path opens Settings without a direct action",
        &["REG-076"],
    ));
    stages.push(scenario_stage(
        host,
        "scenario.settings-close-focus.fixed",
        "Settings close focus (fixed)",
        AppRole::Fixed,
        "settings-close-focus",
        "gate-settings-close-focus",
        false,
        ScenarioExpectation::Pass,
        3,
        4_000,
        "closing Settings requests no activation on close (REG-195)",
        &["REG-195"],
    ));
    stages.push(scenario_stage(
        host,
        "scenario.activation.fixed",
        "activation (fixed)",
        AppRole::Fixed,
        "activation",
        "gate-act-fixed",
        true,
        ScenarioExpectation::Pass,
        3,
        4_000,
        "an explicit activation request succeeds and Settings becomes key",
        &["REG-155"],
    ));
    stages.push(scenario_stage(
        host,
        "scenario.activation.canary",
        "activation canary (must fail the named checks)",
        AppRole::CanaryActivation,
        "activation",
        "gate-act-canary",
        true,
        canary(&["settings_activation_grants_active", "settings_becomes_key"]),
        1,
        4_000,
        "the activation checks can still fail on the selector-patched build (REG-155)",
        &["REG-155"],
    ));

    for run in 1..=3 {
        stages.push(scenario_stage(
            host,
            &format!("scenario.settings-scroll.fixed.{run}"),
            &format!("Settings scroll (fixed) run {run}"),
            AppRole::Fixed,
            "settings-scroll",
            &format!("gate-scroll-fixed-{run}"),
            true,
            ScenarioExpectation::Pass,
            2,
            5_000,
            "the page shell moves with a routed scroll",
            &["REG-076"],
        ));
        stages.push(scenario_stage(
            host,
            &format!("scenario.settings-scroll.canary.{run}"),
            &format!("Settings scroll canary run {run}"),
            AppRole::Pre076,
            "settings-scroll",
            &format!("gate-scroll-canary-{run}"),
            true,
            canary(&["page_scroll_moves_page"]),
            1,
            5_000,
            "the scroll check can still fail on the placeholder canary (REG-076)",
            &["REG-076"],
        ));
    }

    stages.push(scenario_stage(
        host,
        "scenario.settings-size.fixed",
        "Settings default size and reopen",
        AppRole::Fixed,
        "settings-size",
        "gate-settings-size",
        true,
        ScenarioExpectation::Pass,
        2,
        4_000,
        "Settings opens at 720x620 and a user resize survives reopen",
        &[],
    ));

    stages.push(
        Draft::hidden("script.settings-seam", "Settings typed seam")
            .inputs(script_inputs(Tool::SettingsSeam, "scripts/vsession-settings-seam.sh"))
            .cost(30_000)
            .likelihood(4)
            .timeout(300_000)
            .proves("snapshot/act/wait sees every Settings row, control, focus and page geometry (REG-T103-1, REG-T104-2)")
            .covers(["REG-T103-1", "REG-T104-2"])
            .build(Action::Command {
                command: script_command(
                    host,
                    "scripts/vsession-settings-seam.sh",
                    &[],
                    &[("VSESSION_FIXED", host.app(AppRole::Fixed))],
                ),
            }),
    );
    stages.push(
        Draft::hidden("script.settings-clipping", "Settings clipping explorer")
            .inputs(script_inputs(
                Tool::SettingsClipping,
                "scripts/vsession-settings-clipping-repro.sh",
            ))
            .cost(60_000)
            .likelihood(4)
            .timeout(300_000)
            .proves("the seeded minimal explorer finds no clipped page (REG-T105-1, REG-T106-1, REG-T150-1)")
            .covers(["REG-T105-1", "REG-T106-1", "REG-T150-1"])
            .add_inputs(vec![
                Input::Constant("VSESSION_REPRO_SEQUENCE=minimal".to_owned()),
                Input::Constant(format!("VSESSION_REPRO_CYCLES={}", host.clipping_cycles)),
                Input::Constant(format!("VSESSION_REPRO_SEED={}", host.clipping_seed)),
            ])
            .build(Action::Command {
                command: script_command(
                    host,
                    "scripts/vsession-settings-clipping-repro.sh",
                    &[],
                    &[
                        ("VSESSION_FIXED", host.app(AppRole::Fixed)),
                        ("VSESSION_REPRO_SEQUENCE", "minimal".to_owned()),
                        ("VSESSION_REPRO_CYCLES", host.clipping_cycles.to_string()),
                        ("VSESSION_REPRO_SEED", host.clipping_seed.to_string()),
                    ],
                ),
            }),
    );
    stages.push(
        Draft::hidden("script.settings-matrix", "Settings interaction matrix")
            .inputs(script_inputs(
                Tool::SettingsMatrix,
                "scripts/settings-interaction-matrix.sh",
            ))
            .cost(120_000)
            .likelihood(3)
            .timeout(600_000)
            .proves("every deterministic Settings matrix scenario runs hidden, with no on-screen window or activation (REG-T148-1, REG-T148-3, REG-T149-1/2/3)")
            .covers([
                "REG-T104-3",
                "REG-T148-1",
                "REG-T148-3",
                "REG-T149-1",
                "REG-T149-2",
                "REG-T149-3",
            ])
            .build(Action::Command {
                command: script_command(
                    host,
                    "scripts/settings-interaction-matrix.sh",
                    &[],
                    &[("VSESSION_FIXED", host.app(AppRole::Fixed))],
                ),
            }),
    );

    for run in 1..=3 {
        stages.push(scenario_stage(
            host,
            &format!("scenario.shelf-hotkey.fixed.{run}"),
            &format!("Shelf Cmd+V hotkey (fixed) run {run}"),
            AppRole::Fixed,
            "shelf-hotkey",
            &format!("gate-hotkey-fixed-{run}"),
            true,
            ScenarioExpectation::Pass,
            2,
            5_000,
            "the in-process hotkey stages a private item and releases it after pointer-leave",
            &["REG-047"],
        ));
        stages.push(stage_with_env(
            scenario_stage(
                host,
                &format!("scenario.shelf-hotkey.leak-canary.{run}"),
                &format!("Shelf hotkey leak canary run {run}"),
                AppRole::Fixed,
                "shelf-hotkey",
                &format!("gate-hotkey-leak-{run}"),
                true,
                canary(&["hotkey_released_after_reset"]),
                1,
                5_000,
                "the hotkey leak canary still fails the release check (REG-047)",
                &["REG-047"],
            ),
            "GLANCE_VHOTKEYLEAK",
            "1",
        ));
        stages.push(stage_with_env(
            scenario_stage(
                host,
                &format!("scenario.shelf-hotkey.off-canary.{run}"),
                &format!("Shelf hotkey off canary run {run}"),
                AppRole::Fixed,
                "shelf-hotkey",
                &format!("gate-hotkey-off-{run}"),
                true,
                canary(&[
                    "hotkey_registered_when_expanded",
                    "shelf_cmd_v_stages_private_item",
                ]),
                1,
                5_000,
                "the not-registered canary still fails both hotkey checks (REG-047)",
                &["REG-047"],
            ),
            "GLANCE_VHOTKEY",
            "0",
        ));
    }

    for run in 1..=3 {
        stages.push(stage_with_env(
            scenario_stage(
                host,
                &format!("scenario.reg157.negative.{run}"),
                &format!("REG-157 override-off negative run {run}"),
                AppRole::Fixed,
                "gear-click-right-after-wake-negative",
                &format!("gate-reg157-negative-{run}"),
                true,
                canary(&[
                    "occlusion_override_on_regions_expanded",
                    "occlusion_override_on_gear_opens",
                ]),
                1,
                5_000,
                "the occlusion override is what makes the cold first hover work (REG-157, REG-164)",
                &["REG-157", "REG-164"],
            ),
            "GLANCE_VOCCLUSION",
            "0",
        ));
    }
    stages.push(scenario_stage(
        host,
        "scenario.reg157.cold-first-hover",
        "REG-157 cold first hover -> gear",
        AppRole::Fixed,
        "gear-click-right-after-wake",
        "gate-reg157-cold-first-hover",
        true,
        ScenarioExpectation::Pass,
        2,
        5_000,
        "the hidden occlusion override keeps the cold first hover and gear click working (REG-157)",
        &["REG-157"],
    ));

    stages.push(
        Draft::hidden("soak.chained-10", "hidden soak (10 chained runs)")
            .group(StageGroup::Soak)
            .inputs(vec![
                Input::Constant("glance-gate.stage/v1".to_owned()),
                Input::HostOs,
                Input::MacosBuild,
                Input::Display,
                Input::HarnessProtocol,
                Input::Ceilings,
                Input::Tool(Tool::Soak),
                Input::Script("scripts/vsession-soak.sh".to_owned()),
                Input::Constant("10".to_owned()),
                Input::Constant("VSESSION_SOAK_MODE=chained".to_owned()),
                Input::App(AppRole::Fixed),
            ])
            .cost(288_000)
            .likelihood(1)
            .timeout(900_000)
            .repeats(10)
            .proves("10 chained hidden scenarios stay green; a failure rate above 26% would show")
            .covers(["REG-162"])
            .build(Action::Command {
                command: script_command(
                    host,
                    "scripts/vsession-soak.sh",
                    &["10"],
                    &[
                        ("VSESSION_FIXED", host.app(AppRole::Fixed)),
                        ("VSESSION_SOAK_MODE", "chained".to_owned()),
                    ],
                ),
            }),
    );

    stages.push(
        Draft::hidden("release-gate.hidden-memory", "hidden release-gate memory evidence")
            .group(StageGroup::HiddenMemory)
            .phase(Phase::Evidence)
            .evidence_only(true)
            .failure_class(FailureClass::Harness)
            .inputs(vec![
                Input::Constant("glance-gate.stage/v1".to_owned()),
                Input::HostOs,
                Input::MacosBuild,
                Input::Display,
                Input::HarnessProtocol,
                Input::Ceilings,
                Input::Tool(Tool::VerifyReleaseGate),
                Input::Script("scripts/verify-release-gate.sh".to_owned()),
                Input::Tool(Tool::Ctl),
                Input::Tool(Tool::VsSessionLoad),
                Input::Tool(Tool::Footprint),
                Input::App(AppRole::Release),
                Input::Constant("verify-release-gate:--functional --hidden".to_owned()),
                Input::Constant(format!(
                    "GLANCE_HIDDEN_DEV_APP={}",
                    host.app(AppRole::Fixed)
                )),
            ])
            .cost(176_000)
            .likelihood(1)
            .timeout(900_000)
            .proves("hidden memory is recorded as evidence only; it certifies nothing and is deferred to the visible tier (ADR 0006, REG-187, REG-T152-1). Today's only entry point also runs the hidden gate and soak; that duplication is in verify-release-gate.sh and is reported, not hidden")
            .covers(["REG-183", "REG-187", "REG-T152-1"])
            .build(Action::Command {
                command: script_command(
                    host,
                    "scripts/verify-release-gate.sh",
                    &["--functional", "--hidden"],
                    &[
                        ("GLANCE_HIDDEN_DEV_APP", host.app(AppRole::Fixed)),
                        ("VSESSION_FIXED", host.app(AppRole::Fixed)),
                    ],
                ),
            }),
    );

    stages.push(
        Draft::hidden("probe.focus.end", "focus probe after the scenarios")
            .group(StageGroup::Probe)
            .phase(Phase::Epilogue)
            .optional(true)
            .inputs({
                let mut inputs = base_inputs();
                inputs.push(Input::Tool(Tool::FocusProbe));
                inputs
            })
            .cost(1_000)
            .likelihood(1)
            .timeout(10_000)
            .proves("the front app and real cursor were left exactly as found")
            .build(Action::Command {
                command: command(&host.tool(Tool::FocusProbe), &[]),
            }),
    );

    stages
}

fn stage_with_env(mut stage: Stage, key: &str, value: &str) -> Stage {
    if let Action::Scenario { command, .. } = &mut stage.action {
        let index = command
            .args
            .iter()
            .position(|arg| arg.starts_with("--expect-fail"))
            .unwrap_or(command.args.len());
        command.args.insert(index, "--env".to_owned());
        command.args.insert(index + 1, format!("{key}={value}"));
        stage
            .inputs
            .push(Input::Constant(format!("app-env.{key}={value}")));
    }
    stage
}

fn script_command(host: &Host, script: &str, args: &[&str], env: &[(&str, String)]) -> CommandSpec {
    let mut command = CommandSpec::new(host.root.join(script).to_string_lossy().into_owned());
    command = command.args(args.iter().map(|arg| (*arg).to_owned()));
    for (key, value) in env {
        command = command.env(*key, value.clone());
    }
    command
}

fn script_inputs(tool: Tool, script: &str) -> Vec<Input> {
    let mut inputs = base_inputs();
    inputs.push(Input::Tool(tool));
    inputs.push(Input::Script(script.to_owned()));
    inputs.push(Input::App(AppRole::Fixed));
    inputs
}

fn base_inputs() -> Vec<Input> {
    vec![
        Input::Constant("glance-gate.stage/v1".to_owned()),
        Input::HostOs,
        Input::MacosBuild,
        Input::Display,
        Input::HarnessProtocol,
        Input::Ceilings,
    ]
}

fn canary(targets: &[&str]) -> ScenarioExpectation {
    ScenarioExpectation::Canary {
        must_fail: targets.iter().map(|target| (*target).to_owned()).collect(),
    }
}

#[allow(clippy::too_many_arguments)]
fn scenario_stage(
    host: &Host,
    id: &str,
    name: &str,
    app: AppRole,
    scenario: &str,
    scenario_id: &str,
    activation_debug: bool,
    expectation: ScenarioExpectation,
    likelihood: u8,
    cost_ms: u64,
    proves: &str,
    covers: &[&str],
) -> Stage {
    let mut command = CommandSpec::new(host.tool(Tool::Scenario));
    command = command.args([scenario.to_owned(), "--app".to_owned(), host.app(app)]);
    if activation_debug {
        command = command.args(["--activation-debug".to_owned(), "immediate".to_owned()]);
    }
    command = command.args(["--id".to_owned(), scenario_id.to_owned()]);
    if let ScenarioExpectation::Canary { must_fail } = &expectation {
        command = command.arg(format!("--expect-fail={}", must_fail.join(",")));
    }
    let draft = Draft::hidden(id, name)
        .phase(Phase::Normal)
        .inputs({
            let mut inputs = base_inputs();
            inputs.push(Input::App(app));
            inputs.push(Input::Tool(Tool::Scenario));
            inputs.push(Input::Scenario(scenario.to_owned()));
            inputs
        })
        .cost(cost_ms)
        .likelihood(likelihood)
        .timeout(120_000)
        .proves(proves)
        .covers(covers.iter().map(|cover| (*cover).to_owned()));
    draft.build(Action::Scenario {
        command,
        scenario: scenario.to_owned(),
        expectation,
    })
}

/// Internal stage draft so every stage carries the required fields without a 15-argument
/// constructor.
struct Draft {
    id: String,
    name: String,
    tier: Tier,
    group: StageGroup,
    phase: Phase,
    inputs: Vec<Input>,
    cost_ms: u64,
    likelihood: u8,
    exclusivity: Exclusivity,
    timeout_ms: u64,
    repeats: u32,
    proves: String,
    failure_class: FailureClass,
    covers: Vec<String>,
    optional: bool,
    evidence_only: bool,
}

impl Draft {
    fn hidden(id: &str, name: &str) -> Self {
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
            tier: Tier::Hidden,
            group: StageGroup::HiddenGate,
            phase: Phase::Normal,
            inputs: base_inputs(),
            cost_ms: 10_000,
            likelihood: 3,
            exclusivity: Exclusivity::HIDDEN_SERIAL,
            timeout_ms: 120_000,
            repeats: 1,
            proves: String::new(),
            failure_class: FailureClass::Product,
            covers: Vec::new(),
            optional: false,
            evidence_only: false,
        }
    }

    fn group(mut self, group: StageGroup) -> Self {
        self.group = group;
        self
    }

    fn phase(mut self, phase: Phase) -> Self {
        self.phase = phase;
        self
    }

    fn inputs(mut self, inputs: Vec<Input>) -> Self {
        self.inputs = inputs;
        self
    }

    fn add_inputs(mut self, inputs: Vec<Input>) -> Self {
        self.inputs.extend(inputs);
        self
    }

    fn cost(mut self, cost_ms: u64) -> Self {
        self.cost_ms = cost_ms;
        self
    }

    fn likelihood(mut self, likelihood: u8) -> Self {
        self.likelihood = likelihood;
        self
    }

    fn timeout(mut self, timeout_ms: u64) -> Self {
        self.timeout_ms = timeout_ms;
        self
    }

    fn repeats(mut self, repeats: u32) -> Self {
        self.repeats = repeats;
        self
    }

    fn proves(mut self, proves: &str) -> Self {
        self.proves = proves.to_owned();
        self
    }

    fn failure_class(mut self, class: FailureClass) -> Self {
        self.failure_class = class;
        self
    }

    fn covers<I, S>(mut self, covers: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.covers = covers.into_iter().map(Into::into).collect();
        self
    }

    fn optional(mut self, optional: bool) -> Self {
        self.optional = optional;
        self
    }

    fn evidence_only(mut self, evidence_only: bool) -> Self {
        self.evidence_only = evidence_only;
        self
    }

    fn build(self, action: Action) -> Stage {
        Stage {
            id: self.id,
            name: self.name,
            tier: self.tier,
            group: self.group,
            phase: self.phase,
            inputs: self.inputs,
            cost_ms: self.cost_ms,
            likelihood: self.likelihood,
            exclusivity: self.exclusivity,
            timeout_ms: self.timeout_ms,
            repeats: self.repeats,
            proves: self.proves,
            failure_class: self.failure_class,
            covers: self.covers,
            optional: self.optional,
            evidence_only: self.evidence_only,
            action,
        }
    }
}
