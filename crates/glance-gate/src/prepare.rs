//! `glance-gate prepare --for away`: everything that can be done while the user is still
//! working. It compiles the Swift tools, checks or builds the app bundles, runs the hidden gate
//! (with the ten-run soak and the stored-verdict policy that produces the proof), the hidden
//! chain, the hidden fidelity half and the rehearsal. It ends with `ready` or a named list of
//! what is missing. The away run refuses to start without a fresh manifest from this step.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::away::{AwayFacts, AwaySettings, PREPARED_MANIFEST, plan_away};
use crate::clock::Clock;
use crate::executor::{Executor, ExitStatus, Poll, Priority, StopMode};
use crate::guard::Guard;
use crate::journal::{FileJournal, Journal, ensure_parent};
use crate::plan::{AwayApproval, Host, Plan, Request, plan};
use crate::rehearse::{self, Fact, HostFacts, PathRequest, Scope, SystemFacts, build_path};
use crate::run::{RunOptions, StoredPolicy, run_with};
use crate::schedule::ScheduleOptions;
use crate::stage::CommandSpec;
use crate::stored::{EvidenceDigest, VerdictStore};

pub const PREPARE_SCHEMA: u32 = 1;

/// The manifest the away run verifies. Every compiled tool and every hidden half is recorded
/// with its content digest, and the key is the rehearsal key over the plan, settings and root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparedManifest {
    pub schema: u32,
    pub key: String,
    pub created_ms: u64,
    pub run_id: String,
    pub hidden_run_id: String,
    pub prepared_dir: String,
    pub out_dir: String,
    pub quit_helper: String,
    pub hidden_chain: String,
    pub hidden_fidelity: String,
    pub tools: BTreeMap<String, EvidenceDigest>,
    pub evidence: BTreeMap<String, EvidenceDigest>,
    pub rehearsal_token: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PrepareOutcome {
    pub ready: bool,
    pub findings: Vec<String>,
    pub notes: Vec<String>,
    pub manifest: Option<PreparedManifest>,
}

impl PrepareOutcome {
    fn not_ready(findings: Vec<String>, notes: Vec<String>) -> Self {
        Self {
            ready: false,
            findings,
            notes,
            manifest: None,
        }
    }
}

/// What prepare needs besides the plan. `now_ms` is used for the rehearsal token.
pub struct PrepareRequest<'a> {
    pub host: &'a Host,
    pub settings: &'a AwaySettings,
    pub approval: &'a AwayApproval,
    pub facts: &'a AwayFacts,
    pub run_id: String,
    pub now_ms: u64,
    pub token_path: PathBuf,
    pub schedule: ScheduleOptions,
    /// The existing hidden-watch helper source. The host may name another path.
    pub quit_helper_source: PathBuf,
}

/// The quit helper's source. The lead's hidden-watch directory owns it; an explicit path wins.
pub fn quit_helper_source() -> PathBuf {
    std::env::var_os("GLANCE_QUIT_HELPER_SOURCE")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
                .join("dev/glance-v13/hidden-watch/quit-glance.swift")
        })
}

/// A chain document whose only failed checks are the two safety checks, attributed to the user by
/// the listen-only detector. This is the same rule the runner uses for one scenario attempt: a
/// HIDIdleTime fallback, a harness attribution, an unnameable failure or any other failed check
/// means the failure counts.
fn chain_user_invalid(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Some(start) = text.find("\n{\n").or_else(|| text.find("{\n")) else {
        return false;
    };
    let Ok(data) = serde_json::from_str::<serde_json::Value>(&text[start..]) else {
        return false;
    };
    let scenarios = data
        .get("scenarios")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_else(|| vec![data]);
    let mut failed = 0;
    for scenario in &scenarios {
        let checks = scenario.get("checks").and_then(serde_json::Value::as_array);
        let Some(checks) = checks else {
            // A run that names no check cannot prove what failed.
            return false;
        };
        let named = checks
            .iter()
            .filter(|check| check.get("ok").and_then(serde_json::Value::as_bool) == Some(false))
            .count();
        let reported = scenario
            .get("fail")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as usize;
        if named != reported {
            return false;
        }
        for check in checks {
            if check.get("ok").and_then(serde_json::Value::as_bool) == Some(false) {
                failed += 1;
                let safety = matches!(
                    check.get("id").and_then(serde_json::Value::as_str),
                    Some("real_cursor_unchanged" | "front_app_unchanged")
                );
                let user = check
                    .get("detail")
                    .and_then(|detail| detail.get("attribution"))
                    .and_then(serde_json::Value::as_str)
                    == Some("user");
                let detector = check
                    .get("detail")
                    .and_then(|detail| detail.get("user_input_source"))
                    .and_then(serde_json::Value::as_str)
                    == Some("detector");
                if !safety || !user || !detector {
                    return false;
                }
            }
        }
    }
    failed > 0
}

/// Run the preparation. It is hidden or needs no display; the away run only pays for what this
/// step cannot know yet.
#[allow(clippy::too_many_arguments)]
pub fn prepare(
    request: &PrepareRequest<'_>,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    guard: &mut dyn Guard,
    _journal: &mut dyn Journal,
    host_facts: &dyn HostFacts,
) -> PrepareOutcome {
    let host = request.host;
    let prepared = &request.settings.prepared_dir;
    let out = &request.settings.out_dir;
    let mut findings = Vec::new();
    let mut notes = Vec::new();

    if let Err(error) = std::fs::create_dir_all(prepared) {
        return PrepareOutcome::not_ready(
            vec![format!("create {}: {error}", prepared.display())],
            notes,
        );
    }
    if let Err(error) = ensure_parent(&out.join("progress.log")) {
        return PrepareOutcome::not_ready(
            vec![format!("create {}: {error}", out.display())],
            notes,
        );
    }

    // 1. Compile every Swift tool once, hidden.
    for (label, source, binary) in [
        (
            "real-input gate",
            host.root.join("scripts/real_input_gate.swift"),
            prepared.join("real-input-gate"),
        ),
        (
            "window order",
            host.root.join("scripts/settings-level-order.swift"),
            prepared.join("settings-level-order"),
        ),
        (
            "quit helper",
            request.quit_helper_source.clone(),
            prepared.join("quit-glance"),
        ),
    ] {
        if !source.is_file() {
            findings.push(format!("missing {label} source: {}", source.display()));
            continue;
        }
        let xcrun = if host.root.join("bin/xcrun").is_file() {
            host.root.join("bin/xcrun").to_string_lossy().into_owned()
        } else {
            "xcrun".to_owned()
        };
        let command = CommandSpec::new(&xcrun).args([
            "swiftc".to_owned(),
            "-O".to_owned(),
            source.to_string_lossy().into_owned(),
            "-o".to_owned(),
            binary.to_string_lossy().into_owned(),
        ]);
        match run_one(executor, clock, &command, 300_000) {
            Ok(()) => notes.push(format!("compiled {label}: {}", binary.display())),
            Err(error) => findings.push(format!("compile {label}: {error}")),
        }
    }

    // The user-input detector is an input of the hidden Settings stage. Build it before the
    // hidden run, so the stage has a readable key instead of building it mid-stage.
    let detector_build = host.root.join("tools/vsession/user-input/build.sh");
    if detector_build.is_file() {
        match run_one(
            executor,
            clock,
            &CommandSpec::new(detector_build.to_string_lossy().into_owned()),
            300_000,
        ) {
            Ok(()) => notes.push("built the user-input detector".to_owned()),
            Err(error) => findings.push(format!("build the user-input detector: {error}")),
        }
    } else {
        findings.push(format!(
            "missing user-input detector build script: {}",
            detector_build.display()
        ));
    }

    // The calibration key hashes the real-input gate in the shared build directory.
    let built_gate = prepared.join("real-input-gate");
    if built_gate.is_file() {
        let install = host.root.join("tools/vsession/build/real-input-gate");
        if let Err(error) = std::fs::copy(&built_gate, &install) {
            findings.push(format!("install {}: {error}", install.display()));
        }
    }

    // 2. The three app bundles from the same cargo output, then their identity. They are built
    // before the hidden run and are not touched afterwards, so the proved app is the app the
    // away run measures. The fixed app must be under this checkout's dist/ for the bundle
    // script to write it.
    let expected_fixed = host.root.join("dist/Glance Dev.app");
    if host.app.fixed != expected_fixed {
        findings.push(format!(
            "the fixed app must be {} so preparation builds the app it will measure (set VSESSION_FIXED)",
            expected_fixed.display()
        ));
    }
    for (label, app_name, bundle_id, path, production) in [
        (
            "test app",
            "Glance Dev",
            "com.heyimteee.glance.dev",
            host.root.join("dist/Glance Dev.app"),
            false,
        ),
        // The memory stages launch this bundle, so it must keep the dev identity: a production id
        // would use the user's own settings and permissions (REG-152).
        (
            "measured app",
            "Glance",
            "com.heyimteee.glance.dev",
            host.root.join("dist/Glance.app"),
            false,
        ),
        (
            "production app",
            "GlanceProduction",
            "com.heyimteee.glance",
            host.root.join("dist/GlanceProduction.app"),
            true,
        ),
    ] {
        let bundle = host.root.join("scripts/bundle-macos.sh");
        if !bundle.is_file() {
            findings.push(format!("missing {}", bundle.display()));
            continue;
        }
        let mut command = CommandSpec::new(bundle.to_string_lossy().into_owned())
            .env("GLANCE_APP_NAME", app_name)
            .env("GLANCE_BUNDLE_ID", bundle_id);
        if production {
            command = command.arg("--production");
        }
        match run_one(executor, clock, &command, 1_800_000) {
            Ok(()) if path.exists() => notes.push(format!("built {label}: {}", path.display())),
            Ok(()) => findings.push(format!("the {label} build left no {}", path.display())),
            Err(error) => findings.push(format!("build the {label}: {error}")),
        }
    }
    let identity_out = prepared.join("app-identity.json");
    let identity = CommandSpec::new("python3").args([
        host.root
            .join("scripts/vsession-app-identity.py")
            .to_string_lossy()
            .into_owned(),
        "--dev-app".to_owned(),
        host.root
            .join("dist/Glance Dev.app")
            .to_string_lossy()
            .into_owned(),
        "--prod-app".to_owned(),
        host.root
            .join("dist/GlanceProduction.app")
            .to_string_lossy()
            .into_owned(),
        "--out".to_owned(),
        identity_out.to_string_lossy().into_owned(),
    ]);
    match run_one(executor, clock, &identity, 120_000) {
        Ok(()) => notes.push(format!("app identity: {}", identity_out.display())),
        Err(error) => findings.push(format!("check the app identity: {error}")),
    }
    let peer_build = host.root.join("tools/vsession/peer/build.sh");
    if peer_build.is_file()
        && let Err(error) = run_one(
            executor,
            clock,
            &CommandSpec::new(peer_build.to_string_lossy().into_owned()),
            300_000,
        )
    {
        findings.push(format!("build the peer app: {error}"));
    }
    let peer = host.root.join("tools/vsession/peer/dist/GlancePeer.app");
    if !peer.exists() {
        findings.push(format!("missing peer app: {}", peer.display()));
    }

    if !findings.is_empty() {
        return PrepareOutcome::not_ready(findings, notes);
    }

    // 2b. The bundles were just rebuilt from this checkout, so the app-owned facts resolved
    // before the build (the commit, the executable digest and the bundle id) describe the
    // previous app. Refresh only those three from the app the build left; the ceilings and
    // every other request fact stay exactly as the plan resolved them. The build's own
    // findings above already refused a builder that left no app, so a success here means the
    // bundle exists. A built bundle that has lost one of these facts is a refusal; a host that
    // cannot answer keeps the request's value and names the fact as unchecked.
    let mut facts = request.facts.clone();
    refresh_app_fact(
        "commit",
        expected_fixed.join("Contents/Resources/GlanceCommit"),
        host_facts.app_commit(&expected_fixed),
        &mut facts.app_commit,
        &mut findings,
        &mut notes,
    );
    refresh_app_fact(
        "executable digest",
        expected_fixed.clone(),
        host_facts.app_code_sha256(&expected_fixed),
        &mut facts.app_code_sha256,
        &mut findings,
        &mut notes,
    );
    refresh_app_fact(
        "bundle id",
        expected_fixed.join("Contents/Info.plist"),
        host_facts.app_bundle_id(&expected_fixed),
        &mut facts.app_bundle_id,
        &mut findings,
        &mut notes,
    );
    if !findings.is_empty() {
        return PrepareOutcome::not_ready(findings, notes);
    }

    // 3. The hidden gate with the soak, fresh, with stored verdicts on. One complete run is the
    // only thing `proved` accepts.
    let journal_dir = host.root.join("target/glance-gate");
    let hidden_run_id = format!("{}-hidden", request.run_id);
    let hidden_journal_path = journal_dir.join(format!("{hidden_run_id}.jsonl"));
    let hidden_journal = match FileJournal::create(&hidden_journal_path) {
        Ok(journal) => journal,
        Err(error) => {
            return PrepareOutcome::not_ready(
                vec![format!("create {}: {error}", hidden_journal_path.display())],
                notes,
            );
        }
    };
    let hidden_plan = match build_hidden_plan(host, &hidden_run_id) {
        Ok(plan) => plan,
        Err(error) => return PrepareOutcome::not_ready(vec![error], notes),
    };
    let mut store = VerdictStore::new(journal_dir.join("verdicts"));
    let hidden_report = run_with(
        &hidden_plan,
        executor,
        clock,
        guard,
        &mut { hidden_journal },
        RunOptions {
            stored: Some(&mut store),
            policy: StoredPolicy::Fresh,
        },
    );
    if !hidden_report.verdict.is_pass() {
        findings.push(format!(
            "hidden gate: {} (exit {})",
            hidden_report.verdict.class_name(),
            hidden_report.exit_code
        ));
        for stage in hidden_report
            .stages
            .iter()
            .filter(|stage| !matches!(stage.status, crate::verdict::StageOutcome::Pass))
        {
            findings.push(format!(
                "hidden stage {}: {:?}",
                stage.stage_id, stage.status
            ));
        }
        return PrepareOutcome::not_ready(findings, notes);
    }
    notes.push(format!(
        "hidden gate: {} stages passed in one fresh run ({})",
        hidden_report.stages.len(),
        hidden_run_id
    ));

    // 4. Prove the one complete run. `proved` is the same check the release script calls.
    match crate::proved::prove(host, &mut store, executor, &journal_dir) {
        Ok(proof) if proof.run_id == hidden_run_id => notes.push(format!(
            "proved: {} hidden stages in run {}",
            proof.stages.len(),
            proof.run_id
        )),
        Ok(proof) => {
            findings.push(format!(
                "the proof is from run {}, not the prepared run {}",
                proof.run_id, hidden_run_id
            ));
            return PrepareOutcome::not_ready(findings, notes);
        }
        Err(problems) => {
            findings.push("the hidden run is not a proof".to_owned());
            findings.extend(problems);
            return PrepareOutcome::not_ready(findings, notes);
        }
    }

    // 4b. Keep the proving run's hidden Settings evidence next to the tools, so the away
    // comparison reads the same app's run even if a later hidden run overwrites the live path.
    let hidden_settings_src = host.root.join("target/glance-gate/hidden-settings");
    let hidden_settings_dst = prepared.join("settings-hidden");
    if let Err(error) = std::fs::create_dir_all(&hidden_settings_dst) {
        findings.push(format!("create {}: {error}", hidden_settings_dst.display()));
        return PrepareOutcome::not_ready(findings, notes);
    }
    for name in ["gate.log", "load.log", "summary.json"] {
        let source = hidden_settings_src.join(name);
        if let Err(error) = std::fs::copy(&source, hidden_settings_dst.join(name)) {
            findings.push(format!(
                "copy the proving run's hidden Settings {name} from {}: {error}",
                source.display()
            ));
        }
    }
    if !findings.is_empty() {
        return PrepareOutcome::not_ready(findings, notes);
    }

    // 5. The hidden chain and the hidden fidelity half.
    let hidden_chain = prepared.join("hidden-chain.json");
    // The hidden gate above starts one detector for its own stages, but that detector can be
    // gone by now (a tap that exited) and `prepare_command` itself never started one. The chain's
    // documented retry needs a live detector, so reuse the running one or start exactly one
    // replacement in the dedicated watch directory. `start_user_input` keeps an existing live
    // detector and its file, which is why liveness is asked first and the watch is read back.
    let user_input_watch = match guard.user_input_watch().map(Path::to_path_buf) {
        Some(watch) if guard.user_input_alive() => Some(watch),
        _ => {
            let watch_dir = host.root.join("target/glance-gate/watch");
            let watch = watch_dir.join(format!("user-input-prepare-{}.jsonl", request.run_id));
            let started = std::fs::create_dir_all(&watch_dir)
                .map_err(|error| format!("create {}: {error}", watch_dir.display()))
                .and_then(|()| {
                    guard
                        .start_user_input(&watch)
                        .map_err(|error| format!("start the user-input detector: {error}"))
                });
            match started {
                Ok(()) => guard.user_input_watch().map(Path::to_path_buf),
                Err(error) => {
                    // Fail closed: without a live detector no chain failure can be excused as
                    // the user's, so the failure counts at once.
                    notes.push(format!(
                        "{error}; the hidden chain has no detector and a user move fails it"
                    ));
                    None
                }
            }
        }
    };
    // Sync the executor's spawn-time watch override so `ProcessExecutor::apply_spawn_environment`
    // passes this live watch (or none if no detector is alive) instead of a stale hidden-gate
    // watch file left over from step 4.
    match &user_input_watch {
        Some(watch) => executor.set_user_input_watch(watch),
        None => executor.clear_user_input_watch(),
    }
    let shared_env = [
        ("VSESSION_FIXED", host.app(crate::stage::AppRole::Fixed)),
        ("VSESSION_CTL", host.tool(crate::stage::Tool::Ctl)),
        ("VSESSION_DYLIB", host.tool(crate::stage::Tool::Dylib)),
        ("VSESSION_SCENARIO", host.tool(crate::stage::Tool::Scenario)),
        (
            "GLANCE_PEER_APP",
            host.root
                .join("tools/vsession/peer/dist/GlancePeer.app")
                .to_string_lossy()
                .into_owned(),
        ),
        ("GLANCE_SETTINGS_ABOVE_DISCORD", "1".to_owned()),
        ("GLANCE_PEER_LEVEL", "4".to_owned()),
        ("GLANCE_PEER_ORIGIN", "40,40".to_owned()),
        ("GLANCE_REAL_INPUT_ABOVE_USER", "1".to_owned()),
        (
            "GLANCE_REAL_INPUT_DYLIB",
            host.root
                .join("tools/vsession/build/vpointer.dylib")
                .to_string_lossy()
                .into_owned(),
        ),
    ];
    let mut chain = crate::stage::CommandSpec::new(host.tool(crate::stage::Tool::Scenario)).args([
        "chain".to_owned(),
        "--app".to_owned(),
        host.app(crate::stage::AppRole::Fixed),
        "--activation-debug".to_owned(),
        "immediate".to_owned(),
        "--id".to_owned(),
        "prepare-hidden-chain".to_owned(),
    ]);
    for (key, value) in &shared_env {
        chain = chain.env(*key, value.clone());
    }
    if let Some(watch) = &user_input_watch {
        chain = chain.env(
            "GLANCE_USER_INPUT_WATCH",
            watch.to_string_lossy().into_owned(),
        );
    }
    let mut chain_ok = false;
    for attempt in 1..=3 {
        // A previous attempt's document must never be read as this attempt's. The runner has the
        // same rule for its own output paths.
        if let Err(error) = std::fs::write(&hidden_chain, b"") {
            findings.push(format!("clear {}: {error}", hidden_chain.display()));
            return PrepareOutcome::not_ready(findings, notes);
        }
        match run_one_capture(executor, clock, &chain, 300_000, &hidden_chain) {
            Ok(()) => {
                chain_ok = true;
                break;
            }
            Err(error) => {
                // Only a live detector can vouch for a missing event. A document that claims
                // detector proof after the detector exited is not a user disturbance; the chain
                // failure counts at once.
                let claims_user = chain_user_invalid(&hidden_chain);
                let user_invalid =
                    claims_user && user_input_watch.is_some() && guard.user_input_alive();
                if user_invalid && attempt < 3 {
                    notes.push(format!(
                        "hidden chain attempt {attempt} invalid: real user input; retrying"
                    ));
                    continue;
                }
                if user_invalid {
                    findings.push(
                        "hidden chain: real user input disturbed all 3 attempts; leave the mouse \
                         alone for a minute and rerun"
                            .to_owned(),
                    );
                } else if claims_user {
                    findings.push(format!(
                        "hidden chain: the document claims real user input but the user-input \
                         detector is not running; the failure counts: {error}"
                    ));
                } else {
                    findings.push(format!("hidden chain: {error}"));
                }
                return PrepareOutcome::not_ready(findings, notes);
            }
        }
    }
    if !chain_ok {
        return PrepareOutcome::not_ready(findings, notes);
    }
    let hidden_fidelity = prepared.join("fidelity-hidden.json");
    let mut fidelity = CommandSpec::new("python3").args([
        host.root
            .join("scripts/vsession-fidelity.py")
            .to_string_lossy()
            .into_owned(),
        "--hidden-only".to_owned(),
        "--out".to_owned(),
        hidden_fidelity.to_string_lossy().into_owned(),
    ]);
    for (key, value) in &shared_env {
        fidelity = fidelity.env(*key, value.clone());
    }
    if let Some(watch) = &user_input_watch {
        fidelity = fidelity.env(
            "GLANCE_USER_INPUT_WATCH",
            watch.to_string_lossy().into_owned(),
        );
    }
    if let Err(error) = run_one(executor, clock, &fidelity, 600_000) {
        findings.push(format!("hidden fidelity half: {error}"));
        return PrepareOutcome::not_ready(findings, notes);
    }

    // 6. The rehearsal, with the same plan the away run will use. The user is naturally at the
    // Mac while prepare runs, so `/Applications/Glance.app` may be running and there is no real
    // away approval token yet. The synthetic approval lets the rehearsal cover the plan instead
    // of failing `approval.scope`; it exists only for this walk. Prepare compiles the quit
    // helper but never starts it, and the real away run (and a standalone `rehearse --for away`
    // with the user's approval) still refuses to quit a running Glance unless the user allowed
    // it. The key ignores the permission flag, so this does not invalidate the manifest.
    let rehearsal_approval = request.approval.clone().allowing_quitting_user_glance();
    let away_request = crate::away::AwayRequest {
        approval: rehearsal_approval.clone(),
        settings: request.settings.clone(),
        facts: facts.clone(),
        run_id: request.run_id.clone(),
        require_facts: true,
        now_ms: request.now_ms,
    };
    let away = match plan_away(host, &away_request) {
        Ok(away) => away,
        Err(error) => return PrepareOutcome::not_ready(vec![error.to_string()], notes),
    };
    let built = match build_path(&PathRequest {
        scope: Scope::Away,
        host,
        approval: &rehearsal_approval,
        settings: request.settings,
        facts: &facts,
        run_id: request.run_id.clone(),
        require_facts: true,
        now_ms: request.now_ms,
    }) {
        Ok(built) => built,
        Err(error) => return PrepareOutcome::not_ready(vec![error], notes),
    };
    let rehearsal = rehearse::rehearse(&rehearse::Request {
        scope: Scope::Away,
        plan: &built.plan,
        settings: request.settings,
        approval: &rehearsal_approval,
        root: &host.root,
        token_path: Some(&request.token_path),
        now_ms: request.now_ms,
        facts: host_facts,
        schedule: request.schedule,
    });
    if !rehearsal.passed() {
        findings.extend(rehearsal.findings.iter().map(|finding| finding.line()));
        return PrepareOutcome::not_ready(findings, notes);
    }
    let token = match rehearsal.token {
        Some(token) if token.host_verified => token,
        Some(_) => {
            findings.push(
                "the rehearsal token is not host-verified; run prepare on the Mac".to_owned(),
            );
            return PrepareOutcome::not_ready(findings, notes);
        }
        None => {
            findings.push("the rehearsal wrote no token".to_owned());
            return PrepareOutcome::not_ready(findings, notes);
        }
    };
    notes.push(format!(
        "rehearsal: {} stages, {} checks, token {} (host-verified)",
        rehearsal.stages,
        rehearsal.checks,
        request.token_path.display()
    ));

    // 7. The manifest the away run verifies.
    let key = rehearse::key(
        Scope::Away,
        &away.plan,
        request.settings,
        request.schedule,
        &host.root,
    );
    let mut tools = BTreeMap::new();
    for (name, path) in [
        ("real-input-gate", prepared.join("real-input-gate")),
        (
            "settings-level-order",
            prepared.join("settings-level-order"),
        ),
        ("quit-glance", prepared.join("quit-glance")),
    ] {
        match digest(&path) {
            Some(digest) => {
                tools.insert(
                    name.to_owned(),
                    EvidenceDigest {
                        path: path.to_string_lossy().into_owned(),
                        digest,
                    },
                );
            }
            None => findings.push(format!("missing compiled tool: {}", path.display())),
        }
    }
    let mut evidence = BTreeMap::new();
    for (name, path) in [
        ("hidden-chain", hidden_chain.clone()),
        ("fidelity-hidden", hidden_fidelity.clone()),
        ("app-identity", identity_out.clone()),
        (
            "settings-hidden-gate",
            prepared.join("settings-hidden/gate.log"),
        ),
        (
            "settings-hidden-load",
            prepared.join("settings-hidden/load.log"),
        ),
        (
            "settings-hidden-summary",
            prepared.join("settings-hidden/summary.json"),
        ),
    ] {
        match digest(&path) {
            Some(digest) => {
                evidence.insert(
                    name.to_owned(),
                    EvidenceDigest {
                        path: path.to_string_lossy().into_owned(),
                        digest,
                    },
                );
            }
            None => findings.push(format!("missing hidden evidence: {}", path.display())),
        }
    }
    if !findings.is_empty() {
        return PrepareOutcome::not_ready(findings, notes);
    }
    let manifest = PreparedManifest {
        schema: PREPARE_SCHEMA,
        key,
        created_ms: clock.unix_ms(),
        run_id: request.run_id.clone(),
        hidden_run_id,
        prepared_dir: prepared.to_string_lossy().into_owned(),
        out_dir: out.to_string_lossy().into_owned(),
        quit_helper: prepared.join("quit-glance").to_string_lossy().into_owned(),
        hidden_chain: hidden_chain.to_string_lossy().into_owned(),
        hidden_fidelity: hidden_fidelity.to_string_lossy().into_owned(),
        tools,
        evidence,
        rehearsal_token: request.token_path.to_string_lossy().into_owned(),
    };
    let manifest_path = prepared.join(PREPARED_MANIFEST);
    match write_manifest(&manifest_path, &manifest) {
        Ok(()) => notes.push(format!("manifest: {}", manifest_path.display())),
        Err(error) => return PrepareOutcome::not_ready(vec![error], notes),
    }
    let _ = token;
    PrepareOutcome {
        ready: true,
        findings,
        notes,
        manifest: Some(manifest),
    }
}

/// Apply one app-owned fact the bundle build just produced. `Missing` is a real answer from a
/// built app and refuses the preparation; `Unreadable` means this host/fake cannot answer it,
/// so the request's value is kept and the fact is named as unchecked. That keeps the old facts
/// only when the reader cannot answer, never when the freshly built app says they are gone.
fn refresh_app_fact(
    label: &str,
    path: PathBuf,
    fact: Fact<String>,
    target: &mut String,
    findings: &mut Vec<String>,
    notes: &mut Vec<String>,
) {
    match fact {
        Fact::Known(value) => *target = value,
        Fact::Missing => findings.push(format!(
            "the built fixed app has no {label} ({}); rebuild it",
            path.display()
        )),
        Fact::Unreadable(reason) => notes.push(format!(
            "the built fixed app's {label} was not readable ({reason}); keeping the request's value"
        )),
    }
}

fn build_hidden_plan(host: &Host, run_id: &str) -> Result<Plan, String> {
    let table = crate::catalog::hidden_gate(host);
    plan(&table, &Request::hidden(run_id.to_owned()), host).map_err(|error| error.to_string())
}

fn digest(path: &Path) -> Option<String> {
    crate::digest::file(path)
}

pub fn write_manifest(path: &Path, manifest: &PreparedManifest) -> Result<(), String> {
    ensure_parent(path).map_err(|error| format!("create {}: {error}", path.display()))?;
    let text = serde_json::to_string_pretty(manifest)
        .map_err(|error| format!("serialise {}: {error}", path.display()))?;
    std::fs::write(path, format!("{text}\n"))
        .map_err(|error| format!("write {}: {error}", path.display()))
}

/// Read the preparation manifest and check every digest and the plan key. The away command
/// calls this before it touches the user's app; a missing or stale manifest is a refusal.
pub fn require_prepared(
    host: &Host,
    plan: &Plan,
    settings: &AwaySettings,
    schedule: ScheduleOptions,
) -> Result<PreparedManifest, Vec<String>> {
    let path = settings.prepared_dir.join(PREPARED_MANIFEST);
    let mut problems = Vec::new();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            return Err(vec![format!(
                "no preparation at {}: {error}; run `glance-gate prepare --for away` while the user works",
                path.display()
            )]);
        }
    };
    let manifest: PreparedManifest = match serde_json::from_str(&text) {
        Ok(manifest) => manifest,
        Err(error) => {
            return Err(vec![format!(
                "the preparation at {} is unreadable: {error}",
                path.display()
            )]);
        }
    };
    if manifest.schema != PREPARE_SCHEMA {
        problems.push(format!(
            "the preparation has schema {}, not {PREPARE_SCHEMA}",
            manifest.schema
        ));
    }
    let key = rehearse::key(Scope::Away, plan, settings, schedule, &host.root);
    if manifest.key != key {
        problems.push(
            "the preparation does not cover these inputs (source, scripts, tools, app, settings or plan changed)"
                .to_owned(),
        );
    }
    for (name, entry) in manifest.tools.iter().chain(manifest.evidence.iter()) {
        match digest(Path::new(&entry.path)) {
            Some(now) if now == entry.digest => {}
            Some(_) => problems.push(format!("{name} changed since the preparation")),
            None => problems.push(format!("{name} is missing: {}", entry.path)),
        }
    }
    if !Path::new(&manifest.rehearsal_token).exists() {
        problems.push(format!(
            "the rehearsal token is missing: {}",
            manifest.rehearsal_token
        ));
    }
    if problems.is_empty() {
        Ok(manifest)
    } else {
        Err(problems)
    }
}

/// One command with a deadline. The executor owns the child; a timeout stops only that handle.
fn run_one(
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    command: &CommandSpec,
    timeout_ms: u64,
) -> Result<(), String> {
    let handle = executor
        .start(command, Priority::Background)
        .map_err(|error| error.to_string())?;
    let started = clock.now_ms();
    loop {
        match executor.poll(&handle).map_err(|error| error.to_string())? {
            Poll::Finished(ExitStatus {
                code: Some(0),
                signal: None,
            }) => return Ok(()),
            Poll::Finished(status) => {
                return Err(format!("{status}"));
            }
            Poll::Running => {
                if clock.now_ms().saturating_sub(started) > timeout_ms {
                    drop(executor.stop(&handle, StopMode::ProcessGroup));
                    return Err(format!("timed out after {timeout_ms} ms"));
                }
                clock.sleep_ms(50);
            }
        }
    }
}

/// A command whose stdout is the document prepare keeps (the hidden chain).
fn run_one_capture(
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    command: &CommandSpec,
    timeout_ms: u64,
    path: &Path,
) -> Result<(), String> {
    let handle = executor
        .start(command, Priority::Background)
        .map_err(|error| error.to_string())?;
    let started = clock.now_ms();
    loop {
        match executor.poll(&handle).map_err(|error| error.to_string())? {
            Poll::Finished(status) => {
                // Capture the document whatever the exit status: the retry rule has to read why
                // the chain failed. A timeout leaves the pre-emptied file empty, so a partial or
                // stale document can never be classified as user input.
                let text = executor
                    .output(&handle)
                    .map_err(|error| error.to_string())?;
                executor
                    .write_text(&path.to_string_lossy(), &text)
                    .map_err(|error| error.to_string())?;
                if status.is_success() {
                    return Ok(());
                }
                return Err(format!("{status}"));
            }
            Poll::Running => {
                if clock.now_ms().saturating_sub(started) > timeout_ms {
                    drop(executor.stop(&handle, StopMode::ProcessGroup));
                    return Err(format!("timed out after {timeout_ms} ms"));
                }
                clock.sleep_ms(50);
            }
        }
    }
}

/// The SystemFacts adapter is what the CLI uses; tests inject their own.
pub fn system_host_facts() -> SystemFacts {
    SystemFacts::new()
}
