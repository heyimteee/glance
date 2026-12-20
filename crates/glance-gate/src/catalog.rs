//! Today's hidden Gate as data. Every invocation, argument, environment variable and
//! expected-failure target is copied from `scripts/vsession-mac-gate.sh`,
//! `scripts/vsession-soak.sh` and the hidden memory stage of `scripts/verify-release-gate.sh`.
//! The scripts themselves stay untouched.

use crate::plan::{Host, StageTable};
use crate::preflight::{
    PreflightCheck, PreflightFailure, PreflightSpec, command, command_check, optional_command_check,
};
use crate::stage::{
    Action, AppRole, CommandSpec, Exclusivity, ExitClass, Input, Phase, Resources,
    ScenarioExpectation, Stage, StageGroup, Storable, Tier, Tool,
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
        deferred: Vec::new(),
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
        PreflightCheck {
            id: "preflight.app.not-running".to_owned(),
            description: "refuse a dev Glance the gate did not start".to_owned(),
            failure: PreflightFailure::Environment,
            spec: PreflightSpec::NoRunningAppUnder { app: fixed.clone() },
        },
        PreflightCheck {
            id: "preflight.app.not-quick".to_owned(),
            description: "refuse a quick-marked bundle for a hidden or away run".to_owned(),
            failure: PreflightFailure::Environment,
            spec: PreflightSpec::AppNotQuick { app: fixed.clone() },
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

/// A scenario row in the hidden Gate. Repeats use `{n}` in the id and `--id` value.
struct Row {
    id: &'static str,
    name: &'static str,
    app: AppRole,
    scenario: &'static str,
    id_arg: &'static str,
    activation: bool,
    expect: &'static [&'static str],
    likelihood: u8,
    cost_ms: u64,
    proves: &'static str,
    covers: &'static [&'static str],
    env: &'static [(&'static str, &'static str)],
    flags: &'static [&'static str],
    id_last: bool,
    repeat: u32,
    resources: Resources,
}

macro_rules! row {
    ($id:literal, $name:literal, $app:ident, $scenario:literal, $id_arg:literal, $activation:expr, $expect:expr, $likelihood:expr, $cost:expr, $proves:literal, $covers:expr) => {
        Row {
            id: $id,
            name: $name,
            app: AppRole::$app,
            scenario: $scenario,
            id_arg: $id_arg,
            activation: $activation,
            expect: $expect,
            likelihood: $likelihood,
            cost_ms: $cost,
            proves: $proves,
            covers: $covers,
            env: &[],
            flags: &[],
            id_last: false,
            repeat: 1,
            resources: Resources::NONE,
        }
    };
}

#[rustfmt::skip]
const ROWS: &[Row] = &[
    row!("scenario.preflight.fixed", "scenario preflight", Fixed, "preflight", "gate-preflight", true, &[], 5, 4_000, "the virtual-session preflight and hidden-leak checks pass", &[]),
    row!("scenario.hidden-flow.fixed", "hidden flow (fixed build)", Fixed, "hidden-flow", "gate-hidden-flow", true, &[], 5, 6_000, "the user path hover -> gear -> Settings -> keys works below the wallpaper", &["REG-156", "REG-167", "REG-T104-1"]),
    Row { env: &[("GLANCE_VCAPTUREBLANK", "1")], ..row!("scenario.hidden-flow.blank.canary", "hidden flow blank-capture canary run", Fixed, "hidden-flow", "gate-hidden-flow-blank-canary", true, &["hidden_settings_captured"], 1, 6_000, "a blank opaque Settings capture still fails hidden_settings_captured, so content is not certified by opacity alone (REG-T104-1)", &["REG-T104-1"]) },
    row!("scenario.reg027.fixed", "REG-027 hover with Settings behind another app (fixed)", Fixed, "reg027", "gate-reg027-fixed", true, &[], 4, 5_000, "hover is suspended while Settings is open behind another app", &["REG-027"]),
    row!("scenario.reg027.canary", "REG-027 canary (must fail the named check)", Canary027, "reg027", "gate-reg027-canary", true, &["hover_opens_with_settings_behind_another_app"], 1, 5_000, "the REG-027 check can still fail (canary)", &["REG-027"]),
    row!("scenario.reg076.fixed", "REG-076 routed click (fixed)", Fixed, "reg076", "gate-reg076-fixed", true, &[], 4, 5_000, "a hidden placeholder never swallows a routed Settings click", &["REG-076"]),
    row!("scenario.reg076.canary", "REG-076 canary (must fail the named check)", Pre076, "reg076", "gate-reg076-canary", true, &["routed_click_changes_toggle"], 1, 5_000, "the REG-076 routed-click check can still fail (canary)", &["REG-076"]),
    row!("scenario.activation.fixed", "activation (fixed)", Fixed, "activation", "gate-act-fixed", true, &[], 3, 4_000, "an explicit activation request succeeds and Settings becomes key", &["REG-155"]),
    row!("scenario.activation.canary", "activation canary (must fail the named checks)", CanaryActivation, "activation", "gate-act-canary", true, &["settings_activation_grants_active", "settings_becomes_key"], 1, 4_000, "the activation checks can still fail on the selector-patched build (REG-155)", &["REG-155"]),
    row!("scenario.menu-settings.fixed", "status menu to Settings (fixed)", Fixed, "menu-settings", "gate-menu", true, &[], 3, 4_000, "the real status-menu path opens Settings without a direct action", &["REG-076"]),
    Row { flags: &["--no-settings-qa"], ..row!("scenario.reg-t155.fixed", "settings inactive keys (REG-T155)", Fixed, "reg-t155", "gate-reg-t155", false, &[], 5, 5_000, "an inactive Settings open keeps the keyboard with the user app; the first click is still delivered (REG-T155-1)", &["REG-T155-1"]) },
    row!("scenario.settings-close-focus.fixed", "Settings close focus (fixed)", Fixed, "settings-close-focus", "gate-settings-close-focus", false, &[], 3, 4_000, "closing Settings requests no activation on close (REG-195)", &["REG-195"]),
    row!("scenario.settings-size.fixed", "Settings default size and reopen", Fixed, "settings-size", "gate-settings-size", true, &[], 2, 4_000, "Settings opens at 720x620 and a user resize survives reopen", &[]),
    row!("scenario.reg157.cold-first-hover", "REG-157 cold first hover -> gear", Fixed, "gear-click-right-after-wake", "gate-reg157-cold-first-hover", true, &[], 2, 5_000, "the hidden occlusion override keeps the cold first hover and gear click working (REG-157)", &["REG-157"]),
    Row { repeat: 3, ..row!("scenario.settings-scroll.fixed.{n}", "Settings scroll (fixed) run {n}", Fixed, "settings-scroll", "gate-scroll-fixed-{n}", true, &[], 2, 5_000, "the page shell moves with a routed scroll", &["REG-076"]) },
    Row { repeat: 3, ..row!("scenario.settings-scroll.canary.{n}", "Settings scroll canary run {n}", Pre076, "settings-scroll", "gate-scroll-canary-{n}", true, &["page_scroll_moves_page"], 1, 5_000, "the scroll check can still fail on the placeholder canary (REG-076)", &["REG-076"]) },
    Row { repeat: 3, resources: Resources::NONE.pasteboard().hotkeys(), ..row!("scenario.shelf-hotkey.fixed.{n}", "Shelf Cmd+V hotkey (fixed) run {n}", Fixed, "shelf-hotkey", "gate-hotkey-fixed-{n}", true, &[], 2, 5_000, "the in-process hotkey stages a private item and releases it after pointer-leave", &["REG-047"]) },
    Row { repeat: 3, env: &[("GLANCE_VHOTKEYLEAK", "1")], resources: Resources::NONE.pasteboard().hotkeys(), ..row!("scenario.shelf-hotkey.leak-canary.{n}", "Shelf hotkey leak canary run {n}", Fixed, "shelf-hotkey", "gate-hotkey-leak-{n}", true, &["hotkey_released_after_reset"], 1, 5_000, "the hotkey leak canary still fails the release check (REG-047)", &["REG-047"]) },
    Row { repeat: 3, env: &[("GLANCE_VHOTKEY", "0")], resources: Resources::NONE.pasteboard().hotkeys(), ..row!("scenario.shelf-hotkey.off-canary.{n}", "Shelf hotkey off canary run {n}", Fixed, "shelf-hotkey", "gate-hotkey-off-{n}", true, &["hotkey_registered_when_expanded", "shelf_cmd_v_stages_private_item"], 1, 5_000, "the not-registered canary still fails both hotkey checks (REG-047)", &["REG-047"]) },
    Row { repeat: 3, id_last: true, env: &[("GLANCE_VOCCLUSION", "0")], ..row!("scenario.reg157.negative.{n}", "REG-157 override-off negative run {n}", Fixed, "gear-click-right-after-wake-negative", "gate-reg157-negative-{n}", true, &["occlusion_override_on_regions_expanded", "occlusion_override_on_gear_opens"], 1, 5_000, "the occlusion override is what makes the cold first hover work (REG-157, REG-164)", &["REG-157", "REG-164"]) },
];

fn from_row(host: &Host, row: &Row) -> Vec<Stage> {
    (1..=row.repeat)
        .map(|run| {
            let id = row.id.replace("{n}", &run.to_string());
            let id_arg = row.id_arg.replace("{n}", &run.to_string());
            let expectation = if row.expect.is_empty() {
                ScenarioExpectation::Pass
            } else {
                canary(row.expect)
            };
            scenario_stage(
                host,
                &id,
                row.name,
                row.app,
                row.scenario,
                &id_arg,
                row.activation,
                expectation,
                row.likelihood,
                row.cost_ms,
                row.proves,
                row.covers,
                row.flags,
                row.env,
                row.id_last,
                row.resources,
            )
        })
        .collect()
}

/// Stages that prove a console-only mechanism, by id prefix, with the reason they do not run on
/// a Stage host. The REG-157 negatives switch the dylib's occlusion override off to prove that
/// hiding windows below the user's wallpaper needs it; a Stage session hides nothing from a
/// user, and its occlusion differs (with the override off the gear still opened there, so the
/// negative cannot fail for the reason it names). The positive REG-157 stage still runs.
pub const STAGE_HOST_NOT_APPLICABLE: &[(&str, &str)] = &[
    (
        "scenario.reg157.negative.",
        "proves the console hiding mechanism's occlusion override; a Stage host hides nothing and \
         occludes differently (REG-157 positive stage still runs)",
    ),
    (
        "away.record.calibration",
        "writes the release calibration record; a Stage Host does not certify a release, the \
         reference host does (ADR 0014)",
    ),
    (
        "away.final",
        "certifies the release against the absolute ceilings; only the reference host's physical \
         panel certifies (ADR 0014; the Stage Host judges timing by away.settings.ab)",
    ),
    (
        "away.quiet",
        "waits for the console user to stop touching the input devices; a Stage host's session \
         has no user (the console user's input never reaches it), and its listen-only detector \
         needs an Input Monitoring grant the test account does not have",
    ),
];

/// Why `id` does not run on `host`, if it does not.
pub fn not_applicable(host: &Host, id: &str) -> Option<&'static str> {
    if host.profile != crate::plan::HostProfile::Stage {
        return None;
    }
    STAGE_HOST_NOT_APPLICABLE
        .iter()
        .find(|(prefix, _)| id.starts_with(prefix))
        .map(|(_, reason)| *reason)
}

/// The stage ids of the full catalog that `host` leaves out, with the reason.
pub fn not_applicable_stages(host: &Host) -> Vec<(String, &'static str)> {
    all_stages(host)
        .into_iter()
        .filter_map(|stage| not_applicable(host, &stage.id).map(|reason| (stage.id, reason)))
        .collect()
}

/// The stage list. The planner reorders it by likelihood divided by cost. A Stage host leaves out
/// [`STAGE_HOST_NOT_APPLICABLE`].
pub fn stages(host: &Host) -> Vec<Stage> {
    let mut stages = all_stages(host);
    stages.retain(|stage| not_applicable(host, &stage.id).is_none());
    stages
}

fn all_stages(host: &Host) -> Vec<Stage> {
    let mut stages: Vec<Stage> = ROWS.iter().flat_map(|row| from_row(host, row)).collect();

    stages.push(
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
        .resources(Resources::NONE.single_session())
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
    );

    stages.push(
        Draft::hidden("script.settings-seam", "Settings typed seam")
            .inputs(script_inputs(Tool::SettingsSeam, "scripts/vsession-settings-seam.sh"))
            .resources(
                Resources::NONE
                    .single_session()
                    .cargo_build()
                    .dist_output(),
            )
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
            .resources(
                Resources::NONE
                    .single_session()
                    .cargo_build()
                    .dist_output(),
            )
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
            .resources(Resources::NONE.cargo_build())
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

    // Hidden Settings stays in the hidden gate, before the user leaves, until an audit shows
    // check by check that the visible Settings stage catches everything it does. Its timing half
    // is evidence only (ADR 0006); the structural half is a hard check.
    let hidden_settings = host.root.join("target/glance-gate/hidden-settings");
    stages.push(
        Draft::hidden("settings.hidden", "hidden Settings gate")
            .group(StageGroup::HiddenSettings)
            .resources(Resources::NONE.single_session())
            .inputs(vec![
                Input::Constant("glance-gate.stage/v1".to_owned()),
                Input::HostOs,
                Input::MacosBuild,
                Input::Display,
                Input::Hardware,
                Input::HarnessProtocol,
                Input::Ceilings,
                Input::App(AppRole::Fixed),
                Input::Script("scripts/gate-settings.sh".to_owned()),
                Input::Path {
                    key: "user-input-detect".to_owned(),
                    path: host
                        .root
                        .join("tools/vsession/user-input/build/user-input-detect")
                        .to_string_lossy()
                        .into_owned(),
                },
                Input::Toolchain,
            ])
            .cost(196_000)
            .likelihood(4)
            .timeout(900_000)
            .allowed_exit_codes(vec![75])
            .evidence_only(true)
            .not_storable(
                "the hidden timing is evidence only and the visible Settings gate certifies the \
                 latency; a stored timing pass would claim more than the gate does",
            )
            .proves("hidden Settings has no structural failure and no clipped row")
            .covers(["REG-187"])
            .evidence(
                hidden_settings
                    .join("gate.log")
                    .to_string_lossy()
                    .into_owned(),
            )
            .evidence(
                hidden_settings
                    .join("summary.json")
                    .to_string_lossy()
                    .into_owned(),
            )
            .evidence(
                hidden_settings
                    .join("load.log")
                    .to_string_lossy()
                    .into_owned(),
            )
            .build(Action::Command {
                command: script_command(
                    host,
                    "scripts/gate-settings.sh",
                    &["--hidden"],
                    &[
                        ("GLANCE_GATE_APP", host.app(AppRole::Fixed)),
                        ("GLANCE_HIDDEN_APP", host.app(AppRole::Fixed)),
                        (
                            "GLANCE_GATE_ARTIFACTS",
                            hidden_settings.to_string_lossy().into_owned(),
                        ),
                        (
                            "GLANCE_GATE_OUT",
                            hidden_settings
                                .join("gate.log")
                                .to_string_lossy()
                                .into_owned(),
                        ),
                        ("GLANCE_PEER_ORIGIN", "40,40".to_owned()),
                        ("GLANCE_REAL_INPUT_ABOVE_USER", "1".to_owned()),
                        (
                            "GLANCE_REAL_INPUT_DYLIB",
                            host.root
                                .join("tools/vsession/build/vpointer.dylib")
                                .to_string_lossy()
                                .into_owned(),
                        ),
                    ],
                ),
            }),
    );
    stages.push(
        Draft::hidden("settings.hidden.check", "hidden Settings structural result")
            .group(StageGroup::HiddenSettings)
            .evidence_only(true)
            .phase(Phase::Epilogue)
            .cost(100)
            .likelihood(4)
            .timeout(60_000)
            .not_storable("typed document check; rerun is cheap")
            .proves("a hidden Settings structural failure is never swallowed by a timing warning")
            .build(Action::Check {
                check: crate::stage::ArtifactCheck::HiddenSettingsSummary {
                    summary: hidden_settings
                        .join("summary.json")
                        .to_string_lossy()
                        .into_owned(),
                    gate_log: hidden_settings
                        .join("gate.log")
                        .to_string_lossy()
                        .into_owned(),
                },
            }),
    );

    // The hidden memory stage stays in the run before the user leaves. `verify-release-gate.sh`
    // has no memory-only hidden entry point today; `--functional --hidden` is its existing entry,
    // and it repeats the hidden tier. The lead's scripts branch may add a cheaper one; until it
    // does, the cost is hidden and the away run does not pay it.
    stages.push(
        Draft::hidden(
            "release-gate.hidden-memory",
            "hidden release-gate memory evidence",
        )
        .group(StageGroup::HiddenMemory)
        .phase(Phase::Evidence)
        .evidence_only(true)
        .resources(Resources::NONE.single_session().peer())
        .not_storable(
            "verify-release-gate.sh builds and drives the whole Gate; this stage does not \
             enumerate that script's input closure",
        )
        .failure_class(FailureClass::Harness)
        .inputs(vec![
            Input::Constant("glance-gate.stage/v1".to_owned()),
            Input::HostOs,
            Input::MacosBuild,
            Input::Display,
            Input::Hardware,
            Input::HarnessProtocol,
            Input::Ceilings,
            Input::Tool(Tool::VerifyReleaseGate),
            Input::Script("scripts/verify-release-gate.sh".to_owned()),
            Input::Tool(Tool::Ctl),
            Input::Tool(Tool::VsSessionLoad),
            Input::Tool(Tool::Footprint),
            Input::App(AppRole::Release),
            Input::Path {
                key: "user-input-detect".to_owned(),
                path: host
                    .root
                    .join("tools/vsession/user-input/build/user-input-detect")
                    .to_string_lossy()
                    .into_owned(),
            },
            Input::Constant("verify-release-gate:--functional --hidden --memory-only".to_owned()),
            Input::Constant(format!(
                "GLANCE_HIDDEN_DEV_APP={}",
                host.app(AppRole::Fixed)
            )),
        ])
        .cost(176_000)
        .likelihood(1)
        .timeout(900_000)
        .proves(
            "hidden memory is evidence only; it certifies nothing and is deferred to the visible \
             tier (ADR 0006, REG-187, REG-T152-1)",
        )
        .covers(["REG-183", "REG-187", "REG-T152-1"])
        .build(Action::Command {
            command: script_command(
                host,
                "scripts/verify-release-gate.sh",
                &["--functional", "--hidden", "--memory-only"],
                &[
                    ("GLANCE_HIDDEN_DEV_APP", host.app(AppRole::Fixed)),
                    ("VSESSION_FIXED", host.app(AppRole::Fixed)),
                ],
            ),
        }),
    );

    // A stored soak verdict means exactly "these ten chained runs passed for these inputs". It is
    // never extra confidence: reusing it adds no runs and no statistical power.
    stages.push(
        Draft::hidden("soak.chained-10", "hidden soak (10 chained runs)")
            .group(StageGroup::Soak)
            .inputs(vec![
                Input::Constant("glance-gate.stage/v1".to_owned()),
                Input::HostOs,
                Input::MacosBuild,
                Input::Display,
                Input::Hardware,
                Input::HarnessProtocol,
                Input::Ceilings,
                Input::Tool(Tool::Soak),
                Input::Script("scripts/vsession-soak.sh".to_owned()),
                Input::Constant("10".to_owned()),
                Input::Constant("VSESSION_SOAK_MODE=chained".to_owned()),
                Input::App(AppRole::Fixed),
                Input::Tool(Tool::Ctl),
                Input::Tool(Tool::Scenario),
                Input::Tool(Tool::Dylib),
                user_input_detect(host),
                Input::SourceTree,
                Input::Toolchain,
            ])
            .resources(Resources::NONE.single_session())
            .cost(288_000)
            .likelihood(1)
            .timeout(900_000)
            .repeats(10)
            .failure_class(FailureClass::Product)
            .exit_class(75, FailureClass::Environment)
            .proves(
                "these ten valid chained hidden runs passed; user-disturbed runs are invalid, \
                 recorded and repeated, and a stored verdict repeats that proof",
            )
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
        Draft::hidden("probe.focus.end", "focus probe after the scenarios")
            .group(StageGroup::Probe)
            .phase(Phase::Epilogue)
            .optional(true)
            .no_session()
            .resources(Resources::NONE.focus())
            .inputs({
                let mut inputs = base_inputs();
                inputs.push(Input::Tool(Tool::FocusProbe));
                inputs
            })
            .not_storable(
                "observes the live front app and cursor after the run, not an app artifact; a \
                 stored pass would not prove the current desktop state",
            )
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

/// The environment name the Host reads for an app role.
fn app_env_name(role: AppRole) -> &'static str {
    match role {
        AppRole::Fixed => "VSESSION_FIXED",
        AppRole::Canary027 => "VSESSION_CANARY027",
        AppRole::Pre076 => "VSESSION_PRE076",
        AppRole::CanaryActivation => "VSESSION_CANARY_ACT",
        AppRole::Release => "GLANCE_GATE_RELEASE_APP",
    }
}

fn script_command(host: &Host, script: &str, args: &[&str], env: &[(&str, String)]) -> CommandSpec {
    let mut command = CommandSpec::new(host.root.join(script).to_string_lossy().into_owned());
    command = command.args(args.iter().map(|arg| (*arg).to_owned()));
    // Every script gets the exact app and tool paths it may read. The scripts' own defaults
    // point at an old checkout; the runner never lets one be used.
    for (key, value) in [
        ("VSESSION_FIXED", host.app(AppRole::Fixed)),
        ("VSESSION_CTL", host.tool(Tool::Ctl)),
        ("VSESSION_DYLIB", host.tool(Tool::Dylib)),
        ("VSESSION_SCENARIO", host.tool(Tool::Scenario)),
    ] {
        command = command.env(key, value);
    }
    for (key, value) in env {
        command = command.env(*key, value.clone());
    }
    command
}

fn script_inputs(tool: Tool, script: &str) -> Vec<Input> {
    let mut inputs = base_inputs();
    inputs.push(Input::Tool(tool));
    inputs.push(Input::Script(script.to_owned()));
    inputs.push(Input::Tool(Tool::Ctl));
    inputs.push(Input::Tool(Tool::Dylib));
    inputs.push(Input::Tool(Tool::Scenario));
    inputs.push(Input::App(AppRole::Fixed));
    // The script may build its own app or binary and run Python helpers. The whole tree plus the
    // toolchain is one over-inclusive input; anything outside it (the fixed app, a prebuilt tool)
    // is its own input above.
    inputs.push(Input::SourceTree);
    inputs.push(Input::Toolchain);
    inputs
}

fn base_inputs() -> Vec<Input> {
    vec![
        Input::Constant("glance-gate.stage/v1".to_owned()),
        Input::HostOs,
        Input::MacosBuild,
        Input::Display,
        Input::Hardware,
        Input::HarnessProtocol,
        Input::Ceilings,
    ]
}

/// The listen-only detector the runner starts for every hidden stage. A change to it changes
/// attribution and retries, so every stage that can excuse a safety failure keys its content.
fn user_input_detect(host: &Host) -> Input {
    Input::Path {
        key: "user-input-detect".to_owned(),
        path: host
            .root
            .join("tools/vsession/user-input/build/user-input-detect")
            .to_string_lossy()
            .into_owned(),
    }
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
    flags: &[&str],
    app_env: &[(&str, &str)],
    id_last: bool,
    resources: Resources,
) -> Stage {
    let mut command =
        CommandSpec::new(host.tool(Tool::Scenario)).args([scenario, "--app", &host.app(app)]);
    // Declare the host override the Host read, so the controlled environment is explicit and
    // the parent value is never "dropped" while its effect is in the key. The app path is
    // canonicalised through the declared `Input::App`.
    command = command.env(app_env_name(app), host.app(app));
    for (key, value) in [
        ("VSESSION_CTL", host.tool(Tool::Ctl)),
        ("VSESSION_DYLIB", host.tool(Tool::Dylib)),
        ("VSESSION_SCENARIO", host.tool(Tool::Scenario)),
    ] {
        command = command.env(key, value);
    }
    if activation_debug {
        command = command.args(["--activation-debug", "immediate"]);
    }
    for flag in flags {
        command = command.arg(*flag);
    }
    command = command.args(["--id", scenario_id]);
    for (key, value) in app_env {
        command = command.args(["--env", &format!("{key}={value}")]);
    }
    if let ScenarioExpectation::Canary { must_fail } = &expectation {
        command = command.arg(format!("--expect-fail={}", must_fail.join(",")));
    }
    let id_index = if id_last {
        command.args.iter().position(|arg| arg == "--id")
    } else {
        None
    };
    if let Some(index) = id_index {
        let flag = command.args.remove(index);
        let value = command.args.remove(index);
        command.args.push(flag);
        command.args.push(value);
    }
    let mut inputs = base_inputs();
    inputs.push(Input::App(app));
    inputs.push(Input::Tool(Tool::Scenario));
    inputs.push(Input::Tool(Tool::Dylib));
    inputs.push(Input::Scenario(scenario.to_owned()));
    inputs.push(user_input_detect(host));
    for (key, value) in app_env {
        inputs.push(Input::Constant(format!("app-env.{key}={value}")));
    }
    Stage {
        id: id.to_owned(),
        name: name.to_owned(),
        tier: Tier::Hidden,
        group: StageGroup::HiddenGate,
        phase: Phase::Normal,
        order: None,
        inputs,
        resources,
        cost_ms,
        likelihood,
        exclusivity: Exclusivity::HIDDEN,
        timeout_ms: 120_000,
        repeats: 1,
        starts_session: true,
        proves: proves.to_owned(),
        failure_class: FailureClass::Product,
        exit_classes: Vec::new(),
        covers: covers.iter().map(|cover| (*cover).to_owned()).collect(),
        optional: false,
        evidence_only: false,
        storable: Storable::Storable,
        warn_only: false,
        certification: false,
        allowed_exit_codes: Vec::new(),
        stdout_path: None,
        evidence: Vec::new(),
        action: Action::Scenario {
            command,
            scenario: scenario.to_owned(),
            expectation,
        },
    }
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
    resources: Resources,
    cost_ms: u64,
    likelihood: u8,
    exclusivity: Exclusivity,
    timeout_ms: u64,
    repeats: u32,
    starts_session: bool,
    proves: String,
    failure_class: FailureClass,
    exit_classes: Vec<ExitClass>,
    covers: Vec<String>,
    optional: bool,
    evidence_only: bool,
    storable: Storable,
    warn_only: bool,
    evidence: Vec<String>,
    stage_allowed_exit_codes: Vec<i32>,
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
            resources: Resources::NONE,
            cost_ms: 10_000,
            likelihood: 3,
            exclusivity: Exclusivity::HIDDEN,
            timeout_ms: 120_000,
            repeats: 1,
            starts_session: true,
            proves: String::new(),
            failure_class: FailureClass::Product,
            exit_classes: Vec::new(),
            covers: Vec::new(),
            optional: false,
            evidence_only: false,
            storable: Storable::Storable,
            warn_only: false,
            evidence: Vec::new(),
            stage_allowed_exit_codes: Vec::new(),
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

    fn resources(mut self, resources: Resources) -> Self {
        self.resources = resources;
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

    fn no_session(mut self) -> Self {
        self.starts_session = false;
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

    fn exit_class(mut self, code: i32, class: FailureClass) -> Self {
        self.exit_classes
            .push(crate::stage::ExitClass { code, class });
        self
    }

    fn allowed_exit_codes(mut self, codes: Vec<i32>) -> Self {
        self.stage_allowed_exit_codes = codes;
        self
    }

    fn evidence(mut self, path: impl Into<String>) -> Self {
        self.evidence.push(path.into());
        self
    }

    fn not_storable(mut self, reason: &str) -> Self {
        self.storable = Storable::Unstorable {
            reason: reason.to_owned(),
        };
        self
    }

    fn build(self, action: Action) -> Stage {
        Stage {
            id: self.id,
            name: self.name,
            tier: self.tier,
            group: self.group,
            phase: self.phase,
            order: None,
            inputs: self.inputs,
            resources: self.resources,
            cost_ms: self.cost_ms,
            likelihood: self.likelihood,
            exclusivity: self.exclusivity,
            timeout_ms: self.timeout_ms,
            repeats: self.repeats,
            starts_session: self.starts_session,
            proves: self.proves,
            failure_class: self.failure_class,
            exit_classes: self.exit_classes,
            covers: self.covers,
            optional: self.optional,
            evidence_only: self.evidence_only,
            storable: self.storable,
            warn_only: self.warn_only,
            certification: false,
            stdout_path: None,
            evidence: self.evidence,
            allowed_exit_codes: self.stage_allowed_exit_codes,
            action,
        }
    }
}
