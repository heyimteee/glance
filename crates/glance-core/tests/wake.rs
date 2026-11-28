use glance_core::machine::NotchPhase;
use glance_core::wake::{WAKE_TRACE_CAPACITY, WakeSample, WakeStage, WakeTrace};

fn approx_opt(actual: Option<f64>, expected: f64) {
    let actual = actual.expect("latency");
    assert!(
        (actual - expected).abs() < 1e-9,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn a_wake_records_the_six_stages_in_order_and_derives_latencies() {
    let mut trace = WakeTrace::default();
    trace.begin(NotchPhase::DeepDormant, 10.0);
    trace.mark(WakeStage::Prewarm, 10.012);
    trace.mark(WakeStage::Surface, 10.083);
    trace.mark(WakeStage::FirstFrame, 10.108);
    trace.mark(WakeStage::Content, 10.109);
    trace.mark(WakeStage::Settled, 10.468);

    let sample = trace.latest().copied().expect("one wake");
    assert_eq!(sample.origin, NotchPhase::DeepDormant);
    assert!(sample.is_complete());
    approx_opt(sample.enter_to_surface_secs(), 0.083);
    approx_opt(sample.enter_to_first_frame_secs(), 0.108);
    approx_opt(sample.enter_to_content_secs(), 0.109);
    approx_opt(sample.enter_to_settled_secs(), 0.468);
    let lead = sample.prewarm_lead_secs().expect("prewarm lead");
    assert!((lead - 0.096).abs() < 1e-9);

    let line = sample.diagnostics_line();
    assert!(line.starts_with("GLANCE_WAKE_TRACE origin=deep_dormant"));
    assert!(line.contains("prewarm=10.012"));
    assert!(line.contains("surface=10.083"));
    assert!(line.contains("first_frame=10.108"));
    assert!(line.contains("content=10.109"));
    assert!(line.contains("settled=10.468"));
}

#[test]
fn stages_are_monotonic_first_wins_and_an_in_flight_wake_is_not_replaced() {
    let mut trace = WakeTrace::default();
    assert!(trace.begin_if_idle(NotchPhase::WarmDormant, 1.0));
    assert!(
        !trace.begin_if_idle(NotchPhase::DeepDormant, 1.1),
        "a pending wake keeps its sample"
    );
    assert!(trace.is_pending());

    assert!(trace.mark(WakeStage::FirstFrame, 1.2));
    assert!(
        !trace.mark(WakeStage::FirstFrame, 1.3),
        "a stage keeps its first timestamp"
    );
    approx_opt(
        trace
            .latest()
            .and_then(WakeSample::enter_to_first_frame_secs),
        0.2,
    );

    assert!(trace.cancel_if_pending(1.25));
    assert!(!trace.is_pending());
    assert!(trace.latest().is_some_and(WakeSample::is_complete));
}

#[test]
fn the_trace_is_a_bounded_fixed_ring_with_no_unbounded_growth() {
    let mut trace = WakeTrace::default();
    for i in 0..(WAKE_TRACE_CAPACITY as u32 + 7) {
        trace.begin(NotchPhase::DeepDormant, f64::from(i));
        trace.mark(WakeStage::FirstFrame, f64::from(i) + 0.1);
        trace.mark(WakeStage::Content, f64::from(i) + 0.1);
        trace.mark(WakeStage::Settled, f64::from(i) + 0.4);
    }

    assert_eq!(trace.samples().len(), WAKE_TRACE_CAPACITY);
    assert_eq!(trace.samples().len(), trace.capacity());
    let newest = trace.latest().copied().expect("newest");
    assert_eq!(newest.entered_at, f64::from(WAKE_TRACE_CAPACITY as u32 + 6));
    let oldest = trace.samples().next().copied().expect("oldest retained");
    assert_eq!(oldest.entered_at, 7.0);
}

#[test]
fn a_cancelled_or_incomplete_wake_has_no_settled_diagnostics() {
    let mut trace = WakeTrace::default();
    trace.begin(NotchPhase::DeepDormant, 5.0);
    trace.mark(WakeStage::Prewarm, 5.01);
    assert!(trace.settled_diagnostics().is_none());

    trace.cancel_if_pending(5.09);
    let sample = trace.latest().copied().expect("cancelled sample");
    assert!(sample.is_complete());
    assert_eq!(sample.cancelled_at, Some(5.09));
    assert_eq!(sample.enter_to_content_secs(), None);
    assert!(trace.settled_diagnostics().is_none());
    assert!(sample.diagnostics_line().contains("cancelled=5.090"));
}

#[test]
fn a_settled_wake_exposes_one_log_line_without_a_pending_wake() {
    let mut trace = WakeTrace::default();
    trace.begin(NotchPhase::CompactPill, 2.0);
    trace.mark(WakeStage::FirstFrame, 2.02);
    trace.mark(WakeStage::Content, 2.02);
    trace.mark(WakeStage::Settled, 2.38);
    let line = trace.settled_diagnostics().expect("settled line");
    assert!(line.contains("origin=compact_pill"));
    assert!(line.contains("prewarm=none"));
}
