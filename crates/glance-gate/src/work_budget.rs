//! Per-interaction work-count budgets (#170).
//!
//! These are *budgets*, not ceilings: nothing here reads or changes the ADR 0006
//! ceilings in `release.toml`. A budget names the maximum number of discrete events
//! one interaction may cause, and a [`BudgetVerdict`] fails when a count exceeds it.
//!
//! # Counters and their real sources
//!
//! Every counter is derived from lines the product or the virtual-session dylib
//! actually emits:
//!
//! | Counter | Enforced by | Source line(s) |
//! |---|---|---|
//! | `key_transitions` | actual become-key transitions | `vp.jsonl` `"event":"focus_key"` (dylib `vp_focus.m`); else `code=settings.focus key_window=1` (product `windowDidBecomeKey`); else the `stage=handover` fallback below |
//! | `presents` | `GATE_COMPACT_PLAYING_EVIDENCE presents=` (verify-release-gate.sh) or the app's `GATE_COMPACT_PLAYING ... presents=` (glance-app release gate) |
//! | `level_changes` | `code=settings.level` (settings_window.rs, emitted only after a real `setLevel:` when the level actually changes) |
//! | `activation_requests` | `vp.jsonl` `"event":"activate_called"` (dylib `vp_focus.m`); the sanctioned close `yield_activation` is not a request and never counts |
//! | `wakeups` | `wakes=` on the same gate line as `presents` |
//! | `instructions`, `cpu_ms` | reported only: unstable across load/OS, always [`CounterStability::ReportedOnly`] |
//!
//! # Premise correction (#155 handover)
//!
//! The dispatched numbers (`settings_first_click: key_transitions <= 1`, …) are kept
//! strict. What had to be corrected is the counter definition: one shipped first click
//! emits **two** `code=settings.key` diagnostics — `stage=commit` from the commit
//! observer (settings_window/views.rs `handle_commit_observer`, emitted before the key
//! decision) and `stage=handover` from `request_key_after_click` (emitted only after
//! `makeKeyWindow` succeeded) — but exactly **one** actual become-key transition. A
//! counter of raw `settings.key` lines would fail shipped #155 at `<= 1`, and would
//! also count the declined inactive open (`stage=open … decision=keys_stay_with_user_app`,
//! settings_window.rs `makeKeyDeferred`) as a transition, while missing an
//! open-while-active transition that emits no `settings.key` line at all. Counting
//! actual transitions (with `stage=handover` only as a no-focus-evidence fallback)
//! passes shipped and fails the pre-#155 extra-transition shape at the same budgets.
//!
//! Without an authoritative vp log, `activation_requests` has no product-log channel
//! and reads 0; the vp log is authoritative when it carries any focus-family event
//! (`focus_installed`, `focus_key`, `focus_key_declined`, `focus_resign_key`,
//! `activate_called`), which also excludes quiet-mode logs that filter those events
//! out (`vp_log.m`). Malformed lines are ignored deterministically.
//!
//! # Open-phase mode
//!
//! [`parse_counts_open_phase`] restricts a window to the Settings *open
//! phase*: from the first gear `button_down` (vp seq) to the first later
//! `button_down` at a different point (the body click). Whole-log counts
//! cannot separate the 914edea open (focus_key right after the gear
//! click) from the shipped open (focus_key only after the body click),
//! and a pre-gear harness activation pollutes both identically. vp
//! counters slice by seq; app.log counters slice by the converted
//! timestamp window (vp `ts` is CFAbsoluteTime, +978307200 s to epoch-ms).
//! No gear `button_down` means no phase window (`None`; CLIs refuse 64).

/// One countable event kind in an interaction window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Counter {
    /// Actual become-key transitions.
    KeyTransitions,
    /// Presented frames in the window.
    Presents,
    /// Real panel-level changes.
    LevelChanges,
    /// `activate_called` requests (never the sanctioned close yield).
    ActivationRequests,
    /// Armed wakeups in the window.
    Wakeups,
    /// Reported-only: unstable across load/OS.
    Instructions,
    /// Reported-only: unstable across load/OS.
    CpuMs,
}

impl Counter {
    /// Every counter, in the fixed reporting order.
    pub const ALL: [Counter; 7] = [
        Counter::KeyTransitions,
        Counter::Presents,
        Counter::LevelChanges,
        Counter::ActivationRequests,
        Counter::Wakeups,
        Counter::Instructions,
        Counter::CpuMs,
    ];

    /// The stable snake-case name used in JSON and failure reports.
    pub const fn name(self) -> &'static str {
        match self {
            Counter::KeyTransitions => "key_transitions",
            Counter::Presents => "presents",
            Counter::LevelChanges => "level_changes",
            Counter::ActivationRequests => "activation_requests",
            Counter::Wakeups => "wakeups",
            Counter::Instructions => "instructions",
            Counter::CpuMs => "cpu_ms",
        }
    }

    /// Whether this counter may ever fail a budget by default. `instructions` and
    /// `cpu_ms` are reported-only and never fail, even when a fixture shows them huge.
    pub const fn intrinsic_stability(self) -> CounterStability {
        match self {
            Counter::Instructions | Counter::CpuMs => CounterStability::ReportedOnly,
            Counter::KeyTransitions
            | Counter::Presents
            | Counter::LevelChanges
            | Counter::ActivationRequests
            | Counter::Wakeups => CounterStability::Enforced,
        }
    }
}

/// Whether a counter may fail a budget, or is only reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CounterStability {
    /// Deterministic and load-invariant: exceeding a budget limit fails it.
    Enforced,
    /// Unstable across load/OS (or divergent between calibration runs): reported,
    /// but never fails a budget.
    ReportedOnly,
}

impl CounterStability {
    /// The stable snake-case name used in JSON reports.
    pub const fn name(self) -> &'static str {
        match self {
            CounterStability::Enforced => "enforced",
            CounterStability::ReportedOnly => "reported_only",
        }
    }
}

/// The counts of one interaction window, parsed from product and dylib logs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InteractionCounts {
    pub key_transitions: u64,
    pub presents: u64,
    pub level_changes: u64,
    pub activation_requests: u64,
    pub wakeups: u64,
    pub instructions: u64,
    pub cpu_ms: u64,
    /// True only when a `GATE_COMPACT_PLAYING(_EVIDENCE)` line supplied
    /// `presents`/`wakes`. Without it those counters read 0 but are unevidenced,
    /// and a budget over them fails closed instead of passing on the default.
    pub has_present_evidence: bool,
}

impl InteractionCounts {
    /// The count for one counter kind.
    pub fn get(&self, counter: Counter) -> u64 {
        match counter {
            Counter::KeyTransitions => self.key_transitions,
            Counter::Presents => self.presents,
            Counter::LevelChanges => self.level_changes,
            Counter::ActivationRequests => self.activation_requests,
            Counter::Wakeups => self.wakeups,
            Counter::Instructions => self.instructions,
            Counter::CpuMs => self.cpu_ms,
        }
    }
}

/// One budget limit: `counter` must stay at or below `max`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetLimit {
    pub counter: Counter,
    pub max: u64,
}

/// A named per-interaction work budget. Budgets are not ADR 0006 ceilings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkBudget {
    pub name: &'static str,
    pub limits: &'static [BudgetLimit],
}

/// An inactive Settings open must not take the keyboard, request activation, or
/// churn the panel level (pre-#155 `914edea` opens took the keyboard).
pub const SETTINGS_OPEN_INACTIVE: WorkBudget = WorkBudget {
    name: "settings_open_inactive",
    limits: &[
        BudgetLimit {
            counter: Counter::KeyTransitions,
            max: 0,
        },
        BudgetLimit {
            counter: Counter::ActivationRequests,
            max: 0,
        },
        BudgetLimit {
            counter: Counter::LevelChanges,
            max: 1,
        },
    ],
};

/// The first click in an inactive Settings panel hands over the keyboard with
/// exactly one actual key transition and at most one real level change.
pub const SETTINGS_FIRST_CLICK: WorkBudget = WorkBudget {
    name: "settings_first_click",
    limits: &[
        BudgetLimit {
            counter: Counter::KeyTransitions,
            max: 1,
        },
        BudgetLimit {
            counter: Counter::ActivationRequests,
            max: 0,
        },
        BudgetLimit {
            counter: Counter::LevelChanges,
            max: 1,
        },
    ],
};

/// *"An idle open notch presents 0 frames"* — and arms no wakeups.
pub const IDLE_OPEN_NOTCH: WorkBudget = WorkBudget {
    name: "idle_open_notch",
    limits: &[
        BudgetLimit {
            counter: Counter::Presents,
            max: 0,
        },
        BudgetLimit {
            counter: Counter::Wakeups,
            max: 0,
        },
    ],
};

/// Closing Settings requests no activation (REG-195) and at most one transition.
pub const SETTINGS_CLOSE: WorkBudget = WorkBudget {
    name: "settings_close",
    limits: &[
        BudgetLimit {
            counter: Counter::ActivationRequests,
            max: 0,
        },
        BudgetLimit {
            counter: Counter::KeyTransitions,
            max: 1,
        },
    ],
};

/// The built-in budgets in reporting order.
pub const WORK_BUDGETS: [&WorkBudget; 4] = [
    &SETTINGS_OPEN_INACTIVE,
    &SETTINGS_FIRST_CLICK,
    &IDLE_OPEN_NOTCH,
    &SETTINGS_CLOSE,
];

/// The built-in budget with this name, if any.
pub fn budget_by_name(name: &str) -> Option<&'static WorkBudget> {
    WORK_BUDGETS.into_iter().find(|budget| budget.name == name)
}

/// The stability classification of every counter, in [`Counter::ALL`] order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StabilityReport {
    entries: [(Counter, CounterStability); 7],
}

impl StabilityReport {
    /// The classification of one counter.
    pub fn stability(&self, counter: Counter) -> CounterStability {
        self.entries
            .iter()
            .find(|(seen, _)| *seen == counter)
            .map_or(CounterStability::Enforced, |(_, stability)| *stability)
    }

    /// Every `(counter, stability)` pair, in [`Counter::ALL`] order.
    pub const fn entries(&self) -> [(Counter, CounterStability); 7] {
        self.entries
    }
}

/// Classify each counter from an idle and a busy run of the same interaction.
///
/// Total and deterministic: all seven counters are always classified. The
/// reported-only counters (`instructions`, `cpu_ms`) stay reported-only even when
/// the two runs agree; an enforced-eligible counter is demoted to reported-only
/// exactly when its idle and busy counts diverge.
pub fn classify_stability(idle: &InteractionCounts, busy: &InteractionCounts) -> StabilityReport {
    StabilityReport {
        entries: Counter::ALL.map(|counter| {
            let stability = if counter.intrinsic_stability() == CounterStability::ReportedOnly
                || idle.get(counter) != busy.get(counter)
            {
                CounterStability::ReportedOnly
            } else {
                CounterStability::Enforced
            };
            (counter, stability)
        }),
    }
}

/// One exceeded (or unevidenced) budget limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetFailure {
    pub counter: Counter,
    pub limit: u64,
    pub actual: u64,
    /// True when the counter had no evidence source in the window (presents/wakeups
    /// without a gate line), so the count is the unevidenced default rather than a
    /// measured zero.
    pub missing_evidence: bool,
}

/// The verdict of one budget against one set of counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BudgetVerdict {
    pub budget: &'static str,
    pub passed: bool,
    pub failures: Vec<BudgetFailure>,
    /// Counters that were reported but not enforced for this budget: every
    /// reported-only counter named by a limit, plus `instructions`/`cpu_ms` when
    /// the window observed a non-zero value. In [`Counter::ALL`] order.
    pub reported_only: Vec<Counter>,
}

fn intrinsic_report() -> StabilityReport {
    StabilityReport {
        entries: Counter::ALL.map(|counter| (counter, counter.intrinsic_stability())),
    }
}

/// Judge one budget with the intrinsic classifications: reported-only counters
/// (`instructions`, `cpu_ms`) never fail, however large their counts are.
pub fn evaluate_budget(counts: &InteractionCounts, budget: &WorkBudget) -> BudgetVerdict {
    evaluate_budget_with_stability(counts, budget, &intrinsic_report())
}

/// Judge one budget with an explicit [`classify_stability`] report: a limit on a
/// demoted counter is reported, not enforced.
pub fn evaluate_budget_with_stability(
    counts: &InteractionCounts,
    budget: &WorkBudget,
    stability: &StabilityReport,
) -> BudgetVerdict {
    let mut failures = Vec::new();
    for limit in budget.limits {
        if stability.stability(limit.counter) == CounterStability::ReportedOnly {
            continue;
        }
        let actual = counts.get(limit.counter);
        let missing_evidence = matches!(limit.counter, Counter::Presents | Counter::Wakeups)
            && !counts.has_present_evidence;
        if missing_evidence || actual > limit.max {
            failures.push(BudgetFailure {
                counter: limit.counter,
                limit: limit.max,
                actual,
                missing_evidence,
            });
        }
    }
    let reported_only = Counter::ALL
        .into_iter()
        .filter(|counter| {
            stability.stability(*counter) == CounterStability::ReportedOnly
                && (budget.limits.iter().any(|limit| limit.counter == *counter)
                    || counts.get(*counter) > 0)
        })
        .collect();
    BudgetVerdict {
        budget: budget.name,
        passed: failures.is_empty(),
        failures,
        reported_only,
    }
}

/// Judge every built-in budget against one set of counts, in reporting order.
pub fn evaluate_all(counts: &InteractionCounts) -> Vec<BudgetVerdict> {
    WORK_BUDGETS
        .into_iter()
        .map(|budget| evaluate_budget(counts, budget))
        .collect()
}

/// The `key=value` field of a whitespace-tokenised log line, quotes stripped.
fn field_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let prefix = format!("{key}=");
    line.split_whitespace()
        .find_map(|token| token.strip_prefix(&prefix))
        .map(|value| value.trim_matches('"'))
}

fn has_code(line: &str, code: &str) -> bool {
    let token = format!("code={code}");
    line.split_whitespace().any(|seen| seen == token)
}

fn parse_u64_field(line: &str, key: &str) -> Option<u64> {
    field_value(line, key).and_then(|value| value.parse::<u64>().ok())
}

struct GateCompact {
    presents: u64,
    wakes: u64,
    instructions: u64,
    cpu_ms: u64,
}

/// The last `presents=`/`wakes=` gate line in `text`, preferring the
/// `GATE_COMPACT_PLAYING_EVIDENCE` line verify-release-gate.sh emits over the app's
/// `GATE_COMPACT_PLAYING` line it was derived from. A gate line without both fields
/// is not evidence.
fn parse_gate_compact(text: &str) -> Option<GateCompact> {
    let evidence = text
        .lines()
        .map(str::trim_start)
        .rfind(|line| line.starts_with("GATE_COMPACT_PLAYING_EVIDENCE"));
    let plain = text
        .lines()
        .map(str::trim_start)
        .rfind(|line| line.starts_with("GATE_COMPACT_PLAYING "));
    let line = evidence.or(plain)?;
    let presents = parse_u64_field(line, "presents")?;
    let wakes = parse_u64_field(line, "wakes")?;
    let instructions = parse_u64_field(line, "instructions").unwrap_or(0);
    let explicit_cpu_ms = parse_u64_field(line, "cpu_ms");
    let seconds = field_value(line, "seconds").and_then(|value| value.parse::<f64>().ok());
    let idle_cpu_pct =
        field_value(line, "idle_cpu_pct").and_then(|value| value.parse::<f64>().ok());
    // cpu_ms = idle_cpu_pct% of the window, in milliseconds. Reported-only either way.
    let derived_cpu_ms = match (seconds, idle_cpu_pct) {
        (Some(seconds), Some(pct)) if seconds.is_finite() && pct.is_finite() && pct >= 0.0 => {
            Some((pct * seconds * 10.0).round() as u64)
        }
        _ => None,
    };
    Some(GateCompact {
        presents,
        wakes,
        instructions,
        cpu_ms: explicit_cpu_ms.or(derived_cpu_ms).unwrap_or(0),
    })
}

#[derive(Default)]
struct VpCounts {
    focus_key: u64,
    activate_called: u64,
    authoritative: bool,
}

/// Count the budget-relevant events of a `vp.jsonl` text (one JSON object per line,
/// `vp_log.m`). Malformed lines are ignored. The log is authoritative for focus and
/// activation only when it carries a focus-family event at all, so a quiet-mode log
/// that filters those events out (`GLANCE_VLOG=0`) cannot masquerade as a zero.
fn parse_vp(text: &str) -> VpCounts {
    let mut counts = VpCounts::default();
    for line in text.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let Some(event) = value.get("event").and_then(serde_json::Value::as_str) else {
            continue;
        };
        match event {
            "focus_installed" | "focus_key_declined" | "focus_resign_key" => {
                counts.authoritative = true;
            }
            "focus_key" => {
                counts.authoritative = true;
                counts.focus_key += 1;
            }
            "activate_called" => {
                counts.authoritative = true;
                counts.activate_called += 1;
            }
            _ => {}
        }
    }
    counts
}

/// Parse one interaction window from the product log, the optional dylib `vp.jsonl`,
/// and the optional gate-evidence text (`GATE_COMPACT_PLAYING_EVIDENCE` line).
///
/// `key_transitions` counts actual become-key transitions: the authoritative vp
/// `focus_key` count when a vp log is supplied, else `settings.focus key_window=1`,
/// else the `settings.key stage=handover` fallback. `stage=commit` and the declined
/// `stage=open` diagnostics never count (see the module docs). `level_changes`
/// counts `settings.level` lines in the product log. `presents`/`wakeups` come from
/// the evidence text when it carries a gate line, else from the product log.
pub fn parse_counts(
    glance_log: &str,
    vp_log: Option<&str>,
    evidence: Option<&str>,
) -> InteractionCounts {
    let level_changes = glance_log
        .lines()
        .filter(|line| has_code(line, "settings.level"))
        .count() as u64;
    let focus_become = glance_log
        .lines()
        .filter(|line| {
            has_code(line, "settings.focus") && field_value(line, "key_window") == Some("1")
        })
        .count() as u64;
    let handover = glance_log
        .lines()
        .filter(|line| {
            has_code(line, "settings.key") && field_value(line, "stage") == Some("handover")
        })
        .count() as u64;

    let vp = vp_log.map(parse_vp).filter(|parsed| parsed.authoritative);
    let (key_transitions, activation_requests) = match &vp {
        Some(parsed) => (parsed.focus_key, parsed.activate_called),
        None if focus_become > 0 => (focus_become, 0),
        None => (handover, 0),
    };

    let gate = evidence
        .and_then(parse_gate_compact)
        .or_else(|| parse_gate_compact(glance_log));

    InteractionCounts {
        key_transitions,
        presents: gate.as_ref().map_or(0, |gate| gate.presents),
        level_changes,
        activation_requests,
        wakeups: gate.as_ref().map_or(0, |gate| gate.wakes),
        instructions: gate.as_ref().map_or(0, |gate| gate.instructions),
        cpu_ms: gate.as_ref().map_or(0, |gate| gate.cpu_ms),
        has_present_evidence: gate.is_some(),
    }
}

/// One parsed `vp.jsonl` event with the fields the open-phase window
/// needs. Events without numeric `seq`/`ts` are skipped for phase
/// purposes (the dylib always emits both, `vp_log.m`).
struct VpEvent {
    seq: u64,
    ts: f64,
    event: String,
    x: Option<f64>,
    y: Option<f64>,
}

fn parse_vp_events(text: &str) -> Vec<VpEvent> {
    let mut events = Vec::new();
    for line in text.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let (Some(seq), Some(ts), Some(event)) = (
            value.get("seq").and_then(serde_json::Value::as_u64),
            value.get("ts").and_then(serde_json::Value::as_f64),
            value.get("event").and_then(serde_json::Value::as_str),
        ) else {
            continue;
        };
        events.push(VpEvent {
            seq,
            ts,
            event: event.to_owned(),
            x: value.get("x").and_then(serde_json::Value::as_f64),
            y: value.get("y").and_then(serde_json::Value::as_f64),
        });
    }
    events
}

/// CFAbsoluteTime (seconds since 2001-01-01) to app.log epoch-ms
/// (`t=<ms>` diag field): the reference-date offset is 978307200 s.
fn cf_ts_to_epoch_ms(ts: f64) -> i64 {
    ((ts + 978_307_200.0) * 1000.0) as i64
}

/// Parse one interaction window restricted to the Settings *open
/// phase*: from the first gear `button_down` in the vp log (by seq)
/// until the first later `button_down` at a different point (the body
/// click), or end-of-log when there is no such click. Whole-log
/// counts cannot separate the 914edea open (focus_key right after the
/// gear click) from the shipped open (focus_key only after the body
/// click), and a harness activation before the gear click pollutes
/// whole-log activation counts identically on both; the phase window
/// excludes both distortions.
///
/// vp counters slice by seq; app.log counters (`settings.level`,
/// and the focus/handover fallbacks when the vp log is not
/// authoritative) slice by the converted timestamp window, and lines
/// without a parseable `t=` are excluded. Gate counters
/// (`presents`/`wakeups`/reported-only) keep whole-log semantics.
/// Returns `None` when no phase window is defined (no vp log, or no
/// `button_down` with a point): callers must refuse (exit 64), never
/// judge an unwindowed log as a phase pass.
pub fn parse_counts_open_phase(
    glance_log: &str,
    vp_log: Option<&str>,
    evidence: Option<&str>,
) -> Option<InteractionCounts> {
    let vp_text = vp_log?;
    let events = parse_vp_events(vp_text);
    let gear_index = events
        .iter()
        .position(|event| event.event == "button_down")?;
    let (gear_seq, gear_ts) = (events[gear_index].seq, events[gear_index].ts);
    let (gear_x, gear_y) = (events[gear_index].x?, events[gear_index].y?);
    let mut end_seq = u64::MAX;
    let mut end_ts_ms = i64::MAX;
    for event in &events[gear_index + 1..] {
        if event.event == "button_down"
            && let (Some(x), Some(y)) = (event.x, event.y)
            && (x != gear_x || y != gear_y)
        {
            end_seq = event.seq;
            end_ts_ms = cf_ts_to_epoch_ms(event.ts);
            break;
        }
    }

    let in_phase_seq = |seq: u64| (gear_seq..end_seq).contains(&seq);
    let gear_ts_ms = cf_ts_to_epoch_ms(gear_ts);
    let in_phase_line = |line: &str| {
        field_value(line, "t")
            .and_then(|value| value.parse::<i64>().ok())
            .is_some_and(|t| t >= gear_ts_ms && t < end_ts_ms)
    };

    let level_changes = glance_log
        .lines()
        .filter(|line| in_phase_line(line) && has_code(line, "settings.level"))
        .count() as u64;
    let focus_become = glance_log
        .lines()
        .filter(|line| {
            in_phase_line(line)
                && has_code(line, "settings.focus")
                && field_value(line, "key_window") == Some("1")
        })
        .count() as u64;
    let handover = glance_log
        .lines()
        .filter(|line| {
            in_phase_line(line)
                && has_code(line, "settings.key")
                && field_value(line, "stage") == Some("handover")
        })
        .count() as u64;

    let whole = parse_vp(vp_text);
    let (key_transitions, activation_requests) = if whole.authoritative {
        (
            events
                .iter()
                .filter(|event| event.event == "focus_key" && in_phase_seq(event.seq))
                .count() as u64,
            events
                .iter()
                .filter(|event| event.event == "activate_called" && in_phase_seq(event.seq))
                .count() as u64,
        )
    } else if focus_become > 0 {
        (focus_become, 0)
    } else {
        (handover, 0)
    };

    let gate = evidence
        .and_then(parse_gate_compact)
        .or_else(|| parse_gate_compact(glance_log));

    Some(InteractionCounts {
        key_transitions,
        presents: gate.as_ref().map_or(0, |gate| gate.presents),
        level_changes,
        activation_requests,
        wakeups: gate.as_ref().map_or(0, |gate| gate.wakes),
        instructions: gate.as_ref().map_or(0, |gate| gate.instructions),
        cpu_ms: gate.as_ref().map_or(0, |gate| gate.cpu_ms),
        has_present_evidence: gate.is_some(),
    })
}
