//! The pure lane scheduler: resources, determinism, the reported estimates and the randomised
//! no-overlap proof. No processes and no Mac.

mod support;

use std::path::PathBuf;

use glance_gate::affected::Workspace;
use glance_gate::catalog::hidden_gate;
use glance_gate::plan::{AwayApproval, HostOs, Mode, Plan, Request, StageTable, plan};
use glance_gate::quick::{QuickRequest, plan_for};
use glance_gate::schedule::{Held, Limiter, Schedule, ScheduleOptions, schedule};
use glance_gate::stage::{Phase, Resources, Stage, StageGroup, Tier};

use support::{host, stage};

fn table(stages: Vec<Stage>) -> StageTable {
    StageTable {
        preflight: Vec::new(),
        stages,
        deferred: Vec::new(),
    }
}

fn hidden_plan(stages: Vec<Stage>) -> Plan {
    plan(
        &table(stages),
        &Request::hidden("lanes"),
        &host(HostOs::MacOs),
    )
    .expect("hidden plan")
}

fn opts(lanes: u8, slots: u8) -> ScheduleOptions {
    ScheduleOptions::new(lanes, slots).expect("options")
}

fn intervals(schedule: &Schedule) -> Vec<(u64, u64, String)> {
    schedule
        .stages
        .iter()
        .map(|stage| (stage.start_ms, stage.end_ms, stage.stage_id.clone()))
        .collect()
}

/// The schedule a serial runner produces: the plan order, one stage at a time.
#[test]
fn one_lane_is_todays_serial_schedule_in_plan_order() {
    let plan = hidden_plan(vec![
        stage("b-second", Tier::Hidden, Phase::Normal, 5, 200),
        stage("a-first", Tier::Hidden, Phase::Normal, 4, 100),
        stage("c-third", Tier::Hidden, Phase::Normal, 1, 300),
    ]);
    let schedule = schedule(&plan, ScheduleOptions::default()).expect("schedule");
    let plan_ids: Vec<&str> = plan
        .stages
        .iter()
        .map(|planned| planned.stage.id.as_str())
        .collect();
    let scheduled: Vec<&str> = schedule
        .stages
        .iter()
        .map(|stage| stage.stage_id.as_str())
        .collect();
    assert_eq!(scheduled, plan_ids, "plan order");
    assert_eq!(schedule.serial_ms, 600);
    assert_eq!(schedule.estimate_ms, 600);
    assert_eq!(schedule.lanes_used(), 1);
    assert!(matches!(schedule.limiter, Limiter::OneLane));
    // The plan orders by likelihood divided by cost: a-first (0.04), b-second (0.025),
    // c-third (0.0033). One lane keeps exactly that order and never overlaps.
    assert_eq!(
        intervals(&schedule),
        vec![
            (0, 100, "a-first".to_owned()),
            (100, 300, "b-second".to_owned()),
            (300, 600, "c-third".to_owned()),
        ]
    );
}

#[test]
fn one_session_slot_serialises_every_session_stage_whatever_the_lane_count() {
    let plan = hidden_plan(vec![
        stage("one", Tier::Hidden, Phase::Normal, 5, 100),
        stage("two", Tier::Hidden, Phase::Normal, 4, 100),
        stage("three", Tier::Hidden, Phase::Normal, 3, 100),
    ]);
    for lanes in [2, 4] {
        let schedule = schedule(&plan, opts(lanes, 1)).expect("schedule");
        assert_eq!(schedule.estimate_ms, 300, "lanes={lanes}");
        assert_eq!(schedule.max_concurrency(), 1, "lanes={lanes}");
        assert_eq!(schedule.lanes_used(), 1, "lanes={lanes}");
        assert!(
            matches!(schedule.limiter, Limiter::SessionSlots { stages: 3, .. }),
            "lanes={lanes}: {:?}",
            schedule.limiter
        );
        for pair in schedule.stages.windows(2) {
            assert!(
                pair[0].end_ms <= pair[1].start_ms,
                "a session stage overlapped another: {pair:?}"
            );
        }
    }
}

#[test]
fn two_session_slots_overlap_two_session_stages() {
    let plan = hidden_plan(vec![
        stage("one", Tier::Hidden, Phase::Normal, 5, 100),
        stage("two", Tier::Hidden, Phase::Normal, 4, 100),
    ]);
    let schedule = schedule(&plan, opts(4, 2)).expect("schedule");
    assert_eq!(schedule.max_concurrency(), 2);
    assert_eq!(schedule.estimate_ms, 100);
    assert_eq!(schedule.lanes_used(), 2);
    let started: Vec<u64> = schedule.stages.iter().map(|stage| stage.start_ms).collect();
    assert_eq!(started, vec![0, 0]);
    let slots: Vec<Held> = schedule
        .stages
        .iter()
        .flat_map(|stage| stage.held.clone())
        .filter(|held| matches!(held, Held::SessionSlot(_)))
        .collect();
    assert_eq!(slots, vec![Held::SessionSlot(0), Held::SessionSlot(1)]);
}

#[test]
fn a_declared_resource_never_overlaps_itself_but_other_stages_still_run() {
    let mut first = stage("paste-a", Tier::Hidden, Phase::Normal, 5, 100);
    first.resources = Resources::NONE.pasteboard();
    let mut second = stage("paste-b", Tier::Hidden, Phase::Normal, 4, 100);
    second.resources = Resources::NONE.pasteboard();
    let plain = stage("plain", Tier::Hidden, Phase::Normal, 3, 100);
    let plan = hidden_plan(vec![first, second, plain]);
    let schedule = schedule(&plan, opts(2, 2)).expect("schedule");
    let a = schedule.stage("paste-a").expect("a");
    let b = schedule.stage("paste-b").expect("b");
    let plain = schedule.stage("plain").expect("plain");
    assert!(
        a.end_ms <= b.start_ms || b.end_ms <= a.start_ms,
        "pasteboard stages overlapped: {a:?} {b:?}"
    );
    assert_eq!(a.start_ms, 0, "the likeliest stage takes lane 0 first");
    assert_eq!(
        plain.start_ms, 0,
        "a stage with no shared resource starts beside it"
    );
    assert_eq!(schedule.estimate_ms, 200);
}

#[test]
fn a_spare_lane_starts_the_longest_chain_but_lane_zero_keeps_the_likely_stage_first() {
    let plan = hidden_plan(vec![
        stage("likely", Tier::Hidden, Phase::Normal, 5, 10),
        stage("short", Tier::Hidden, Phase::Normal, 1, 10),
        stage("long", Tier::Hidden, Phase::Normal, 1, 100),
    ]);
    let schedule = schedule(&plan, opts(2, 2)).expect("schedule");
    let likely = schedule.stage("likely").expect("likely");
    let long = schedule.stage("long").expect("long");
    assert_eq!(likely.start_ms, 0);
    assert_eq!(likely.lane, 0, "the likeliest stage keeps lane 0");
    assert_eq!(long.start_ms, 0, "the spare lane starts the longest stage");
    assert_eq!(long.lane, 1);
    assert_eq!(schedule.estimate_ms, 100);
}

#[test]
fn a_visible_or_memory_stage_runs_beside_nothing() {
    let mut visible = stage("visible", Tier::Visible, Phase::Normal, 5, 50);
    visible.exclusivity = glance_gate::stage::Exclusivity::VISIBLE;
    let hidden = stage("hidden", Tier::Hidden, Phase::Normal, 4, 100);
    let request = Request {
        mode: Mode::Away,
        approval: Some(AwayApproval::new_at("I am away", 1).expect("approval")),
        run_id: "solo".to_owned(),
    };
    let plan = plan(
        &table(vec![hidden, visible]),
        &request,
        &host(HostOs::MacOs),
    )
    .expect("away plan");
    let schedule = schedule(&plan, opts(4, 2)).expect("schedule");
    let solo = schedule.stage("visible").expect("visible");
    for other in &schedule.stages {
        if other.stage_id == solo.stage_id {
            continue;
        }
        assert!(
            other.end_ms <= solo.start_ms || solo.end_ms <= other.start_ms,
            "{} overlapped the solo stage: {other:?} {solo:?}",
            other.stage_id
        );
    }
}

#[test]
fn the_same_plan_and_options_give_the_same_schedule() {
    let plan = hidden_plan(vec![
        stage("a", Tier::Hidden, Phase::Normal, 5, 30),
        stage("b", Tier::Hidden, Phase::Normal, 4, 70),
        stage("c", Tier::Hidden, Phase::Normal, 3, 20),
        stage("d", Tier::Hidden, Phase::Normal, 2, 90),
    ]);
    let first = schedule(&plan, opts(3, 2)).expect("schedule");
    let second = schedule(&plan, opts(3, 2)).expect("schedule");
    assert_eq!(first, second);
}

#[test]
fn lanes_and_slots_are_checked() {
    for lanes in [0u8, 5] {
        assert!(ScheduleOptions::new(lanes, 1).is_err(), "lanes={lanes}");
    }
    for slots in [0u8, 3, 4, 5] {
        let error = ScheduleOptions::new(1, slots)
            .expect_err("slots outside 1..=2")
            .to_string();
        assert!(
            error.contains("session slots must be 1 to 2")
                && error.contains("wallpaper begins at base + 17"),
            "slots={slots}: {error}"
        );
    }
    assert!(ScheduleOptions::new(4, 2).is_ok());
}

#[test]
fn the_catalog_declares_the_resources_its_stages_actually_share() {
    let host = host(HostOs::MacOs);
    let plan = plan(&hidden_gate(&host), &Request::hidden("resources"), &host).expect("plan");
    let stage = |id: &str| &plan.stage(id).unwrap_or_else(|| panic!("{id}")).stage;

    for id in [
        "scenario.shelf-hotkey.fixed.1",
        "scenario.shelf-hotkey.leak-canary.1",
        "scenario.shelf-hotkey.off-canary.1",
    ] {
        assert!(
            stage(id).resources.pasteboard,
            "{id} uses the private pasteboard"
        );
        assert!(
            stage(id).resources.hotkeys,
            "{id} delivers the emulated hotkey"
        );
    }
    for id in ["script.settings-seam", "script.settings-clipping"] {
        assert!(
            stage(id).resources.single_session,
            "{id} reads the current pointer"
        );
        assert!(
            stage(id).resources.cargo_build,
            "{id} builds in the shared target"
        );
        assert!(stage(id).resources.dist_output, "{id} writes dist/");
    }
    assert!(stage("hidden.consistency").resources.single_session);
    assert!(stage("soak.chained-10").resources.single_session);
    assert!(stage("script.settings-matrix").resources.cargo_build);
    assert!(stage("probe.focus.end").resources.focus);
    assert!(!stage("scenario.hidden-flow.fixed").resources.pasteboard);
    assert!(!stage("scenario.hidden-flow.fixed").resources.single_session);
}

/// Criterion 6: timing, memory, visible and real-cursor stages never run beside anything else,
/// by type (never by id).
#[test]
fn the_solo_types_are_decided_by_tier_and_group() {
    let host = host(HostOs::MacOs);
    for tier in [Tier::Visible, Tier::RealCursor, Tier::RealDisplayPerf] {
        let mut item = stage(&format!("{tier:?}"), tier, Phase::Normal, 1, 1);
        item.exclusivity = glance_gate::stage::Exclusivity::VISIBLE;
        assert!(item.solo(), "{tier:?} must run alone");
    }
    for group in [StageGroup::HiddenMemory, StageGroup::AwayMemory] {
        let mut item = stage("memory", Tier::Hidden, Phase::Normal, 1, 1);
        item.group = group;
        assert!(item.solo(), "{group:?} must run alone");
    }
    let hidden = hidden_plan(vec![stage("plain", Tier::Hidden, Phase::Normal, 1, 1)]);
    assert!(
        !hidden.stages[0].stage.solo(),
        "a plain hidden stage is not solo"
    );

    let table = hidden_gate(&host);
    let memory = table
        .stages
        .iter()
        .find(|stage| stage.id == "release-gate.hidden-memory")
        .expect("the hidden memory stage");
    assert!(
        memory.solo(),
        "the hidden memory stage is host-wide by type"
    );
}

/// A small deterministic generator; no new dependency.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    fn range(&mut self, low: u64, high: u64) -> u64 {
        low + self.next() % (high - low + 1)
    }

    fn chance(&mut self) -> bool {
        self.next() & 1 == 1
    }
}

/// No two overlapping stages share an exclusive resource, over many random plans and options.
#[test]
fn a_randomised_schedule_never_overlaps_two_stages_with_a_common_exclusive_resource() {
    let mut rng = Lcg(0x166_2026_1208);
    for round in 0..200 {
        let count = rng.range(1, 12) as usize;
        let mut stages = Vec::new();
        for index in 0..count {
            let mut item = stage(
                &format!("r{round}-s{index}"),
                Tier::Hidden,
                Phase::Normal,
                rng.range(1, 5) as u8,
                rng.range(1, 120),
            );
            item.starts_session = rng.chance();
            item.resources = Resources {
                pasteboard: rng.chance(),
                hotkeys: rng.chance(),
                focus: rng.chance(),
                dist_output: rng.chance(),
                cargo_build: rng.chance(),
                single_session: rng.chance(),
                peer: rng.chance(),
            };
            stages.push(item);
        }
        let plan = hidden_plan(stages);
        let options = opts(rng.range(1, 4) as u8, rng.range(1, 2) as u8);
        let schedule = schedule(&plan, options).expect("schedule");
        assert_eq!(schedule.stages.len(), count, "round {round}");

        for (left_index, left) in schedule.stages.iter().enumerate() {
            for right in schedule.stages.iter().skip(left_index + 1) {
                let overlap = left.start_ms < right.end_ms && right.start_ms < left.end_ms;
                if !overlap {
                    continue;
                }
                for held in &left.held {
                    assert!(
                        !right.held.contains(held),
                        "round {round}: {} and {} both hold {:?} while overlapping\n{}",
                        left.stage_id,
                        right.stage_id,
                        held,
                        schedule.render()
                    );
                }
            }
        }
        // The schedule is deterministic and every stage starts at or after 0.
        assert_eq!(schedule, schedule.clone());
        assert!(
            schedule
                .stages
                .iter()
                .all(|stage| stage.start_ms <= stage.end_ms)
        );
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn quick_plan(path: &str) -> Plan {
    let host = host(HostOs::MacOs);
    let table = hidden_gate(&host);
    let request = QuickRequest::new(repo_root(), "HEAD");
    let workspace = Workspace::for_repo(&repo_root()).expect("workspace metadata");
    let quick =
        plan_for(&request, &workspace, &table, &host, &[path.to_owned()]).expect("quick plan");
    quick.hidden.expect("a quick hidden plan")
}

/// The estimate table reported for #166. Serial sums are asserted; the lane numbers are printed
/// for the human report.
#[test]
fn the_reported_estimate_table_is_what_the_plan_costs() {
    let host = host(HostOs::MacOs);
    let full = plan(&hidden_gate(&host), &Request::hidden("estimate"), &host).expect("plan");
    let without_soak = {
        let mut table = hidden_gate(&host);
        table.stages.retain(|stage| stage.group != StageGroup::Soak);
        plan(&table, &Request::hidden("estimate-no-soak"), &host).expect("plan")
    };
    let settings = quick_plan("crates/glance-macos/src/settings_window.rs");
    let notch = quick_plan("crates/glance-ui/src/notch_shell.rs");

    let serial = |plan: &Plan| -> u64 {
        plan.stages
            .iter()
            .map(|planned| planned.stage.cost_ms)
            .sum()
    };
    assert_eq!(serial(&full), 1_047_100, "the full hidden gate today");
    assert_eq!(
        serial(&without_soak),
        759_100,
        "the hidden gate without the soak"
    );
    assert_eq!(serial(&settings), 273_000, "a Settings edit");
    assert_eq!(serial(&notch), 110_000, "a Notch edit");

    println!("\n#166 estimates (ms); serial is today's one-lane cost\n");
    println!(
        "| gate | stages | serial | 1 | 2 | 4 | 1 + 2 slots | 2 + 2 slots | 4 + 2 slots | 1 + 2 slots + pointers | 2 + 2 slots + pointers | 4 + 2 slots + pointers |"
    );
    println!("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
    for (name, plan) in [
        ("hidden gate", &full),
        ("hidden gate without soak", &without_soak),
        ("quick Settings", &settings),
        ("quick Notch", &notch),
    ] {
        let one = schedule(plan, opts(1, 1)).expect("one lane");
        let two = schedule(plan, opts(2, 1)).expect("two lanes");
        let four = schedule(plan, opts(4, 1)).expect("four lanes");
        let one_slots = schedule(plan, opts(1, 2)).expect("one lane slots");
        let two_slots = schedule(plan, opts(2, 2)).expect("two slots");
        let four_slots = schedule(plan, opts(4, 2)).expect("four lanes two slots");
        let one_pointers = schedule(plan, opts(1, 2).with_session_pointers()).expect("pointers");
        let two_pointers = schedule(plan, opts(2, 2).with_session_pointers()).expect("pointers");
        let four_pointers = schedule(plan, opts(4, 2).with_session_pointers()).expect("pointers");
        println!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            name,
            plan.stages.len(),
            one.serial_ms,
            one.estimate_ms,
            two.estimate_ms,
            four.estimate_ms,
            one_slots.estimate_ms,
            two_slots.estimate_ms,
            four_slots.estimate_ms,
            one_pointers.estimate_ms,
            two_pointers.estimate_ms,
            four_pointers.estimate_ms
        );
        println!(
            "  limits: 1 lane: {}; 4 lanes: {}; 2 lanes + slots: {}; 4 lanes + slots: {}; 2 + pointers: {}; 4 + pointers: {}",
            one.limiter.describe(),
            four.limiter.describe(),
            two_slots.limiter.describe(),
            four_slots.limiter.describe(),
            two_pointers.limiter.describe(),
            four_pointers.limiter.describe()
        );
        if name == "quick Settings" {
            assert!(
                four_pointers.estimate_ms < four_slots.estimate_ms,
                "the session-pointer switch must change the Settings estimate"
            );
        }
        if name == "hidden gate without soak" {
            assert!(
                two_pointers.estimate_ms < two_slots.estimate_ms,
                "the session-pointer switch must change the hidden estimate"
            );
        }
    }
}
