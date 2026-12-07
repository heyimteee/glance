mod support;

use glance_gate::plan::{AwayApproval, HostOs, Mode, PlanError, Request, StageTable, plan};
use glance_gate::stage::{Phase, Tier};

use support::{host, stage};

fn table(stages: Vec<glance_gate::stage::Stage>) -> StageTable {
    StageTable {
        preflight: Vec::new(),
        stages,
        deferred: Vec::new(),
    }
}

#[test]
fn orders_by_likelihood_divided_by_cost_and_breaks_ties_on_id() {
    let stages = vec![
        stage("a-cheap-unlikely", Tier::Hidden, Phase::Normal, 1, 100),
        stage("b-expensive-likely", Tier::Hidden, Phase::Normal, 5, 1_000),
        stage("c-likely", Tier::Hidden, Phase::Normal, 2, 100),
        stage("d-likely", Tier::Hidden, Phase::Normal, 2, 100),
    ];
    let request = Request::hidden("order");
    let plan = plan(&table(stages), &request, &host(HostOs::Linux)).expect("plan");

    let ids: Vec<&str> = plan
        .stages
        .iter()
        .map(|planned| planned.stage.id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "c-likely",
            "d-likely",
            "a-cheap-unlikely",
            "b-expensive-likely"
        ]
    );
    let sequences: Vec<u32> = plan.stages.iter().map(|planned| planned.sequence).collect();
    assert_eq!(sequences, vec![1, 2, 3, 4]);
}

#[test]
fn prepare_phase_always_runs_before_a_more_likely_stage() {
    let stages = vec![
        stage("normal", Tier::Hidden, Phase::Normal, 5, 100),
        stage("prepare", Tier::Hidden, Phase::Prepare, 1, 100),
        stage("evidence", Tier::Hidden, Phase::Evidence, 5, 100),
    ];
    let plan = plan(
        &table(stages),
        &Request::hidden("phases"),
        &host(HostOs::Linux),
    )
    .expect("plan");
    let ids: Vec<&str> = plan
        .stages
        .iter()
        .map(|planned| planned.stage.id.as_str())
        .collect();
    assert_eq!(ids, vec!["prepare", "normal", "evidence"]);
}

#[test]
fn a_visible_stage_cannot_be_planned_without_a_typed_away_approval() {
    let stages = vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)];
    let error = plan(
        &table(stages),
        &Request {
            mode: Mode::Visible,
            approval: None,
            run_id: "visible".to_owned(),
        },
        &host(HostOs::MacOs),
    )
    .expect_err("visible needs approval");
    assert_eq!(error, PlanError::AwayApprovalRequired("visible".to_owned()));
}

#[test]
fn a_real_cursor_stage_also_requires_away_approval() {
    let stages = vec![stage(
        "real-cursor",
        Tier::RealCursor,
        Phase::Normal,
        5,
        100,
    )];
    let error = plan(
        &table(stages),
        &Request {
            mode: Mode::Visible,
            approval: None,
            run_id: "real".to_owned(),
        },
        &host(HostOs::MacOs),
    )
    .expect_err("real cursor needs approval");
    assert_eq!(
        error,
        PlanError::AwayApprovalRequired("real-cursor".to_owned())
    );
}

#[test]
fn typed_approval_and_mode_filter_are_enforced_together() {
    let stages = vec![
        stage("hidden", Tier::Hidden, Phase::Normal, 5, 100),
        stage("visible", Tier::Visible, Phase::Normal, 5, 100),
    ];
    let request = Request {
        mode: Mode::Visible,
        approval: Some(AwayApproval::new("user-approved-2026-12-08").expect("approval")),
        run_id: "visible".to_owned(),
    };
    let plan = plan(&table(stages), &request, &host(HostOs::MacOs)).expect("plan");
    let ids: Vec<&str> = plan
        .stages
        .iter()
        .map(|planned| planned.stage.id.as_str())
        .collect();
    assert_eq!(ids, vec!["visible"]);
    assert_eq!(plan.mode, Mode::Visible);
}

#[test]
fn an_invalid_approval_token_is_refused() {
    assert_eq!(
        AwayApproval::new("").expect_err("empty"),
        PlanError::InvalidAwayApproval
    );
    assert_eq!(
        AwayApproval::new("--user-approved-away").expect_err("flag"),
        PlanError::InvalidAwayApproval
    );
}

#[test]
fn duplicate_stage_ids_and_empty_run_ids_are_refused() {
    let stages = vec![
        stage("same", Tier::Hidden, Phase::Normal, 1, 1),
        stage("same", Tier::Hidden, Phase::Normal, 1, 1),
    ];
    assert_eq!(
        plan(
            &table(stages),
            &Request::hidden("duplicate"),
            &host(HostOs::Linux)
        )
        .expect_err("duplicate"),
        PlanError::DuplicateStageId("same".to_owned())
    );
    let empty = Request {
        mode: Mode::Hidden,
        approval: None,
        run_id: "  ".to_owned(),
    };
    assert_eq!(
        plan(&table(vec![]), &empty, &host(HostOs::Linux)).expect_err("empty"),
        PlanError::EmptyRunId
    );
}

#[test]
fn internal_repeats_count_as_invocations_without_duplicating_stages() {
    let mut soak = stage("soak", Tier::Hidden, Phase::Normal, 1, 288_000);
    soak.repeats = 10;
    let plan = plan(
        &table(vec![soak]),
        &Request::hidden("repeat"),
        &host(HostOs::Linux),
    )
    .expect("plan");
    assert_eq!(plan.stages.len(), 1);
    assert_eq!(plan.invocation_count(), 10);
}
