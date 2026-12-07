//! The pure lane scheduler and the resources a stage needs alone.
//!
//! One lane is today's runner: the plan order, one stage at a time. More lanes start later
//! stages early only when the declared resources allow it, so two stages that share an exclusive
//! resource never overlap. The schedule is deterministic: the same plan, lanes, session slots and
//! costs give the same start times and lane assignments.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::plan::Plan;
use crate::stage::{Resources, Stage};

/// The most lanes this runner starts.
pub const MAX_LANES: u8 = 4;
/// The most session slots the tools may support.
pub const MAX_SESSION_SLOTS: u8 = 4;

/// How a run is scheduled. The default is today's single serial lane and the tools' single
/// session slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleOptions {
    pub lanes: u8,
    pub session_slots: u8,
    /// The gate scripts take a session run directory (`--session`) instead of reading the shared
    /// `current` pointer and stopping by name. Off means a `single_session` stage holds every
    /// slot, even when the tools support more than one.
    pub session_pointers: bool,
}

impl Default for ScheduleOptions {
    fn default() -> Self {
        Self {
            lanes: 1,
            session_slots: 1,
            session_pointers: false,
        }
    }
}

impl ScheduleOptions {
    pub fn new(lanes: u8, session_slots: u8) -> Result<Self, ScheduleError> {
        let options = Self {
            lanes,
            session_slots,
            session_pointers: false,
        };
        options.validate()?;
        Ok(options)
    }

    /// The scripts are changed to take a session run directory; `single_session` stages then
    /// need one slot like every other session stage.
    pub fn with_session_pointers(mut self) -> Self {
        self.session_pointers = true;
        self
    }

    pub fn serial() -> Self {
        Self::default()
    }

    pub fn validate(&self) -> Result<(), ScheduleError> {
        if !(1..=MAX_LANES).contains(&self.lanes) {
            return Err(ScheduleError::LanesRange(self.lanes));
        }
        if !(1..=MAX_SESSION_SLOTS).contains(&self.session_slots) {
            return Err(ScheduleError::SessionSlotsRange(self.session_slots));
        }
        Ok(())
    }

    /// A lane count high enough for the session slots is pointless; the schedule reports the
    /// lanes it actually uses.
    pub fn effective_lanes(&self) -> u8 {
        self.lanes
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduleError {
    LanesRange(u8),
    SessionSlotsRange(u8),
}

impl fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LanesRange(lanes) => {
                write!(f, "lanes must be 1 to {MAX_LANES}, got {lanes}")
            }
            Self::SessionSlotsRange(slots) => {
                write!(
                    f,
                    "session slots must be 1 to {MAX_SESSION_SLOTS}, got {slots}"
                )
            }
        }
    }
}

impl std::error::Error for ScheduleError {}

/// A fixed exclusive resource. The session slot is a pool and is held as [`Held::SessionSlot`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resource {
    Pasteboard,
    Hotkeys,
    Focus,
    DistOutput,
    CargoBuild,
    Peer,
}

impl Resource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pasteboard => "pasteboard",
            Self::Hotkeys => "hotkeys",
            Self::Focus => "focus",
            Self::DistOutput => "dist output",
            Self::CargoBuild => "cargo build",
            Self::Peer => "peer app",
        }
    }

    fn all() -> [Self; 6] {
        [
            Self::Pasteboard,
            Self::Hotkeys,
            Self::Focus,
            Self::DistOutput,
            Self::CargoBuild,
            Self::Peer,
        ]
    }
}

/// What a stage holds while it runs. A schedule records this so a test can prove that no two
/// overlapping stages share a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "held")]
pub enum Held {
    /// The whole machine: visible, real-cursor, timing, memory and away stages.
    Host,
    /// One session slot from the pool.
    SessionSlot(u8),
    /// Every session slot: the stage reads the tools' shared `current` pointer.
    AllSessionSlots,
    Pasteboard,
    Hotkeys,
    Focus,
    DistOutput,
    CargoBuild,
    Peer,
}

impl Held {
    pub fn as_str(self) -> String {
        match self {
            Self::Host => "whole host".to_owned(),
            Self::SessionSlot(slot) => format!("session slot {slot}"),
            Self::AllSessionSlots => "every session slot".to_owned(),
            Self::Pasteboard => "pasteboard".to_owned(),
            Self::Hotkeys => "hotkeys".to_owned(),
            Self::Focus => "focus".to_owned(),
            Self::DistOutput => "dist output".to_owned(),
            Self::CargoBuild => "cargo build".to_owned(),
            Self::Peer => "peer app".to_owned(),
        }
    }
}

/// What a stage needs while it runs. `slots` is normally 0 or 1; `all_slots` and `host` mean the
/// stage runs alone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Needs {
    pub slots: u8,
    pub all_slots: bool,
    pub host: bool,
    pub flags: BTreeSet<Resource>,
}

impl Needs {
    pub fn is_empty(&self) -> bool {
        self.slots == 0 && !self.all_slots && !self.host && self.flags.is_empty()
    }

    pub fn uses_sessions(&self) -> bool {
        self.slots > 0 || self.all_slots
    }
}

/// The effective needs of a stage under a host capability. This is the only place that turns
/// `starts_session` and the declared resources into a demand, so the single slot is not a
/// special case: with one slot in the pool, two session stages cannot both hold one.
pub fn needs(stage: &Stage, options: ScheduleOptions) -> Needs {
    if stage.solo() {
        let mut needs = Needs {
            all_slots: true,
            host: true,
            ..Needs::default()
        };
        needs.flags.extend(Resource::all());
        return needs;
    }
    let mut needs = Needs::default();
    let declared: Resources = stage.resources;
    for (flag, resource) in [
        (declared.pasteboard, Resource::Pasteboard),
        (declared.hotkeys, Resource::Hotkeys),
        (declared.focus, Resource::Focus),
        (declared.dist_output, Resource::DistOutput),
        (declared.cargo_build, Resource::CargoBuild),
        (declared.peer, Resource::Peer),
    ] {
        if flag {
            needs.flags.insert(resource);
        }
    }
    if stage.starts_session {
        if declared.single_session && !options.session_pointers {
            needs.all_slots = true;
        } else {
            needs.slots = 1;
        }
    }
    needs
}

/// The session slots and fixed resources in use at one instant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holdings {
    slots: Vec<Option<u32>>,
    all: Option<u32>,
    host: Option<u32>,
    flags: Vec<(Resource, u32)>,
}

impl Holdings {
    pub fn new(session_slots: u8) -> Self {
        Self {
            slots: vec![None; usize::from(session_slots)],
            all: None,
            host: None,
            flags: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
            && self.all.is_none()
            && self.host.is_none()
            && self.flags.iter().all(|(_, count)| *count == 0)
    }

    pub fn free_slots(&self) -> usize {
        if self.all.is_some() || self.host.is_some() {
            0
        } else {
            self.slots.iter().filter(|slot| slot.is_none()).count()
        }
    }

    pub fn can_start(&self, needs: &Needs) -> bool {
        if needs.host {
            return self.is_empty();
        }
        if self.host.is_some() {
            return false;
        }
        if needs.all_slots {
            if self.all.is_some() || self.slots.iter().any(Option::is_some) {
                return false;
            }
        } else if needs.slots > 0
            && (self.all.is_some() || self.free_slots() < usize::from(needs.slots))
        {
            return false;
        }
        needs
            .flags
            .iter()
            .all(|resource| self.flag_count(*resource) == 0)
    }

    /// Take the lowest free slots. `None` means the caller must not start the stage.
    pub fn take(&mut self, needs: &Needs, owner: u32) -> Option<Vec<Held>> {
        if !self.can_start(needs) {
            return None;
        }
        let mut held = Vec::new();
        if needs.host {
            self.host = Some(owner);
            held.push(Held::Host);
            return Some(held);
        }
        if needs.all_slots {
            self.all = Some(owner);
            held.push(Held::AllSessionSlots);
        } else if needs.slots > 0 {
            for _ in 0..needs.slots {
                let index = self.slots.iter().position(Option::is_none)?;
                self.slots[index] = Some(owner);
                held.push(Held::SessionSlot(index as u8));
            }
        }
        for resource in &needs.flags {
            if let Some((_, count)) = self.flags.iter_mut().find(|(kind, _)| kind == resource) {
                *count += 1;
            } else {
                self.flags.push((*resource, 1));
            }
            held.push(match resource {
                Resource::Pasteboard => Held::Pasteboard,
                Resource::Hotkeys => Held::Hotkeys,
                Resource::Focus => Held::Focus,
                Resource::DistOutput => Held::DistOutput,
                Resource::CargoBuild => Held::CargoBuild,
                Resource::Peer => Held::Peer,
            });
        }
        Some(held)
    }

    pub fn release(&mut self, held: &[Held], owner: u32) {
        for item in held {
            match item {
                Held::Host => {
                    if self.host == Some(owner) {
                        self.host = None;
                    }
                }
                Held::AllSessionSlots => {
                    if self.all == Some(owner) {
                        self.all = None;
                    }
                }
                Held::SessionSlot(slot) => {
                    if let Some(entry) = self.slots.get_mut(usize::from(*slot))
                        && *entry == Some(owner)
                    {
                        *entry = None;
                    }
                }
                Held::Pasteboard
                | Held::Hotkeys
                | Held::Focus
                | Held::DistOutput
                | Held::CargoBuild
                | Held::Peer => {
                    let resource = match item {
                        Held::Pasteboard => Resource::Pasteboard,
                        Held::Hotkeys => Resource::Hotkeys,
                        Held::Focus => Resource::Focus,
                        Held::DistOutput => Resource::DistOutput,
                        Held::CargoBuild => Resource::CargoBuild,
                        _ => Resource::Peer,
                    };
                    if let Some((_, count)) =
                        self.flags.iter_mut().find(|(kind, _)| *kind == resource)
                    {
                        *count = count.saturating_sub(1);
                    }
                }
            }
        }
    }

    fn flag_count(&self, resource: Resource) -> u32 {
        self.flags
            .iter()
            .find(|(kind, _)| *kind == resource)
            .map(|(_, count)| *count)
            .unwrap_or(0)
    }
}

/// One stage in a schedule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledStage {
    pub sequence: u32,
    pub stage_id: String,
    pub lane: u8,
    pub start_ms: u64,
    pub end_ms: u64,
    /// The resources held for the whole interval, including the exact session slot.
    pub held: Vec<Held>,
}

/// What caps the estimated total. The dry run prints it, so a lane count that cannot help is
/// never presented as speed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "limit")]
pub enum Limiter {
    OneLane,
    /// The tools support one session slot, so every session stage waits for it.
    SessionSlots {
        stages: usize,
        millis: u64,
    },
    /// The scripts still read the tools' shared `current` pointer; those stages hold every slot.
    SessionPointer {
        stages: usize,
        millis: u64,
    },
    LongestStage {
        stage_id: String,
        millis: u64,
    },
    Resource {
        resource: Resource,
        stages: usize,
        millis: u64,
    },
    Lanes {
        lanes: u8,
        work_ms: u64,
        estimate_ms: u64,
    },
}

impl Limiter {
    pub fn describe(&self) -> String {
        match self {
            Self::OneLane => "one lane: the schedule is today's serial run".to_owned(),
            Self::SessionSlots { stages, millis } => format!(
                "the single session slot: {stages} session stages hold it for {} s in total, so \
                 more lanes cannot start them sooner (the tools need session slots first)",
                millis / 1_000
            ),
            Self::SessionPointer { stages, millis } => format!(
                "{stages} stages still read the tools' shared `current` pointer and hold every \
                 session slot for {} s in total; pass --session-pointers after the scripts take \
                 a run directory",
                millis / 1_000
            ),
            Self::LongestStage { stage_id, millis } => format!(
                "the longest stage {stage_id} costs {} s; it sets the floor",
                millis / 1_000
            ),
            Self::Resource {
                resource,
                stages,
                millis,
            } => format!(
                "{resource}: {stages} stages hold it for {} s in total; they cannot overlap",
                millis / 1_000,
                resource = resource.as_str()
            ),
            Self::Lanes {
                lanes,
                work_ms,
                estimate_ms,
            } => format!(
                "{lanes} lanes: {} s of work shared between them; the estimate is {} s",
                work_ms / 1_000,
                estimate_ms / 1_000
            ),
        }
    }
}

/// A deterministic schedule for a plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub options: ScheduleOptions,
    /// Every stage's cost added up: today's serial estimate.
    pub serial_ms: u64,
    pub estimate_ms: u64,
    pub stages: Vec<ScheduledStage>,
    pub limiter: Limiter,
}

impl Schedule {
    pub fn lanes_used(&self) -> usize {
        self.stages
            .iter()
            .map(|stage| usize::from(stage.lane) + 1)
            .max()
            .unwrap_or(0)
    }

    pub fn max_concurrency(&self) -> usize {
        let mut points: Vec<(u64, i32)> = Vec::new();
        for stage in &self.stages {
            if stage.end_ms == stage.start_ms {
                continue;
            }
            points.push((stage.start_ms, 1));
            points.push((stage.end_ms, -1));
        }
        points.sort_by_key(|(time, delta)| (*time, *delta));
        let mut current = 0;
        let mut peak = 0;
        for (_, delta) in points {
            current += delta;
            peak = peak.max(current);
        }
        usize::try_from(peak).unwrap_or(0)
    }

    pub fn stage(&self, id: &str) -> Option<&ScheduledStage> {
        self.stages.iter().find(|stage| stage.stage_id == id)
    }

    pub fn render(&self) -> String {
        let mut out = format!(
            "schedule (lanes={}, session slots={}{}):\n",
            self.options.lanes,
            self.options.session_slots,
            if self.options.session_pointers {
                ", run-dir session pointers"
            } else {
                ""
            }
        );
        for stage in &self.stages {
            out.push_str(&format!(
                "  {:03} {:<44} lane {} {:>7.1}s -> {:>7.1}s  {}\n",
                stage.sequence,
                stage.stage_id,
                stage.lane,
                stage.start_ms as f64 / 1_000.0,
                stage.end_ms as f64 / 1_000.0,
                stage
                    .held
                    .iter()
                    .map(|held| held.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        out.push_str(&format!(
            "estimate: {} ms ({} s) in {} lane(s); serial {} ms; limit: {}\n",
            self.estimate_ms,
            self.estimate_ms / 1_000,
            self.lanes_used(),
            self.serial_ms,
            self.limiter.describe()
        ));
        out
    }
}

/// The lane chooser shared by the estimate and the live runner. Lane 0 keeps the plan order
/// (the likeliest failure starts first); spare lanes take the longest remaining chain, which is
/// what shortens the total.
#[derive(Clone, Debug)]
pub struct Scheduler {
    options: ScheduleOptions,
    phases: Vec<crate::stage::Phase>,
    costs: Vec<u64>,
    ids: Vec<String>,
    tails: Vec<u64>,
    needs: Vec<Needs>,
}

impl Scheduler {
    pub fn new(plan: &Plan, options: ScheduleOptions) -> Result<Self, ScheduleError> {
        options.validate()?;
        let phases: Vec<_> = plan.stages.iter().map(|p| p.stage.phase).collect();
        let costs: Vec<u64> = plan.stages.iter().map(|p| p.stage.cost_ms).collect();
        let ids: Vec<String> = plan.stages.iter().map(|p| p.stage.id.clone()).collect();
        let needs: Vec<Needs> = plan
            .stages
            .iter()
            .map(|p| needs(&p.stage, options))
            .collect();
        let mut scheduler = Self {
            options,
            phases,
            costs,
            ids,
            tails: Vec::new(),
            needs,
        };
        scheduler.tails = scheduler.compute_tails(plan);
        Ok(scheduler)
    }

    pub fn options(&self) -> ScheduleOptions {
        self.options
    }

    pub fn needs(&self, index: usize) -> &Needs {
        &self.needs[index]
    }

    pub fn cost(&self, index: usize) -> u64 {
        self.costs[index]
    }

    pub fn id(&self, index: usize) -> &str {
        &self.ids[index]
    }

    /// The next stage for `lane`, or `None` when nothing can start. The phase barrier keeps
    /// Prepare before Normal before Epilogue before Evidence. Lane 0 takes the earliest fitting
    /// stage in plan order; a spare lane takes the longest chain that fits.
    pub fn choose(
        &self,
        pending: &BTreeSet<usize>,
        running: &BTreeSet<usize>,
        holdings: &Holdings,
        lane: u8,
    ) -> Option<usize> {
        let min_pending = pending.iter().map(|index| self.phases[*index]).min()?;
        if let Some(min_running) = running.iter().map(|index| self.phases[*index]).min()
            && min_running < min_pending
        {
            return None;
        }
        let candidates: Vec<usize> = pending
            .iter()
            .copied()
            .filter(|index| self.phases[*index] == min_pending)
            .filter(|index| holdings.can_start(&self.needs[*index]))
            .collect();
        if candidates.is_empty() {
            return None;
        }
        if lane == 0 {
            return candidates.into_iter().min();
        }
        candidates.into_iter().max_by(|left, right| {
            self.tails[*left]
                .cmp(&self.tails[*right])
                .then_with(|| self.costs[*left].cmp(&self.costs[*right]))
                .then_with(|| right.cmp(left))
        })
    }

    /// A stage shares an exclusive resource with a later stage when the two cannot overlap.
    fn conflicts(&self, left: usize, right: usize) -> bool {
        let a = &self.needs[left];
        let b = &self.needs[right];
        if a.host || b.host {
            return true;
        }
        if (a.all_slots || b.all_slots) && a.uses_sessions() && b.uses_sessions() {
            return true;
        }
        if self.options.session_slots == 1 && a.uses_sessions() && b.uses_sessions() {
            return true;
        }
        a.flags.iter().any(|flag| b.flags.contains(flag))
    }

    fn compute_tails(&self, plan: &Plan) -> Vec<u64> {
        let count = plan.stages.len();
        let mut tails = vec![0u64; count];
        for left in (0..count).rev() {
            let mut best = 0;
            for (offset, tail) in tails[left + 1..].iter().enumerate() {
                if self.conflicts(left, left + 1 + offset) {
                    best = best.max(*tail);
                }
            }
            tails[left] = self.costs[left].saturating_add(best);
        }
        tails
    }
}

/// Build the deterministic schedule. The simulation starts stages only when the lane and every
/// declared resource are free, then advances to the next finish.
pub fn schedule(plan: &Plan, options: ScheduleOptions) -> Result<Schedule, ScheduleError> {
    let scheduler = Scheduler::new(plan, options)?;
    let mut pending: BTreeSet<usize> = (0..plan.stages.len()).collect();
    let mut running: Vec<(usize, u64, u8, Vec<Held>)> = Vec::new();
    let mut holdings = Holdings::new(options.session_slots);
    let mut stages = Vec::new();
    let mut now = 0u64;

    loop {
        // Start everything that fits, lowest free lane first. A zero-cost stage finishes at once
        // and releases its lane and resources immediately.
        for lane in 0..options.lanes {
            if running.iter().any(|(_, _, used, _)| *used == lane) {
                continue;
            }
            while let Some(index) = {
                let running_indices: BTreeSet<usize> =
                    running.iter().map(|(index, ..)| *index).collect();
                scheduler.choose(&pending, &running_indices, &holdings, lane)
            } {
                let needs = scheduler.needs(index).clone();
                let Some(held) = holdings.take(&needs, index as u32) else {
                    break;
                };
                let cost = scheduler.cost(index);
                stages.push(ScheduledStage {
                    sequence: plan.stages[index].sequence,
                    stage_id: scheduler.id(index).to_owned(),
                    lane,
                    start_ms: now,
                    end_ms: now.saturating_add(cost),
                    held: held.clone(),
                });
                pending.remove(&index);
                if cost == 0 {
                    holdings.release(&held, index as u32);
                    continue;
                }
                running.push((index, now.saturating_add(cost), lane, held));
                break;
            }
        }

        if running.is_empty() {
            if pending.is_empty() {
                break;
            }
            // Every lane and resource is free, so a candidate must exist. Fail closed rather
            // than loop if the phase barrier or the chooser is inconsistent.
            break;
        }
        now = running.iter().map(|(_, end, ..)| *end).min().unwrap_or(now);
        let mut kept = Vec::new();
        for (index, end, lane, held) in running.drain(..) {
            if end <= now {
                holdings.release(&held, index as u32);
            } else {
                kept.push((index, end, lane, held));
            }
        }
        running = kept;
    }

    let serial_ms = scheduler.costs.iter().copied().sum();
    let estimate_ms = stages.iter().map(|stage| stage.end_ms).max().unwrap_or(0);
    let limiter = limiter_for(&scheduler, &stages, &options, serial_ms, estimate_ms, plan);
    Ok(Schedule {
        options,
        serial_ms,
        estimate_ms,
        stages,
        limiter,
    })
}

fn limiter_for(
    scheduler: &Scheduler,
    stages: &[ScheduledStage],
    options: &ScheduleOptions,
    serial_ms: u64,
    estimate_ms: u64,
    plan: &Plan,
) -> Limiter {
    if options.lanes == 1 {
        return Limiter::OneLane;
    }
    let session_stages = scheduler
        .needs
        .iter()
        .filter(|needs| needs.uses_sessions())
        .count();
    let session_ms: u64 = scheduler
        .needs
        .iter()
        .zip(&scheduler.costs)
        .filter(|(needs, _)| needs.uses_sessions())
        .map(|(_, cost)| *cost)
        .sum();
    if options.session_slots == 1 && session_stages > 1 {
        return Limiter::SessionSlots {
            stages: session_stages,
            millis: session_ms,
        };
    }
    let declared: Vec<&Resources> = plan
        .stages
        .iter()
        .map(|planned| &planned.stage.resources)
        .collect();
    let single_stages = declared
        .iter()
        .filter(|resources| resources.single_session)
        .count();
    let single_ms: u64 = scheduler
        .costs
        .iter()
        .zip(&declared)
        .filter(|(_, resources)| resources.single_session)
        .map(|(cost, _)| *cost)
        .sum();
    if !options.session_pointers && single_stages > 1 && single_ms * 10 >= estimate_ms * 6 {
        return Limiter::SessionPointer {
            stages: single_stages,
            millis: single_ms,
        };
    }
    let (longest_id, longest_ms) = plan
        .stages
        .iter()
        .map(|planned| (&planned.stage.id, planned.stage.cost_ms))
        .max_by_key(|(_, cost)| *cost)
        .map(|(id, cost)| (id.clone(), cost))
        .unwrap_or_default();
    if longest_ms * 10 >= estimate_ms * 8 && stages.len() > 1 {
        return Limiter::LongestStage {
            stage_id: longest_id,
            millis: longest_ms,
        };
    }
    let mut worst: Option<(Resource, usize, u64)> = None;
    for resource in Resource::all() {
        let matching: Vec<u64> = scheduler
            .needs
            .iter()
            .zip(&scheduler.costs)
            .filter(|(needs, _)| needs.flags.contains(&resource))
            .map(|(_, cost)| *cost)
            .collect();
        if matching.len() < 2 {
            continue;
        }
        let sum: u64 = matching.iter().sum();
        if worst.is_none_or(|(_, count, millis)| {
            sum > millis || (sum == millis && matching.len() > count)
        }) {
            worst = Some((resource, matching.len(), sum));
        }
    }
    if let Some((resource, count, millis)) = worst
        && millis * 10 >= estimate_ms * 6
    {
        return Limiter::Resource {
            resource,
            stages: count,
            millis,
        };
    }
    Limiter::Lanes {
        lanes: options.lanes,
        work_ms: serial_ms / u64::from(options.lanes),
        estimate_ms,
    }
}
