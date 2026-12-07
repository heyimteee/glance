//! `glance-gate`: the dev-only Gate runner. `plan`/`dry-run` is pure and works on Linux;
//! `run` executes through the real adapters and is macOS-only for now.

use std::path::PathBuf;

use glance_gate::catalog::hidden_gate;
use glance_gate::clock::SystemClock;
use glance_gate::journal::FileJournal;
use glance_gate::plan::{AwayApproval, Host, HostOs, Mode, Plan, Request, plan};
use glance_gate::run::{Report, RunOptions, StoredPolicy, run_with};
use glance_gate::stage::Storable;
use glance_gate::stored::VerdictStore;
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
  glance-gate plan  [--mode hidden|visible] [--away-approval TOKEN] [--root DIR]
                    [--app APP] [--run-id ID] [--json]
  glance-gate run   [--mode hidden|visible] [--away-approval TOKEN] [--root DIR]
                    [--app APP] [--run-id ID] [--journal PATH]
                    [--stored-verdicts | --fresh] [--store DIR]
  glance-gate nightly [--seed N] [--replay SEED] [--rounds N] [--minutes N]
                    [--min-free-gib N] [--max-identical-failures N]
                    [--user-idle-seconds N] [--evidence DIR] [--journal PATH]
                    [--root DIR] [--app APP] [--run-id ID] [--dry-run]
  glance-gate dry-run  (alias of plan)

plan is pure and prints the exact stages on Linux. run needs macOS because it starts the
virtual session; the hidden run on the Mac is not verified by this ticket.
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
    approval: Option<String>,
    root: PathBuf,
    app: Option<String>,
    run_id: String,
    json: bool,
    journal: Option<PathBuf>,
    stored: bool,
    fresh: bool,
    store: Option<PathBuf>,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let root = std::env::current_dir().map_err(|error| error.to_string())?;
        let mut options = Self {
            mode: Mode::Hidden,
            approval: None,
            root,
            app: None,
            run_id: format!("glance-gate-{}", std::process::id()),
            json: false,
            journal: None,
            stored: false,
            fresh: false,
            store: None,
        };
        let mut index = 0;
        while index < args.len() {
            match args[index].as_str() {
                "--mode" => {
                    let value = args
                        .get(index + 1)
                        .ok_or_else(|| "--mode needs hidden or visible".to_owned())?;
                    options.mode = match value.as_str() {
                        "hidden" => Mode::Hidden,
                        "visible" => Mode::Visible,
                        other => return Err(format!("unknown mode {other}")),
                    };
                    index += 2;
                }
                "--away-approval" => {
                    options.approval = Some(
                        args.get(index + 1)
                            .ok_or_else(|| "--away-approval needs a token".to_owned())?
                            .clone(),
                    );
                    index += 2;
                }
                "--root" => {
                    options.root = PathBuf::from(
                        args.get(index + 1)
                            .ok_or_else(|| "--root needs a directory".to_owned())?,
                    );
                    index += 2;
                }
                "--app" => {
                    options.app = Some(
                        args.get(index + 1)
                            .ok_or_else(|| "--app needs a path".to_owned())?
                            .clone(),
                    );
                    index += 2;
                }
                "--run-id" => {
                    options.run_id = args
                        .get(index + 1)
                        .ok_or_else(|| "--run-id needs a value".to_owned())?
                        .clone();
                    index += 2;
                }
                "--journal" => {
                    options.journal = Some(PathBuf::from(
                        args.get(index + 1)
                            .ok_or_else(|| "--journal needs a path".to_owned())?,
                    ));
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
    if options.stored || options.fresh || options.store.is_some() {
        return Err("stored verdicts are a run option; plan only prints the stages".to_owned());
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
    }
    Ok(0)
}

fn print_plan(plan: &Plan) {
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
    println!("preflight:");
    for check in &plan.preflight {
        println!("  - {}: {}", check.id, check.description);
    }
    if !plan.deferred.is_empty() {
        println!("deferred (typed, not run by this version):");
        for entry in &plan.deferred {
            println!("  - {}: {}", entry.stage.id, entry.reason);
        }
    }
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

fn run_command(args: &[String]) -> Result<i32, String> {
    let options = Options::parse(args)?;
    let (host, plan) = make_plan(&options)?;
    if host.os != HostOs::MacOs {
        eprintln!(
            "environment: the real hidden Gate starts the virtual session and needs macOS; \
             use `glance-gate dry-run` for the plan on Linux"
        );
        return Ok(EXIT_ENVIRONMENT);
    }

    let journal_path = options.journal.unwrap_or_else(|| {
        host.root
            .join("target/glance-gate")
            .join(format!("{}.jsonl", options.run_id))
    });
    if let Some(parent) = journal_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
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
    let report = run_with(
        &plan,
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
        run_options,
    );
    print_report(&report, &journal_path);
    Ok(report.exit_code)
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

fn print_report(report: &Report, journal_path: &std::path::Path) {
    println!(
        "verdict: {} (exit {}) in {} ms; journal {}",
        report.verdict.class_name(),
        report.exit_code,
        report.elapsed_ms,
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
                Some(proof) => format!(
                    "pass(stored: run {} at {} ms)",
                    proof.run_id, proof.recorded_unix_ms
                ),
                None if stage.recorded => "pass(recorded)".to_owned(),
                None => "pass".to_owned(),
            },
            StageOutcome::Fail { verdict } => format!("FAIL({})", verdict.class_name()),
            StageOutcome::Skipped { reason } => format!("skip({reason})"),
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
