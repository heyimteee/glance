//! `glance-gate`: the dev-only Gate runner. `plan`/`dry-run` is pure and works on Linux;
//! `run` executes through the real adapters and is macOS-only for now.

use std::path::PathBuf;

use glance_gate::away::{
    AwayFacts, AwayPlan, AwayReport, AwayRequest, AwayRun, AwaySettings, plan_away, run_away,
};
use glance_gate::catalog::hidden_gate;
use glance_gate::clock::SystemClock;
use glance_gate::journal::FileJournal;
use glance_gate::plan::{AwayApproval, Host, HostOs, Mode, Plan, Request, plan};
use glance_gate::rehearse::{
    PathRequest, Request as RehearsalRequest, Scope, SystemFacts, build_path, rehearse,
    require_start,
};
use glance_gate::resume::JournalResume;
use glance_gate::run::{Report, RunOptions, StoredPolicy, run_with_lanes};
use glance_gate::schedule::{ScheduleOptions, schedule};
use glance_gate::stage::Storable;
use glance_gate::stored::{StoredVerdicts, VerdictStore};
use glance_gate::user_app::SystemUserGlance;
use glance_gate::verdict::{EXIT_ENVIRONMENT, EXIT_PLAN, StageOutcome, Verdict};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match dispatch(&args) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("glance-gate: {error}");
            EXIT_PLAN
        }
    };
    std::process::exit(code);
}

fn dispatch(args: &[String]) -> Result<i32, String> {
    let Some(command) = args.first().map(String::as_str) else {
        return Err(usage());
    };
    match command {
        "plan" | "dry-run" => plan_command(&args[1..]),
        "run" => run_command(&args[1..]),
        "rehearse" => rehearse_command(&args[1..]),
        "quick" => glance_gate::quick::command(&args[1..]),
        "nightly" => glance_gate::nightly_cli::command(&args[1..]),
        "--help" | "-h" | "help" => {
            println!("{}", usage());
            Ok(0)
        }
        other => Err(format!("unknown command {other}\n{}", usage())),
    }
}

fn usage() -> String {
    "usage:
  glance-gate plan  [--mode hidden|visible|away] [--away-approval TOKEN]
                    [--away-words WORDS --away-at-ms EPOCH_MS]
                    [--allow-quit-user-glance]
                    [--quiet-seconds N] [--real-cursor-rounds N]
                    [--remove-old-build-reg154] [--remove-hidden-settings-gate]
                    [--away-out DIR] [--ab-evidence FILE]
                    [--old-app APP] [--old-app-sha SHA]
                    [--app-commit COMMIT] [--app-sha SHA]
                    [--resume RUN_ID] [--lanes N] [--session-slots N]
                    [--session-pointers]
                    [--root DIR] [--app APP] [--run-id ID] [--json]
  glance-gate run   [same options] [--journal PATH]
                    [--stored-verdicts | --fresh] [--store DIR]
  glance-gate rehearse --for away|release [same plan options] [--token PATH] [--json]
  glance-gate quick [--base REF] [--dry-run] [--first] [--root DIR] [--app APP]
                    [--run-id ID] [--journal PATH] [--store DIR] [--fresh] [--json]
  glance-gate nightly [--seed N] [--replay SEED] [--rounds N] [--minutes N]
                    [--min-free-gib N] [--max-identical-failures N]
                    [--user-idle-seconds N] [--evidence DIR] [--journal PATH]
                    [--root DIR] [--app APP] [--run-id ID] [--dry-run]
  glance-gate dry-run  (alias of plan)

plan is pure and prints the exact stages on Linux. run needs macOS because it starts the
virtual session; the away mode also needs the typed approval words and time.
rehearse walks the whole path with a fake executor, checks scripts, variables, outputs,
versions, locks, approvals, disk and app paths, and writes a token when nothing is wrong.
--lanes N (1 to 4, default 1) starts stages side by side only when their declared resources
allow it; the dry run prints the schedule, its estimate and the limiting resource. The default
is today's serial run. --session-slots N is the tools' session-slot capability (default 1, the
current single slot); --session-pointers says the scripts take a run directory instead of the
shared `current` pointer. Both default to today's behaviour.
Without --stored-verdicts or --fresh, run is unchanged: every stage runs. --fresh ignores
stored passes and re-proves them. Release runs refuse stored passes until the user approves.

nightly runs hidden stages only, in one background lane, and never reads or records stored
verdicts. Each round is ordered by a recorded seed; --replay repeats one round exactly. It
pauses while Discord, the microphone, the camera or the user is active. The ten-run soak stays
in the gate and is not part of a night. --dry-run prints the seeded plan on Linux."
        .to_owned()
}

struct Options {
    mode: Mode,
    scope: Option<Scope>,
    token: Option<PathBuf>,
    approval: Option<String>,
    away_words: Option<String>,
    away_at_ms: Option<u64>,
    allow_quit_user_glance: bool,
    quiet_seconds: u64,
    real_cursor_rounds: u32,
    remove_old_build_reg154: bool,
    remove_hidden_settings_gate: bool,
    away_out: Option<PathBuf>,
    ab_evidence: Option<PathBuf>,
    old_app: Option<PathBuf>,
    old_app_bundle_id: String,
    old_app_sha: Option<String>,
    app_commit: Option<String>,
    app_sha: Option<String>,
    app_bundle_id: String,
    root: PathBuf,
    app: Option<String>,
    run_id: String,
    json: bool,
    journal: Option<PathBuf>,
    now_ms: u64,
    stored: bool,
    fresh: bool,
    store: Option<PathBuf>,
    resume: Option<String>,
    lanes: u8,
    session_slots: u8,
    session_pointers: bool,
    run_id_explicit: bool,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let root = std::env::current_dir().map_err(|error| error.to_string())?;
        let mut options = Self {
            mode: Mode::Hidden,
            scope: None,
            token: None,
            approval: None,
            away_words: None,
            away_at_ms: None,
            allow_quit_user_glance: false,
            quiet_seconds: glance_gate::away::DEFAULT_QUIET_SECONDS,
            real_cursor_rounds: 10,
            remove_old_build_reg154: false,
            remove_hidden_settings_gate: false,
            away_out: None,
            ab_evidence: std::env::var_os("GLANCE_AB_EVIDENCE").map(PathBuf::from),
            old_app: std::env::var_os("GLANCE_453E07B_APP").map(PathBuf::from),
            old_app_bundle_id: std::env::var("GLANCE_453E07B_BID")
                .unwrap_or_else(|_| "com.heyimteee.glance.dev.e2epre".to_owned()),
            old_app_sha: std::env::var("GLANCE_453E07B_SHA").ok(),
            app_commit: std::env::var("GLANCE_APP_COMMIT").ok(),
            app_sha: std::env::var("GLANCE_APP_SHA256").ok(),
            app_bundle_id: std::env::var("GLANCE_APP_BUNDLE_ID")
                .unwrap_or_else(|_| "com.heyimteee.glance.dev".to_owned()),
            root,
            app: None,
            run_id: format!("glance-gate-{}", std::process::id()),
            json: false,
            journal: None,
            now_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
                .unwrap_or(0),
            stored: false,
            fresh: false,
            store: None,
            resume: None,
            lanes: 1,
            session_slots: 1,
            session_pointers: false,
            run_id_explicit: false,
        };
        let mut index = 0;
        while index < args.len() {
            let next = |name: &str| {
                args.get(index + 1)
                    .cloned()
                    .ok_or_else(|| format!("{name} needs a value"))
            };
            match args[index].as_str() {
                "--mode" => {
                    let value = next("--mode")?;
                    options.mode = match value.as_str() {
                        "hidden" => Mode::Hidden,
                        "visible" => Mode::Visible,
                        "away" => Mode::Away,
                        other => return Err(format!("unknown mode {other}")),
                    };
                    index += 2;
                }
                "--for" => {
                    let value = next("--for")?;
                    options.scope = Some(match value.as_str() {
                        "away" => Scope::Away,
                        "release" => Scope::Release,
                        other => return Err(format!("unknown rehearsal scope {other}")),
                    });
                    index += 2;
                }
                "--token" => {
                    options.token = Some(PathBuf::from(next("--token")?));
                    index += 2;
                }
                "--away-approval" => {
                    options.approval = Some(next("--away-approval")?);
                    index += 2;
                }
                "--away-words" => {
                    options.away_words = Some(next("--away-words")?);
                    index += 2;
                }
                "--away-at-ms" => {
                    options.away_at_ms = Some(
                        next("--away-at-ms")?
                            .parse()
                            .map_err(|_| "--away-at-ms needs epoch milliseconds".to_owned())?,
                    );
                    index += 2;
                }
                "--allow-quit-user-glance" => {
                    options.allow_quit_user_glance = true;
                    index += 1;
                }
                "--quiet-seconds" => {
                    options.quiet_seconds = next("--quiet-seconds")?
                        .parse()
                        .map_err(|_| "--quiet-seconds needs an integer".to_owned())?;
                    index += 2;
                }
                "--real-cursor-rounds" => {
                    options.real_cursor_rounds = next("--real-cursor-rounds")?
                        .parse()
                        .map_err(|_| "--real-cursor-rounds needs an integer".to_owned())?;
                    index += 2;
                }
                "--remove-old-build-reg154" => {
                    options.remove_old_build_reg154 = true;
                    index += 1;
                }
                "--remove-hidden-settings-gate" => {
                    options.remove_hidden_settings_gate = true;
                    index += 1;
                }
                "--away-out" => {
                    options.away_out = Some(PathBuf::from(next("--away-out")?));
                    index += 2;
                }
                "--ab-evidence" => {
                    options.ab_evidence = Some(PathBuf::from(next("--ab-evidence")?));
                    index += 2;
                }
                "--old-app" => {
                    options.old_app = Some(PathBuf::from(next("--old-app")?));
                    index += 2;
                }
                "--old-app-bundle-id" => {
                    options.old_app_bundle_id = next("--old-app-bundle-id")?;
                    index += 2;
                }
                "--old-app-sha" => {
                    options.old_app_sha = Some(next("--old-app-sha")?);
                    index += 2;
                }
                "--app-commit" => {
                    options.app_commit = Some(next("--app-commit")?);
                    index += 2;
                }
                "--app-sha" => {
                    options.app_sha = Some(next("--app-sha")?);
                    index += 2;
                }
                "--app-bundle-id" => {
                    options.app_bundle_id = next("--app-bundle-id")?;
                    index += 2;
                }
                "--root" => {
                    options.root = PathBuf::from(next("--root")?);
                    index += 2;
                }
                "--app" => {
                    options.app = Some(next("--app")?);
                    index += 2;
                }
                "--run-id" => {
                    options.run_id = next("--run-id")?;
                    options.run_id_explicit = true;
                    index += 2;
                }
                "--resume" => {
                    options.resume = Some(next("--resume")?);
                    index += 2;
                }
                "--journal" => {
                    options.journal = Some(PathBuf::from(next("--journal")?));
                    index += 2;
                }
                "--json" => {
                    options.json = true;
                    index += 1;
                }
                "--stored-verdicts" => {
                    options.stored = true;
                    index += 1;
                }
                "--fresh" => {
                    options.fresh = true;
                    index += 1;
                }
                "--lanes" => {
                    options.lanes = next("--lanes")?
                        .parse()
                        .map_err(|_| "--lanes needs an integer 1 to 4".to_owned())?;
                    index += 2;
                }
                "--session-slots" => {
                    options.session_slots = next("--session-slots")?
                        .parse()
                        .map_err(|_| "--session-slots needs an integer 1 to 4".to_owned())?;
                    index += 2;
                }
                "--session-pointers" => {
                    options.session_pointers = true;
                    index += 1;
                }
                "--store" => {
                    options.store = Some(PathBuf::from(
                        args.get(index + 1)
                            .ok_or_else(|| "--store needs a directory".to_owned())?,
                    ));
                    index += 2;
                }
                "--help" | "-h" => {
                    println!("{}", usage());
                    std::process::exit(0);
                }
                other => return Err(format!("unknown argument {other}\n{}", usage())),
            }
        }
        Ok(options)
    }

    fn host(&self) -> Host {
        let mut host = Host::for_repo(self.root.clone());
        if let Some(app) = &self.app {
            host.app.fixed = PathBuf::from(app);
        }
        if host.os == HostOs::MacOs && host.macos_build.is_none() {
            host.macos_build = sw_vers();
        }
        host
    }

    fn approval(&self) -> Result<AwayApproval, String> {
        if let (Some(words), Some(at_ms)) = (&self.away_words, self.away_at_ms) {
            let approval =
                AwayApproval::new_at(words.clone(), at_ms).map_err(|error| error.to_string())?;
            return Ok(if self.allow_quit_user_glance {
                approval.allowing_quitting_user_glance()
            } else {
                approval
            });
        }
        let token = self
            .approval
            .clone()
            .ok_or_else(|| "--mode away needs --away-words and --away-at-ms".to_owned())?;
        AwayApproval::new(token).map_err(|error| error.to_string())
    }

    fn away_settings(&self) -> AwaySettings {
        let out_dir = self
            .away_out
            .clone()
            .unwrap_or_else(|| self.root.join("target/glance-gate/away").join(&self.run_id));
        AwaySettings {
            quiet_seconds: self.quiet_seconds,
            real_cursor_rounds: self.real_cursor_rounds,
            remove_old_build_reg154: self.remove_old_build_reg154,
            remove_hidden_settings_gate: self.remove_hidden_settings_gate,
            out_dir,
            ab_evidence: self.ab_evidence.clone(),
        }
    }

    fn away_facts(&self) -> AwayFacts {
        AwayFacts {
            app_commit: self
                .app_commit
                .clone()
                .unwrap_or_else(|| "unknown".to_owned()),
            app_code_sha256: self.app_sha.clone().unwrap_or_default(),
            app_bundle_id: self.app_bundle_id.clone(),
            old_app: self.old_app.clone(),
            old_app_bundle_id: self.old_app_bundle_id.clone(),
            old_app_code_sha256: self.old_app_sha.clone(),
            settings_open_mb: std::env::var("GLANCE_SETTINGS_OPEN_MB").unwrap_or_default(),
            settings_closed_mb: std::env::var("GLANCE_SETTINGS_CLOSED_MB").unwrap_or_default(),
        }
    }

    fn away_request(&self, require_facts: bool) -> Result<AwayRequest, String> {
        Ok(AwayRequest {
            approval: self.approval()?,
            settings: self.away_settings(),
            facts: self.away_facts(),
            run_id: self.run_id.clone(),
            require_facts,
            now_ms: self.now_ms,
        })
    }

    fn schedule_options(&self) -> Result<ScheduleOptions, String> {
        let options = ScheduleOptions::new(self.lanes, self.session_slots)
            .map_err(|error| error.to_string())?;
        Ok(if self.session_pointers {
            options.with_session_pointers()
        } else {
            options
        })
    }

    fn request(&self) -> Result<Request, String> {
        let approval = match &self.approval {
            Some(token) => {
                Some(AwayApproval::new(token.clone()).map_err(|error| error.to_string())?)
            }
            None => None,
        };
        Ok(Request {
            mode: self.mode,
            approval,
            run_id: self.run_id.clone(),
        })
    }
}

fn sw_vers() -> Option<String> {
    let output = std::process::Command::new("/usr/bin/sw_vers")
        .arg("-buildVersion")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn make_plan(options: &Options) -> Result<(Host, Plan), String> {
    let host = options.host();
    let request = options.request()?;
    let table = hidden_gate(&host);
    let plan = plan(&table, &request, &host).map_err(|error| error.to_string())?;
    Ok((host, plan))
}

fn plan_command(args: &[String]) -> Result<i32, String> {
    let options = Options::parse(args)?;
    if options.stored || options.fresh || options.store.is_some() || options.resume.is_some() {
        return Err(
            "stored verdicts and resume are run options; plan only prints the stages".to_owned(),
        );
    }
    if options.mode == Mode::Away {
        if options.lanes != 1 || options.session_slots != 1 || options.session_pointers {
            return Err(
                "away mode runs one serial lane; --lanes/--session-slots/--session-pointers are \
                 for hidden and visible plans"
                    .to_owned(),
            );
        }
        let host = options.host();
        let away =
            plan_away(&host, &options.away_request(false)?).map_err(|error| error.to_string())?;
        if options.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&away)
                    .map_err(|error| format!("serialise plan: {error}"))?
            );
        } else {
            print_away_plan(&away);
        }
        return Ok(0);
    }
    let (_, plan) = make_plan(&options)?;
    if options.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&plan)
                .map_err(|error| format!("serialise plan: {error}"))?
        );
    } else {
        print_plan(&plan);
        let schedule =
            schedule(&plan, options.schedule_options()?).map_err(|error| error.to_string())?;
        print!("{}", schedule.render());
    }
    Ok(0)
}

fn plan_summary(plan: &Plan) {
    println!(
        "Glance gate plan  schema={}  mode={}  host={}  run={}",
        plan.schema,
        plan.mode.as_str(),
        plan.host.os.as_str(),
        plan.run_id
    );
    println!(
        "approval={}  stages={}  invocations={}  preflight={}",
        if plan.away_approved {
            "typed away approval present"
        } else {
            "none (hidden only)"
        },
        plan.stages.len(),
        plan.invocation_count(),
        plan.preflight.len()
    );
}

fn print_plan(plan: &Plan) {
    plan_summary(plan);
    println!("preflight:");
    for check in &plan.preflight {
        println!("  - {}: {}", check.id, check.description);
    }
    print_deferred(&plan.deferred);
    println!("stages:");
    for planned in &plan.stages {
        let stage = &planned.stage;
        println!(
            "  {:03} {} [{}] cost={}ms likelihood={} runs={}{}",
            planned.sequence,
            stage.id,
            stage.tier.as_str(),
            stage.cost_ms,
            stage.likelihood,
            stage.repeats.max(1),
            if stage.evidence_only {
                " evidence-only"
            } else {
                ""
            }
        );
        if !stage.covers.is_empty() {
            println!("      covers: {}", stage.covers.join(","));
        }
        match &stage.storable {
            Storable::Storable => println!("      stored: yes"),
            Storable::Unstorable { reason } => println!("      stored: no ({reason})"),
        }
        println!("      proves: {}", stage.proves);
    }
}

fn print_away_plan(away: &AwayPlan) {
    plan_summary(&away.plan);
    println!(
        "approval: {:?} at {} (quit user Glance: {})",
        away.approval.words(),
        away.approval.approved_at_ms().unwrap_or(0),
        if away.approval.allows_quitting_user_glance() {
            "allowed"
        } else {
            "not allowed"
        }
    );
    println!(
        "estimate: {} ms ({} s) for the typed stages; deferred: {} ms",
        away.estimate_ms,
        away.estimate_ms / 1_000,
        away.deferred_ms
    );
    println!("switches:");
    for line in away.render_switches().lines() {
        println!("  {line}");
    }
    println!("preflight:");
    for check in &away.plan.preflight {
        println!("  - {}: {}", check.id, check.description);
    }
    print_deferred(&away.plan.deferred);
    println!("stages (prescribed order):");
    let mut cumulative = 0;
    for planned in &away.plan.stages {
        let stage = &planned.stage;
        cumulative += stage.cost_ms;
        let step = match &stage.action {
            glance_gate::stage::Action::Command { command } => {
                format!("{} {:?}", command.program, command.args)
            }
            glance_gate::stage::Action::Scenario { command, .. } => {
                format!("{} {:?}", command.program, command.args)
            }
            glance_gate::stage::Action::Check { check } => format!("check {check:?}"),
        };
        println!(
            "  {:03} {} \"{}\" [{}] estimate={}ms cumulative={}ms",
            planned.sequence,
            stage.id,
            stage.name,
            stage.tier.as_str(),
            stage.cost_ms,
            cumulative
        );
        println!("      {step}");
        if !stage.covers.is_empty() {
            println!("      covers: {}", stage.covers.join(","));
        }
        println!("      proves: {}", stage.proves);
    }
}

fn print_deferred(deferred: &[glance_gate::plan::DeferredStage]) {
    if deferred.is_empty() {
        return;
    }
    println!("deferred (typed, not run by this version):");
    for entry in deferred {
        println!(
            "  - {}{} [{}ms]: {}",
            entry.stage.id,
            entry
                .after
                .as_ref()
                .map(|after| format!(" (after {after})"))
                .unwrap_or_default(),
            entry.stage.cost_ms,
            entry.reason
        );
        if !entry.change.is_empty() {
            println!("      change: {}", entry.change);
        }
    }
}

fn rehearse_command(args: &[String]) -> Result<i32, String> {
    let options = Options::parse(args)?;
    let scope = options
        .scope
        .ok_or_else(|| "rehearse needs --for away|release".to_owned())?;
    let host = options.host();
    let schedule = options.schedule_options()?;
    if scope == Scope::Away
        && (schedule.lanes != 1 || schedule.session_slots != 1 || schedule.session_pointers)
    {
        return Err(
            "away mode runs one serial lane; --lanes/--session-slots/--session-pointers are \
             for hidden and visible plans"
                .to_owned(),
        );
    }
    let mut request = options.away_request(false)?;
    request.require_facts = false;
    if request.facts.app_code_sha256.is_empty() {
        // On Linux the fixed app may not exist; the rehearsal reports the host fact as
        // unchecked instead of refusing to build a plan.
        if let Ok(sha) = app_sha(&host.app.fixed) {
            request.facts.app_code_sha256 = sha;
        }
    }
    if request.facts.app_commit.is_empty() || request.facts.app_commit == "unknown" {
        request.facts.app_commit =
            std::fs::read_to_string(host.app.fixed.join("Contents/Resources/GlanceCommit"))
                .map(|text| text.trim().to_owned())
                .unwrap_or_else(|_| "unknown".to_owned());
    }
    if let Ok(bundle) = plist_value(&host.app.fixed, "CFBundleIdentifier") {
        request.facts.app_bundle_id = bundle;
    }
    if let Some(old) = request.facts.old_app.clone() {
        if request
            .facts
            .old_app_code_sha256
            .as_deref()
            .unwrap_or_default()
            .is_empty()
            && let Ok(sha) = app_sha(&old)
        {
            request.facts.old_app_code_sha256 = Some(sha);
        }
        if let Ok(bundle) = plist_value(&old, "CFBundleIdentifier") {
            request.facts.old_app_bundle_id = bundle;
        }
    }
    if request.facts.settings_open_mb.is_empty() {
        request.facts.settings_open_mb =
            ceiling(&host, "settings.memory.open_mb").unwrap_or_default();
    }
    if request.facts.settings_closed_mb.is_empty() {
        request.facts.settings_closed_mb =
            ceiling(&host, "settings.memory.closed_mb").unwrap_or_default();
    }
    let built = build_path(&PathRequest {
        scope,
        host: &host,
        approval: &request.approval,
        settings: &request.settings,
        facts: &request.facts,
        run_id: request.run_id.clone(),
        require_facts: false,
        now_ms: request.now_ms,
    })?;
    let away = built.away;
    let plan = built.plan;
    let token_path = options.token.clone().unwrap_or_else(|| {
        host.root
            .join("target/glance-gate")
            .join(format!("rehearsal-{}.json", scope.as_str()))
    });
    let facts = SystemFacts::new();
    let outcome = rehearse(&RehearsalRequest {
        scope,
        plan: &plan,
        settings: &away.settings,
        approval: &away.approval,
        root: &host.root,
        token_path: Some(&token_path),
        now_ms: options.now_ms,
        facts: &facts,
        schedule,
    });
    if options.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&outcome)
                .map_err(|error| format!("serialise rehearsal: {error}"))?
        );
    } else {
        println!(
            "rehearsal for {}: {} stages, {} checks, {} ms",
            scope.label(),
            outcome.stages,
            outcome.checks,
            outcome.elapsed_ms
        );
        for finding in &outcome.findings {
            println!("FAIL {}", finding.line());
        }
        for note in &outcome.notes {
            println!("NOTE {}", note.line());
        }
        match &outcome.token {
            Some(token) => println!(
                "token: {} (host facts checked: {}; unchecked: {})",
                token_path.display(),
                if token.host_verified { "yes" } else { "no" },
                token.unchecked
            ),
            None => println!("token: none; fix the problems above and rehearse again"),
        }
    }
    Ok(if outcome.passed() {
        0
    } else {
        glance_gate::verdict::EXIT_HARNESS
    })
}

fn run_command(args: &[String]) -> Result<i32, String> {
    let options = Options::parse(args)?;
    if options.mode == Mode::Away && (options.stored || options.fresh || options.store.is_some()) {
        return Err(
            "run --mode away proves every stage; --stored-verdicts/--fresh/--store are for \
             hidden runs, and --resume is the only reused evidence in away mode"
                .to_owned(),
        );
    }
    let host = options.host();
    if host.os != HostOs::MacOs {
        eprintln!(
            "environment: the real Gate starts the virtual session and needs macOS; \
             use `glance-gate dry-run` for the plan on Linux"
        );
        return Ok(EXIT_ENVIRONMENT);
    }

    if options.resume.is_some() && options.mode != Mode::Away {
        return Err("--resume is only available for --mode away".to_owned());
    }
    if options.mode == Mode::Away {
        return run_away_command(&options, &host);
    }
    let (_, plan) = make_plan(&options)?;
    let journal_path = journal_path(&options, &host);
    let mut journal = FileJournal::create(&journal_path)
        .map_err(|error| format!("journal {}: {error}", journal_path.display()))?;

    if options.stored && options.fresh {
        return Err("--stored-verdicts and --fresh are mutually exclusive".to_owned());
    }
    let policy = if options.fresh {
        StoredPolicy::Fresh
    } else if options.stored {
        StoredPolicy::On
    } else {
        StoredPolicy::Off
    };
    let store_path = options
        .store
        .clone()
        .unwrap_or_else(|| host.root.join("target/glance-gate/verdicts"));
    let mut store = VerdictStore::new(store_path);
    let mut executor = glance_gate::process::ProcessExecutor::new(host.clone());
    let mut clock = SystemClock::new();
    #[cfg(target_os = "macos")]
    let mut guard = glance_gate::mac::SystemGuard::new(host.root.clone());
    #[cfg(not(target_os = "macos"))]
    let mut guard = unreachable_guard();
    let run_options = RunOptions {
        stored: Some(&mut store),
        policy,
    };
    let schedule_options = options.schedule_options()?;
    let report = run_with_lanes(
        &plan,
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
        run_options,
        schedule_options,
    );
    print_report(&report, &journal_path);
    Ok(report.exit_code)
}

fn run_away_command(options: &Options, host: &Host) -> Result<i32, String> {
    let mut request = options.away_request(true)?;
    let now_ms = request.now_ms;
    let mut resume = None;
    if let Some(run_id) = &options.resume {
        if options.stored || options.fresh || options.store.is_some() {
            return Err(
                "--resume never reads the cross-run store; drop --stored-verdicts/--fresh/--store"
                    .to_owned(),
            );
        }
        let source = host
            .root
            .join("target/glance-gate")
            .join(format!("{run_id}.jsonl"));
        let reader = JournalResume::read(&source).map_err(|error| error.to_string())?;
        for ignored in reader.ignored() {
            eprintln!("resume ignored {}: {}", ignored.path, ignored.reason);
        }
        if options.away_out.is_none()
            && let Some(out_dir) = reader.out_dir()
        {
            request.settings.out_dir = out_dir.to_path_buf();
        }
        if !options.run_id_explicit {
            request.run_id = format!("{run_id}-resume-{}", std::process::id());
        }
        resume = Some(reader);
    }
    let schedule = options.schedule_options()?;
    if schedule.lanes != 1 || schedule.session_slots != 1 || schedule.session_pointers {
        return Err(
            "away mode runs one serial lane; --lanes/--session-slots/--session-pointers are \
             for hidden and visible plans"
                .to_owned(),
        );
    }
    resolve_facts(host, &mut request)?;
    if request.facts.settings_open_mb.is_empty() {
        request.facts.settings_open_mb = ceiling(host, "settings.memory.open_mb")?;
    }
    if request.facts.settings_closed_mb.is_empty() {
        request.facts.settings_closed_mb = ceiling(host, "settings.memory.closed_mb")?;
    }
    let built = build_path(&PathRequest {
        scope: Scope::Away,
        host,
        approval: &request.approval,
        settings: &request.settings,
        facts: &request.facts,
        run_id: request.run_id.clone(),
        require_facts: request.require_facts,
        now_ms: request.now_ms,
    })?;
    let away = built.away;
    let token_path = options
        .token
        .clone()
        .unwrap_or_else(|| host.root.join("target/glance-gate/rehearsal-away.json"));
    let facts = SystemFacts::new();
    let rehearsal = RehearsalRequest {
        scope: Scope::Away,
        plan: &away.plan,
        settings: &away.settings,
        approval: &away.approval,
        root: &host.root,
        token_path: Some(&token_path),
        now_ms,
        facts: &facts,
        schedule,
    };
    if let Err(findings) = require_start(&rehearsal) {
        eprintln!(
            "environment: the away run has no valid rehearsal token for these inputs ({})",
            token_path.display()
        );
        for finding in findings {
            eprintln!("  {}", finding.line());
        }
        return Ok(EXIT_ENVIRONMENT);
    }
    let journal_path = options.journal.clone().unwrap_or_else(|| {
        host.root
            .join("target/glance-gate")
            .join(format!("{}.jsonl", away.plan.run_id))
    });
    let mut journal = FileJournal::create(&journal_path)
        .map_err(|error| format!("journal {}: {error}", journal_path.display()))?;
    glance_gate::away::create_artifact_dirs(&away.plan).map_err(|error| {
        format!(
            "create away evidence directories under {}: {error}",
            away.settings.out_dir.display()
        )
    })?;
    let mut executor = glance_gate::process::ProcessExecutor::new(host.clone());
    let mut clock = SystemClock::new();
    #[cfg(target_os = "macos")]
    let mut guard = glance_gate::mac::SystemGuard::new(host.root.clone());
    #[cfg(not(target_os = "macos"))]
    let mut guard = unreachable_guard();
    let mut user_app = SystemUserGlance::new();
    let report = if let Some(reader) = resume.as_mut() {
        glance_gate::away::run_away_with(
            AwayRun {
                plan: &away.plan,
                approval: &away.approval,
                switches: away.switches.clone(),
                estimate_ms: away.estimate_ms,
                now_ms,
            },
            &mut executor,
            &mut clock,
            &mut guard,
            &mut journal,
            &mut user_app,
            RunOptions {
                stored: Some(reader as &mut dyn StoredVerdicts),
                policy: StoredPolicy::On,
            },
        )
    } else {
        run_away(
            AwayRun {
                plan: &away.plan,
                approval: &away.approval,
                switches: away.switches.clone(),
                estimate_ms: away.estimate_ms,
                now_ms,
            },
            &mut executor,
            &mut clock,
            &mut guard,
            &mut journal,
            &mut user_app,
        )
    };
    print_away_report(&report, &journal_path);
    Ok(report.report.exit_code)
}

/// Resolve the facts the existing tools read from the app bundles they are about to use. The
/// bundle computes these inline; the runner does it before the plan so the plan stays pure.
fn resolve_facts(host: &Host, request: &mut AwayRequest) -> Result<(), String> {
    let app = &host.app.fixed;
    if request.facts.app_code_sha256.is_empty() {
        request.facts.app_code_sha256 = app_sha(app)?;
    }
    if request.facts.app_commit.is_empty() || request.facts.app_commit == "unknown" {
        request.facts.app_commit =
            std::fs::read_to_string(app.join("Contents/Resources/GlanceCommit"))
                .map(|text| text.trim().to_owned())
                .unwrap_or_else(|_| "unknown".to_owned());
    }
    if request.facts.app_bundle_id.is_empty()
        || request.facts.app_bundle_id == "com.heyimteee.glance.dev"
    {
        request.facts.app_bundle_id = plist_value(app, "CFBundleIdentifier")?;
    }
    if let Some(old) = request.facts.old_app.clone() {
        if request
            .facts
            .old_app_code_sha256
            .as_deref()
            .unwrap_or_default()
            .is_empty()
        {
            request.facts.old_app_code_sha256 = Some(app_sha(&old)?);
        }
        if request.facts.old_app_bundle_id.is_empty()
            || request.facts.old_app_bundle_id == "com.heyimteee.glance.dev.e2epre"
        {
            request.facts.old_app_bundle_id = plist_value(&old, "CFBundleIdentifier")?;
        }
    }
    Ok(())
}

fn app_sha(app: &std::path::Path) -> Result<String, String> {
    let executable = plist_value(app, "CFBundleExecutable")?;
    let binary = app.join("Contents/MacOS").join(executable);
    let output = std::process::Command::new("/usr/bin/shasum")
        .args(["-a", "256", &binary.to_string_lossy()])
        .output()
        .map_err(|error| format!("hash {}: {error}", binary.display()))?;
    if !output.status.success() {
        return Err(format!("hash {}: shasum failed", binary.display()));
    }
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .map(str::to_owned)
        .ok_or_else(|| format!("hash {}: empty shasum output", binary.display()))
}

fn plist_value(app: &std::path::Path, key: &str) -> Result<String, String> {
    let plist = app.join("Contents/Info.plist");
    let output = std::process::Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", &format!("Print :{key}"), &plist.to_string_lossy()])
        .output()
        .map_err(|error| format!("read {key} from {}: {error}", plist.display()))?;
    if !output.status.success() {
        return Err(format!(
            "read {key} from {}: PlistBuddy failed",
            plist.display()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn ceiling(host: &Host, key: &str) -> Result<String, String> {
    let output = std::process::Command::new("python3")
        .arg(
            host.root
                .join("scripts/release_ceilings.py")
                .to_string_lossy()
                .into_owned(),
        )
        .args(["--root", &host.root.to_string_lossy(), "--get", key])
        .output()
        .map_err(|error| format!("read {key}: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "read {key}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn journal_path(options: &Options, host: &Host) -> PathBuf {
    options.journal.clone().unwrap_or_else(|| {
        host.root
            .join("target/glance-gate")
            .join(format!("{}.jsonl", options.run_id))
    })
}

#[cfg(not(target_os = "macos"))]
fn unreachable_guard() -> impl glance_gate::guard::Guard {
    struct NoGuard;
    impl glance_gate::guard::Guard for NoGuard {
        fn sample(
            &mut self,
            _sample: glance_gate::guard::GuardSample,
        ) -> Result<glance_gate::guard::GuardSnapshot, glance_gate::guard::GuardError> {
            Err(glance_gate::guard::GuardError::new("no guard on this host"))
        }
    }
    NoGuard
}

fn print_away_report(report: &AwayReport, journal_path: &std::path::Path) {
    print_report(&report.report, journal_path);
    println!(
        "approval: {:?} at {} (quit user Glance: {})",
        report.approval.words(),
        report.approval.approved_at_ms().unwrap_or(0),
        if report.approval.allows_quitting_user_glance() {
            "allowed"
        } else {
            "not allowed"
        }
    );
    println!("estimate: {} ms; switches:", report.estimate_ms);
    for line in report.render_switches().lines() {
        println!("  {line}");
    }
    print_deferred(&report.report.deferred);
    println!("user Glance:");
    for note in &report.user_glance {
        println!("  {note}");
    }
}

fn print_report(report: &Report, journal_path: &std::path::Path) {
    println!(
        "verdict: {} (exit {}) in {} ms (lanes={}, session slots={}); journal {}",
        report.verdict.class_name(),
        report.exit_code,
        report.elapsed_ms,
        report.lanes,
        report.session_slots,
        journal_path.display()
    );
    if let Verdict::Fail { ref reason, .. } | Verdict::Environment { ref reason } = report.verdict {
        println!("reason: {reason}");
    }
    if !report.dropped_env.is_empty() {
        println!(
            "dropped environment: {} (not declared by any stage)",
            report.dropped_env.join(", ")
        );
    }
    println!("preflight:");
    for outcome in &report.preflight {
        println!(
            "  {:<40} {} {}",
            outcome.id,
            if outcome.verdict.is_pass() {
                "ok"
            } else {
                "FAIL"
            },
            outcome.result.detail
        );
    }
    for ignored in &report.ignored {
        println!(
            "ignored stored verdict {}: {}",
            ignored.path, ignored.reason
        );
    }
    println!("stages:");
    for stage in &report.stages {
        let status = match &stage.status {
            StageOutcome::Pass => match &stage.stored {
                Some(proof) if proof.recorded_unix_ms == 0 => {
                    format!("pass(kept: run {})", proof.run_id)
                }
                Some(proof) => format!(
                    "pass(stored: run {} at {} ms)",
                    proof.run_id, proof.recorded_unix_ms
                ),
                None if stage.recorded => "pass(recorded)".to_owned(),
                None => "pass".to_owned(),
            },
            StageOutcome::Warn { verdict } => format!("WARN({})", verdict.class_name()),
            StageOutcome::Fail { verdict } => format!("FAIL({})", verdict.class_name()),
            StageOutcome::Skipped { reason } => format!("skip({reason})"),
            StageOutcome::NotFinished { reason } => format!("not finished ({reason})"),
        };
        let process = stage
            .pid
            .map(|pid| format!(" pid={pid}"))
            .unwrap_or_default();
        println!(
            "  {:<40} {:<16} {}{} {}ms",
            stage.stage_id,
            status,
            stage.tier.as_str(),
            process,
            stage.duration_ms
        );
        if stage.stored.is_some() {
            if let Some(key) = &stage.key {
                println!("      key: {key}");
            }
            println!("      covers: {}", render_inputs(&stage.inputs));
        }
        if let StageOutcome::Warn { verdict } = &stage.status {
            let reason = match verdict {
                Verdict::Fail { reason, .. } | Verdict::Environment { reason } => reason.as_str(),
                Verdict::Pass => "warning",
            };
            println!("      warning: {reason}");
        }
        if stage.real_input {
            println!("      real input during the stage");
        }
        if let Some(cleanup) = &stage.cleanup {
            println!("      {cleanup}");
        }
        if let Some(output) = &stage.output_path {
            println!("      output: {output}");
        }
        if let Some(reason) = &stage.unstorable {
            println!("      not stored: {reason}");
        }
        if let Some(note) = &stage.note {
            println!("      {note}");
        }
        for check in &stage.checks {
            println!(
                "      check {}: {}",
                check.id,
                if check.ok { "ok" } else { "FAIL" }
            );
        }
    }
}

/// Shorten long digests for the table; the journal and the store carry the full values.
fn render_inputs(inputs: &[glance_gate::InputValue]) -> String {
    inputs
        .iter()
        .map(|input| {
            let value: String = if input.value.chars().count() > 24 {
                format!("{}...", input.value.chars().take(24).collect::<String>())
            } else {
                input.value.clone()
            };
            format!("{}={value}", input.key)
        })
        .collect::<Vec<_>>()
        .join(" ")
}
