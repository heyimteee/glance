//! Dev-only `ui-foundation-proto` measurement runner (#131/#132).
//!
//! Drives the pure declarative Settings views through one native backend without touching the
//! shipped `glance-app` crate. On Linux it uses the deterministic `RecordingBackend`; on macOS
//! it uses the real `AppKitBackend` off-screen with zero application activation, focus theft or
//! Metal/CAMetalLayer work.

use std::time::Instant;

use glance_core::platform::SettingsTab;
use glance_core::settings::SettingsModel;
use glance_core::ui::{
    LiveBindingKey, LiveValue, Reconciler, UiTree, ViewKind, check_invariants, general_setting_ids,
    media_setting_ids, memory_setting_ids, settings_window_view,
};
use glance_design::geometry::Size;
use glance_design::motion::MotionContext;
use glance_ui_native::backend::UiBackend;
use glance_ui_native::recording::RecordingBackend;
use glance_ui_native::runtime::SurfaceSession;
use serde::Serialize;

#[cfg(target_os = "macos")]
use glance_ui_native::macos::AppKitBackend;

const PROTO_VIEWPORT: Size = Size::new(720.0, 620.0);
const PROTO_CYCLES: usize = 10;
const PROTO_LIVE_TICKS: usize = 100;

/// Structured JSON report emitted by the prototype measurement runner.
#[derive(Clone, Debug, Serialize)]
pub struct UiFoundationProtoReport {
    pub ok: bool,
    pub backend: String,
    pub cycles: usize,
    pub page_switches: usize,
    pub commits: u64,
    pub invariant_violations: usize,
    pub handle_violations: usize,
    pub orphan_handles: usize,
    pub initial_mount_ms: f64,
    pub first_switch_ms: f64,
    pub timed_cycles_ms: Vec<f64>,
    pub max_cycle_ms: f64,
    pub mean_cycle_ms: f64,
    pub live_binding_leaves: usize,
    pub live_updates: usize,
    pub live_updates_applied: usize,
    pub live_extra_commits: u64,
    pub live_diffs: usize,
    pub teardown_handles: usize,
    pub teardown_live_handles: usize,
}

#[derive(Default)]
struct ProtoMetrics {
    page_switches: usize,
    invariant_violations: usize,
    handle_violations: usize,
    orphan_handles: usize,
}

fn expected_settings(tab: SettingsTab) -> Vec<glance_core::settings_registry::SettingId> {
    match tab {
        SettingsTab::General => general_setting_ids(),
        SettingsTab::MediaAndCalendar => media_setting_ids(),
        SettingsTab::MemoryAndPerformance => memory_setting_ids(),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_page<B: UiBackend>(
    session: &mut SurfaceSession<B>,
    model: &SettingsModel,
    motion: &MotionContext,
    tab: SettingsTab,
    revision: &mut u64,
    orphan_count: fn(&B, &UiTree) -> usize,
    metrics: &mut ProtoMetrics,
) -> Result<(), String> {
    *revision = revision.wrapping_add(1);
    let expected = expected_settings(tab);
    let view = settings_window_view(tab, model, motion);
    let report = session.render(*revision, PROTO_VIEWPORT, view, motion, Some(&expected));
    if let Some(error) = &report.backend_error {
        return Err(format!(
            "backend error while rendering {tab:?}: {}",
            error.message()
        ));
    }
    let tree = session
        .last_tree()
        .cloned()
        .ok_or_else(|| format!("render of {tab:?} did not store a laid-out tree"))?;
    let invariants = check_invariants(&tree, motion, Some(&expected));
    let handles = session.backend().verify_handles(&tree);
    let orphans = orphan_count(session.backend(), &tree);
    metrics.page_switches += 1;
    metrics.invariant_violations += invariants.len();
    metrics.handle_violations += handles.len();
    metrics.orphan_handles += orphans;
    Ok(())
}

fn live_tick_value(initial: &LiveValue, tick: usize) -> LiveValue {
    match initial {
        LiveValue::Text(_) => LiveValue::Text(format!("{:.1} MB", 18.0 + tick as f32 * 0.25)),
        LiveValue::Progress(_) => {
            LiveValue::Progress((tick % PROTO_LIVE_TICKS) as f32 / PROTO_LIVE_TICKS as f32)
        }
        LiveValue::SynthBars(_) => {
            let phase = tick as f32 * 0.05;
            LiveValue::SynthBars([
                (0.5 + 0.4 * phase.sin()).clamp(0.0, 1.0),
                (0.5 + 0.3 * phase.cos()).clamp(0.0, 1.0),
                (0.4 + 0.2 * (phase * 0.7).sin()).clamp(0.0, 1.0),
            ])
        }
    }
}

fn recording_orphans(backend: &RecordingBackend, tree: &UiTree) -> usize {
    backend.orphan_keys(tree).len()
}

fn run_with_backend<B: UiBackend>(
    backend: B,
    backend_name: &'static str,
    orphan_count: fn(&B, &UiTree) -> usize,
) -> Result<UiFoundationProtoReport, String> {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let mut session = SurfaceSession::new(backend);
    let mut revision = 0u64;
    let mut metrics = ProtoMetrics::default();

    // Warm-up: initial General mount, then one full General -> Media -> Memory -> General pass.
    let mount_started = Instant::now();
    render_page(
        &mut session,
        &model,
        &motion,
        SettingsTab::General,
        &mut revision,
        orphan_count,
        &mut metrics,
    )?;
    let initial_mount_ms = mount_started.elapsed().as_secs_f64() * 1000.0;
    let switch_started = Instant::now();
    render_page(
        &mut session,
        &model,
        &motion,
        SettingsTab::MediaAndCalendar,
        &mut revision,
        orphan_count,
        &mut metrics,
    )?;
    let first_switch_ms = switch_started.elapsed().as_secs_f64() * 1000.0;
    for tab in [SettingsTab::MemoryAndPerformance, SettingsTab::General] {
        render_page(
            &mut session,
            &model,
            &motion,
            tab,
            &mut revision,
            orphan_count,
            &mut metrics,
        )?;
    }

    // Ten timed cycles starting from the General page:
    // General -> Media/Calendar -> Memory -> General.
    let mut timed_cycles_ms = Vec::with_capacity(PROTO_CYCLES);
    for _ in 0..PROTO_CYCLES {
        let cycle_started = Instant::now();
        for tab in [
            SettingsTab::MediaAndCalendar,
            SettingsTab::MemoryAndPerformance,
            SettingsTab::General,
        ] {
            render_page(
                &mut session,
                &model,
                &motion,
                tab,
                &mut revision,
                orphan_count,
                &mut metrics,
            )?;
        }
        timed_cycles_ms.push(cycle_started.elapsed().as_secs_f64() * 1000.0);
    }

    // Switch to Memory and push 100 LiveBinding value updates; none may commit or diff.
    render_page(
        &mut session,
        &model,
        &motion,
        SettingsTab::MemoryAndPerformance,
        &mut revision,
        orphan_count,
        &mut metrics,
    )?;
    let commits_before_ticks = session.commit_count();
    let tree_before = session
        .last_tree()
        .cloned()
        .ok_or_else(|| String::from("memory page did not store a laid-out tree"))?;
    let live_nodes: Vec<(LiveBindingKey, LiveValue)> = tree_before
        .nodes
        .iter()
        .filter_map(|node| match &node.kind {
            ViewKind::LiveLeaf { binding, initial } => Some((binding.clone(), initial.clone())),
            _ => None,
        })
        .collect();
    if live_nodes.is_empty() {
        return Err(String::from("memory page has no LiveBinding leaves"));
    }
    let mut live_updates_applied = 0usize;
    for tick in 0..PROTO_LIVE_TICKS {
        let (binding, initial) = &live_nodes[tick % live_nodes.len()];
        if session.push_live(binding, live_tick_value(initial, tick)) {
            live_updates_applied += 1;
        }
    }
    let live_updates = session.live_update_count() as usize;
    let live_extra_commits = session.commit_count().saturating_sub(commits_before_ticks);
    let tree_after = session
        .last_tree()
        .cloned()
        .ok_or_else(|| String::from("memory page tree missing after live ticks"))?;
    let live_diffs = Reconciler::diff(Some(&tree_before), &tree_after, &motion).len();
    let commits = session.commit_count();

    session.teardown();
    let teardown_handles = session.handle_count();
    let teardown_live_handles = session.live_handle_count();
    let max_cycle_ms = timed_cycles_ms.iter().copied().fold(0.0_f64, f64::max);
    let mean_cycle_ms = if timed_cycles_ms.is_empty() {
        0.0
    } else {
        timed_cycles_ms.iter().sum::<f64>() / timed_cycles_ms.len() as f64
    };
    let ok = metrics.invariant_violations == 0
        && metrics.handle_violations == 0
        && metrics.orphan_handles == 0
        && live_updates_applied == PROTO_LIVE_TICKS
        && live_updates == PROTO_LIVE_TICKS
        && live_extra_commits == 0
        && live_diffs == 0
        && teardown_handles == 0
        && teardown_live_handles == 0;

    Ok(UiFoundationProtoReport {
        ok,
        backend: backend_name.to_owned(),
        cycles: PROTO_CYCLES,
        page_switches: metrics.page_switches,
        commits,
        invariant_violations: metrics.invariant_violations,
        handle_violations: metrics.handle_violations,
        orphan_handles: metrics.orphan_handles,
        initial_mount_ms,
        first_switch_ms,
        timed_cycles_ms,
        max_cycle_ms,
        mean_cycle_ms,
        live_binding_leaves: live_nodes.len(),
        live_updates,
        live_updates_applied,
        live_extra_commits,
        live_diffs,
        teardown_handles,
        teardown_live_handles,
    })
}

#[cfg(target_os = "macos")]
fn appkit_orphans(_backend: &AppKitBackend, _tree: &UiTree) -> usize {
    0
}

fn run_recording() -> Result<UiFoundationProtoReport, String> {
    run_with_backend(RecordingBackend::new(), "recording", recording_orphans)
}

#[cfg(target_os = "macos")]
fn run_appkit() -> Result<UiFoundationProtoReport, String> {
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return Err(String::from(
            "appkit ui-foundation-proto requires the main thread",
        ));
    };
    run_with_backend(AppKitBackend::new(mtm), "appkit", appkit_orphans)
}

/// Runs the portable UI foundation prototype against the requested backend mode.
///
/// `auto` selects `RecordingBackend` on Linux and `AppKitBackend` on macOS. `recording` is
/// always available; `appkit` is macOS-only. No window is activated or keyed.
pub fn run_ui_foundation_proto(backend_mode: &str) -> Result<UiFoundationProtoReport, String> {
    match backend_mode {
        "" | "auto" => {
            #[cfg(target_os = "macos")]
            {
                run_appkit()
            }
            #[cfg(not(target_os = "macos"))]
            {
                run_recording()
            }
        }
        "recording" => run_recording(),
        "appkit" => {
            #[cfg(target_os = "macos")]
            {
                run_appkit()
            }
            #[cfg(not(target_os = "macos"))]
            {
                Err(String::from(
                    "appkit backend is unavailable on this platform",
                ))
            }
        }
        other => Err(format!("unknown ui-foundation-proto backend mode: {other}")),
    }
}
