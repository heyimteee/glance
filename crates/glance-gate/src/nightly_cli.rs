//! The `glance-gate nightly` command: argument parsing, adapters and the printed report. The
//! loop itself lives in [`crate::nightly`]; this module only connects it to this host.

use std::path::PathBuf;

use crate::catalog::hidden_gate;
use crate::clock::SystemClock;
use crate::nightly::{
    DirectoryEvidence, FailureRate, FileNightlyJournal, NIGHTLY_SCHEMA_VERSION, Nightly,
    NightlyOptions, NightlyReport, SystemLimits, derive_round_seed, plan_nightly,
};
use crate::plan::{Host, HostOs};
use crate::stage::Action;
use crate::verdict::{EXIT_ENVIRONMENT, StageOutcome, Verdict};

struct NightlyCli {
    root: PathBuf,
    app: Option<String>,
    run_id: String,
    seed: Option<u64>,
    replay: Option<u64>,
    rounds: u32,
    minutes: u64,
    min_free_gib: u64,
    max_identical_failures: u32,
    user_idle_seconds: u64,
    evidence: Option<PathBuf>,
    journal: Option<PathBuf>,
    dry_run: bool,
}

impl NightlyCli {
    fn parse(args: &[String]) -> Result<Self, String> {
        let root = std::env::current_dir().map_err(|error| error.to_string())?;
        let mut cli = Self {
            root,
            app: None,
            run_id: format!("nightly-{}", std::process::id()),
            seed: None,
            replay: None,
            rounds: 100,
            minutes: 8 * 60,
            min_free_gib: 2,
            max_identical_failures: 3,
            user_idle_seconds: 120,
            evidence: None,
            journal: None,
            dry_run: false,
        };
        let mut index = 0;
        while index < args.len() {
            let value = |offset: usize, what: &str| -> Result<String, String> {
                args.get(index + offset)
                    .cloned()
                    .ok_or_else(|| format!("{what} needs a value"))
            };
            match args[index].as_str() {
                "--seed" => {
                    cli.seed = Some(
                        value(1, "--seed")?
                            .parse()
                            .map_err(|_| "--seed must be a number".to_owned())?,
                    );
                    index += 2;
                }
                "--replay" => {
                    cli.replay = Some(
                        value(1, "--replay")?
                            .parse()
                            .map_err(|_| "--replay must be a number".to_owned())?,
                    );
                    index += 2;
                }
                "--rounds" => {
                    cli.rounds = value(1, "--rounds")?
                        .parse()
                        .map_err(|_| "--rounds must be a number".to_owned())?;
                    index += 2;
                }
                "--minutes" => {
                    cli.minutes = value(1, "--minutes")?
                        .parse()
                        .map_err(|_| "--minutes must be a number".to_owned())?;
                    index += 2;
                }
                "--min-free-gib" => {
                    cli.min_free_gib = value(1, "--min-free-gib")?
                        .parse()
                        .map_err(|_| "--min-free-gib must be a number".to_owned())?;
                    index += 2;
                }
                "--max-identical-failures" => {
                    cli.max_identical_failures = value(1, "--max-identical-failures")?
                        .parse()
                        .map_err(|_| "--max-identical-failures must be a number".to_owned())?;
                    index += 2;
                }
                "--user-idle-seconds" => {
                    cli.user_idle_seconds = value(1, "--user-idle-seconds")?
                        .parse()
                        .map_err(|_| "--user-idle-seconds must be a number".to_owned())?;
                    index += 2;
                }
                "--evidence" => {
                    cli.evidence = Some(PathBuf::from(value(1, "--evidence")?));
                    index += 2;
                }
                "--journal" => {
                    cli.journal = Some(PathBuf::from(value(1, "--journal")?));
                    index += 2;
                }
                "--root" => {
                    cli.root = PathBuf::from(value(1, "--root")?);
                    index += 2;
                }
                "--app" => {
                    cli.app = Some(value(1, "--app")?);
                    index += 2;
                }
                "--run-id" => {
                    cli.run_id = value(1, "--run-id")?;
                    index += 2;
                }
                "--dry-run" => {
                    cli.dry_run = true;
                    index += 1;
                }
                "--help" | "-h" => {
                    println!("{}", usage());
                    std::process::exit(0);
                }
                other => return Err(format!("unknown argument {other}\n{}", usage())),
            }
        }
        if cli.rounds == 0 {
            return Err("--rounds must be at least 1".to_owned());
        }
        if cli.minutes == 0 {
            return Err("--minutes must be at least 1".to_owned());
        }
        Ok(cli)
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

    fn options(&self) -> NightlyOptions {
        let seed = self.seed.unwrap_or_else(now_unix_ms);
        NightlyOptions {
            run_id: self.run_id.clone(),
            seed,
            replay: self.replay,
            max_rounds: if self.replay.is_some() {
                1
            } else {
                self.rounds
            },
            max_duration_ms: self.minutes.saturating_mul(60_000),
            min_free_bytes: self.min_free_gib.saturating_mul(1024 * 1024 * 1024),
            min_battery_percent: 20,
            max_identical_failures: self.max_identical_failures.max(1),
            user_idle_ms: self.user_idle_seconds.saturating_mul(1_000),
            pause_poll_ms: 5_000,
            evidence_file_bytes: 64 * 1024,
            evidence_total_bytes: 32 * 1024 * 1024,
        }
    }
}

fn usage() -> String {
    "usage: glance-gate nightly [--seed N] [--replay SEED] [--rounds N] [--minutes N]
       [--min-free-gib N] [--max-identical-failures N] [--user-idle-seconds N]
       [--evidence DIR] [--journal PATH] [--root DIR] [--app APP] [--run-id ID] [--dry-run]"
        .to_owned()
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

#[cfg(not(target_os = "macos"))]
fn unreachable_guard() -> impl crate::guard::Guard {
    struct NoGuard;
    impl crate::guard::Guard for NoGuard {
        fn sample(
            &mut self,
            _sample: crate::guard::GuardSample,
        ) -> Result<crate::guard::GuardSnapshot, crate::guard::GuardError> {
            Err(crate::guard::GuardError::new("no guard on this host"))
        }
    }
    NoGuard
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

pub fn command(args: &[String]) -> Result<i32, String> {
    let cli = NightlyCli::parse(args)?;
    let host = cli.host();
    let plan = plan_nightly(&hidden_gate(&host), &host).map_err(|error| error.to_string())?;
    let options = cli.options();

    if cli.dry_run {
        let seed = options.seed;
        let round_seed = options.replay.unwrap_or_else(|| derive_round_seed(seed, 0));
        println!(
            "nightly plan  schema={}  seed={}  replay={}  stages={}  lane=background",
            NIGHTLY_SCHEMA_VERSION,
            seed,
            options
                .replay
                .map_or_else(|| "no".to_owned(), |seed| seed.to_string()),
            plan.stages().len()
        );
        println!("round seed {round_seed}:");
        let ordered = plan.ordered_stages(round_seed);
        let mut seeded = Vec::new();
        for (index, stage) in ordered.iter().enumerate() {
            println!(
                "  {:03} {} [{}] cost={}ms likelihood={}",
                index + 1,
                stage.id,
                stage.tier.as_str(),
                stage.cost_ms,
                stage.likelihood
            );
            if let Action::Command { command } = &stage.action
                && let Some(value) = command.env.get("VSESSION_REPRO_SEED")
            {
                seeded.push(format!("{}={value}", stage.id));
            }
        }
        if seeded.is_empty() {
            println!("scenario seeds: none; the seed covers order only");
        } else {
            println!(
                "scenario seeds: {}; the other tools accept no seed, so it covers their order only",
                seeded.join(", ")
            );
        }
        println!("deferred:");
        for entry in plan.deferred() {
            println!("  - {}: {}", entry.stage.id, entry.reason);
        }
        let leak = plan.deferred_leak();
        println!(
            "  - {}: {} (prints {}); needed: {}; {}",
            leak.stage_id, leak.existing_tool, leak.existing_output, leak.exact_change, leak.reason
        );
        println!("soak: excluded (the ten-run soak stays in the gate)");
        return Ok(0);
    }

    if host.os != HostOs::MacOs {
        eprintln!(
            "environment: nightly starts the virtual session and needs macOS; \
             use `glance-gate nightly --dry-run --seed N` for the seeded plan on Linux"
        );
        return Ok(EXIT_ENVIRONMENT);
    }

    let evidence_dir = match &cli.evidence {
        Some(path) => path.clone(),
        None => match nightly_evidence_dir(&host.root) {
            Ok(path) => path,
            Err(error) => {
                eprintln!("environment: {error}");
                return Ok(EXIT_ENVIRONMENT);
            }
        },
    };
    if let Err(error) = std::fs::create_dir_all(&evidence_dir) {
        eprintln!("environment: create {}: {error}", evidence_dir.display());
        return Ok(EXIT_ENVIRONMENT);
    }
    let journal_path = cli
        .journal
        .clone()
        .unwrap_or_else(|| evidence_dir.join("nightly.jsonl"));
    if let Some(parent) = journal_path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        eprintln!("environment: create {}: {error}", parent.display());
        return Ok(EXIT_ENVIRONMENT);
    }
    let mut journal = match FileNightlyJournal::create(&journal_path) {
        Ok(journal) => journal,
        Err(error) => {
            eprintln!("environment: journal {}: {error}", journal_path.display());
            return Ok(EXIT_ENVIRONMENT);
        }
    };
    let mut evidence = DirectoryEvidence::new(
        evidence_dir.clone(),
        options.evidence_file_bytes,
        options.evidence_total_bytes,
    );
    let mut limits = SystemLimits::new(evidence_dir.clone());
    let mut executor = crate::process::ProcessExecutor::new(host.clone());
    let mut clock = SystemClock::new();
    #[cfg(target_os = "macos")]
    let mut guard = crate::mac::SystemGuard::new(host.root.clone());
    #[cfg(not(target_os = "macos"))]
    let mut guard = unreachable_guard();

    let report = Nightly::new(
        &plan,
        options,
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
        &mut evidence,
        &mut limits,
    )
    .run();
    print_nightly_report(&report, &journal_path, &cli);
    Ok(report.exit_code())
}

fn nightly_evidence_dir(root: &std::path::Path) -> Result<PathBuf, String> {
    let script = root.join("scripts/evidence_archive.py");
    let output = std::process::Command::new("python3")
        .arg(&script)
        .args(["new-run", "--tier", "nightly", "--label", "nightly"])
        .output()
        .map_err(|error| format!("python3 {}: {error}", script.display()))?;
    if !output.status.success() {
        return Err(format!(
            "evidence_archive.py new-run failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if path.is_empty() {
        return Err("evidence_archive.py new-run printed no path".to_owned());
    }
    Ok(PathBuf::from(path))
}

fn print_nightly_report(report: &NightlyReport, journal: &std::path::Path, cli: &NightlyCli) {
    println!(
        "nightly: run {} seed {}{} in {} ms; journal {}",
        report.run_id,
        report.seed,
        report
            .replay
            .map_or_else(String::new, |seed| format!(" replay {seed}")),
        report.elapsed_ms,
        journal.display()
    );
    if let Some(directory) = &report.evidence_dir {
        println!("evidence: {directory}");
    }
    match report.build.fingerprint() {
        Some(fingerprint) => println!(
            "build: {fingerprint} (app {} key(s), tools {} key(s); full values in the journal)",
            report.build.app.len(),
            report.build.tools.len()
        ),
        None => println!("build: not observed (the executor resolved no app or tool inputs)"),
    }
    println!(
        "limits: end time {} min, max rounds {}, free disk {} GiB, battery below 20 %; \
         thermal not read (no cheap current-state read)",
        cli.minutes,
        if report.replay.is_some() {
            1
        } else {
            cli.rounds
        },
        cli.min_free_gib
    );
    println!(
        "rounds={} stage_runs={} passes={} product={} harness={} environment={} skipped={}",
        report.rounds.len(),
        report.runs,
        report.passes,
        report.product_failures,
        report.harness_failures,
        report.environment,
        report.skipped
    );
    if report.warnings > 0 {
        println!(
            "warnings: {} (reported, not counted as a run)",
            report.warnings
        );
    }
    for round in &report.rounds {
        println!(
            "  round {:03} seed={} runs={} passes={} failures={} warnings={} environment={} skipped={}",
            round.round,
            round.seed,
            round.runs,
            round.passes,
            round.failures,
            round.warnings,
            round.environment,
            round.skipped
        );
        if !round.scenario_seeds.is_empty() {
            let seeds: Vec<String> = round
                .scenario_seeds
                .iter()
                .map(|(stage, seed)| format!("{stage}={seed}"))
                .collect();
            println!("      scenario seeds: {}", seeds.join(", "));
        }
    }
    println!(
        "seeds: the seed covers stage order; only a tool that accepts a seed gets one, and the \
         journal records the exact order"
    );
    if let Some(stop) = &report.stopped {
        println!("{}", stop.message());
    }
    println!("failure rate ruled out at 95 % (exact binomial upper bound):");
    for (stage, rate) in &report.bounds.per_stage {
        println!("  {stage:<44} {}", render_rate(rate));
    }
    println!(
        "  {:<44} {}",
        "overall",
        render_rate(&report.bounds.overall)
    );
    for run in &report.results {
        let reason = match &run.outcome {
            StageOutcome::Fail {
                verdict: Verdict::Fail { class, reason },
            } => Some((class_name(*class), reason.as_str())),
            StageOutcome::Fail {
                verdict: Verdict::Environment { reason },
            } => Some(("environment", reason.as_str())),
            StageOutcome::Warn { verdict } => Some(("warn", verdict_reason(verdict))),
            _ => None,
        };
        if let Some((class, reason)) = reason {
            println!(
                "  r{:03} seed={} {:<40} {:<12} {}",
                run.round, run.seed, run.stage_id, class, reason
            );
            if let Some(evidence) = &run.evidence {
                println!("      evidence: {evidence}");
            }
            if let Some(note) = &run.note {
                println!("      {note}");
            }
        }
    }
    let leak = &report.leak;
    println!(
        "leak slope: deferred {} (never certifies memory, ADR 0006)",
        leak.stage_id
    );
    println!("  existing tool: {}", leak.existing_tool);
    println!("  already prints: {}", leak.existing_output);
    println!("  exact change: {}", leak.exact_change);
    println!("  reason: {}", leak.reason);
    for entry in &report.deferred {
        println!("deferred: {}: {}", entry.stage.id, entry.reason);
    }
    println!("soak: the ten-run soak stays in the gate and is not part of a night");
}

fn class_name(class: crate::verdict::FailureClass) -> &'static str {
    match class {
        crate::verdict::FailureClass::Product => "product",
        crate::verdict::FailureClass::Harness => "harness",
        crate::verdict::FailureClass::Environment => "environment",
    }
}

fn verdict_reason(verdict: &Verdict) -> &str {
    match verdict {
        Verdict::Pass => "pass",
        Verdict::Fail { reason, .. } | Verdict::Environment { reason } => reason,
    }
}

fn render_rate(rate: &FailureRate) -> String {
    match rate.upper_95 {
        Some(upper) => format!(
            "{}/{} failures, upper 95 % {:.2} %",
            rate.failures,
            rate.runs,
            upper * 100.0
        ),
        None => "no runs".to_owned(),
    }
}
