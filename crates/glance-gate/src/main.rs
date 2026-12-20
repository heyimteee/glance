//! `glance-gate`: the dev-only Gate runner. `plan`/`dry-run` is pure and works on Linux;
//! `run` executes through the real adapters and is macOS-only for now.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use glance_gate::away::{
    AwayFacts, AwayPlan, AwayReport, AwayRequest, AwayRun, AwaySettings, diagnostic_plan,
    plan_away, render_final_block, run_away,
};
use glance_gate::catalog::hidden_gate;
use glance_gate::clock::SystemClock;
use glance_gate::data_scenario::{load_spec_json, validate_spec};
use glance_gate::journal::FileJournal;
use glance_gate::paired_measure::{MethodDecision, evaluate_paired_study, parse_paired_jsonl};
use glance_gate::plan::{AwayApproval, Host, HostOs, Mode, Plan, Request, plan};
use glance_gate::prepare::{PrepareRequest, prepare, require_prepared};
use glance_gate::progress::{ProgressJournal, ProgressWriter};
use glance_gate::proved;
use glance_gate::rehearse::{
    PathRequest, Request as RehearsalRequest, Scope, SystemFacts, build_path, rehearse,
    require_start,
};
use glance_gate::release::{PublishAction, ReleaseInput, StepOutcomes, StepStatus, plan_release};
use glance_gate::resume::JournalResume;
use glance_gate::run::{Report, RunOptions, StoredPolicy, run_with_lanes};
use glance_gate::schedule::{ScheduleOptions, schedule};
use glance_gate::stage::Storable;
use glance_gate::stored::{StoredVerdicts, VerdictStore};
use glance_gate::user_app::SystemUserGlance;
use glance_gate::verdict::{EXIT_ENVIRONMENT, EXIT_HARNESS, EXIT_PLAN, StageOutcome, Verdict};
use glance_gate::work_budget::{
    Counter, budget_by_name, evaluate_all, evaluate_budget, parse_counts, parse_counts_open_phase,
};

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
        "prepare" => prepare_command(&args[1..]),
        "proved" => proved_command(&args[1..]),
        "bundle-digest" => bundle_digest_command(&args[1..]),
        "check-final" => check_final_command(&args[1..]),
        "watch-runner" => match glance_gate::watch::parse_args(&args[1..]) {
            Ok(options) => Ok(glance_gate::watch::run_watch_runner(&options)),
            Err(error) => Err(error),
        },
        "rehearse" => rehearse_command(&args[1..]),
        "validate-scenarios" => validate_scenarios_command(&args[1..]),
        "check-budgets" => check_budgets_command(&args[1..]),
        "judge-paired" => judge_paired_command(&args[1..]),
        "release-plan" => release_plan_command(&args[1..]),
        "quick" => glance_gate::quick::command(&args[1..]),
        "--help" | "-h" | "help" => {
            println!("{}", usage());
            Ok(0)
        }
        other => Err(format!("unknown command {other}\n{}", usage())),
    }
}

fn usage() -> String {
    "usage:
  glance-gate plan  [--mode hidden|visible|away|shadow] [--away-approval TOKEN]
                    [--away-words WORDS --away-at-ms EPOCH_MS]
                    [--allow-quit-user-glance]
                    [--quiet-seconds N] [--real-cursor-rounds N]
                    [--away-out DIR] [--prepared-dir DIR]
                    [--app-commit COMMIT] [--app-sha SHA]
                    [--resume RUN_ID] [--lanes N] [--session-slots N]
                    [--session-pointers]
                    [--root DIR] [--app APP] [--run-id ID] [--json]
  glance-gate run   [same options] [--out DIR] [--journal PATH] [--detach]
                    [--stored-verdicts | --fresh] [--store DIR]
      shadow mode: `run --mode shadow --out DIR [--app BUNDLE] [--root DIR]` launches the
      dev-only glance-harness on the real panel with no vsession/dylib injection and no away
      approval words; `plan --mode shadow` prints its stage table on any OS.
  glance-gate prepare --for away [same plan options] [--json]   (no approval words needed; the
      rehearsal's synthetic permission may cover a running user Glance, but prepare never quits
      or touches it; a real away run and rehearse still enforce approval.scope)
  glance-gate proved --app APP [--store DIR] [--root DIR] [--expect-runner SHA256] [--json]
  glance-gate bundle-digest --app APP [--shipping] [--json]
  glance-gate check-final [--root DIR] [--app APP] [--user-approved-away TOKEN]
      runs the away.final script with --stop-after-proof in that stage's exact environment,
      hidden; it starts nothing visible and exits 70 when the proof is accepted
  glance-gate rehearse --for away|release [same plan options] [--token PATH] [--json]
  glance-gate quick [--base REF] [--dry-run] [--first] [--root DIR] [--app APP]
                    [--run-id ID] [--journal PATH] [--store DIR] [--fresh] [--json]
  glance-gate dry-run  (alias of plan)
  glance-gate validate-scenarios [--dir DIR] [--root DIR] [--json]
      validates every *.json data scenario under DIR (default
      <root>/tools/vsession/scenarios, walking settings/ and notch/);
      exits 0 only when at least one spec validates and every spec passes,
      1 on any invalid spec, 64 on bad args or a missing dir
  glance-gate check-budgets --glance-log PATH [--vp-log PATH]
      [--interaction NAME] [--phase whole|open] [--json]
      counts one interaction window with work_budget and judges the named
      built-in budget (or all four); --phase open counts only the open
      phase (first gear button_down to the first later button_down at a
      different point, by vp seq / converted timestamps); exits 0 pass,
      1 budget failure, 64 bad args or unreadable logs
  glance-gate judge-paired --input JSONL [--json]
      judges a paired-measurements study; exits 0 only on EligibleForProposal,
      1 on KeepCurrent (valid but insufficient or disagreeing), 64 on
      malformed input
  glance-gate release-plan --version vX.Y.Z --prepared-dir DIR
      --downloads-dir DIR [--git-head COMMIT] [--working-tree-clean] [--json]
      pure dry-run plan from the glance-release.sh prepared-dir contract;
      runs no git/tag/package command and mutates nothing; exits 0 ready,
      64 on any refusal. HEAD and clean-tree are caller-asserted facts
      (--git-head / --working-tree-clean, or git-head.txt /
      working-tree-clean.passed in the prepared dir); release-plan never
      fabricates them and never runs git to learn them

plan is pure and prints the exact stages on Linux. run needs macOS because it starts the
virtual session; the away mode also needs the typed approval words and time.
rehearse walks the whole path with a fake executor, checks scripts, variables, outputs,
versions, locks, approvals, disk and app paths, and writes a token when nothing is wrong.
--lanes N (1 to 4, default 1) starts stages side by side only when their declared resources
allow it; the dry run prints the schedule, its estimate and the limiting resource. The default
is today's serial run. --session-slots N is the tools' session-slot capability (default 1,
1 to 2 hidden slots below wallpaper base+17); --session-pointers says the scripts take a run
directory instead of the
shared `current` pointer. Both default to today's behaviour.
--real-cursor-rounds N defaults to strictly 10; 3 (the minimum) is an explicit switch that flows
to the real-cursor stage and the calibration record, and below 3 is refused in every mode.
Without --stored-verdicts or --fresh, run is unchanged: every stage runs. --fresh ignores
stored passes and re-proves them. Release runs refuse stored passes until the user approves.

prepare --for away does every hidden step while the user still works: it compiles the Swift
tools, checks or builds the bundles, runs the hidden gate with its ten-run soak (stored verdicts
on, fresh), proves it, runs the hidden chain and the hidden fidelity half and the rehearsal, and
ends with `ready` or a list of what is missing. The away run refuses to start without a fresh
manifest from it. The rehearsal covers the plan with a synthetic approval that permits quitting
a running user Glance, because the user is naturally at the Mac and there is no real away
approval yet; prepare itself compiles the quit helper but never starts it, never quits and never
touches the user's Glance. A real `run --mode away`, and a standalone `rehearse --for away` with
the user's approval, still refuse `approval.scope` unless the user allowed quitting it. The
rehearsal walks the plan built from the app facts of the bundle preparation just built (commit,
executable digest and bundle id), never the pre-build facts.
proved starts nothing. It prints exactly one `GLANCE_PROOF {json}` line: schema, run id, the
SHA-256 of the proving journal, the app executable and the runner, one lane, one slot, and every
hidden stage with its key and Unix time. `--expect-runner SHA256` binds the proof to the runner
binary. It exits 0 only when every hidden stage, including the soak, has a pass from one complete
fresh run with exactly the current inputs, and no later run failed any of those stages with the
same inputs.
--detach starts the away run under nohup, detached from this terminal, and returns at once:
  nohup <this binary> run --mode away ... >> target/glance-gate/away.stdout 2>&1 &
A dead SSH session then cannot kill or orphan the run; follow target/glance-gate/<run>.jsonl,
the progress file in the away out directory, or the final block."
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
    away_out: Option<PathBuf>,
    out: Option<PathBuf>,
    prepared_dir: Option<PathBuf>,
    detach: bool,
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
            real_cursor_rounds: glance_gate::away::REAL_CURSOR_ROUNDS,
            away_out: None,
            out: None,
            prepared_dir: std::env::var_os("GLANCE_GATE_PREPARED_DIR").map(PathBuf::from),
            detach: false,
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
                        "shadow" => Mode::Shadow,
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
                    let rounds: u32 = next("--real-cursor-rounds")?
                        .parse()
                        .map_err(|_| "--real-cursor-rounds needs an integer".to_owned())?;
                    if rounds < glance_gate::away::REAL_CURSOR_MIN_ROUNDS {
                        return Err(format!(
                            "--real-cursor-rounds needs at least {} rounds (default {}); \
                             {} is an explicit switch, never the default",
                            glance_gate::away::REAL_CURSOR_MIN_ROUNDS,
                            glance_gate::away::REAL_CURSOR_ROUNDS,
                            glance_gate::away::REAL_CURSOR_MIN_ROUNDS
                        ));
                    }
                    options.real_cursor_rounds = rounds;
                    index += 2;
                }
                "--prepared-dir" => {
                    options.prepared_dir = Some(PathBuf::from(next("--prepared-dir")?));
                    index += 2;
                }
                "--detach" => {
                    options.detach = true;
                    index += 1;
                }
                "--away-out" => {
                    options.away_out = Some(PathBuf::from(next("--away-out")?));
                    index += 2;
                }
                "--out" => {
                    options.out = Some(PathBuf::from(next("--out")?));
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
                        .map_err(|_| "--session-slots needs an integer 1 to 2".to_owned())?;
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
        let app = match &self.app {
            Some(app) => Some(PathBuf::from(app)),
            None if self.mode == Mode::Shadow => Some(self.root.join("dist/Glance Dev.app")),
            None => None,
        };
        glance_gate::cli::host_for(self.root.clone(), app)
    }

    fn shadow_app(&self) -> PathBuf {
        self.app
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.root.join("dist/Glance Dev.app"))
    }

    fn shadow_out(&self) -> PathBuf {
        self.out.clone().unwrap_or_else(|| {
            self.root
                .join("target/glance-gate/shadow")
                .join(&self.run_id)
        })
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
        // A Stage host is a hidden test account: its visible work happens in a session nobody
        // watches, so "the user is away" holds by construction. The approval is synthesized at
        // planning time (freshness checks still apply) and is never allowed to quit a user Glance.
        if self.approval.is_none()
            && glance_gate::plan::HostProfile::detect() == glance_gate::plan::HostProfile::Stage
        {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_millis() as u64)
                .unwrap_or(0);
            return AwayApproval::new_at("stage-host", now_ms).map_err(|error| error.to_string());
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
            out_dir,
            prepared_dir: self
                .prepared_dir
                .clone()
                .unwrap_or_else(|| self.root.join("target/glance-gate/prepared-away")),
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
            settings_open_mb: std::env::var("GLANCE_SETTINGS_OPEN_MB").unwrap_or_default(),
            settings_closed_mb: std::env::var("GLANCE_SETTINGS_CLOSED_MB").unwrap_or_default(),
        }
    }

    /// A preparation plan does not need the user's approval words: it starts no visible work.
    /// The approval is canonicalised out of the rehearsal key, so the away run's real words
    /// still match the prepared token.
    fn away_request_for_prepare(&self) -> Result<AwayRequest, String> {
        let approval = match (&self.away_words, self.away_at_ms) {
            (Some(words), Some(at_ms)) => {
                AwayApproval::new_at(words.clone(), at_ms).map_err(|error| error.to_string())?
            }
            _ => AwayApproval::new_at("prepare", self.now_ms).map_err(|error| error.to_string())?,
        };
        Ok(AwayRequest {
            approval,
            settings: self.away_settings(),
            facts: self.away_facts(),
            run_id: self.run_id.clone(),
            require_facts: true,
            now_ms: self.now_ms,
        })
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

fn make_plan(options: &Options) -> Result<(Host, Plan), String> {
    let host = options.host();
    let request = options.request()?;
    let table = if options.mode == Mode::Shadow {
        glance_gate::shadow::shadow_table(&host)
    } else {
        hidden_gate(&host)
    };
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

fn print_not_applicable(host: &glance_gate::plan::Host) {
    let entries = glance_gate::catalog::not_applicable_stages(host);
    if entries.is_empty() {
        return;
    }
    println!("not applicable on this host (Stage):");
    for (id, reason) in entries {
        println!("  - {id}: {reason}");
    }
}

fn print_plan(plan: &Plan) {
    plan_summary(plan);
    println!("preflight:");
    for check in &plan.preflight {
        println!("  - {}: {}", check.id, check.description);
    }
    print_deferred(&plan.deferred);
    print_not_applicable(&plan.host);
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
    println!(
        "settings: quiet={}s real-cursor-rounds={} prepared={}",
        away.settings.quiet_seconds,
        away.settings.real_cursor_rounds,
        away.settings.prepared_dir.display()
    );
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

fn prepare_command(args: &[String]) -> Result<i32, String> {
    let options = Options::parse(args)?;
    if options.scope != Some(Scope::Away) {
        return Err("prepare needs --for away".to_owned());
    }
    let host = options.host();
    if host.os != HostOs::MacOs {
        eprintln!("environment: prepare must run on the Mac; the hidden gate needs macOS");
        return Ok(EXIT_ENVIRONMENT);
    }
    let mut request = options.away_request_for_prepare()?;
    resolve_facts(&host, &mut request, true)?;
    let away = plan_away(&host, &request).map_err(|error| error.to_string())?;
    let token_path = options
        .token
        .clone()
        .unwrap_or_else(|| host.root.join("target/glance-gate/rehearsal-away.json"));
    let journal_path = host
        .root
        .join("target/glance-gate")
        .join(format!("prepare-{}.jsonl", request.run_id));
    let mut journal = FileJournal::create(&journal_path)
        .map_err(|error| format!("journal {}: {error}", journal_path.display()))?;
    let mut executor = glance_gate::process::ProcessExecutor::new(host.clone());
    let mut clock = SystemClock::new();
    #[cfg(target_os = "macos")]
    let mut guard = glance_gate::mac::SystemGuard::new(host.root.clone());
    #[cfg(not(target_os = "macos"))]
    let mut guard = glance_gate::cli::unreachable_guard();
    let facts = SystemFacts::new();
    let outcome = prepare(
        &PrepareRequest {
            host: &host,
            settings: &away.settings,
            approval: &away.approval,
            facts: &away.facts,
            run_id: request.run_id.clone(),
            now_ms: request.now_ms,
            token_path,
            schedule: options.schedule_options()?,
            quit_helper_source: glance_gate::prepare::quit_helper_source(),
        },
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
        &facts,
    );
    if options.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&outcome)
                .map_err(|error| format!("serialise prepare: {error}"))?
        );
    } else if outcome.ready {
        println!("prepare --for away: ready");
        for note in &outcome.notes {
            println!("NOTE {note}");
        }
    } else {
        println!("prepare --for away: NOT READY");
        for finding in &outcome.findings {
            println!("MISSING {finding}");
        }
        for note in &outcome.notes {
            println!("NOTE {note}");
        }
    }
    Ok(if outcome.ready { 0 } else { EXIT_ENVIRONMENT })
}

/// Run the `away.final` stage up to its proof step in that stage's exact environment, hidden.
/// It starts no visible app: the script exits 70 after `vsession-proof-check.py` accepts the
/// one-line `GLANCE_PROOF`.
fn check_final_command(args: &[String]) -> Result<i32, String> {
    let root = std::env::current_dir().map_err(|error| error.to_string())?;
    let mut root = root;
    let mut app: Option<PathBuf> = None;
    let mut words = "check-final".to_owned();
    let mut index = 0;
    while index < args.len() {
        let value = |index: usize| {
            args.get(index + 1)
                .cloned()
                .ok_or_else(|| format!("{} needs a value", args[index]))
        };
        match args[index].as_str() {
            "--root" => {
                root = PathBuf::from(value(index)?);
                index += 2;
            }
            "--app" => {
                app = Some(PathBuf::from(value(index)?));
                index += 2;
            }
            "--user-approved-away" => {
                words = value(index)?;
                index += 2;
            }
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(0);
            }
            other => return Err(format!("check-final: unknown argument {other}")),
        }
    }
    let host = glance_gate::cli::host_for(root.clone(), app);
    let script = host.root.join("scripts/verify-release-gate.sh");
    if !script.is_file() {
        return Err(format!("check-final: missing {}", script.display()));
    }
    let mut command = std::process::Command::new(&script);
    command.args([
        "--final",
        "--visible-only",
        "--stop-after-proof",
        "--user-approved-away",
        &words,
    ]);
    // The same function the runner uses for every stage, so this is the final stage's
    // environment and not a copy that can drift.
    let declared = glance_gate::away::final_stage_env(&host, &words)
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    let environment =
        glance_gate::environment::stage_environment(&std::env::vars().collect(), &declared);
    command.env_clear().envs(environment.values);
    let status = command
        .status()
        .map_err(|error| format!("run the final proof step: {error}"))?;
    Ok(status.code().unwrap_or(EXIT_HARNESS))
}

fn bundle_digest_command(args: &[String]) -> Result<i32, String> {
    let mut app: Option<PathBuf> = None;
    let mut shipping = false;
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--app" | "--bundle" => {
                app = Some(PathBuf::from(
                    args.get(index + 1)
                        .ok_or_else(|| format!("{} needs a path", args[index]))?,
                ));
                index += 2;
            }
            "--shipping" => {
                shipping = true;
                index += 1;
            }
            "--json" => {
                json = true;
                index += 1;
            }
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(0);
            }
            other => return Err(format!("bundle-digest: unknown argument {other}")),
        }
    }
    let app = app.ok_or_else(|| "bundle-digest needs --app APP".to_owned())?;
    if !app.is_dir() {
        return Err(format!("{} is not a bundle directory", app.display()));
    }
    let digest = if shipping {
        glance_gate::digest::bundle_shipping(&app)
    } else {
        glance_gate::digest::bundle_whole(&app)
    }
    .ok_or_else(|| format!("read the bundle {}", app.display()))?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "app": app.to_string_lossy(),
                "shipping": shipping,
                "digest": digest,
            }))
            .map_err(|error| error.to_string())?
        );
    } else {
        println!(
            "bundle {}{} {}",
            if shipping { "shipping " } else { "" },
            app.display(),
            digest
        );
    }
    Ok(0)
}

fn proved_command(args: &[String]) -> Result<i32, String> {
    let root = std::env::current_dir().map_err(|error| error.to_string())?;
    let mut root = root;
    let mut app: Option<String> = None;
    let mut store: Option<PathBuf> = None;
    let mut expect_runner: Option<String> = None;
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        let value = |index: usize| {
            args.get(index + 1)
                .cloned()
                .ok_or_else(|| format!("{} needs a value", args[index]))
        };
        match args[index].as_str() {
            "--app" => {
                app = Some(value(index)?);
                index += 2;
            }
            "--store" => {
                store = Some(PathBuf::from(value(index)?));
                index += 2;
            }
            "--root" => {
                root = PathBuf::from(value(index)?);
                index += 2;
            }
            "--expect-runner" => {
                expect_runner = Some(value(index)?);
                index += 2;
            }
            "--json" => {
                json = true;
                index += 1;
            }
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(0);
            }
            other => return Err(format!("proved: unknown argument {other}")),
        }
    }
    let Some(app) = app else {
        return Err("proved needs --app APP".to_owned());
    };
    let host = glance_gate::cli::host_for(root.clone(), Some(PathBuf::from(app)));
    let store_path = store.unwrap_or_else(|| root.join("target/glance-gate/verdicts"));
    let mut store = VerdictStore::new(store_path);
    let mut executor = glance_gate::process::ProcessExecutor::new(host.clone());
    let result = proved::prove(
        &host,
        &mut store,
        &mut executor,
        &proved::journal_dir(&host),
    );
    match result {
        Ok(proof) => {
            if let Some(expected) = &expect_runner
                && proof.runner_sha256.as_deref() != Some(expected.as_str())
            {
                eprintln!(
                    "proved: the proof was made by runner {}, not the expected {expected}",
                    proof.runner_sha256.as_deref().unwrap_or("unreadable")
                );
                return Ok(EXIT_HARNESS);
            }
            // The release script reads this file as exactly one line. Nothing else may go to
            // stdout or stderr on success, or the proof checker sees a second line.
            let line = proof
                .machine_line()
                .map_err(|error| format!("serialise proof: {error}"))?;
            if json {
                let payload = line.trim_start_matches("GLANCE_PROOF ");
                let value: serde_json::Value =
                    serde_json::from_str(payload).map_err(|error| error.to_string())?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?
                );
            } else {
                println!("{line}");
            }
            Ok(0)
        }
        Err(problems) => {
            if json {
                eprintln!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "proved": false,
                        "problems": problems
                    }))
                    .map_err(|error| format!("serialise proof: {error}"))?
                );
            } else {
                eprintln!("proved: NOT PROVED");
                for problem in problems {
                    eprintln!("  {problem}");
                }
            }
            Ok(1)
        }
    }
}

/// One validated (or refused) scenario file, for text and JSON reporting alike.
struct ScenarioResult {
    path: PathBuf,
    errors: Vec<String>,
}

impl ScenarioResult {
    fn ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Recursively collect `*.json` files under `dir`, in sorted order. An unreadable
/// subdirectory is recorded as a failed result for that path, never silently skipped.
fn collect_scenario_files(
    dir: &Path,
    files: &mut Vec<PathBuf>,
    failures: &mut Vec<ScenarioResult>,
) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            failures.push(ScenarioResult {
                path: dir.to_path_buf(),
                errors: vec![format!("read directory {}: {error}", dir.display())],
            });
            return;
        }
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_scenario_files(&path, files, failures);
        } else if path.extension().is_some_and(|ext| ext == "json") {
            files.push(path);
        }
    }
}

fn validate_scenarios_command(args: &[String]) -> Result<i32, String> {
    let mut root = std::env::current_dir().map_err(|error| error.to_string())?;
    let mut dir: Option<PathBuf> = None;
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        let value = |index: usize| {
            args.get(index + 1)
                .cloned()
                .ok_or_else(|| format!("validate-scenarios: {} needs a value", args[index]))
        };
        match args[index].as_str() {
            "--dir" => {
                dir = Some(PathBuf::from(value(index)?));
                index += 2;
            }
            "--root" => {
                root = PathBuf::from(value(index)?);
                index += 2;
            }
            "--json" => {
                json = true;
                index += 1;
            }
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(0);
            }
            other => return Err(format!("validate-scenarios: unknown argument {other}")),
        }
    }
    let dir = dir.unwrap_or_else(|| root.join("tools/vsession/scenarios"));
    if !dir.is_dir() {
        return Err(format!(
            "validate-scenarios: missing scenarios dir {}",
            dir.display()
        ));
    }
    let mut files: Vec<PathBuf> = Vec::new();
    let mut results: Vec<ScenarioResult> = Vec::new();
    collect_scenario_files(&dir, &mut files, &mut results);
    for path in files {
        let errors = match std::fs::read_to_string(&path) {
            Ok(text) => match load_spec_json(&text) {
                Ok(spec) => validate_spec(&spec).err().unwrap_or_default(),
                Err(error) => vec![error],
            },
            Err(error) => vec![format!("read {}: {error}", path.display())],
        };
        results.push(ScenarioResult { path, errors });
    }
    results.sort_by(|a, b| a.path.cmp(&b.path));
    let total = results.len();
    let passed = results.iter().filter(|result| result.ok()).count();
    let failed = total - passed;
    // Exit 0 iff at least one spec was validated and every spec passed. An empty
    // dir validated nothing, so it is a failure (1), never a pass.
    let ok = total >= 1 && failed == 0;
    if json {
        let value = serde_json::json!({
            "command": "validate-scenarios",
            "dir": dir.to_string_lossy(),
            "total": total,
            "passed": passed,
            "failed": failed,
            "ok": ok,
            "results": results
                .iter()
                .map(|result| serde_json::json!({
                    "path": result.path.to_string_lossy(),
                    "ok": result.ok(),
                    "errors": result.errors,
                }))
                .collect::<Vec<_>>(),
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?
        );
    } else {
        for result in &results {
            if result.ok() {
                println!("PASS {}", result.path.display());
            } else {
                println!("FAIL {}", result.path.display());
                for error in &result.errors {
                    println!("  - {error}");
                }
            }
        }
        if results.is_empty() {
            println!("FAIL no scenario specs found under {}", dir.display());
        }
        println!(
            "validate-scenarios: dir={} total={total} passed={passed} failed={failed}",
            dir.display()
        );
    }
    Ok(if ok { 0 } else { 1 })
}

fn check_budgets_command(args: &[String]) -> Result<i32, String> {
    let mut glance_log: Option<PathBuf> = None;
    let mut vp_log: Option<PathBuf> = None;
    let mut interaction: Option<String> = None;
    let mut phase = "whole".to_owned();
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        let value = |index: usize| {
            args.get(index + 1)
                .cloned()
                .ok_or_else(|| format!("check-budgets: {} needs a value", args[index]))
        };
        match args[index].as_str() {
            "--glance-log" => {
                glance_log = Some(PathBuf::from(value(index)?));
                index += 2;
            }
            "--vp-log" => {
                vp_log = Some(PathBuf::from(value(index)?));
                index += 2;
            }
            "--interaction" => {
                interaction = Some(value(index)?);
                index += 2;
            }
            "--phase" => {
                phase = value(index)?;
                index += 2;
            }
            "--json" => {
                json = true;
                index += 1;
            }
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(0);
            }
            other => return Err(format!("check-budgets: unknown argument {other}")),
        }
    }
    let glance_path =
        glance_log.ok_or_else(|| "check-budgets needs --glance-log PATH".to_owned())?;
    let glance_text = std::fs::read_to_string(&glance_path).map_err(|error| {
        format!(
            "check-budgets: read glance log {}: {error}",
            glance_path.display()
        )
    })?;
    let vp_text =
        match &vp_log {
            Some(path) => Some(std::fs::read_to_string(path).map_err(|error| {
                format!("check-budgets: read vp log {}: {error}", path.display())
            })?),
            None => None,
        };
    let counts = match phase.as_str() {
        "whole" => parse_counts(&glance_text, vp_text.as_deref(), None),
        "open" => {
            parse_counts_open_phase(&glance_text, vp_text.as_deref(), None).ok_or_else(|| {
                "check-budgets: --phase open needs a gear button_down in the vp log \
                 (no open-phase window is defined)"
                    .to_owned()
            })?
        }
        other => {
            return Err(format!(
                "check-budgets: unknown phase {other:?} (known: whole, open)"
            ));
        }
    };
    let verdicts = match &interaction {
        Some(name) => {
            let budget = budget_by_name(name).ok_or_else(|| {
                format!(
                    "check-budgets: unknown interaction {name:?} (known: {})",
                    glance_gate::work_budget::WORK_BUDGETS
                        .iter()
                        .map(|budget| budget.name)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
            vec![evaluate_budget(&counts, budget)]
        }
        None => evaluate_all(&counts),
    };
    let passed = verdicts.iter().all(|verdict| verdict.passed);
    if json {
        let mut counts_value = serde_json::Map::new();
        for counter in Counter::ALL {
            counts_value.insert(
                counter.name().to_owned(),
                serde_json::Value::from(counts.get(counter)),
            );
        }
        counts_value.insert(
            "has_present_evidence".to_owned(),
            serde_json::Value::from(counts.has_present_evidence),
        );
        let value = serde_json::json!({
            "command": "check-budgets",
            "phase": phase,
            "counts": counts_value,
            "budgets": verdicts
                .iter()
                .map(|verdict| serde_json::json!({
                    "budget": verdict.budget,
                    "passed": verdict.passed,
                    "failures": verdict
                        .failures
                        .iter()
                        .map(|failure| serde_json::json!({
                            "counter": failure.counter.name(),
                            "limit": failure.limit,
                            "actual": failure.actual,
                            "missing_evidence": failure.missing_evidence,
                        }))
                        .collect::<Vec<_>>(),
                    "reported_only": verdict
                        .reported_only
                        .iter()
                        .map(|counter| counter.name())
                        .collect::<Vec<_>>(),
                }))
                .collect::<Vec<_>>(),
            "passed": passed,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?
        );
    } else {
        let names: Vec<String> = Counter::ALL
            .iter()
            .map(|counter| format!("{}={}", counter.name(), counts.get(*counter)))
            .collect();
        println!(
            "check-budgets: counts {} has_present_evidence={}",
            names.join(" "),
            if counts.has_present_evidence {
                "yes"
            } else {
                "no"
            }
        );
        for verdict in &verdicts {
            println!(
                "budget {}: {}",
                verdict.budget,
                if verdict.passed { "PASS" } else { "FAIL" }
            );
            for failure in &verdict.failures {
                if failure.missing_evidence {
                    println!(
                        "  - {} limit={} actual={} (missing present evidence)",
                        failure.counter.name(),
                        failure.limit,
                        failure.actual
                    );
                } else {
                    println!(
                        "  - {} limit={} actual={} exceeds",
                        failure.counter.name(),
                        failure.limit,
                        failure.actual
                    );
                }
            }
            if !verdict.reported_only.is_empty() {
                let reported: Vec<&str> = verdict
                    .reported_only
                    .iter()
                    .map(|counter| counter.name())
                    .collect();
                println!("  reported-only: {}", reported.join(", "));
            }
        }
        println!("check-budgets: {}", if passed { "PASS" } else { "FAIL" });
    }
    Ok(if passed { 0 } else { 1 })
}

fn judge_paired_command(args: &[String]) -> Result<i32, String> {
    let mut input: Option<PathBuf> = None;
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        let value = |index: usize| {
            args.get(index + 1)
                .cloned()
                .ok_or_else(|| format!("judge-paired: {} needs a value", args[index]))
        };
        match args[index].as_str() {
            "--input" => {
                input = Some(PathBuf::from(value(index)?));
                index += 2;
            }
            "--json" => {
                json = true;
                index += 1;
            }
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(0);
            }
            other => return Err(format!("judge-paired: unknown argument {other}")),
        }
    }
    let path = input.ok_or_else(|| "judge-paired needs --input JSONL".to_owned())?;
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("judge-paired: read input {}: {error}", path.display()))?;
    // A parse refusal (broken JSON, blank lines, unknown/missing fields, invalid
    // records, duplicate run_ids) is malformed input: exit 64 via Err. A study
    // that parses but is too small or disagrees is KeepCurrent: exit 1 below.
    // The two are never conflated.
    let runs = parse_paired_jsonl(&text)
        .map_err(|error| format!("judge-paired: malformed input {}: {error}", path.display()))?;
    let verdict = evaluate_paired_study(&runs);
    if json {
        let mut value = serde_json::to_value(&verdict).map_err(|error| error.to_string())?;
        if let serde_json::Value::Object(map) = &mut value {
            map.insert(
                "command".to_owned(),
                serde_json::Value::from("judge-paired"),
            );
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?
        );
    } else {
        println!("judge-paired: decision={:?}", verdict.decision);
        let summary = &verdict.summary;
        println!(
            "summary: total_pairs={} hidden_pairs={} visible_pairs={} max_open_delta_mb={} max_close_delta_mb={} cpu_verdict_mismatches={} requires_user_yes_and_adr_0006={}",
            summary.total_pairs,
            summary.hidden_pairs,
            summary.visible_pairs,
            summary.max_open_delta_mb,
            summary.max_close_delta_mb,
            summary.cpu_verdict_mismatches,
            summary.requires_user_yes_and_adr_0006
        );
        for reason in &verdict.reasons {
            println!("  - {reason}");
        }
    }
    Ok(match verdict.decision {
        MethodDecision::EligibleForProposal => 0,
        MethodDecision::KeepCurrent => 1,
    })
}

/// The first line of a prepared-dir text file, trimmed (the shell wrapper's
/// `first_line`). A missing or unreadable file reads as empty; the release
/// planner then refuses the empty value by name.
///
/// Pure file reading only: release-plan never runs git, tag or package
/// commands and never writes anything.
fn prepared_first_line(path: &Path) -> String {
    std::fs::read_to_string(path)
        .map(|text| text.lines().next().unwrap_or_default().trim().to_owned())
        .unwrap_or_default()
}

/// Parse `evidence.env` exactly like `scripts/glance-release.sh`: blank lines and
/// `#` comments are skipped, duplicate or unknown keys refuse, and the file is
/// parsed, never sourced.
fn parse_evidence_env(text: &str) -> Result<BTreeMap<String, String>, String> {
    const KNOWN_KEYS: [&str; 10] = [
        "open_ms",
        "first_frame_ms",
        "memory_open_mb",
        "close10_mb",
        "graphics_mb",
        "real_cursor_rounds",
        "required_real_cursor_rounds",
        "hidden_proof_run",
        "release_date",
        "rune_rev",
    ];
    let mut values: BTreeMap<String, String> = BTreeMap::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!(
                "release-plan: refused: evidence.env malformed line {line:?}"
            ));
        };
        if !KNOWN_KEYS.contains(&key) {
            return Err(format!(
                "release-plan: refused: evidence.env has unknown key {key:?}"
            ));
        }
        if values.insert(key.to_owned(), value.to_owned()).is_some() {
            return Err(format!(
                "release-plan: refused: evidence.env repeats key {key:?}"
            ));
        }
    }
    Ok(values)
}

/// An `evidence.env` unsigned-integer metric, in the shell wrapper's `^[0-9]+$`
/// form. A missing key stays `None` so the planner refuses it by name.
fn evidence_u64(values: &BTreeMap<String, String>, key: &str) -> Result<Option<u64>, String> {
    let Some(value) = values.get(key) else {
        return Ok(None);
    };
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!(
            "release-plan: refused: evidence.env integer metric {key}={value:?} is malformed"
        ));
    }
    value.parse::<u64>().map(Some).map_err(|_| {
        format!("release-plan: refused: evidence.env integer metric {key}={value:?} is malformed")
    })
}

/// An `evidence.env` round count: an unsigned integer that must fit the planner's
/// `u32` round fields. A missing key stays `None` so the planner refuses it by name.
fn evidence_u32(values: &BTreeMap<String, String>, key: &str) -> Result<Option<u32>, String> {
    evidence_u64(values, key)?
        .map(|value| {
            u32::try_from(value).map_err(|_| {
                format!(
                    "release-plan: refused: evidence.env integer metric {key}={value:?} is out of range"
                )
            })
        })
        .transpose()
}

/// An `evidence.env` MB metric, in the shell wrapper's `^[0-9]+(\.[0-9]+)?$` form.
fn evidence_f64(values: &BTreeMap<String, String>, key: &str) -> Result<Option<f64>, String> {
    let Some(value) = values.get(key) else {
        return Ok(None);
    };
    let valid = {
        let mut parts = value.splitn(2, '.');
        let whole = parts.next().unwrap_or_default();
        let frac = parts.next();
        !whole.is_empty()
            && whole.bytes().all(|byte| byte.is_ascii_digit())
            && frac.is_none_or(|frac| {
                !frac.is_empty() && frac.bytes().all(|byte| byte.is_ascii_digit())
            })
    };
    if !valid {
        return Err(format!(
            "release-plan: refused: evidence.env MB metric {key}={value:?} is malformed"
        ));
    }
    value.parse::<f64>().map(Some).map_err(|_| {
        format!("release-plan: refused: evidence.env MB metric {key}={value:?} is malformed")
    })
}

/// The normalized tag form of a `vX.Y.Z`/`X.Y.Z` version, or `None` when malformed
/// (the planner then refuses it as `InvalidVersion`).
fn normalized_version(version: &str) -> Option<String> {
    let bare = version.strip_prefix('v').unwrap_or(version);
    let parts: Vec<&str> = bare.split('.').collect();
    let valid = parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));
    valid.then(|| format!("v{bare}"))
}

fn release_plan_command(args: &[String]) -> Result<i32, String> {
    let mut version: Option<String> = None;
    let mut prepared_dir: Option<PathBuf> = None;
    let mut downloads_dir: Option<PathBuf> = None;
    let mut git_head: Option<String> = None;
    let mut working_tree_clean = false;
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        let value = |index: usize| {
            args.get(index + 1)
                .cloned()
                .ok_or_else(|| format!("release-plan: {} needs a value", args[index]))
        };
        match args[index].as_str() {
            "--version" => {
                version = Some(value(index)?);
                index += 2;
            }
            "--prepared-dir" => {
                prepared_dir = Some(PathBuf::from(value(index)?));
                index += 2;
            }
            "--downloads-dir" => {
                downloads_dir = Some(PathBuf::from(value(index)?));
                index += 2;
            }
            "--git-head" => {
                git_head = Some(value(index)?);
                index += 2;
            }
            "--working-tree-clean" => {
                working_tree_clean = true;
                index += 1;
            }
            "--json" => {
                json = true;
                index += 1;
            }
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(0);
            }
            other => return Err(format!("release-plan: unknown argument {other}")),
        }
    }
    let version = version.ok_or_else(|| "release-plan needs --version vX.Y.Z".to_owned())?;
    let prepared_dir =
        prepared_dir.ok_or_else(|| "release-plan needs --prepared-dir DIR".to_owned())?;
    let downloads_dir =
        downloads_dir.ok_or_else(|| "release-plan needs --downloads-dir DIR".to_owned())?;
    if !prepared_dir.is_dir() {
        return Err(format!(
            "release-plan: refused: prepared dir not found: {}",
            prepared_dir.display()
        ));
    }
    // Pure plan printing: a missing downloads dir is refused, never created by
    // mkdir (the shell wrapper creates it; this command mutates nothing).
    if !downloads_dir.is_dir() {
        return Err(format!(
            "release-plan: refused: downloads dir not found: {}",
            downloads_dir.display()
        ));
    }

    let step_status = |name: &str| {
        if prepared_dir.join(format!("{name}.passed")).is_file() {
            StepStatus::Passed
        } else {
            StepStatus::Missing
        }
    };
    let steps = StepOutcomes {
        prepare: step_status("prepare"),
        away: step_status("away"),
        check_release: step_status("check-release"),
        final_: step_status("final"),
        package_dmg: step_status("package-dmg"),
    };
    let prepared_sha = prepared_first_line(&prepared_dir.join("binary.sha256"));
    let certified_sha = prepared_first_line(&prepared_dir.join("certified-binary.sha256"));
    let embedded_sha = prepared_first_line(&prepared_dir.join("dmg-embedded-binary.sha256"));
    let dmg_sha = prepared_first_line(&prepared_dir.join("dmg.sha256"));
    let certified_commit = prepared_first_line(&prepared_dir.join("certified-commit.txt"));

    let evidence_path = prepared_dir.join("evidence.env");
    let evidence_text = std::fs::read_to_string(&evidence_path)
        .map_err(|_| format!("release-plan: refused: missing {}", evidence_path.display()))?;
    let evidence = parse_evidence_env(&evidence_text)?;

    // The packaged DMG and the tag/notes cross-checks mirror the shell wrapper's
    // prepared-dir contract. They are skipped for a malformed version, which the
    // planner refuses first (InvalidVersion) when it validates.
    let mut dmg_size_bytes: Option<u64> = None;
    if let Some(tag) = normalized_version(&version) {
        let dmg_name = format!("Glance-{tag}-arm64.dmg");
        let dmg_source = prepared_dir.join(&dmg_name);
        let size = std::fs::metadata(&dmg_source)
            .ok()
            .filter(|meta| meta.is_file())
            .map(|meta| meta.len())
            .unwrap_or(0);
        if size == 0 {
            return Err(format!(
                "release-plan: refused: packaged DMG missing or empty: {}",
                dmg_source.display()
            ));
        }
        dmg_size_bytes = Some(size);
        let tag_file = prepared_dir.join("tag-message.txt");
        let tag_text = std::fs::read_to_string(&tag_file)
            .map_err(|_| format!("release-plan: refused: missing {}", tag_file.display()))?;
        if certified_commit.is_empty()
            || dmg_sha.is_empty()
            || !tag_text.contains(&tag)
            || !tag_text.contains(&certified_commit)
            || !tag_text.contains(&dmg_sha)
        {
            return Err(format!(
                "release-plan: refused: tag message does not name {tag}, the certified commit and the DMG SHA-256"
            ));
        }
        let notes_file = prepared_dir.join("release-notes.txt");
        let notes_text = std::fs::read_to_string(&notes_file)
            .map_err(|_| format!("release-plan: refused: missing {}", notes_file.display()))?;
        if certified_sha.is_empty()
            || dmg_sha.is_empty()
            || !notes_text.contains(&format!("dmg_sha256={dmg_sha}"))
            || !notes_text.contains(&format!("binary_sha256={certified_sha}"))
        {
            return Err(
                "release-plan: refused: release notes do not name the DMG SHA-256 and the certified binary SHA-256"
                    .to_owned(),
            );
        }
    }

    // HEAD and clean-tree are facts the caller has already established (see
    // ReleaseInput): supplied by flag, or by git-head.txt /
    // working-tree-clean.passed in the prepared dir. Absent evidence is passed
    // through as empty/not-clean so the planner refuses; it is never fabricated
    // and git is never run to learn it.
    let git_head = git_head.unwrap_or_else(|| {
        let file = prepared_dir.join("git-head.txt");
        if file.is_file() {
            prepared_first_line(&file)
        } else {
            String::new()
        }
    });
    let working_tree_clean =
        working_tree_clean || prepared_dir.join("working-tree-clean.passed").is_file();

    let input = ReleaseInput {
        version,
        certified_commit,
        git_head,
        working_tree_clean,
        prepared_binary_sha256: prepared_sha,
        certified_record_app_code_sha256: certified_sha.clone(),
        dmg_embedded_binary_sha256: embedded_sha,
        steps,
        open_ms: evidence_u64(&evidence, "open_ms")?,
        first_frame_ms: evidence_u64(&evidence, "first_frame_ms")?,
        memory_open_mb: evidence_f64(&evidence, "memory_open_mb")?,
        close10_mb: evidence_f64(&evidence, "close10_mb")?,
        graphics_mb: evidence_f64(&evidence, "graphics_mb")?,
        real_cursor_rounds: evidence_u32(&evidence, "real_cursor_rounds")?,
        required_real_cursor_rounds: evidence_u32(&evidence, "required_real_cursor_rounds")?,
        hidden_proof_run: evidence.get("hidden_proof_run").cloned(),
        dmg_sha256: Some(dmg_sha),
        binary_sha256: Some(certified_sha),
        dmg_size_bytes,
        release_date: evidence.get("release_date").cloned().unwrap_or_default(),
        rune_rev: evidence.get("rune_rev").cloned(),
        downloads_dir: downloads_dir.clone(),
    };
    // Any refusal is exit 64 via Err and carries zero publish actions: the
    // planner validates everything before constructing a single action.
    let plan = plan_release(&input).map_err(|error| format!("release-plan: refused: {error}"))?;

    if json {
        let actions: Vec<serde_json::Value> = plan
            .publish_actions
            .iter()
            .map(|action| match action {
                PublishAction::TagAnnotated { name, message } => serde_json::json!({
                    "action": "tag_annotated",
                    "name": name,
                    "message": message,
                }),
                PublishAction::PushTag { name } => serde_json::json!({
                    "action": "push_tag",
                    "name": name,
                }),
                PublishAction::InstallDmg { to, sha256 } => serde_json::json!({
                    "action": "install_dmg",
                    "to": to.to_string_lossy(),
                    "sha256": sha256,
                    "dmg_name": plan.dmg_name,
                }),
                PublishAction::InstallDmgSha256 {
                    to,
                    sha256,
                    dmg_name,
                } => serde_json::json!({
                    "action": "install_dmg_sha256",
                    "to": to.to_string_lossy(),
                    "sha256": sha256,
                    "dmg_name": dmg_name,
                }),
            })
            .collect();
        let value = serde_json::json!({
            "command": "release-plan",
            "dry_run": true,
            "version": plan.version,
            "dmg_name": plan.dmg_name,
            "dmg_path": plan.dmg_path.to_string_lossy(),
            "dmg_sha256_path": plan.dmg_sha256_path.to_string_lossy(),
            "prepared_dir": prepared_dir.to_string_lossy(),
            "downloads_dir": downloads_dir.to_string_lossy(),
            "certified_commit": plan.certified_commit,
            "binary_sha256": plan.binary_sha256,
            "dmg_sha256": plan.dmg_sha256,
            "dmg_size_bytes": plan.dmg_size_bytes,
            "hidden_proof_run": plan.hidden_proof_run,
            "tag_message": plan.tag_message,
            "release_notes": plan.release_notes,
            "publish_actions": actions,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?
        );
    } else {
        println!(
            "release-plan ready: version={} dmg={} dmg_sha256={} binary_sha256={} certified_commit={} hidden_proof_run={} dmg_size_bytes={}",
            plan.version,
            plan.dmg_name,
            plan.dmg_sha256,
            plan.binary_sha256,
            plan.certified_commit,
            plan.hidden_proof_run,
            plan.dmg_size_bytes
        );
        for (index, action) in plan.publish_actions.iter().enumerate() {
            let step = index + 1;
            match action {
                PublishAction::TagAnnotated { name, .. } => {
                    println!(
                        "ACTION {step} git tag -a {name} -F {}",
                        prepared_dir.join("tag-message.txt").display()
                    );
                }
                PublishAction::PushTag { name } => {
                    println!("ACTION {step} git push origin {name}");
                }
                PublishAction::InstallDmg { to, .. } => {
                    println!(
                        "ACTION {step} cp {} {}",
                        prepared_dir.join(&plan.dmg_name).display(),
                        to.display()
                    );
                }
                PublishAction::InstallDmgSha256 {
                    to,
                    sha256,
                    dmg_name,
                } => {
                    println!(
                        "ACTION {step} write {} content=\"{sha256}  {dmg_name}\"",
                        to.display()
                    );
                }
            }
        }
        println!("tag-message:\n{}", plan.tag_message);
        println!("release-notes:\n{}", plan.release_notes);
        println!("DRY-RUN: no git, tag, push or copy command was executed; nothing was mutated");
    }
    Ok(0)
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
    resolve_facts(&host, &mut request, false)?;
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
    if options.detach && options.mode != Mode::Away {
        return Err("--detach is only available for --mode away".to_owned());
    }
    if options.mode == Mode::Away && (options.stored || options.fresh || options.store.is_some()) {
        return Err(
            "run --mode away proves every stage; --stored-verdicts/--fresh/--store are for \
             hidden runs, and --resume is the only reused evidence in away mode"
                .to_owned(),
        );
    }
    if options.mode == Mode::Shadow {
        return run_shadow_command(&options);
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
    let (_, mut plan) = make_plan(&options)?;
    let schedule_options = options.schedule_options()?;
    plan.lanes = schedule_options.lanes;
    plan.session_slots = schedule_options.session_slots;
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
    let mut guard = glance_gate::cli::unreachable_guard();
    let run_options = RunOptions {
        stored: Some(&mut store),
        policy,
    };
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
    if options.mode == Mode::Hidden
        && options.journal.is_some()
        && let Err(error) = proved::keep_journal(&host, &plan.run_id, &journal_path)
    {
        eprintln!("harness: {error}");
        return Ok(glance_gate::verdict::EXIT_HARNESS);
    }
    Ok(report.exit_code)
}

fn run_shadow_command(options: &Options) -> Result<i32, String> {
    if options.detach {
        return Err("--detach is only available for --mode away".to_owned());
    }
    if options.journal.is_some()
        || options.resume.is_some()
        || options.stored
        || options.fresh
        || options.store.is_some()
    {
        return Err(
            "--mode shadow writes its own shadow-verdict.json under --out; \
             --journal/--resume/--stored-verdicts/--fresh/--store are not used"
                .to_owned(),
        );
    }
    let out_dir = options.shadow_out();
    let app = options.shadow_app();
    let mut config = glance_gate::shadow::ShadowConfig {
        root: options.root.clone(),
        app: app.clone(),
        out_dir: out_dir.clone(),
        run_id: options.run_id.clone(),
        ..glance_gate::shadow::ShadowConfig::new(options.root.clone(), app.clone(), out_dir.clone())
    };
    if !options.run_id_explicit
        && let Ok(value) = std::env::var("STAGE_SHADOW_RUN_ID")
        && !value.trim().is_empty()
    {
        config.run_id = value;
    }
    if let Ok(value) = std::env::var("STAGE_SHADOW_HEARTBEAT")
        && !value.trim().is_empty()
    {
        config.heartbeat_path = Some(PathBuf::from(value));
    }
    if let Ok(value) = std::env::var("STAGE_SHADOW_BADGE")
        && !value.trim().is_empty()
    {
        config.badge = value;
    }
    if let Ok(value) = std::env::var("STAGE_SHADOW_BAND_TOP")
        && !value.trim().is_empty()
    {
        config.band_top = Some(value);
    }
    match glance_gate::shadow::ShadowRunner::new(config) {
        Ok(runner) => {
            let mut ops = glance_gate::shadow::SystemShadowProcessOps;
            let report = runner.run(&mut ops);
            for line in &report.gate_lines {
                println!("{line}");
            }
            Ok(report.exit_code)
        }
        Err(error) => {
            eprintln!("glance-gate: shadow preflight failed: {error}");
            let report =
                glance_gate::shadow::preflight_failure_report(&out_dir, &app, &error.to_string());
            for line in &report.gate_lines {
                println!("{line}");
            }
            Ok(report.exit_code)
        }
    }
}

fn run_away_command(options: &Options, host: &Host) -> Result<i32, String> {
    if options.detach {
        return detach_away(options);
    }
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
    resolve_facts(host, &mut request, true)?;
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
    let settings = away.settings.clone();
    let out_dir = settings.out_dir.clone();
    let schedule = options.schedule_options()?;
    let prepared = match require_prepared(host, &away.plan, &settings, schedule) {
        Ok(manifest) => manifest,
        Err(problems) => {
            eprintln!(
                "environment: the away run has no fresh preparation in {}",
                settings.prepared_dir.display()
            );
            for problem in problems {
                eprintln!("  {problem}");
            }
            return Ok(EXIT_ENVIRONMENT);
        }
    };
    let token_path = options
        .token
        .clone()
        .unwrap_or_else(|| host.root.join("target/glance-gate/rehearsal-away.json"));
    let facts = SystemFacts::new();
    let rehearsal = RehearsalRequest {
        scope: Scope::Away,
        plan: &away.plan,
        settings: &settings,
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
    let diagnostic = resume.is_some();
    let plan = if diagnostic {
        diagnostic_plan(&away.plan)
    } else {
        away.plan.clone()
    };
    if !diagnostic {
        // The preparation can age while the user works or a later hidden run can fail one of its
        // stages. Prove it again before the user's Glance is touched, so a stale proof costs no
        // away time.
        let mut proof_executor = glance_gate::process::ProcessExecutor::new(host.clone());
        let mut proof_store = VerdictStore::new(proved::journal_dir(host).join("verdicts"));
        match proved::prove(
            host,
            &mut proof_store,
            &mut proof_executor,
            &proved::journal_dir(host),
        ) {
            Ok(proof) => println!(
                "proved: {} hidden stages from {}",
                proof.stages.len(),
                proof.run_id
            ),
            Err(problems) => {
                eprintln!("environment: the away run's hidden proof is stale");
                for problem in problems {
                    eprintln!("  {problem}");
                }
                return Ok(EXIT_ENVIRONMENT);
            }
        }
    }
    let journal_path = options.journal.clone().unwrap_or_else(|| {
        host.root
            .join("target/glance-gate")
            .join(format!("{}.jsonl", plan.run_id))
    });
    glance_gate::away::create_artifact_dirs(&plan).map_err(|error| {
        format!(
            "create away evidence directories under {}: {error}",
            out_dir.display()
        )
    })?;
    let watcher_dir = glance_gate::watch::default_watcher_dir();
    let mut watch =
        glance_gate::watch::Watch::create(&out_dir, std::process::id(), watcher_dir.clone())
            .map_err(|error| {
                format!(
                    "create the watch-runner state in {}: {error}",
                    out_dir.display()
                )
            })?;
    let exe = std::env::current_exe().map_err(|error| format!("current exe: {error}"))?;
    glance_gate::watch::spawn_helper(&exe, &out_dir, std::process::id(), &watcher_dir)
        .map_err(|error| format!("start the watch-runner: {error}"))?;
    let watch_stages = watch.stages_path().to_path_buf();
    let mut file_journal = FileJournal::create(&journal_path)
        .map_err(|error| format!("journal {}: {error}", journal_path.display()))?;
    let progress_path = out_dir.join("progress.log");
    let progress = ProgressWriter::create(&progress_path, &plan)
        .map_err(|error| format!("progress {}: {error}", progress_path.display()))?;
    let mut journal = ProgressJournal::new(&mut file_journal, progress);

    let mut executor =
        glance_gate::process::ProcessExecutor::new(host.clone()).with_watch_stages(watch_stages);
    let mut clock = SystemClock::new();
    #[cfg(target_os = "macos")]
    let mut guard = glance_gate::mac::SystemGuard::new(host.root.clone());
    #[cfg(not(target_os = "macos"))]
    let mut guard = glance_gate::cli::unreachable_guard();
    let mut user_app = SystemUserGlance::with_helper(prepared.quit_helper.clone());
    #[cfg(target_os = "macos")]
    let _display = DisplaySleeper::start();
    #[cfg(target_os = "macos")]
    let _watcher = WatcherRestarter::new(host.root.clone());
    let run = AwayRun {
        plan: &plan,
        approval: &away.approval,
        facts: away.facts.clone(),
        out_dir: out_dir.clone(),
        estimate_ms: away.estimate_ms,
        now_ms,
        diagnostic,
        watch: Some(&mut watch),
    };
    let report = if let Some(reader) = resume.as_mut() {
        glance_gate::away::run_away_with(
            run,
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
            run,
            &mut executor,
            &mut clock,
            &mut guard,
            &mut journal,
            &mut user_app,
        )
    };
    print_away_report(&report, &journal_path);
    // A Stage Host ADR 0014 regression pass exits 0 without certifying; everything else keeps
    // the certified-or-harness rule.
    Ok(report.process_exit_code())
}

/// Start the away run detached from this terminal. `nohup` ignores SIGHUP, so a dead SSH
/// session cannot kill the child; the progress file and the journal are the handles.
fn detach_away(options: &Options) -> Result<i32, String> {
    let settings = options.away_settings();
    if let Err(error) = std::fs::create_dir_all(&settings.out_dir) {
        return Err(format!("create {}: {error}", settings.out_dir.display()));
    }
    let log_path = settings.out_dir.join("away.stdout");
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|error| format!("open {}: {error}", log_path.display()))?;
    let exe = std::env::current_exe().map_err(|error| format!("current exe: {error}"))?;
    let args = glance_gate::away::detach_argv(&exe, &std::env::args().skip(1).collect::<Vec<_>>());
    let mut command = std::process::Command::new(glance_gate::away::NOHUP);
    command.args(&args);
    command
        .stdout(std::process::Stdio::from(
            log.try_clone().map_err(|error| error.to_string())?,
        ))
        .stderr(std::process::Stdio::from(log))
        .stdin(std::process::Stdio::null());
    let child = command.spawn().map_err(|error| format!("nohup: {error}"))?;
    println!(
        "started detached pid={} progress={} journal={} stdout={}",
        child.id(),
        settings.out_dir.join("progress.log").display(),
        options
            .journal
            .clone()
            .unwrap_or_else(|| options
                .root
                .join("target/glance-gate")
                .join(format!("{}.jsonl", options.run_id)))
            .display(),
        settings.out_dir.join("away.stdout").display()
    );
    Ok(0)
}

#[cfg(target_os = "macos")]
struct DisplaySleeper(std::process::Child);

#[cfg(target_os = "macos")]
impl DisplaySleeper {
    fn start() -> Option<Self> {
        std::process::Command::new("/usr/bin/caffeinate")
            .args(["-di", "-w", &std::process::id().to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()
            .map(Self)
    }
}

#[cfg(target_os = "macos")]
impl Drop for DisplaySleeper {
    fn drop(&mut self) {
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

/// A panic-safe watcher restart. The library restarts on every normal exit path; this Drop is
/// the net for an unwinding run.
#[cfg(target_os = "macos")]
struct WatcherRestarter {
    root: PathBuf,
}

#[cfg(target_os = "macos")]
impl WatcherRestarter {
    fn new(root: PathBuf) -> Self {
        Self { root }
    }
}

#[cfg(target_os = "macos")]
impl Drop for WatcherRestarter {
    fn drop(&mut self) {
        let mut guard = glance_gate::mac::SystemGuard::new(self.root.clone());
        drop(guard.restart_watcher());
    }
}

/// Resolve the facts the existing tools read from the app bundles they are about to use. The
/// bundle computes these inline; the runner does it before the plan so the plan stays pure. A
/// strict run (the real away command) refuses a missing fact; a rehearsal (strict = false) leaves
/// it empty and reports the host fact as unchecked.
fn resolve_facts(host: &Host, request: &mut AwayRequest, strict: bool) -> Result<(), String> {
    let app = &host.app.fixed;
    if request.facts.app_code_sha256.is_empty() {
        match app_sha(app) {
            Ok(sha) => request.facts.app_code_sha256 = sha,
            Err(error) if strict => return Err(error),
            Err(_) => {}
        }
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
        match plist_value(app, "CFBundleIdentifier") {
            Ok(bundle) => request.facts.app_bundle_id = bundle,
            Err(error) if strict => return Err(error),
            Err(_) => {}
        }
    }
    for (field, key) in [
        (
            &mut request.facts.settings_open_mb,
            "settings.memory.open_mb",
        ),
        (
            &mut request.facts.settings_closed_mb,
            "settings.memory.closed_mb",
        ),
    ] {
        if field.is_empty() {
            match ceiling(host, key) {
                Ok(value) => *field = value,
                Err(error) if strict => return Err(error),
                Err(_) => {}
            }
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
    glance_gate::cli::journal_path(&host.root, &options.run_id, options.journal.clone())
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
    println!("estimate: {} ms", report.estimate_ms);
    print_deferred(&report.report.deferred);
    println!("user Glance:");
    for note in &report.user_glance {
        println!("  {note}");
    }
    println!("{}", render_final_block(report));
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
    if glance_gate::plan::HostProfile::detect() == glance_gate::plan::HostProfile::Stage {
        println!("not applicable on this host (Stage):");
        for (prefix, reason) in glance_gate::catalog::STAGE_HOST_NOT_APPLICABLE {
            println!("  - {prefix}*: {reason}");
        }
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
            StageOutcome::Invalid { reason } => format!("invalid({reason})"),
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
        if stage.attempts.len() > 1 {
            for attempt in &stage.attempts {
                let outcome = match &attempt.outcome {
                    StageOutcome::Invalid { .. } => "invalid(user input)".to_owned(),
                    StageOutcome::Pass => "pass".to_owned(),
                    StageOutcome::Warn { .. } => "warn".to_owned(),
                    StageOutcome::Fail { verdict } => format!("fail({})", verdict.class_name()),
                    StageOutcome::Skipped { .. } => "skip".to_owned(),
                    StageOutcome::NotFinished { .. } => "not finished".to_owned(),
                };
                println!(
                    "      attempt {}: {outcome} {}ms",
                    attempt.attempt, attempt.duration_ms
                );
            }
        }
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
