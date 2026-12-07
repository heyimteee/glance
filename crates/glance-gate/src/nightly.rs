//! The nightly repeats: seeded hidden stage runs in one low-priority lane. The loop, its limits
//! and the report live here; the pure statistical helpers are part of this module's surface so a
//! caller and its tests cross the same seam.
//!
//! The ten-run soak stays in the Gate. Nightly excludes `StageGroup::Soak` and every visible or
//! real-cursor stage by construction ([`NightlyPlan`] only holds [`NightlyStage`] values).

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::clock::Clock;
use crate::executor::{Executor, ExecutorError, Poll, Priority, ProcessHandle, StopMode};
use crate::guard::{Guard, GuardError, GuardSample, GuardSnapshot, WatcherHealth};
use crate::journal::{Journal, JournalError, JournalEvent};
use crate::plan::{DeferredStage, Host, Mode, Plan, PlannedStage, SCHEMA_VERSION, StageTable};
use crate::preflight::{PreflightCheck, PreflightResult};
use crate::run::{RunOptions, StageResult, run_with};
use crate::stage::{Action, CommandSpec, Phase, Stage, StageGroup, Tier};
use crate::stored::ResolvedInput;
use crate::verdict::{FailureClass, StageOutcome, Verdict};

/// The nightly journal schema. A reader refuses a version it does not know.
pub const NIGHTLY_SCHEMA_VERSION: u32 = 1;

/// The stage id the report uses for the memory slope. It is deferred, never run today.
pub const LEAK_STAGE_ID: &str = "nightly.leak-slope";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NightlyError {
    /// A stage in the pool is visible, real-cursor or otherwise needs the user away.
    NotHidden {
        id: String,
        tier: Tier,
    },
    NoStages,
}

impl std::fmt::Display for NightlyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotHidden { id, tier } => write!(
                f,
                "stage {id} is {} and cannot be planned in a nightly run",
                tier.as_str()
            ),
            Self::NoStages => write!(f, "the stage table has no hidden stages for a nightly run"),
        }
    }
}

impl std::error::Error for NightlyError {}

/// One runnable nightly stage. The private field makes a lone `Stage` unusable as a nightly
/// stage: construction is the type-level check that no visible or real-cursor work slips in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NightlyStage {
    stage: Stage,
}

impl NightlyStage {
    pub fn new(stage: Stage) -> Result<Self, NightlyError> {
        if stage.tier != Tier::Hidden || stage.requires_away_approval() {
            return Err(NightlyError::NotHidden {
                id: stage.id.clone(),
                tier: stage.tier,
            });
        }
        Ok(Self { stage })
    }

    pub fn stage(&self) -> &Stage {
        &self.stage
    }
}

/// A validated nightly plan: hidden stages only, no soak, no evidence-only stage. The planner is
/// pure; the host is carried so each one-stage run can stop its own virtual session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NightlyPlan {
    host: Host,
    stages: Vec<NightlyStage>,
    preflight: Vec<PreflightCheck>,
    deferred: Vec<DeferredStage>,
    leak: DeferredLeak,
}

impl NightlyPlan {
    pub fn stages(&self) -> &[NightlyStage] {
        &self.stages
    }

    pub fn deferred(&self) -> &[DeferredStage] {
        &self.deferred
    }

    pub fn deferred_leak(&self) -> &DeferredLeak {
        &self.leak
    }

    /// The exact stage order for one round, including the one tool seed that today's tools
    /// accept. Pure: the runner and the CLI's dry run call the same function. The phase order
    /// stays the Gate's (prepare first, the focus probe last); the seed shuffles inside a phase.
    pub fn ordered_stages(&self, round_seed: u64) -> Vec<Stage> {
        let mut groups: BTreeMap<Phase, Vec<usize>> = BTreeMap::new();
        for (index, stage) in self.stages.iter().enumerate() {
            groups.entry(stage.stage().phase).or_default().push(index);
        }
        let mut rng = SplitMix64::new(round_seed);
        let mut order = Vec::with_capacity(self.stages.len());
        for indices in groups.values_mut() {
            for index in (1..indices.len()).rev() {
                let pick = (rng.next() % (index as u64 + 1)) as usize;
                indices.swap(index, pick);
            }
            order.extend(indices.iter().copied());
        }
        order
            .into_iter()
            .map(|index| seed_stage(self.stages[index].stage.clone(), round_seed))
            .collect()
    }
}

/// Select the hidden stages a night may run. Visible and real-cursor stages are not part of a
/// nightly plan; the soak stays in the Gate, and an evidence-only stage never becomes a run.
pub fn plan_nightly(table: &StageTable, host: &Host) -> Result<NightlyPlan, NightlyError> {
    let stages: Vec<NightlyStage> = table
        .stages
        .iter()
        .filter(|stage| {
            stage.tier == Tier::Hidden
                && !stage.requires_away_approval()
                && stage.group != StageGroup::Soak
                && !stage.evidence_only
        })
        .cloned()
        .map(NightlyStage::new)
        .collect::<Result<_, _>>()?;
    if stages.is_empty() {
        return Err(NightlyError::NoStages);
    }
    Ok(NightlyPlan {
        host: host.clone(),
        stages,
        preflight: table.preflight.clone(),
        deferred: table
            .deferred
            .iter()
            .filter(|entry| entry.stage.tier == Tier::Hidden)
            .cloned()
            .collect(),
        leak: deferred_leak(),
    })
}

fn seed_stage(mut stage: Stage, round_seed: u64) -> Stage {
    let Action::Command { command } = &mut stage.action else {
        return stage;
    };
    if !command.env.contains_key("VSESSION_REPRO_SEED") {
        return stage;
    }
    let seed = derived_scenario_seed(round_seed, &stage.id);
    let value = seed.to_string();
    command
        .env
        .insert("VSESSION_REPRO_SEED".to_owned(), value.clone());
    for input in &mut stage.inputs {
        if let crate::stage::Input::Constant(current) = input
            && current.starts_with("VSESSION_REPRO_SEED=")
        {
            *current = format!("VSESSION_REPRO_SEED={value}");
        }
    }
    stage
}

/// The per-stage seed for a tool that accepts one. The stage id is part of the derivation so two
/// seeded stages would not share a plan.
fn derived_scenario_seed(round_seed: u64, stage_id: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in stage_id.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    SplitMix64::new(round_seed ^ hash).next() % 1_000_000_000 + 1
}

/// The existing hidden tool that already prints memory over repeated open and close cycles, and
/// the exact change needed before a nightly may call it. It is typed and deferred today: the
/// script is in the no-edit list until v1.3.5 is out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeferredLeak {
    pub stage_id: &'static str,
    pub existing_tool: &'static str,
    pub existing_output: &'static str,
    pub exact_change: &'static str,
    pub reason: &'static str,
}

pub fn deferred_leak() -> DeferredLeak {
    DeferredLeak {
        stage_id: LEAK_STAGE_ID,
        existing_tool: "scripts/verify-release-gate.sh --functional --hidden (fast churn)",
        existing_output: "GATE_CHURN_FAST_MALLOC cycle=<0..9> malloc_small_mb=<MB>, sampled by /usr/bin/footprint",
        exact_change: "Add --churn-only [--cycles N] to scripts/verify-release-gate.sh: launch the gate-mode app, wait for its GATE_CHURN_FAST lines, sample /usr/bin/footprint per cycle, print GATE_CHURN_FAST_MALLOC, then exit without the hidden gate or soak. For N above the app's fixed 10 cycles, read GLANCE_GATE_CHURN_CYCLES in the fast-churn loop of crates/glance-app/src/main.rs, defaulting to 10.",
        reason: "The only existing memory-per-cycle printer drives the whole Gate and its ten-run soak, and both scripts are in the no-edit list until v1.3.5 is out. A hidden memory measurement never certifies a ceiling (ADR 0006); the slope is trend evidence only.",
    }
}

struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }
}

/// The app and tool fingerprints a night's results belong to. The first observation of each key
/// is the baseline; a different later value ends the night because the run would mix two builds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BuildIdentity {
    pub app: BTreeMap<String, String>,
    pub tools: BTreeMap<String, String>,
}

impl BuildIdentity {
    /// Observe one stage's resolved inputs. Returns the first changed app or tool key. New keys
    /// extend the baseline; keys outside `app.*` and `tool.*` are ignored.
    pub fn observe(&mut self, inputs: &[crate::stage::InputValue]) -> Option<BuildChange> {
        // Check every existing key before inserting a new one: a discarded stage must not add a
        // key from the new build to the identity the report names.
        for input in inputs {
            let bucket = if input.key.starts_with("app.") {
                &self.app
            } else if input.key.starts_with("tool.") {
                &self.tools
            } else {
                continue;
            };
            if let Some(previous) = bucket.get(&input.key)
                && previous != &input.value
            {
                return Some(BuildChange {
                    key: input.key.clone(),
                    before: previous.clone(),
                    after: input.value.clone(),
                });
            }
        }
        for input in inputs {
            let bucket = if input.key.starts_with("app.") {
                &mut self.app
            } else if input.key.starts_with("tool.") {
                &mut self.tools
            } else {
                continue;
            };
            bucket
                .entry(input.key.clone())
                .or_insert_with(|| input.value.clone());
        }
        None
    }

    /// One short name for the observed build, or `None` when the executor resolved no app or
    /// tool inputs. The full per-key fingerprints stay in the report and the journal.
    pub fn fingerprint(&self) -> Option<String> {
        if self.app.is_empty() && self.tools.is_empty() {
            return None;
        }
        let mut text = String::new();
        for (key, value) in self.app.iter().chain(self.tools.iter()) {
            text.push_str(key);
            text.push('=');
            text.push_str(value);
            text.push('\n');
        }
        Some(crate::digest::bytes(text.as_bytes()))
    }
}

/// The first app or tool fingerprint that differs from the night's baseline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildChange {
    pub key: String,
    pub before: String,
    pub after: String,
}

/// How a night is bounded. Every limit is data so the runner can be tested in virtual time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NightlyOptions {
    pub run_id: String,
    /// The night's seed. Each round derives its own seed from it.
    pub seed: u64,
    /// When set, run exactly one round with this seed and do not derive a new one.
    pub replay: Option<u64>,
    pub max_rounds: u32,
    pub max_duration_ms: u64,
    pub min_free_bytes: u64,
    pub min_battery_percent: u8,
    pub max_identical_failures: u32,
    /// A Mac used within this window pauses the night. On macOS this is `HIDIdleTime`.
    pub user_idle_ms: u64,
    pub pause_poll_ms: u64,
    pub evidence_file_bytes: usize,
    pub evidence_total_bytes: usize,
}

impl Default for NightlyOptions {
    fn default() -> Self {
        Self {
            run_id: format!("nightly-{}", std::process::id()),
            seed: 0,
            replay: None,
            max_rounds: 100,
            max_duration_ms: 8 * 60 * 60 * 1000,
            min_free_bytes: 2 * 1024 * 1024 * 1024,
            min_battery_percent: 20,
            max_identical_failures: 3,
            user_idle_ms: 120_000,
            pause_poll_ms: 5_000,
            evidence_file_bytes: 64 * 1024,
            evidence_total_bytes: 32 * 1024 * 1024,
        }
    }
}

/// What the limits probe reports for the battery. `Unknown` never stops a night.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatteryState {
    Unknown,
    OnAc,
    OnBattery { percent: u8 },
}

/// Parse the one line `pmset -g batt` prints for the power source. An unreadable value is
/// `Unknown`, which never stops a night; a battery percentage is used only when present.
pub fn parse_battery(output: &str) -> BatteryState {
    if output.contains("AC Power") {
        return BatteryState::OnAc;
    }
    let Some(before_percent) = output.split_once('%').map(|(before, _)| before) else {
        return BatteryState::Unknown;
    };
    let percent = before_percent
        .rsplit(|c: char| !c.is_ascii_digit())
        .next()
        .and_then(|digits| digits.parse::<u8>().ok());
    match percent {
        Some(percent) => BatteryState::OnBattery { percent },
        None => BatteryState::Unknown,
    }
}

/// Parse `df -Pk` and return the available bytes. The last line is the queried filesystem; the
/// fourth field is available 1024-byte blocks. A header-only or malformed read is an error, never
/// a large number.
pub fn parse_df_free_bytes(output: &str) -> Result<u64, String> {
    let line = output
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .ok_or_else(|| "df printed no filesystem line".to_owned())?;
    let fields: Vec<&str> = line.split_whitespace().collect();
    let available = fields
        .get(3)
        .ok_or_else(|| format!("df line has no available field: {line}"))?;
    let blocks = available
        .parse::<u64>()
        .map_err(|_| format!("df available field is not a number: {available}"))?;
    Ok(blocks.saturating_mul(1024))
}

/// The cheap host reads a night uses between rounds. The real adapter shells out; tests inject a
/// fake. A failed disk read is not silently treated as enough space.
pub trait LimitsProbe {
    fn free_bytes(&mut self) -> Result<u64, String>;
    fn battery(&mut self) -> BatteryState;
}

/// The evidence seam. The real sink writes bounded files under the evidence root; tests record
/// what would be written. Only failures are written, never passes.
pub trait EvidenceSink {
    fn write(&mut self, name: &str, text: &str) -> Result<String, String>;

    /// Where the sink writes, when it has a directory. The report shows it so a partial night's
    /// evidence can be found.
    fn directory(&self) -> Option<&std::path::Path> {
        None
    }
}

/// Evidence is generated output, so it lives outside the checkout and is size-bounded. The
/// directory is created from `scripts/evidence_archive.py new-run`; this adapter only writes
/// inside it, truncating each file and the night's total.
pub struct DirectoryEvidence {
    directory: PathBuf,
    file_bytes: usize,
    total_bytes: usize,
    used: usize,
}

impl DirectoryEvidence {
    pub fn new(directory: PathBuf, file_bytes: usize, total_bytes: usize) -> Self {
        Self {
            directory,
            file_bytes,
            total_bytes,
            used: 0,
        }
    }

    pub fn directory(&self) -> &std::path::Path {
        &self.directory
    }
}

impl EvidenceSink for DirectoryEvidence {
    fn write(&mut self, name: &str, text: &str) -> Result<String, String> {
        let remaining = self.total_bytes.saturating_sub(self.used);
        if remaining == 0 {
            return Ok("(not written: evidence budget exhausted)".to_owned());
        }
        let limit = self.file_bytes.min(remaining);
        let capped = truncate_bytes(text, limit);
        std::fs::create_dir_all(&self.directory)
            .map_err(|error| format!("create {}: {error}", self.directory.display()))?;
        let safe: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || ".-_".contains(c) {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let path = self.directory.join(safe);
        std::fs::write(&path, capped.as_bytes())
            .map_err(|error| format!("write {}: {error}", path.display()))?;
        self.used += capped.len();
        Ok(path.display().to_string())
    }

    fn directory(&self) -> Option<&std::path::Path> {
        Some(&self.directory)
    }
}

/// Append-only JSON Lines for one night. Stage records and nightly records share the file; a
/// reader refuses a schema it does not know.
pub struct FileNightlyJournal {
    writer: std::io::BufWriter<std::fs::File>,
}

impl FileNightlyJournal {
    pub fn create(path: &std::path::Path) -> Result<Self, JournalError> {
        let file = std::fs::File::create(path).map_err(|error| {
            JournalError::new(format!("create journal {}: {error}", path.display()))
        })?;
        Ok(Self {
            writer: std::io::BufWriter::new(file),
        })
    }

    fn write<T: serde::Serialize>(&mut self, value: &T) -> Result<(), JournalError> {
        use std::io::Write;
        serde_json::to_writer(&mut self.writer, value)
            .map_err(|error| JournalError::new(format!("serialise journal: {error}")))?;
        self.writer
            .write_all(b"\n")
            .map_err(|error| JournalError::new(format!("write journal: {error}")))?;
        self.writer
            .flush()
            .map_err(|error| JournalError::new(format!("flush journal: {error}")))
    }
}

impl Journal for FileNightlyJournal {
    fn record(&mut self, event: JournalEvent) -> Result<(), JournalError> {
        self.write(&event)
    }
}

impl NightlyJournal for FileNightlyJournal {
    fn record_nightly(&mut self, event: NightlyEvent) -> Result<(), JournalError> {
        self.write(&event)
    }
}

/// The real limits probe. Disk is read from `df -Pk` on the evidence volume; the battery is read
/// from `pmset -g batt` on macOS and is `Unknown` elsewhere. No thermal read: `pmset -g therm`
/// only reports a scheduler limit once a warning was recorded, which is not a current state.
pub struct SystemLimits {
    path: PathBuf,
}

impl SystemLimits {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl LimitsProbe for SystemLimits {
    fn free_bytes(&mut self) -> Result<u64, String> {
        let output = std::process::Command::new("df")
            .arg("-Pk")
            .arg(&self.path)
            .output()
            .map_err(|error| format!("df {}: {error}", self.path.display()))?;
        if !output.status.success() {
            return Err(format!(
                "df {} exited {}",
                self.path.display(),
                output
                    .status
                    .code()
                    .map_or_else(|| "signal".to_owned(), |code| code.to_string())
            ));
        }
        parse_df_free_bytes(&String::from_utf8_lossy(&output.stdout))
    }

    fn battery(&mut self) -> BatteryState {
        #[cfg(target_os = "macos")]
        {
            let output = std::process::Command::new("/usr/bin/pmset")
                .args(["-g", "batt"])
                .output();
            if let Ok(output) = output
                && output.status.success()
            {
                return parse_battery(&String::from_utf8_lossy(&output.stdout));
            }
        }
        BatteryState::Unknown
    }
}

fn truncate_bytes(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The typed nightly journal. It carries the round seed and order, every failure with its seed
/// and evidence path, and the reason a night stopped. Stage records still go through [`Journal`].
pub trait NightlyJournal: Journal {
    fn record_nightly(&mut self, event: NightlyEvent) -> Result<(), JournalError>;
}

/// One nightly journal record. Every line carries the schema.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NightlyEvent {
    Started {
        schema: u32,
        run_id: String,
        seed: u64,
        replay: Option<u64>,
        rounds: u32,
        stage_ids: Vec<String>,
        time_ms: u64,
    },
    RoundStarted {
        schema: u32,
        run_id: String,
        round: u32,
        seed: u64,
        order: Vec<String>,
        scenario_seeds: BTreeMap<String, u64>,
        time_ms: u64,
    },
    Failure {
        schema: u32,
        run_id: String,
        round: u32,
        seed: u64,
        stage_id: String,
        class: crate::verdict::FailureClass,
        reason: String,
        fingerprint: String,
        evidence: Option<String>,
        time_ms: u64,
    },
    Environment {
        schema: u32,
        run_id: String,
        round: u32,
        seed: u64,
        stage_id: String,
        reason: String,
        time_ms: u64,
    },
    /// The stage's result was not counted because the app or a tool changed while it ran.
    Discarded {
        schema: u32,
        run_id: String,
        round: u32,
        seed: u64,
        stage_id: String,
        reason: String,
        time_ms: u64,
    },
    Stopped {
        schema: u32,
        run_id: String,
        reason: String,
        time_ms: u64,
    },
    Finished {
        schema: u32,
        run_id: String,
        runs: u32,
        passes: u32,
        product_failures: u32,
        harness_failures: u32,
        warnings: u32,
        environment: u32,
        skipped: u32,
        time_ms: u64,
    },
}

/// One round in the report: its seed, the exact order and the seeds the tools accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoundReport {
    pub round: u32,
    pub seed: u64,
    pub order: Vec<String>,
    pub scenario_seeds: BTreeMap<String, u64>,
    pub runs: u32,
    pub passes: u32,
    pub failures: u32,
    pub warnings: u32,
    pub environment: u32,
    pub skipped: u32,
}

/// One stage attempt. Environment is recorded but is not a run and never a pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageRun {
    pub round: u32,
    pub seed: u64,
    pub stage_id: String,
    pub outcome: crate::verdict::StageOutcome,
    pub duration_ms: u64,
    pub failed_checks: Vec<String>,
    pub evidence: Option<String>,
    pub note: Option<String>,
}

impl StageRun {
    pub fn class(&self) -> Option<crate::verdict::FailureClass> {
        match &self.outcome {
            crate::verdict::StageOutcome::Fail {
                verdict: Verdict::Fail { class, .. },
            } => Some(*class),
            _ => None,
        }
    }
}

/// The exact one-sided 95 % upper bound for one stage or the whole night.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FailureRate {
    pub runs: u32,
    pub failures: u32,
    pub upper_95: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bounds {
    pub overall: FailureRate,
    pub per_stage: BTreeMap<String, FailureRate>,
}

/// Why a night ended before its round limit. A normal completion leaves this `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopReason {
    Interrupted {
        signal: String,
    },
    EndTime,
    LowDisk {
        free_bytes: u64,
        minimum: u64,
    },
    LowBattery {
        percent: u8,
        minimum: u8,
    },
    HiddenWatcherViolation,
    HiddenWatcherMissing,
    IdleClockReset,
    BuildChanged {
        key: String,
        before: String,
        after: String,
    },
    Guard {
        detail: String,
    },
    Record {
        detail: String,
    },
    LimitsUnreadable {
        detail: String,
    },
    IdenticalFailures {
        stage_id: String,
        class: crate::verdict::FailureClass,
        count: u32,
        fingerprint: String,
    },
    Preflight {
        id: String,
        verdict: Verdict,
    },
}

impl StopReason {
    pub fn message(&self) -> String {
        match self {
            Self::Interrupted { signal } => format!("stopped by {signal}"),
            Self::EndTime => "stopped at the end time".to_owned(),
            Self::LowDisk {
                free_bytes,
                minimum,
            } => format!("stopped with {free_bytes} bytes free, below the {minimum}-byte floor"),
            Self::LowBattery { percent, minimum } => {
                format!("stopped on battery at {percent} %, below the {minimum} % floor")
            }
            Self::HiddenWatcherViolation => {
                "stopped: the hidden watcher reported a violation".to_owned()
            }
            Self::HiddenWatcherMissing => "stopped: the hidden watcher is not running".to_owned(),
            Self::IdleClockReset => {
                "our own events may reset the idle clock; check on the Mac".to_owned()
            }
            Self::BuildChanged { key, before, after } => {
                format!("the build changed during the night: {key} was {before}, now {after}")
            }
            Self::Guard { detail } => format!("stopped: the guard could not be read ({detail})"),
            Self::Record { detail } => {
                format!("stopped: the journal could not be written ({detail})")
            }
            Self::LimitsUnreadable { detail } => {
                format!("stopped: a host limit could not be read ({detail})")
            }
            Self::IdenticalFailures {
                stage_id,
                class,
                count,
                fingerprint,
            } => format!(
                "stopped after {count} identical {class:?} failures of {stage_id} ({fingerprint})"
            ),
            Self::Preflight { id, verdict } => {
                format!("stopped at preflight {id}: {}", verdict.class_name())
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NightlyReport {
    pub schema: u32,
    pub run_id: String,
    pub seed: u64,
    pub replay: Option<u64>,
    pub rounds: Vec<RoundReport>,
    pub results: Vec<StageRun>,
    pub runs: u32,
    pub passes: u32,
    pub product_failures: u32,
    pub harness_failures: u32,
    pub warnings: u32,
    pub environment: u32,
    pub skipped: u32,
    pub bounds: Bounds,
    pub stopped: Option<StopReason>,
    pub build: BuildIdentity,
    pub preflight: Vec<crate::run::PreflightOutcome>,
    pub deferred: Vec<DeferredStage>,
    pub leak: DeferredLeak,
    pub evidence_dir: Option<String>,
    pub elapsed_ms: u64,
}

impl NightlyReport {
    pub fn exit_code(&self) -> i32 {
        if self.product_failures > 0 {
            return crate::verdict::EXIT_PRODUCT;
        }
        if self.harness_failures > 0 {
            return crate::verdict::EXIT_HARNESS;
        }
        if let Some(StopReason::Preflight {
            verdict: Verdict::Fail { class, .. },
            ..
        }) = &self.stopped
        {
            return match class {
                FailureClass::Product => crate::verdict::EXIT_PRODUCT,
                FailureClass::Harness => crate::verdict::EXIT_HARNESS,
                FailureClass::Environment => crate::verdict::EXIT_ENVIRONMENT,
            };
        }
        if self.runs == 0 {
            return crate::verdict::EXIT_ENVIRONMENT;
        }
        match &self.stopped {
            Some(
                StopReason::Interrupted { .. }
                | StopReason::LowDisk { .. }
                | StopReason::LowBattery { .. }
                | StopReason::HiddenWatcherViolation
                | StopReason::HiddenWatcherMissing
                | StopReason::IdleClockReset
                | StopReason::BuildChanged { .. }
                | StopReason::Guard { .. }
                | StopReason::Record { .. }
                | StopReason::LimitsUnreadable { .. }
                | StopReason::Preflight {
                    verdict: Verdict::Environment { .. },
                    ..
                },
            ) => crate::verdict::EXIT_ENVIRONMENT,
            _ => crate::verdict::EXIT_PASS,
        }
    }
}

/// The nightly runner. Every outside effect crosses one of the six seams.
pub struct Nightly<'a> {
    plan: &'a NightlyPlan,
    options: NightlyOptions,
    executor: &'a mut dyn Executor,
    clock: &'a mut dyn Clock,
    guard: &'a mut dyn Guard,
    journal: &'a mut dyn NightlyJournal,
    evidence: &'a mut dyn EvidenceSink,
    limits: &'a mut dyn LimitsProbe,
    journal_error: Option<String>,
    build: BuildIdentity,
}

impl<'a> Nightly<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        plan: &'a NightlyPlan,
        options: NightlyOptions,
        executor: &'a mut dyn Executor,
        clock: &'a mut dyn Clock,
        guard: &'a mut dyn Guard,
        journal: &'a mut dyn NightlyJournal,
        evidence: &'a mut dyn EvidenceSink,
        limits: &'a mut dyn LimitsProbe,
    ) -> Self {
        Self {
            plan,
            options,
            executor,
            clock,
            guard,
            journal,
            evidence,
            limits,
            journal_error: None,
            build: BuildIdentity::default(),
        }
    }

    pub fn run(&mut self) -> NightlyReport {
        let started = self.clock.now_ms();
        let rounds_total = if self.options.replay.is_some() {
            1
        } else {
            self.options.max_rounds
        };
        let seed = self.options.replay.unwrap_or(self.options.seed);
        let mut report = NightlyReport {
            schema: NIGHTLY_SCHEMA_VERSION,
            run_id: self.options.run_id.clone(),
            seed,
            replay: self.options.replay,
            rounds: Vec::new(),
            results: Vec::new(),
            runs: 0,
            passes: 0,
            product_failures: 0,
            harness_failures: 0,
            warnings: 0,
            environment: 0,
            skipped: 0,
            bounds: Bounds {
                overall: rate(0, 0),
                per_stage: BTreeMap::new(),
            },
            stopped: None,
            build: BuildIdentity::default(),
            preflight: Vec::new(),
            deferred: self.plan.deferred.clone(),
            leak: self.plan.leak,
            evidence_dir: None,
            elapsed_ms: 0,
        };
        let stage_ids: Vec<String> = self
            .plan
            .stages()
            .iter()
            .map(|stage| stage.stage().id.clone())
            .collect();
        self.record_nightly(NightlyEvent::Started {
            schema: NIGHTLY_SCHEMA_VERSION,
            run_id: self.options.run_id.clone(),
            seed,
            replay: self.options.replay,
            rounds: rounds_total,
            stage_ids,
            time_ms: started,
        });

        let mut stopped = self.run_preflight(&mut report);
        if stopped.is_none() {
            stopped = self.run_rounds(started, &mut report, rounds_total, seed);
        }
        self.finish(report, started, stopped)
    }

    fn run_preflight(&mut self, report: &mut NightlyReport) -> Option<StopReason> {
        if self.plan.preflight.is_empty() {
            return None;
        }
        let plan = Plan {
            schema: SCHEMA_VERSION,
            run_id: format!("{}/preflight", self.options.run_id),
            mode: Mode::Hidden,
            host: self.plan.host.clone(),
            away_approved: false,
            approval: None,
            out_dir: None,
            artifact_dirs: Vec::new(),
            preflight: self.plan.preflight.clone(),
            stages: Vec::new(),
            deferred: Vec::new(),
        };
        let run_report = {
            let mut journal = JournalAdapter(&mut *self.journal);
            run_with(
                &plan,
                &mut *self.executor,
                &mut *self.clock,
                &mut *self.guard,
                &mut journal,
                RunOptions::default(),
            )
        };
        report.preflight = run_report.preflight.clone();
        if run_report.verdict.is_pass() {
            return None;
        }
        if let Verdict::Environment { reason } = &run_report.verdict
            && let Some(signal) = reason.strip_prefix("interrupted by ")
        {
            return Some(StopReason::Interrupted {
                signal: signal.to_owned(),
            });
        }
        if let Some(outcome) = run_report
            .preflight
            .iter()
            .find(|outcome| !outcome.verdict.is_pass())
        {
            return Some(StopReason::Preflight {
                id: outcome.id.clone(),
                verdict: outcome.verdict.clone(),
            });
        }
        Some(StopReason::Record {
            detail: format!("preflight run: {}", run_report.verdict.class_name()),
        })
    }

    fn run_rounds(
        &mut self,
        started: u64,
        report: &mut NightlyReport,
        rounds_total: u32,
        night_seed: u64,
    ) -> Option<StopReason> {
        let mut identical_failures: BTreeMap<String, u32> = BTreeMap::new();
        let mut idle_suspects = 0_u32;
        for round in 0..rounds_total {
            if self.deadline_reached(started) {
                return Some(StopReason::EndTime);
            }
            if let Some(interrupt) = self.executor.interrupted() {
                return Some(StopReason::Interrupted {
                    signal: interrupt.name().to_owned(),
                });
            }
            if let Some(stop) = self.check_limits() {
                return Some(stop);
            }
            let seed = match self.options.replay {
                Some(seed) => seed,
                None => derive_round_seed(night_seed, round),
            };
            let stages = self.plan.ordered_stages(seed);
            let order: Vec<String> = stages.iter().map(|stage| stage.id.clone()).collect();
            let mut scenario_seeds = BTreeMap::new();
            for stage in &stages {
                if let Action::Command { command } = &stage.action
                    && let Some(value) = command.env.get("VSESSION_REPRO_SEED")
                    && let Ok(value) = value.parse::<u64>()
                {
                    scenario_seeds.insert(stage.id.clone(), value);
                }
            }
            let round_started_at = self.clock.now_ms();
            self.record_nightly(NightlyEvent::RoundStarted {
                schema: NIGHTLY_SCHEMA_VERSION,
                run_id: self.options.run_id.clone(),
                round,
                seed,
                order: order.clone(),
                scenario_seeds: scenario_seeds.clone(),
                time_ms: round_started_at,
            });
            let mut round_report = RoundReport {
                round,
                seed,
                order,
                scenario_seeds,
                runs: 0,
                passes: 0,
                failures: 0,
                warnings: 0,
                environment: 0,
                skipped: 0,
            };

            for stage in stages {
                if self.deadline_reached(started) || !self.stage_fits(started, &stage) {
                    push_round(&mut report.rounds, round_report);
                    return Some(StopReason::EndTime);
                }
                if let Some(interrupt) = self.executor.interrupted() {
                    push_round(&mut report.rounds, round_report);
                    return Some(StopReason::Interrupted {
                        signal: interrupt.name().to_owned(),
                    });
                }
                if let Some(stop) = self.wait_until_ready(started) {
                    push_round(&mut report.rounds, round_report);
                    return Some(stop);
                }
                let attempt = self.attempt_stage(stage, round, seed);
                let start_idle_above_limit = attempt.start_idle_ns.is_some_and(|idle_ns| {
                    idle_ns >= self.options.user_idle_ms.saturating_mul(1_000_000)
                });
                let stopped_for_environment = attempt.run.as_ref().is_some_and(|run| {
                    matches!(
                        run.outcome,
                        StageOutcome::Fail {
                            verdict: Verdict::Environment { .. }
                        }
                    )
                });
                if start_idle_above_limit
                    && stopped_for_environment
                    && matches!(&attempt.blocked, Some(NightlyBlock::RecentUse { .. }))
                {
                    idle_suspects += 1;
                } else {
                    idle_suspects = 0;
                }
                let mut repeated = None;
                if let Some(run) = &attempt.run {
                    match &run.outcome {
                        StageOutcome::Pass => {
                            round_report.runs += 1;
                            round_report.passes += 1;
                        }
                        StageOutcome::Fail {
                            verdict: Verdict::Fail { class, .. },
                        } if *class == FailureClass::Environment => {
                            round_report.environment += 1;
                        }
                        StageOutcome::Fail {
                            verdict: Verdict::Fail { class, .. },
                        } => {
                            round_report.runs += 1;
                            round_report.failures += 1;
                            let fingerprint = failure_fingerprint(run);
                            let count = identical_failures
                                .entry(fingerprint.clone())
                                .and_modify(|count| *count += 1)
                                .or_insert(1);
                            if *count >= self.options.max_identical_failures.max(1) {
                                repeated = Some(StopReason::IdenticalFailures {
                                    stage_id: run.stage_id.clone(),
                                    class: *class,
                                    count: *count,
                                    fingerprint,
                                });
                            }
                        }
                        StageOutcome::Fail {
                            verdict: Verdict::Environment { .. },
                        } => {
                            round_report.environment += 1;
                        }
                        StageOutcome::Warn { .. } => {
                            round_report.warnings += 1;
                        }
                        StageOutcome::Skipped { .. } => {
                            round_report.skipped += 1;
                        }
                        // A night never runs lanes, so it never produces this; count it as not
                        // run rather than hiding it.
                        StageOutcome::NotFinished { .. } => {
                            round_report.skipped += 1;
                        }
                        StageOutcome::Fail {
                            verdict: Verdict::Pass,
                        } => {}
                    }
                    report.results.push(run.clone());
                }
                let idle_reset = (idle_suspects >= 5).then_some(StopReason::IdleClockReset);
                if let Some(stop) = attempt.stop.or(repeated).or(idle_reset) {
                    push_round(&mut report.rounds, round_report);
                    return Some(stop);
                }
            }
            report.rounds.push(round_report);
        }
        None
    }

    fn attempt_stage(&mut self, stage: Stage, round: u32, seed: u64) -> Attempt {
        let stage_id = stage.id.clone();
        let stage_inputs = stage.inputs.clone();
        let declared_env = match &stage.action {
            Action::Command { command } | Action::Scenario { command, .. } => command.env.clone(),
            Action::Check { .. } => BTreeMap::new(),
        };
        let run_id = format!(
            "{}/r{round:02}/s{seed:016x}/{stage_id}",
            self.options.run_id
        );
        let plan = Plan {
            schema: SCHEMA_VERSION,
            run_id,
            mode: Mode::Hidden,
            host: self.plan.host.clone(),
            away_approved: false,
            approval: None,
            out_dir: None,
            artifact_dirs: Vec::new(),
            preflight: Vec::new(),
            stages: vec![PlannedStage { sequence: 1, stage }],
            deferred: Vec::new(),
        };
        let mut executor_flags = AttemptFlags::default();
        let mut guard_flags = GuardFlags::default();
        let run_report = {
            let mut executor = NightlyExecutor {
                inner: &mut *self.executor,
                flags: &mut executor_flags,
            };
            let mut guard = NightlyGuard {
                inner: &mut *self.guard,
                flags: &mut guard_flags,
                user_idle_ms: self.options.user_idle_ms,
                watch_tick: 0,
            };
            let mut journal = JournalAdapter(&mut *self.journal);
            run_with(
                &plan,
                &mut executor,
                &mut *self.clock,
                &mut guard,
                &mut journal,
                RunOptions::default(),
            )
        };

        let mut stop = None;
        if guard_flags.violation {
            stop = Some(StopReason::HiddenWatcherViolation);
        } else if guard_flags.missing {
            stop = Some(StopReason::HiddenWatcherMissing);
        } else if let Some(signal) = &executor_flags.interrupted {
            stop = Some(StopReason::Interrupted {
                signal: signal.clone(),
            });
        }

        let Some(result) = run_report.stages.into_iter().next() else {
            return Attempt {
                run: None,
                stop: Some(stop.unwrap_or_else(|| StopReason::Record {
                    detail: format!("stage {stage_id} produced no stage record"),
                })),
                blocked: guard_flags.blocked,
                start_idle_ns: guard_flags.start_idle_ns,
            };
        };
        // One night, one build. The pre-run inputs are the baseline for the first observation;
        // the post-run resolve catches a rebuild while the stage ran. A stage whose build changed
        // is not a result at all, so its failure evidence is not written either.
        if let Some(change) = self.build.observe(&result.inputs) {
            let discarded_at = self.clock.now_ms();
            self.record_nightly(NightlyEvent::Discarded {
                schema: NIGHTLY_SCHEMA_VERSION,
                run_id: self.options.run_id.clone(),
                round,
                seed,
                stage_id: stage_id.clone(),
                reason: format!(
                    "the build changed at the stage start: {} was {}, now {}",
                    change.key, change.before, change.after
                ),
                time_ms: discarded_at,
            });
            return Attempt {
                run: None,
                stop: Some(stop.unwrap_or(StopReason::BuildChanged {
                    key: change.key,
                    before: change.before,
                    after: change.after,
                })),
                blocked: guard_flags.blocked,
                start_idle_ns: guard_flags.start_idle_ns,
            };
        }
        let after_inputs: Vec<crate::stage::InputValue> =
            match self.executor.resolve(&stage_inputs, &declared_env) {
                Ok(inputs) => inputs.iter().map(ResolvedInput::record).collect(),
                Err(_) => result.inputs.clone(),
            };
        if let Some(change) = self.build.observe(&after_inputs) {
            let discarded_at = self.clock.now_ms();
            self.record_nightly(NightlyEvent::Discarded {
                schema: NIGHTLY_SCHEMA_VERSION,
                run_id: self.options.run_id.clone(),
                round,
                seed,
                stage_id: stage_id.clone(),
                reason: format!(
                    "the build changed during the stage: {} was {}, now {}",
                    change.key, change.before, change.after
                ),
                time_ms: discarded_at,
            });
            return Attempt {
                run: None,
                stop: Some(stop.unwrap_or(StopReason::BuildChanged {
                    key: change.key,
                    before: change.before,
                    after: change.after,
                })),
                blocked: guard_flags.blocked,
                start_idle_ns: guard_flags.start_idle_ns,
            };
        }
        let mut outcome = result.status.clone();
        if guard_flags.violation {
            outcome = StageOutcome::Fail {
                verdict: Verdict::environment(
                    "the hidden watcher reported a violation during the stage".to_owned(),
                ),
            };
        } else if let Some(block) = &guard_flags.blocked
            && matches!(outcome, StageOutcome::Pass)
        {
            outcome = StageOutcome::Fail {
                verdict: Verdict::environment(format!(
                    "the stage finished while the Mac was not available: {}",
                    block.message()
                )),
            };
        }
        let failed_checks: Vec<String> = result
            .checks
            .iter()
            .filter(|check| !check.ok)
            .map(|check| check.id.clone())
            .collect();
        let mut run = StageRun {
            round,
            seed,
            stage_id: stage_id.clone(),
            outcome,
            duration_ms: result.duration_ms,
            failed_checks: failed_checks.clone(),
            evidence: None,
            note: result.note.clone(),
        };
        if let StageOutcome::Fail {
            verdict: Verdict::Fail { class, reason },
        } = &run.outcome
            && *class == FailureClass::Environment
        {
            let environment_at = self.clock.now_ms();
            self.record_nightly(NightlyEvent::Environment {
                schema: NIGHTLY_SCHEMA_VERSION,
                run_id: self.options.run_id.clone(),
                round,
                seed,
                stage_id: stage_id.clone(),
                reason: reason.clone(),
                time_ms: environment_at,
            });
        } else if let StageOutcome::Fail {
            verdict: Verdict::Fail { class, reason },
        } = &run.outcome
        {
            match self.write_failure_evidence(
                &run,
                &result,
                executor_flags.output.as_deref().unwrap_or(""),
                *class,
                reason,
            ) {
                Ok(path) => run.evidence = Some(path),
                Err(error) => {
                    let note = run.note.take();
                    run.note = Some(match note {
                        Some(note) => format!("{note}; evidence: {error}"),
                        None => format!("evidence: {error}"),
                    });
                }
            }
            let fingerprint = failure_fingerprint(&run);
            let failure_at = self.clock.now_ms();
            self.record_nightly(NightlyEvent::Failure {
                schema: NIGHTLY_SCHEMA_VERSION,
                run_id: self.options.run_id.clone(),
                round,
                seed,
                stage_id: stage_id.clone(),
                class: *class,
                reason: reason.clone(),
                fingerprint,
                evidence: run.evidence.clone(),
                time_ms: failure_at,
            });
        } else if let StageOutcome::Fail {
            verdict: Verdict::Environment { reason },
        } = &run.outcome
        {
            let environment_at = self.clock.now_ms();
            self.record_nightly(NightlyEvent::Environment {
                schema: NIGHTLY_SCHEMA_VERSION,
                run_id: self.options.run_id.clone(),
                round,
                seed,
                stage_id: stage_id.clone(),
                reason: reason.clone(),
                time_ms: environment_at,
            });
        }
        Attempt {
            run: Some(run),
            stop,
            blocked: guard_flags.blocked,
            start_idle_ns: guard_flags.start_idle_ns,
        }
    }

    fn write_failure_evidence(
        &mut self,
        run: &StageRun,
        result: &StageResult,
        output: &str,
        class: FailureClass,
        reason: &str,
    ) -> Result<String, String> {
        let payload = serde_json::json!({
            "schema": NIGHTLY_SCHEMA_VERSION,
            "run_id": self.options.run_id,
            "round": run.round,
            "seed": run.seed,
            "stage_id": run.stage_id,
            "class": match class {
                FailureClass::Product => "product",
                FailureClass::Harness => "harness",
                FailureClass::Environment => "environment",
            },
            "reason": reason,
            "failed_checks": run.failed_checks,
            "checks": result.checks,
            "exit": result.exit,
            "duration_ms": result.duration_ms,
            "note": result.note,
        });
        let metadata = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| {
            "{\"error\":\"could not serialise the failure record\"}".to_owned()
        });
        let text = format!("{metadata}\n--- output ---\n{output}");
        let name = format!(
            "failure-r{:03}-{:016x}-{}.txt",
            run.round, run.seed, run.stage_id
        );
        match self.evidence.write(&name, &text) {
            Ok(path) => Ok(path),
            Err(error) => Err(error),
        }
    }

    fn wait_until_ready(&mut self, started: u64) -> Option<StopReason> {
        loop {
            if self.deadline_reached(started) {
                return Some(StopReason::EndTime);
            }
            if let Some(interrupt) = self.executor.interrupted() {
                return Some(StopReason::Interrupted {
                    signal: interrupt.name().to_owned(),
                });
            }
            let snapshot = match self.guard.sample(GuardSample::HiddenStart) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    return Some(StopReason::Guard {
                        detail: error.to_string(),
                    });
                }
            };
            match snapshot.hidden_watcher {
                WatcherHealth::Violation => {
                    return Some(StopReason::HiddenWatcherViolation);
                }
                WatcherHealth::Missing => {
                    return Some(StopReason::HiddenWatcherMissing);
                }
                WatcherHealth::Healthy | WatcherHealth::NotRequired => {}
            }
            if nightly_block(&snapshot, self.options.user_idle_ms).is_some() {
                self.clock.sleep_ms(self.options.pause_poll_ms);
                continue;
            }
            return None;
        }
    }

    fn check_limits(&mut self) -> Option<StopReason> {
        match self.limits.free_bytes() {
            Ok(free) if free < self.options.min_free_bytes => {
                return Some(StopReason::LowDisk {
                    free_bytes: free,
                    minimum: self.options.min_free_bytes,
                });
            }
            Ok(_) => {}
            Err(detail) => return Some(StopReason::LimitsUnreadable { detail }),
        }
        if let BatteryState::OnBattery { percent } = self.limits.battery()
            && percent < self.options.min_battery_percent
        {
            return Some(StopReason::LowBattery {
                percent,
                minimum: self.options.min_battery_percent,
            });
        }
        None
    }

    fn deadline_reached(&mut self, started: u64) -> bool {
        self.clock.now_ms().saturating_sub(started) >= self.options.max_duration_ms
    }

    /// A stage may only start when its own worst-case timeout still fits before the end time.
    /// The known cost is smaller than the timeout in the catalog; the timeout is the guarantee
    /// that a night which should end at 06:00 does.
    fn stage_fits(&mut self, started: u64, stage: &Stage) -> bool {
        let elapsed = self.clock.now_ms().saturating_sub(started);
        // The timeout is the guarantee; the known cost is checked too in case a stage table
        // ever estimates more time than its timeout.
        let budget = stage.timeout_ms.max(stage.cost_ms);
        elapsed.saturating_add(budget) <= self.options.max_duration_ms
    }

    fn record_nightly(&mut self, event: NightlyEvent) {
        if self.journal_error.is_some() {
            return;
        }
        if let Err(error) = self.journal.record_nightly(event) {
            self.journal_error = Some(error.to_string());
        }
    }

    fn finish(
        &mut self,
        mut report: NightlyReport,
        started: u64,
        mut stopped: Option<StopReason>,
    ) -> NightlyReport {
        if let Err(error) = self.executor.cleanup_all()
            && stopped.is_none()
        {
            stopped = Some(StopReason::Guard {
                detail: format!("cleanup after the night: {error}"),
            });
        }
        recount(&mut report);
        report.build = self.build.clone();
        report.bounds = bounds(&report.results);
        report.evidence_dir = self
            .evidence
            .directory()
            .map(|path| path.display().to_string());
        report.elapsed_ms = self.clock.now_ms().saturating_sub(started);
        if let Some(detail) = self.journal_error.take()
            && stopped.is_none()
        {
            stopped = Some(StopReason::Record { detail });
        }
        report.stopped = stopped.clone();
        let finished_at = self.clock.now_ms();
        if let Some(reason) = &stopped {
            self.record_nightly(NightlyEvent::Stopped {
                schema: NIGHTLY_SCHEMA_VERSION,
                run_id: self.options.run_id.clone(),
                reason: reason.message(),
                time_ms: finished_at,
            });
        }
        self.record_nightly(NightlyEvent::Finished {
            schema: NIGHTLY_SCHEMA_VERSION,
            run_id: self.options.run_id.clone(),
            runs: report.runs,
            passes: report.passes,
            product_failures: report.product_failures,
            harness_failures: report.harness_failures,
            warnings: report.warnings,
            environment: report.environment,
            skipped: report.skipped,
            time_ms: finished_at,
        });
        report
    }
}

/// Why a hidden stage must stop. The runner needs the kind, not only the sentence: five
/// consecutive `RecentUse` stops with an already-idle start point at the harness resetting the
/// clock, not at the user.
#[derive(Clone, Debug, PartialEq, Eq)]
enum NightlyBlock {
    Call(String),
    RealInput,
    RecentUse { idle_ms: u64 },
}

impl NightlyBlock {
    fn message(&self) -> String {
        match self {
            Self::Call(detail) => detail.clone(),
            Self::RealInput => "real input arrived during the night".to_owned(),
            Self::RecentUse { idle_ms } => format!("the Mac was used {idle_ms} ms ago"),
        }
    }
}

#[derive(Default)]
struct AttemptFlags {
    interrupted: Option<String>,
    output: Option<String>,
}

#[derive(Default)]
struct GuardFlags {
    violation: bool,
    missing: bool,
    blocked: Option<NightlyBlock>,
    start_idle_ns: Option<u64>,
}

struct Attempt {
    run: Option<StageRun>,
    stop: Option<StopReason>,
    blocked: Option<NightlyBlock>,
    start_idle_ns: Option<u64>,
}

struct JournalAdapter<'a>(&'a mut dyn NightlyJournal);

impl Journal for JournalAdapter<'_> {
    fn record(&mut self, mut event: JournalEvent) -> Result<(), JournalError> {
        // The executor forces every nightly stage onto the background lane. Record the priority
        // the process actually got, not the one `run_with` would have chosen without a call.
        if let JournalEvent::StageStarted { priority, .. } = &mut event {
            *priority = Priority::Background;
        }
        self.0.record(event)
    }
}

/// The executor half of a nightly stage. It forces the background lane, remembers the pending
/// signal, and keeps the stage output for bounded evidence. It resolves no content inputs: a
/// night never reads or writes a stored verdict, so hashing the app bundle per stage would only
/// spend CPU.
struct NightlyExecutor<'a> {
    inner: &'a mut dyn Executor,
    flags: &'a mut AttemptFlags,
}

impl Executor for NightlyExecutor<'_> {
    fn preflight(&mut self, check: &PreflightCheck) -> Result<PreflightResult, ExecutorError> {
        self.inner.preflight(check)
    }

    fn resolve(
        &mut self,
        inputs: &[crate::stage::Input],
        declared_env: &BTreeMap<String, String>,
    ) -> Result<Vec<ResolvedInput>, ExecutorError> {
        self.inner.resolve(inputs, declared_env)
    }

    fn forget_inputs(&mut self) {
        self.inner.forget_inputs();
    }

    fn start(
        &mut self,
        command: &CommandSpec,
        _priority: Priority,
    ) -> Result<ProcessHandle, ExecutorError> {
        self.inner.start(command, Priority::Background)
    }

    fn poll(&mut self, handle: &ProcessHandle) -> Result<Poll, ExecutorError> {
        let poll = self.inner.poll(handle)?;
        if matches!(poll, Poll::Finished(_))
            && self.flags.output.is_none()
            && let Ok(output) = self.inner.output(handle)
        {
            self.flags.output = Some(output);
        }
        Ok(poll)
    }

    fn output(&mut self, handle: &ProcessHandle) -> Result<String, ExecutorError> {
        match &self.flags.output {
            Some(output) => Ok(output.clone()),
            None => self.inner.output(handle),
        }
    }

    fn artifact(
        &mut self,
        check: &crate::stage::ArtifactCheck,
    ) -> Result<Vec<crate::stage::CheckFinding>, ExecutorError> {
        self.inner.artifact(check)
    }

    fn write_text(&mut self, path: &str, text: &str) -> Result<(), ExecutorError> {
        self.inner.write_text(path, text)
    }

    fn evidence(
        &mut self,
        paths: &[String],
    ) -> Result<Vec<crate::stored::EvidenceDigest>, ExecutorError> {
        self.inner.evidence(paths)
    }

    fn stop(&mut self, handle: &ProcessHandle, mode: StopMode) -> Result<(), ExecutorError> {
        self.inner.stop(handle, mode)
    }

    fn cleanup_all(&mut self) -> Result<(), ExecutorError> {
        self.inner.cleanup_all()
    }

    fn retire(&mut self, handle: &ProcessHandle, _keep: bool) -> Option<String> {
        // A stopped stage never reaches the normal finished poll, so take its output here before
        // releasing the file. Nightly never leaves one temp file per stage behind; the named
        // evidence file is the record.
        if self.flags.output.is_none()
            && let Ok(output) = self.inner.output(handle)
        {
            self.flags.output = Some(output);
        }
        let _ = self.inner.retire(handle, false);
        None
    }

    fn session_stop(&mut self, command: &CommandSpec) -> Result<(), ExecutorError> {
        self.inner.session_stop(command)
    }

    fn interrupted(&mut self) -> Option<crate::executor::Interrupt> {
        let interrupt = self.inner.interrupted();
        if let Some(interrupt) = interrupt {
            self.flags.interrupted = Some(interrupt.name().to_owned());
        }
        interrupt
    }

    fn dropped_environment(&mut self) -> Vec<String> {
        self.inner.dropped_environment()
    }
}

/// The guard half of a nightly stage. A hidden watch is a full call/HID sample here: the night
/// must notice a call that starts mid-stage. A call or a used Mac stops the stage as environment;
/// a watcher violation stops the whole night.
struct NightlyGuard<'a> {
    inner: &'a mut dyn Guard,
    flags: &'a mut GuardFlags,
    user_idle_ms: u64,
    watch_tick: u32,
}

impl Guard for NightlyGuard<'_> {
    fn sample(&mut self, sample: GuardSample) -> Result<GuardSnapshot, GuardError> {
        // The cheap hidden watch does not read Discord or the devices. Nightly takes the full
        // hidden-start sample on the first and every fifth watch tick, and the cheap watcher
        // sample in between, so a long stage does not spawn pgrep/pmset/ioreg every second.
        let full_watch = sample == GuardSample::HiddenWatch && self.watch_tick.is_multiple_of(5);
        if sample == GuardSample::HiddenWatch {
            self.watch_tick = self.watch_tick.wrapping_add(1);
        }
        let requested = if full_watch {
            GuardSample::HiddenStart
        } else {
            sample
        };
        let snapshot = self.inner.sample(requested)?;
        if sample == GuardSample::HiddenStart {
            self.flags.start_idle_ns = snapshot.hid_idle;
        }
        if snapshot.hidden_watcher == WatcherHealth::Violation {
            self.flags.violation = true;
            if sample != GuardSample::HiddenEnd {
                return Err(GuardError::new("the hidden watcher reported a violation"));
            }
        }
        if snapshot.hidden_watcher == WatcherHealth::Missing {
            self.flags.missing = true;
        }
        if let Some(block) = nightly_block(&snapshot, self.user_idle_ms) {
            let message = block.message();
            self.flags.blocked = Some(block);
            if sample != GuardSample::HiddenEnd {
                return Err(GuardError::new(message));
            }
        }
        Ok(snapshot)
    }
}

/// A call or a used Mac. A hidden stage may run with the screen locked; it may not run while the
/// user is at the keyboard, in Discord, or on the microphone or camera. `Unknown` blocks.
fn nightly_block(snapshot: &GuardSnapshot, user_idle_ms: u64) -> Option<NightlyBlock> {
    if let Some(pid) = snapshot.discord_process {
        return Some(NightlyBlock::Call(format!(
            "Discord is running (pid {pid})"
        )));
    }
    if snapshot.microphone.blocks_visible() {
        return Some(NightlyBlock::Call(
            "the microphone is in use or its state is unknown".to_owned(),
        ));
    }
    if snapshot.camera.blocks_visible() {
        return Some(NightlyBlock::Call(
            "the camera is in use or its state is unknown".to_owned(),
        ));
    }
    if snapshot.real_input_since_last {
        return Some(NightlyBlock::RealInput);
    }
    if let Some(idle_ns) = snapshot.hid_idle {
        let idle_ms = idle_ns / 1_000_000;
        if idle_ms < user_idle_ms {
            return Some(NightlyBlock::RecentUse { idle_ms });
        }
    }
    None
}

/// Derive a round's seed from the night seed. A replay uses the recorded round seed directly.
pub fn derive_round_seed(night_seed: u64, round: u32) -> u64 {
    let round_mix = SplitMix64::new(u64::from(round).wrapping_add(1)).next();
    SplitMix64::new(night_seed ^ round_mix).next()
}

fn failure_fingerprint(run: &StageRun) -> String {
    let class = match run.class() {
        Some(FailureClass::Product) => "product",
        Some(FailureClass::Harness) => "harness",
        Some(FailureClass::Environment) => "environment",
        None => "none",
    };
    if run.failed_checks.is_empty() {
        format!("{}|{class}", run.stage_id)
    } else {
        let mut checks = run.failed_checks.clone();
        checks.sort();
        format!("{}|{class}|{}", run.stage_id, checks.join(","))
    }
}

fn recount(report: &mut NightlyReport) {
    report.runs = 0;
    report.passes = 0;
    report.product_failures = 0;
    report.harness_failures = 0;
    report.warnings = 0;
    report.environment = 0;
    report.skipped = 0;
    for run in &report.results {
        match &run.outcome {
            StageOutcome::Pass => {
                report.runs += 1;
                report.passes += 1;
            }
            StageOutcome::Fail {
                verdict: Verdict::Fail { class, .. },
            } => match class {
                FailureClass::Product => {
                    report.runs += 1;
                    report.product_failures += 1;
                }
                FailureClass::Harness => {
                    report.runs += 1;
                    report.harness_failures += 1;
                }
                FailureClass::Environment => report.environment += 1,
            },
            StageOutcome::Fail {
                verdict: Verdict::Environment { .. },
            } => report.environment += 1,
            StageOutcome::Warn { .. } => report.warnings += 1,
            StageOutcome::Skipped { .. } | StageOutcome::NotFinished { .. } => {
                report.skipped += 1;
            }
            StageOutcome::Fail {
                verdict: Verdict::Pass,
            } => {}
        }
    }
}

fn bounds(results: &[StageRun]) -> Bounds {
    let mut counts: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    let mut overall = (0, 0);
    for run in results {
        let failure = match &run.outcome {
            StageOutcome::Pass => false,
            StageOutcome::Fail {
                verdict:
                    Verdict::Fail {
                        class: FailureClass::Environment,
                        ..
                    },
            } => continue,
            StageOutcome::Fail {
                verdict: Verdict::Fail { .. },
            } => true,
            StageOutcome::Fail {
                verdict: Verdict::Environment { .. },
            }
            | StageOutcome::Warn { .. }
            | StageOutcome::Skipped { .. }
            | StageOutcome::NotFinished { .. }
            | StageOutcome::Fail {
                verdict: Verdict::Pass,
            } => continue,
        };
        let entry = counts.entry(run.stage_id.clone()).or_insert((0, 0));
        entry.0 += 1;
        overall.0 += 1;
        if failure {
            entry.1 += 1;
            overall.1 += 1;
        }
    }
    Bounds {
        overall: rate(overall.0, overall.1),
        per_stage: counts
            .into_iter()
            .map(|(stage, (runs, failures))| (stage, rate(runs, failures)))
            .collect(),
    }
}

/// A round that stopped before its first attempt is not shown; the journal already recorded its
/// seed and order, and an empty row would only look like work that did not happen.
fn push_round(rounds: &mut Vec<RoundReport>, round: RoundReport) {
    if round.runs > 0 || round.warnings > 0 || round.environment > 0 || round.skipped > 0 {
        rounds.push(round);
    }
}

fn rate(runs: u32, failures: u32) -> FailureRate {
    FailureRate {
        runs,
        failures,
        upper_95: upper_95(runs, failures),
    }
}

/// The exact one-sided 95 % upper bound for a binomial failure rate after `runs` observations
/// and `failures` failures: the `0.95` quantile of `Beta(failures + 1, runs - failures)`.
///
/// `None` when there are no runs or when the counts are impossible. A night with no failures
/// therefore reports the largest rate its runs rule out, not the point estimate zero.
pub fn upper_95(runs: u32, failures: u32) -> Option<f64> {
    if runs == 0 || failures > runs {
        return None;
    }
    let n = f64::from(runs);
    if failures == runs {
        return Some(1.0);
    }
    if failures == 0 {
        // The closed form the rule of three approximates: 1 - 0.05^(1/n).
        return Some(1.0 - 0.05_f64.powf(1.0 / n));
    }
    // Solve P[X <= failures; runs, p] = 0.05. The CDF is decreasing in p. Each term is evaluated
    // in log space so a large run count cannot underflow to zero before the interesting region.
    let ln_alpha = 0.05_f64.ln();
    let mut low = 0.0;
    let mut high = 1.0;
    for _ in 0..200 {
        let mid = (low + high) / 2.0;
        if binomial_cdf_log(failures, runs, mid) > ln_alpha {
            low = mid;
        } else {
            high = mid;
        }
    }
    Some(high)
}

/// One fitted leak trend. `mb_per_cycle` is the ordinary-least-squares slope over the samples
/// after the warm-up; `ci_low..ci_high` is a 95 % confidence interval using Student's t.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LeakSlope {
    pub mb_per_cycle: f64,
    pub ci_low: f64,
    pub ci_high: f64,
    /// Samples used by the fit, after the warm-up.
    pub points: usize,
    /// The first cycle included in the fit.
    pub first_cycle: u32,
}

/// Fit a leak slope over `(cycle, memory MB)` samples. Samples below `warmup` are excluded, and
/// their presence is never allowed to turn a one-time settling jump into a trend. Returns
/// `None` with fewer than three remaining samples or when every sample has the same cycle.
pub fn leak_slope(samples: &[(u32, f64)], warmup: u32) -> Option<LeakSlope> {
    let mut used: Vec<(f64, f64)> = samples
        .iter()
        .filter(|(cycle, memory)| *cycle >= warmup && memory.is_finite())
        .map(|(cycle, memory)| (f64::from(*cycle), *memory))
        .collect();
    if used.len() < 3 {
        return None;
    }
    used.sort_by(|left, right| left.0.total_cmp(&right.0));
    let first_cycle = used[0].0 as u32;
    let n = used.len() as f64;
    let mean_x = used.iter().map(|(x, _)| x).sum::<f64>() / n;
    let mean_y = used.iter().map(|(_, y)| y).sum::<f64>() / n;
    let mut sxx = 0.0;
    let mut sxy = 0.0;
    for (x, y) in &used {
        let dx = x - mean_x;
        sxx += dx * dx;
        sxy += dx * (y - mean_y);
    }
    if sxx <= f64::EPSILON {
        return None;
    }
    let slope = sxy / sxx;
    let mut sse = 0.0;
    for (x, y) in &used {
        let residual = y - (mean_y + slope * (x - mean_x));
        sse += residual * residual;
    }
    let df = used.len() as i64 - 2;
    let standard_error = (sse / df as f64 / sxx).sqrt();
    let t = t_critical_95(df);
    Some(LeakSlope {
        mb_per_cycle: slope,
        ci_low: slope - t * standard_error,
        ci_high: slope + t * standard_error,
        points: used.len(),
        first_cycle,
    })
}

/// Two-sided 95 % Student's t critical values. Beyond the table the normal value is used; the
/// coarse groups stay conservative.
fn t_critical_95(df: i64) -> f64 {
    match df {
        1 => 12.706,
        2 => 4.303,
        3 => 3.182,
        4 => 2.776,
        5 => 2.571,
        6 => 2.447,
        7 => 2.365,
        8 => 2.306,
        9 => 2.262,
        10 => 2.228,
        11 => 2.201,
        12 => 2.179,
        13 => 2.160,
        14 => 2.145,
        15 => 2.131,
        16 => 2.120,
        17 => 2.110,
        18 => 2.101,
        19 => 2.093,
        20 => 2.086,
        21 => 2.080,
        22 => 2.074,
        23 => 2.069,
        24 => 2.064,
        25 => 2.060,
        26 => 2.056,
        27 => 2.052,
        28 => 2.048,
        29 => 2.045,
        30 => 2.042,
        31..=60 => 2.042,
        61..=120 => 2.000,
        _ => 1.960,
    }
}

fn binomial_cdf_log(failures: u32, runs: u32, p: f64) -> f64 {
    if p <= 0.0 {
        return 0.0;
    }
    if p >= 1.0 {
        return f64::NEG_INFINITY;
    }
    let n = f64::from(runs);
    let ln_p = p.ln();
    let ln_q = (1.0 - p).ln();
    let mut ln_term = n * ln_q;
    let mut total = ln_term.exp();
    for i in 1..=failures {
        let i = f64::from(i);
        ln_term += ((n - i + 1.0) / i).ln() + ln_p - ln_q;
        total += ln_term.exp();
    }
    total.ln()
}
