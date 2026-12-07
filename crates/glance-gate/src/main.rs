//! `glance-gate`: the dev-only Gate runner. `plan`/`dry-run` is pure and works on Linux;
//! `run` executes through the real adapters and is macOS-only for now.

use std::path::PathBuf;

use glance_gate::catalog::hidden_gate;
use glance_gate::clock::SystemClock;
use glance_gate::journal::FileJournal;
use glance_gate::plan::{AwayApproval, Host, HostOs, Mode, Plan, Request, plan};
use glance_gate::run::{Report, StageStatus, run};
use glance_gate::stage::{Action, ScenarioExpectation};
use glance_gate::verdict::{EXIT_ENVIRONMENT, EXIT_PLAN, Verdict};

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
  glance-gate dry-run  (alias of plan)

plan is pure and prints the exact stages on Linux. run needs macOS because it starts the
virtual session; the hidden run on the Mac is not verified by this ticket."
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
        .arg("-productVersion")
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
        print_action(&stage.action);
        if !stage.covers.is_empty() {
            println!("      covers: {}", stage.covers.join(","));
        }
        println!("      proves: {}", stage.proves);
    }
}

fn print_action(action: &Action) {
    match action {
        Action::Command { command } => {
            println!(
                "      cmd: {} {}",
                command.program,
                quote_args(&command.args)
            );
            if !command.env.is_empty() {
                let env: Vec<String> = command
                    .env
                    .iter()
                    .map(|(key, value)| format!("{key}={value}"))
                    .collect();
                println!("      env: {}", env.join(" "));
            }
        }
        Action::Scenario {
            command,
            scenario,
            expectation,
        } => {
            println!("      scenario: {scenario}");
            println!(
                "      cmd: {} {}",
                command.program,
                quote_args(&command.args)
            );
            match expectation {
                ScenarioExpectation::Pass => println!("      expect: pass"),
                ScenarioExpectation::Canary { must_fail } => {
                    println!("      expect: must fail {}", must_fail.join(","))
                }
            }
        }
    }
}

fn quote_args(args: &[String]) -> String {
    args.iter()
        .map(|arg| {
            if arg.contains(' ') {
                format!("\"{arg}\"")
            } else {
                arg.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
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
    let mut executor = glance_gate::process::ProcessExecutor::new(host.clone());
    let mut clock = SystemClock::new();
    #[cfg(target_os = "macos")]
    let mut guard = glance_gate::mac::SystemGuard::new();
    #[cfg(not(target_os = "macos"))]
    let mut guard = unreachable_guard();
    let report = run(&plan, &mut executor, &mut clock, &mut guard, &mut journal);
    print_report(&report, &journal_path);
    Ok(report.exit_code)
}

#[cfg(not(target_os = "macos"))]
fn unreachable_guard() -> impl glance_gate::guard::Guard {
    struct NoGuard;
    impl glance_gate::guard::Guard for NoGuard {
        fn sample(
            &mut self,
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
    println!("stages:");
    for stage in &report.stages {
        let status = match &stage.status {
            StageStatus::Pass => "pass".to_owned(),
            StageStatus::Fail(verdict) => format!("FAIL({})", verdict.class_name()),
            StageStatus::Skipped(reason) => format!("skip({reason})"),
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
    }
}
