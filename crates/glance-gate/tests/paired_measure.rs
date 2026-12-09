//! #172 paired shorter-measurements proof: the study only records and judges paired
//! evidence. It must never activate shorter measurements and never change ADR 0006
//! ceilings. Any doubt (too few pairs, a memory delta over 0.10 MB on any pair, a CPU
//! verdict flip on any pane, malformed or duplicate records) is `KeepCurrent`.

use glance_gate::paired_measure::{
    IDLE_CPU_CEILING_PCT, IdleCpuPair, MAX_MEMORY_DELTA_MB, MIN_PAIRED_RUNS, MIN_VISIBLE_PAIRS,
    MemoryPair, MethodDecision, PairedRun, PairedTier, evaluate_paired_study, parse_paired_jsonl,
    validate_paired_runs,
};

fn good_idle() -> Vec<IdleCpuPair> {
    (0u8..=2)
        .map(|pane_id| IdleCpuPair {
            pane_id,
            cpu_10s_pct: 0.05,
            cpu_30s_pct: 0.06,
            ceiling_pct: IDLE_CPU_CEILING_PCT,
        })
        .collect()
}

fn run(run_id: &str, tier: PairedTier) -> PairedRun {
    PairedRun {
        run_id: run_id.to_owned(),
        tier,
        commit: "a6aa04d".to_owned(),
        timestamp_utc: "2026-12-10T01:02:03Z".to_owned(),
        memory_pair: MemoryPair {
            open_6s_mb: 26.00,
            open_14s_mb: 26.05,
            close_6s_mb: 24.40,
            close_14s_mb: 24.45,
        },
        idle_cpu_pairs: good_idle(),
    }
}

/// `hidden` hidden-tier pairs plus `visible` visible-tier pairs, all agreeing.
fn agreeing_study(hidden: usize, visible: usize) -> Vec<PairedRun> {
    let mut runs = Vec::new();
    for index in 0..hidden {
        runs.push(run(&format!("hidden-{index:02}"), PairedTier::Hidden));
    }
    for index in 0..visible {
        runs.push(run(&format!("visible-{index:02}"), PairedTier::Visible));
    }
    runs
}

#[test]
fn constants_pin_the_brief_exactly() {
    assert_eq!(MIN_PAIRED_RUNS, 20);
    assert_eq!(MIN_VISIBLE_PAIRS, 3);
    assert_eq!(MAX_MEMORY_DELTA_MB, 0.10);
    // Today's Settings idle ceiling (crates/glance-app/src/main.rs target5: pct > 0.1 fails).
    assert_eq!(IDLE_CPU_CEILING_PCT, 0.1);
}

#[test]
fn twenty_agreeing_pairs_with_three_visible_are_eligible_but_still_need_user_yes() {
    let verdict = evaluate_paired_study(&agreeing_study(17, 3));
    assert_eq!(verdict.decision, MethodDecision::EligibleForProposal);
    assert!(verdict.reasons.is_empty(), "{verdict:?}");
    assert_eq!(verdict.summary.total_pairs, 20);
    assert_eq!(verdict.summary.hidden_pairs, 17);
    assert_eq!(verdict.summary.visible_pairs, 3);
    assert_eq!(verdict.summary.max_open_delta_mb, 0.05);
    assert_eq!(verdict.summary.max_close_delta_mb, 0.05);
    assert_eq!(verdict.summary.cpu_verdict_mismatches, 0);
    // Passing the study never activates anything: ADR 0006 amendment + user yes remain.
    assert!(verdict.summary.requires_user_yes_and_adr_0006);
}

#[test]
fn nineteen_pairs_keep_current() {
    let verdict = evaluate_paired_study(&agreeing_study(16, 3));
    assert_eq!(verdict.decision, MethodDecision::KeepCurrent);
    assert_eq!(verdict.summary.total_pairs, 19);
    assert!(
        verdict
            .reasons
            .iter()
            .any(|reason| reason.contains("insufficient_pairs") && reason.contains("19")),
        "{verdict:?}"
    );
}

#[test]
fn twenty_pairs_with_only_two_visible_keep_current() {
    let verdict = evaluate_paired_study(&agreeing_study(18, 2));
    assert_eq!(verdict.decision, MethodDecision::KeepCurrent);
    assert!(
        verdict
            .reasons
            .iter()
            .any(|reason| reason.contains("insufficient_visible_pairs") && reason.contains("2")),
        "{verdict:?}"
    );
}

#[test]
fn an_empty_study_keeps_current_and_still_requires_user_yes() {
    let verdict = evaluate_paired_study(&[]);
    assert_eq!(verdict.decision, MethodDecision::KeepCurrent);
    assert_eq!(verdict.summary.total_pairs, 0);
    assert!(verdict.summary.requires_user_yes_and_adr_0006);
}

#[test]
fn memory_delta_of_exactly_0_10_passes_on_realistic_readings() {
    // 26.10 - 26.00 in binary f64 is 0.10000000000000142, so a naive f64 comparison
    // would false-fail a true decimal 0.10. The judged comparison is decimal.
    let mut runs = agreeing_study(17, 3);
    runs[0].memory_pair.open_6s_mb = 26.00;
    runs[0].memory_pair.open_14s_mb = 26.10;
    runs[0].memory_pair.close_6s_mb = 24.40;
    runs[0].memory_pair.close_14s_mb = 24.50;
    let verdict = evaluate_paired_study(&runs);
    assert_eq!(
        verdict.decision,
        MethodDecision::EligibleForProposal,
        "{verdict:?}"
    );
    assert_eq!(verdict.summary.max_open_delta_mb, 0.10);
    assert_eq!(verdict.summary.max_close_delta_mb, 0.10);
}

#[test]
fn memory_delta_of_0_101_fails_and_names_the_run_and_delta() {
    let mut runs = agreeing_study(17, 3);
    runs[5].memory_pair.open_14s_mb = 26.101;
    let verdict = evaluate_paired_study(&runs);
    assert_eq!(verdict.decision, MethodDecision::KeepCurrent);
    assert!(
        verdict
            .reasons
            .iter()
            .any(|reason| reason.contains("hidden-05")
                && reason.contains("open")
                && reason.contains("0.101")),
        "{verdict:?}"
    );
}

#[test]
fn memory_delta_a_hair_over_0_10_fails_without_any_epsilon_hide() {
    // 0.1000000001 MB over the limit must fail: no tolerance band may hide it.
    let mut runs = agreeing_study(17, 3);
    runs[0].memory_pair.open_6s_mb = 26.0;
    runs[0].memory_pair.open_14s_mb = 26.1000000001;
    let verdict = evaluate_paired_study(&runs);
    assert_eq!(verdict.decision, MethodDecision::KeepCurrent, "{verdict:?}");
}

#[test]
fn close_delta_over_the_limit_fails_even_when_open_agrees() {
    let mut runs = agreeing_study(17, 3);
    runs[19].memory_pair.close_14s_mb = 24.51; // |24.40 - 24.51| = 0.11
    let verdict = evaluate_paired_study(&runs);
    assert_eq!(verdict.decision, MethodDecision::KeepCurrent);
    assert!(
        verdict
            .reasons
            .iter()
            .any(|reason| reason.contains("visible-02")
                && reason.contains("close")
                && reason.contains("0.11")),
        "{verdict:?}"
    );
}

#[test]
fn cpu_verdict_flip_on_one_pane_fails_and_names_run_and_pane() {
    let mut runs = agreeing_study(17, 3);
    runs[3].idle_cpu_pairs[1].cpu_10s_pct = 0.09; // passes 0.1
    runs[3].idle_cpu_pairs[1].cpu_30s_pct = 0.11; // fails 0.1
    let verdict = evaluate_paired_study(&runs);
    assert_eq!(verdict.decision, MethodDecision::KeepCurrent);
    assert_eq!(verdict.summary.cpu_verdict_mismatches, 1);
    assert!(
        verdict
            .reasons
            .iter()
            .any(|reason| reason.contains("cpu_verdict_mismatch")
                && reason.contains("hidden-03")
                && reason.contains("pane=1")),
        "{verdict:?}"
    );
}

#[test]
fn cpu_verdict_flip_in_the_other_direction_also_fails() {
    let mut runs = agreeing_study(17, 3);
    runs[0].idle_cpu_pairs[2].cpu_10s_pct = 0.20; // fails
    runs[0].idle_cpu_pairs[2].cpu_30s_pct = 0.05; // passes
    let verdict = evaluate_paired_study(&runs);
    assert_eq!(verdict.decision, MethodDecision::KeepCurrent);
    assert_eq!(verdict.summary.cpu_verdict_mismatches, 1);
}

#[test]
fn cpu_agreeing_to_fail_on_both_durations_is_agreement_not_a_mismatch() {
    // Agreement is about the verdict, not about passing: both over the ceiling agree.
    let mut runs = agreeing_study(17, 3);
    for pair in &mut runs[0].idle_cpu_pairs {
        pair.cpu_10s_pct = 0.20;
        pair.cpu_30s_pct = 0.30;
    }
    let verdict = evaluate_paired_study(&runs);
    assert_eq!(verdict.summary.cpu_verdict_mismatches, 0);
    assert_eq!(
        verdict.decision,
        MethodDecision::EligibleForProposal,
        "{verdict:?}"
    );
}

#[test]
fn cpu_exactly_at_the_ceiling_passes_on_both_durations() {
    let mut runs = agreeing_study(17, 3);
    for pair in &mut runs[0].idle_cpu_pairs {
        pair.cpu_10s_pct = IDLE_CPU_CEILING_PCT;
        pair.cpu_30s_pct = IDLE_CPU_CEILING_PCT;
    }
    let verdict = evaluate_paired_study(&runs);
    assert_eq!(verdict.summary.cpu_verdict_mismatches, 0);
    assert_eq!(
        verdict.decision,
        MethodDecision::EligibleForProposal,
        "{verdict:?}"
    );
}

#[test]
fn the_stored_per_pane_ceiling_is_the_one_judged() {
    let mut runs = agreeing_study(17, 3);
    runs[1].idle_cpu_pairs[0].ceiling_pct = 0.05;
    runs[1].idle_cpu_pairs[0].cpu_10s_pct = 0.04; // passes 0.05
    runs[1].idle_cpu_pairs[0].cpu_30s_pct = 0.06; // fails 0.05 though under 0.1
    let verdict = evaluate_paired_study(&runs);
    assert_eq!(verdict.decision, MethodDecision::KeepCurrent);
    assert_eq!(verdict.summary.cpu_verdict_mismatches, 1);
}

#[test]
fn duplicate_run_ids_keep_current_and_are_refused_by_validation() {
    let mut runs = agreeing_study(17, 3);
    runs[1].run_id = runs[0].run_id.clone();
    let verdict = evaluate_paired_study(&runs);
    assert_eq!(verdict.decision, MethodDecision::KeepCurrent);
    assert!(
        verdict
            .reasons
            .iter()
            .any(|reason| reason.contains("duplicate_run_id") && reason.contains("hidden-00")),
        "{verdict:?}"
    );
    assert!(validate_paired_runs(&runs).is_err());
}

#[test]
fn invalid_runs_keep_current_instead_of_passing_or_panicking() {
    let mut runs = agreeing_study(17, 3);
    runs[2].memory_pair.open_6s_mb = -1.0;
    let verdict = evaluate_paired_study(&runs);
    assert_eq!(verdict.decision, MethodDecision::KeepCurrent);
    assert!(
        verdict
            .reasons
            .iter()
            .any(|reason| reason.contains("invalid_run")),
        "{verdict:?}"
    );

    let mut runs = agreeing_study(17, 3);
    runs[2].idle_cpu_pairs[0].cpu_10s_pct = f64::NAN;
    assert!(runs[2].validate().is_err());
    assert_eq!(
        evaluate_paired_study(&runs).decision,
        MethodDecision::KeepCurrent
    );
}

#[test]
fn multiple_failures_are_all_named_deterministically() {
    let mut runs = agreeing_study(17, 2); // 19 total, 2 visible
    runs[0].memory_pair.close_14s_mb = 24.91;
    let verdict = evaluate_paired_study(&runs);
    assert_eq!(verdict.decision, MethodDecision::KeepCurrent);
    assert!(
        verdict
            .reasons
            .iter()
            .any(|r| r.contains("insufficient_pairs"))
    );
    assert!(
        verdict
            .reasons
            .iter()
            .any(|r| r.contains("insufficient_visible_pairs"))
    );
    assert!(
        verdict
            .reasons
            .iter()
            .any(|r| r.contains("memory_delta_exceeded"))
    );
}

#[test]
fn validate_requires_panes_0_1_2_each_exactly_once() {
    let mut missing = run("x", PairedTier::Hidden);
    missing.idle_cpu_pairs.retain(|pair| pair.pane_id != 2);
    assert!(missing.validate().is_err());

    let mut duplicated = run("x", PairedTier::Hidden);
    duplicated.idle_cpu_pairs[2].pane_id = 1;
    assert!(duplicated.validate().is_err());

    let mut alien = run("x", PairedTier::Hidden);
    alien.idle_cpu_pairs[2].pane_id = 3;
    assert!(alien.validate().is_err());

    let mut extra = run("x", PairedTier::Hidden);
    extra.idle_cpu_pairs.push(IdleCpuPair {
        pane_id: 0,
        cpu_10s_pct: 0.01,
        cpu_30s_pct: 0.01,
        ceiling_pct: 0.1,
    });
    assert!(extra.validate().is_err());

    assert!(run("x", PairedTier::Hidden).validate().is_ok());
}

#[test]
fn validate_refuses_negative_nan_and_infinite_numbers() {
    let mut cases: Vec<PairedRun> = Vec::new();
    let mut negative = run("x", PairedTier::Hidden);
    negative.memory_pair.close_6s_mb = -0.01;
    cases.push(negative);
    let mut nan_cpu = run("x", PairedTier::Hidden);
    nan_cpu.idle_cpu_pairs[0].cpu_30s_pct = f64::NAN;
    cases.push(nan_cpu);
    let mut infinite = run("x", PairedTier::Hidden);
    infinite.memory_pair.open_14s_mb = f64::INFINITY;
    cases.push(infinite);
    let mut negative_ceiling = run("x", PairedTier::Hidden);
    negative_ceiling.idle_cpu_pairs[1].ceiling_pct = -0.1;
    cases.push(negative_ceiling);
    let mut nan_ceiling = run("x", PairedTier::Hidden);
    nan_ceiling.idle_cpu_pairs[1].ceiling_pct = f64::NAN;
    cases.push(nan_ceiling);
    for case in &cases {
        assert!(case.validate().is_err(), "{case:?}");
    }
}

#[test]
fn validate_refuses_empty_identity_fields_and_bad_timestamps() {
    let mut no_id = run("", PairedTier::Hidden);
    assert!(no_id.validate().is_err());
    no_id.run_id = "   ".to_owned();
    assert!(no_id.validate().is_err());

    let mut no_commit = run("x", PairedTier::Hidden);
    no_commit.commit.clear();
    assert!(no_commit.validate().is_err());

    for bad in [
        "",
        "not-a-time",
        "2026-13-10T01:02:03Z",
        "2026-12-40T01:02:03Z",
        "2026-12-10T25:02:03Z",
        "2026-12-10 01:02:03Z",
        "2026-12-10T01:02:03",
    ] {
        let mut candidate = run("x", PairedTier::Hidden);
        candidate.timestamp_utc = bad.to_owned();
        assert!(
            candidate.validate().is_err(),
            "timestamp {bad:?} must be refused"
        );
    }

    for good in [
        "2026-12-10T01:02:03Z",
        "2026-12-10T01:02:03.123Z",
        "2026-12-10T08:02:03+07:00",
    ] {
        let mut candidate = run("x", PairedTier::Hidden);
        candidate.timestamp_utc = good.to_owned();
        assert!(candidate.validate().is_ok(), "timestamp {good:?} must pass");
    }
}

fn good_json(run_id: &str, tier: &str) -> String {
    format!(
        r#"{{"run_id":"{run_id}","tier":"{tier}","commit":"a6aa04d","timestamp_utc":"2026-12-10T01:02:03Z","memory_pair":{{"open_6s_mb":26.0,"open_14s_mb":26.05,"close_6s_mb":24.4,"close_14s_mb":24.45}},"idle_cpu_pairs":[{{"pane_id":0,"cpu_10s_pct":0.05,"cpu_30s_pct":0.06,"ceiling_pct":0.1}},{{"pane_id":1,"cpu_10s_pct":0.05,"cpu_30s_pct":0.06,"ceiling_pct":0.1}},{{"pane_id":2,"cpu_10s_pct":0.05,"cpu_30s_pct":0.06,"ceiling_pct":0.1}}]}}"#
    )
}

#[test]
fn jsonl_round_trips_and_parses_valid_records() {
    let text = format!(
        "{}\n{}\n",
        good_json("a", "hidden"),
        good_json("b", "visible")
    );
    let runs = parse_paired_jsonl(&text).expect("valid JSONL");
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].tier, PairedTier::Hidden);
    assert_eq!(runs[1].tier, PairedTier::Visible);
    assert_eq!(runs[0].memory_pair.open_14s_mb, 26.05);

    // Serializing a typed run produces the same field names the CLI writes.
    let serialized = serde_json::to_string(&run("a", PairedTier::Hidden)).expect("serializes");
    let reparsed = parse_paired_jsonl(&serialized).expect("round trip");
    assert_eq!(reparsed, vec![run("a", PairedTier::Hidden)]);
    assert!(serialized.contains("\"open_6s_mb\""));
    assert!(serialized.contains("\"cpu_10s_pct\""));
    assert!(serialized.contains("\"tier\":\"hidden\""));

    assert_eq!(
        parse_paired_jsonl("").expect("empty document parses"),
        Vec::<PairedRun>::new()
    );
}

#[test]
fn jsonl_refuses_unknown_missing_and_wrong_typed_fields() {
    let good = good_json("a", "hidden");
    for mutated in [
        good.replace("\"commit\"", "\"commit_sha\""), // unknown + missing commit
        good.replace(",\"ceiling_pct\":0.1", ""),     // missing ceiling in every pane
        good.replace("\"open_6s_mb\":26.0", "\"open_6s_mb\":\"26.0\""), // string number
        good.replace("\"pane_id\":1", "\"pane_id\":1.0"), // float pane id
        good.replace("\"pane_id\":1", "\"pane_id\":-1"), // negative pane id
        good.replace("\"pane_id\":1", "\"pane_id\":\"1\""), // string pane id
        good.replace("\"cpu_10s_pct\":0.05", "\"cpu_10s_pct\":true"), // bool number
    ] {
        assert!(
            parse_paired_jsonl(&mutated).is_err(),
            "must refuse: {mutated}"
        );
    }

    // Unknown fields at every level.
    let unknown_top = good.replace("\"commit\":", "\"extra\":1,\"commit\":");
    assert!(parse_paired_jsonl(&unknown_top).is_err(), "{unknown_top}");
    let unknown_memory = good.replace("\"open_6s_mb\"", "\"open_6s_gb\":0,\"open_6s_mb\"");
    assert!(parse_paired_jsonl(&unknown_memory).is_err());
    let unknown_idle = good.replace("\"pane_id\":0", "\"pane_id\":0,\"extra\":1");
    assert!(parse_paired_jsonl(&unknown_idle).is_err());
}

#[test]
fn jsonl_refuses_bad_tier_non_finite_and_out_of_range_values() {
    for bad in [
        good_json("a", "visble"),
        good_json("a", "Visible"),
        good_json("a", ""),
        good_json("a", "hidden").replace("\"tier\":\"hidden\"", "\"tier\":1"),
        good_json("a", "hidden").replace("\"open_6s_mb\":26.0", "\"open_6s_mb\":NaN"),
        good_json("a", "hidden").replace("\"open_6s_mb\":26.0", "\"open_6s_mb\":Infinity"),
        good_json("a", "hidden").replace("\"open_6s_mb\":26.0", "\"open_6s_mb\":1e999"),
        good_json("a", "hidden").replace("\"open_6s_mb\":26.0", "\"open_6s_mb\":-26.0"),
        good_json("a", "hidden").replace("\"cpu_30s_pct\":0.06", "\"cpu_30s_pct\":-0.06"),
        good_json("a", "hidden").replace("\"ceiling_pct\":0.1", "\"ceiling_pct\":-0.1"),
        good_json("a", "hidden").replace("\"pane_id\":2", "\"pane_id\":7"),
    ] {
        assert!(parse_paired_jsonl(&bad).is_err(), "must refuse: {bad}");
    }
}

#[test]
fn jsonl_refuses_duplicate_run_ids_malformed_lines_and_blank_lines() {
    let duplicate = format!(
        "{}\n{}\n",
        good_json("a", "hidden"),
        good_json("a", "visible")
    );
    assert!(parse_paired_jsonl(&duplicate).is_err());

    let malformed = format!("{}\nnot json\n", good_json("a", "hidden"));
    let error = parse_paired_jsonl(&malformed).expect_err("malformed line must be refused");
    assert!(error.reason().contains("line 2"), "{error}");

    let blank = format!(
        "{}\n\n{}\n",
        good_json("a", "hidden"),
        good_json("b", "hidden")
    );
    assert!(parse_paired_jsonl(&blank).is_err());
}

#[test]
fn tier_labels_are_exact_lowercase() {
    assert_eq!(PairedTier::Hidden.as_str(), "hidden");
    assert_eq!(PairedTier::Visible.as_str(), "visible");
    assert_eq!(PairedTier::parse("hidden"), Some(PairedTier::Hidden));
    assert_eq!(PairedTier::parse("visible"), Some(PairedTier::Visible));
    assert_eq!(PairedTier::parse("Visible"), None);
    assert_eq!(PairedTier::parse(""), None);
}
