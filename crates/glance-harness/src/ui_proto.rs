//! Dev-only `ui-foundation-proto` measurement runner (#131/#132).
//!
//! Drives the pure declarative Settings views through one native backend without touching the
//! shipped `glance-app` crate. On Linux it uses the deterministic `RecordingBackend`; on macOS
//! it uses the real `AppKitBackend` off-screen with zero application activation, focus theft or
//! Metal/CAMetalLayer work.

use std::time::Instant;

use glance_core::config::{AppConfig, CompactPillLayout};
use glance_core::display::NotchGeometry;
use glance_core::machine::{NotchMachine, NotchPhase, NotchTab};
use glance_core::media::{MediaProvider, MediaTrack, PlaybackState, RepeatMode};
use glance_core::platform::SettingsTab;
use glance_core::settings::SettingsModel;
use glance_core::shelf::ShelfEntry;
use glance_core::ui::{
    LiveBindingKey, LiveValue, NotchViewInput, Reconciler, UiTree, ViewKind, check_invariants,
    general_setting_ids, media_setting_ids, memory_setting_ids, settings_tree_geometry,
};
use glance_design::geometry::{Point, Size};
use glance_design::motion::MotionContext;
use glance_ui_native::backend::UiBackend;
use glance_ui_native::notch_host::NativeNotchHost;
use glance_ui_native::recording::RecordingBackend;
use glance_ui_native::settings_host::NativeSettingsHost;
use serde::Serialize;

#[cfg(target_os = "macos")]
use glance_ui_native::macos::{AppKitBackend, LayerBackend};

const PROTO_VIEWPORT: Size = Size::new(720.0, 620.0);
const PROTO_CYCLES: usize = 10;
const PROTO_LIVE_TICKS: usize = 100;
const NOTCH_PROTO_CYCLES: usize = 10;
const NOTCH_PROTO_LIVE_TICKS: usize = 300;
const NOTCH_GEOMETRY: NotchGeometry = NotchGeometry::macbook_pro_default();

/// Structured JSON report emitted by the prototype measurement runner.
#[derive(Clone, Debug, Serialize)]
pub struct UiFoundationProtoReport {
    pub ok: bool,
    pub backend: String,
    pub cycles: usize,
    pub page_switches: usize,
    pub commits: u64,
    pub invariant_violations: usize,
    pub completeness_violations: usize,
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
    pub resize_checks: usize,
    pub appearance_checks: usize,
    pub first_frame_checks: usize,
    pub general_fits_without_scrolling: bool,
    pub two_column_at_1142: bool,
    pub teardown_handles: usize,
    pub teardown_live_handles: usize,
}

#[derive(Default)]
struct ProtoMetrics {
    page_switches: usize,
    invariant_violations: usize,
    completeness_violations: usize,
    handle_violations: usize,
    orphan_handles: usize,
    resize_checks: usize,
    appearance_checks: usize,
    first_frame_checks: usize,
    general_fits_without_scrolling: bool,
    two_column_at_1142: bool,
}

fn expected_settings(tab: SettingsTab) -> Vec<glance_core::settings_registry::SettingId> {
    match tab {
        SettingsTab::General => general_setting_ids(),
        SettingsTab::MediaAndCalendar => media_setting_ids(),
        SettingsTab::MemoryAndPerformance => memory_setting_ids(),
    }
}

fn inspect_settings_host<B: UiBackend>(
    host: &NativeSettingsHost<B>,
    model: &SettingsModel,
    motion: &MotionContext,
    orphan_count: fn(&B, &UiTree) -> usize,
    metrics: &mut ProtoMetrics,
) -> Result<(), String> {
    let tab = host.active_tab();
    let tree = host
        .last_tree()
        .ok_or_else(|| format!("host for {tab:?} did not store a laid-out tree"))?;
    let expected = expected_settings(tab);
    let invariants = check_invariants(tree, motion, Some(&expected));
    let handles = host.backend().verify_handles(tree);
    let orphans = orphan_count(host.backend(), tree);
    metrics.invariant_violations += invariants.len();
    metrics.handle_violations += handles.len();
    metrics.orphan_handles += orphans;
    let geometry = settings_tree_geometry(tree, false)
        .ok_or_else(|| format!("{tab:?} window tree has no page geometry"))?;
    if geometry.active != tab {
        return Err(format!(
            "geometry active tab {:?} does not match host tab {tab:?}",
            geometry.active
        ));
    }
    let verdict = glance_core::settings_geometry::check(&geometry);
    metrics.completeness_violations += verdict.violations.len();
    let _ = model;
    Ok(())
}

fn switch_page<B: UiBackend>(
    host: &mut NativeSettingsHost<B>,
    model: &SettingsModel,
    motion: &MotionContext,
    tab: SettingsTab,
    orphan_count: fn(&B, &UiTree) -> usize,
    metrics: &mut ProtoMetrics,
) -> Result<(), String> {
    let report = host.select(tab, model, motion);
    if let Some(error) = &report.backend_error {
        return Err(format!(
            "backend error while rendering {tab:?}: {}",
            error.message()
        ));
    }
    metrics.page_switches += 1;
    inspect_settings_host(host, model, motion, orphan_count, metrics)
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
    let mut metrics = ProtoMetrics::default();

    // Warm-up: initial General mount, then one full General -> Media -> Memory -> General pass.
    let mount_started = Instant::now();
    let mut host = NativeSettingsHost::build(backend, PROTO_VIEWPORT, &model, &motion);
    let initial_mount_ms = mount_started.elapsed().as_secs_f64() * 1000.0;
    metrics.page_switches += 1;
    inspect_settings_host(&host, &model, &motion, orphan_count, &mut metrics)?;

    let switch_started = Instant::now();
    let report = host.select(SettingsTab::MediaAndCalendar, &model, &motion);
    if let Some(error) = &report.backend_error {
        return Err(format!(
            "backend error on the first Media switch: {}",
            error.message()
        ));
    }
    let first_switch_ms = switch_started.elapsed().as_secs_f64() * 1000.0;
    metrics.page_switches += 1;
    inspect_settings_host(&host, &model, &motion, orphan_count, &mut metrics)?;
    for tab in [SettingsTab::MemoryAndPerformance, SettingsTab::General] {
        switch_page(&mut host, &model, &motion, tab, orphan_count, &mut metrics)?;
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
            switch_page(&mut host, &model, &motion, tab, orphan_count, &mut metrics)?;
        }
        timed_cycles_ms.push(cycle_started.elapsed().as_secs_f64() * 1000.0);
    }

    // Layout lifecycle: minimum size, wide two-column breakpoint, appearance change and the
    // first-frame check all relayout through Taffy and re-run invariants + completeness.
    let report = host.resize(Size::new(720.0, 500.0), &model, &motion);
    if let Some(error) = &report.backend_error {
        return Err(format!(
            "backend error on 720x500 resize: {}",
            error.message()
        ));
    }
    metrics.resize_checks += 1;
    inspect_settings_host(&host, &model, &motion, orphan_count, &mut metrics)?;

    let report = host.resize(Size::new(1142.0, 620.0), &model, &motion);
    if let Some(error) = &report.backend_error {
        return Err(format!(
            "backend error on 1142x620 resize: {}",
            error.message()
        ));
    }
    metrics.resize_checks += 1;
    inspect_settings_host(&host, &model, &motion, orphan_count, &mut metrics)?;
    if let Some(tree) = host.last_tree() {
        let geometry = settings_tree_geometry(tree, false)
            .ok_or_else(|| String::from("wide geometry missing"))?;
        let page = geometry
            .pages
            .iter()
            .find(|page| page.tab == SettingsTab::General)
            .ok_or_else(|| String::from("wide General page missing"))?;
        let cols: Vec<f32> = page
            .rows
            .iter()
            .filter(|row| row.id != "settings-general-root-header")
            .map(|row| row.frame.x)
            .collect();
        let min_x = cols.iter().copied().fold(f32::INFINITY, f32::min);
        let max_x = cols.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        metrics.two_column_at_1142 = !cols.is_empty() && max_x - min_x > 200.0;
    }

    let report = host.resize(PROTO_VIEWPORT, &model, &motion);
    if let Some(error) = &report.backend_error {
        return Err(format!(
            "backend error restoring 720x620: {}",
            error.message()
        ));
    }
    metrics.resize_checks += 1;
    inspect_settings_host(&host, &model, &motion, orphan_count, &mut metrics)?;
    if let Some(tree) = host.last_tree() {
        let geometry = settings_tree_geometry(tree, false)
            .ok_or_else(|| String::from("default geometry missing"))?;
        let page = geometry
            .pages
            .iter()
            .find(|page| page.tab == SettingsTab::General)
            .ok_or_else(|| String::from("default General page missing"))?;
        metrics.general_fits_without_scrolling = page.document.height <= page.clip_height + 0.5;
    }

    let report = host.appearance_changed(&model, &motion);
    if let Some(error) = &report.backend_error {
        return Err(format!(
            "backend error on appearance change: {}",
            error.message()
        ));
    }
    metrics.appearance_checks += 1;
    inspect_settings_host(&host, &model, &motion, orphan_count, &mut metrics)?;

    let report = host.first_frame(&model, &motion);
    if let Some(error) = &report.backend_error {
        return Err(format!("backend error on first frame: {}", error.message()));
    }
    metrics.first_frame_checks += 1;
    inspect_settings_host(&host, &model, &motion, orphan_count, &mut metrics)?;

    // Switch to Memory and push 100 LiveBinding value updates; none may commit or diff.
    switch_page(
        &mut host,
        &model,
        &motion,
        SettingsTab::MemoryAndPerformance,
        orphan_count,
        &mut metrics,
    )?;
    let commits_before_ticks = host.commit_count();
    let tree_before = host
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
        if host.push_live_value(binding, live_tick_value(initial, tick)) {
            live_updates_applied += 1;
        }
    }
    let live_updates = host.live_update_count() as usize;
    let live_extra_commits = host.commit_count().saturating_sub(commits_before_ticks);
    let tree_after = host
        .last_tree()
        .cloned()
        .ok_or_else(|| String::from("memory page tree missing after live ticks"))?;
    let live_diffs = Reconciler::diff(Some(&tree_before), &tree_after, &motion).len();
    inspect_settings_host(&host, &model, &motion, orphan_count, &mut metrics)?;
    let commits = host.commit_count();

    let (teardown_handles, teardown_live_handles) = host.teardown();
    let max_cycle_ms = timed_cycles_ms.iter().copied().fold(0.0_f64, f64::max);
    let mean_cycle_ms = if timed_cycles_ms.is_empty() {
        0.0
    } else {
        timed_cycles_ms.iter().sum::<f64>() / timed_cycles_ms.len() as f64
    };
    let ok = metrics.invariant_violations == 0
        && metrics.completeness_violations == 0
        && metrics.handle_violations == 0
        && metrics.orphan_handles == 0
        && metrics.resize_checks == 3
        && metrics.appearance_checks == 1
        && metrics.first_frame_checks == 1
        && metrics.general_fits_without_scrolling
        && metrics.two_column_at_1142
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
        completeness_violations: metrics.completeness_violations,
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
        resize_checks: metrics.resize_checks,
        appearance_checks: metrics.appearance_checks,
        first_frame_checks: metrics.first_frame_checks,
        general_fits_without_scrolling: metrics.general_fits_without_scrolling,
        two_column_at_1142: metrics.two_column_at_1142,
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

/// Structured JSON report emitted by the native Notch layer prototype runner.
#[derive(Clone, Debug, Serialize)]
pub struct NotchLayerProtoReport {
    pub ok: bool,
    pub backend: String,
    pub cycles: usize,
    pub phase_switches: usize,
    pub commits: u64,
    pub invariant_violations: usize,
    pub handle_violations: usize,
    pub orphan_handles: usize,
    pub initial_mount_ms: f64,
    pub timed_cycles_ms: Vec<f64>,
    pub max_cycle_ms: f64,
    pub mean_cycle_ms: f64,
    pub live_binding_leaves: usize,
    pub live_updates: usize,
    pub live_updates_applied: usize,
    pub live_extra_commits: u64,
    pub live_diffs: usize,
    pub shoulder_click_through: bool,
    pub teardown_handles: usize,
    pub teardown_live_handles: usize,
}

#[derive(Clone, Copy, Debug)]
struct NotchPhaseSpec {
    phase: NotchPhase,
    tab: NotchTab,
    layout: CompactPillLayout,
}

const NOTCH_PHASE_CYCLE: [NotchPhaseSpec; 7] = [
    NotchPhaseSpec {
        phase: NotchPhase::WarmDormant,
        tab: NotchTab::Home,
        layout: CompactPillLayout::Full,
    },
    NotchPhaseSpec {
        phase: NotchPhase::CompactPill,
        tab: NotchTab::Home,
        layout: CompactPillLayout::Full,
    },
    NotchPhaseSpec {
        phase: NotchPhase::CompactPill,
        tab: NotchTab::Home,
        layout: CompactPillLayout::Minimal,
    },
    NotchPhaseSpec {
        phase: NotchPhase::ExpandedNotch,
        tab: NotchTab::Home,
        layout: CompactPillLayout::Full,
    },
    NotchPhaseSpec {
        phase: NotchPhase::ExpandedNotch,
        tab: NotchTab::Shelf,
        layout: CompactPillLayout::Full,
    },
    NotchPhaseSpec {
        phase: NotchPhase::CompactPill,
        tab: NotchTab::Home,
        layout: CompactPillLayout::Full,
    },
    NotchPhaseSpec {
        phase: NotchPhase::WarmDormant,
        tab: NotchTab::Home,
        layout: CompactPillLayout::Full,
    },
];

#[derive(Default)]
struct NotchProtoMetrics {
    phase_switches: usize,
    invariant_violations: usize,
    handle_violations: usize,
    orphan_handles: usize,
}

fn notch_media_track() -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::AppleMusic,
        source_bundle_id: Some("com.apple.Music".into()),
        source_label: "Apple Music".into(),
        track_id: "notch-proto-track".into(),
        title: "Proto Calm".into(),
        artist: "Layer Proto".into(),
        album: "Native".into(),
        duration_secs: 210.0,
        position_secs: 42.0,
        position_timestamp_secs: 0.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle: Some(true),
        repeat: Some(RepeatMode::One),
        artwork_key: Some("artwork:notch-proto".into()),
    }
}

fn notch_machine(spec: NotchPhaseSpec, shelf: &[ShelfEntry]) -> NotchMachine {
    let config = AppConfig {
        compact_pill_layout: spec.layout,
        ..AppConfig::default()
    };
    let mut machine = NotchMachine::from_app_config(config, NOTCH_GEOMETRY);
    machine.set_phase_for_scene(spec.phase);
    machine.set_active_tab(spec.tab);
    machine.set_media_for_scene(Some(notch_media_track()), None, 0.0);
    machine
        .shelf_mut()
        .set_for_scene(shelf.to_vec(), Vec::new());
    machine
}

fn inspect_notch_state<B: UiBackend>(
    host: &NativeNotchHost<B>,
    motion: &MotionContext,
    orphan_count: fn(&B, &UiTree) -> usize,
    metrics: &mut NotchProtoMetrics,
) -> Result<(), String> {
    let tree = host
        .last_tree()
        .ok_or_else(|| String::from("notch host did not store a laid-out tree"))?;
    let invariants = check_invariants(tree, motion, None);
    let handles = host.backend().verify_handles(tree);
    let orphans = orphan_count(host.backend(), tree);
    metrics.invariant_violations += invariants.len();
    metrics.handle_violations += handles.len();
    metrics.orphan_handles += orphans;
    Ok(())
}

fn notch_shoulders_click_through<B: UiBackend>(host: &NativeNotchHost<B>) -> bool {
    let Some(tree) = host.last_tree() else {
        return false;
    };
    let Some(root) = tree.root() else {
        return false;
    };
    let left = Point::new(root.rect.x + 1.0, root.rect.y + 1.0);
    let right = Point::new(root.rect.x + root.rect.width - 1.0, root.rect.y + 1.0);
    let center = Point::new(root.rect.x + root.rect.width * 0.5, root.rect.y + 2.0);
    host.hit_test(left).is_none()
        && host.hit_test(right).is_none()
        && host.hit_test(center).is_some_and(|key| key == &root.key)
}

fn recording_notch_orphans(backend: &RecordingBackend, tree: &UiTree) -> usize {
    backend.orphan_keys(tree).len()
}

fn run_notch_layer_with_backend<B: UiBackend>(
    backend: B,
    backend_name: &'static str,
    orphan_count: fn(&B, &UiTree) -> usize,
) -> Result<NotchLayerProtoReport, String> {
    let motion = MotionContext::new(false);
    let shelf = vec![
        ShelfEntry::from_path("/tmp/glance-notch-proto-shelf.txt"),
        ShelfEntry::text("Proto shelf note")
            .ok_or_else(|| String::from("invalid fixture shelf text"))?,
    ];
    let first_spec = NOTCH_PHASE_CYCLE[0];
    let first_machine = notch_machine(first_spec, &shelf);
    let first_input = NotchViewInput::from_machine(&first_machine);
    let mount_started = Instant::now();
    let mut host = NativeNotchHost::build(backend, &first_input, &motion);
    let initial_mount_ms = mount_started.elapsed().as_secs_f64() * 1000.0;
    let mut metrics = NotchProtoMetrics::default();
    metrics.phase_switches += 1;
    inspect_notch_state(&host, &motion, orphan_count, &mut metrics)?;

    let mut revision = 0u64;
    let mut timed_cycles_ms = Vec::with_capacity(NOTCH_PROTO_CYCLES);
    let mut shoulder_checks = 0usize;
    let mut shoulder_click_through = true;
    for cycle in 0..NOTCH_PROTO_CYCLES {
        let cycle_started = Instant::now();
        for (spec_index, spec) in NOTCH_PHASE_CYCLE.iter().copied().enumerate() {
            if cycle == 0 && spec_index == 0 {
                continue;
            }
            revision = revision.wrapping_add(1);
            let machine = notch_machine(spec, &shelf);
            let input = NotchViewInput::from_machine(&machine);
            let report = host.apply(revision, &input, &motion);
            if let Some(error) = &report.backend_error {
                return Err(format!(
                    "notch backend error at revision {revision}: {}",
                    error.message()
                ));
            }
            metrics.phase_switches += 1;
            inspect_notch_state(&host, &motion, orphan_count, &mut metrics)?;
            if spec.phase == NotchPhase::ExpandedNotch {
                shoulder_checks += 1;
                shoulder_click_through &= notch_shoulders_click_through(&host);
            }
        }
        timed_cycles_ms.push(cycle_started.elapsed().as_secs_f64() * 1000.0);
    }

    // 300 compact live ticks (time + synth) with zero commits/diffs.
    revision = revision.wrapping_add(1);
    let compact_spec = NotchPhaseSpec {
        phase: NotchPhase::CompactPill,
        tab: NotchTab::Home,
        layout: CompactPillLayout::Full,
    };
    let compact_machine = notch_machine(compact_spec, &shelf);
    let compact_input = NotchViewInput::from_machine(&compact_machine);
    let compact_report = host.apply(revision, &compact_input, &motion);
    if let Some(error) = &compact_report.backend_error {
        return Err(format!(
            "notch compact apply backend error: {}",
            error.message()
        ));
    }
    metrics.phase_switches += 1;
    inspect_notch_state(&host, &motion, orphan_count, &mut metrics)?;
    let compact_commits_before = host.commit_count();
    let compact_tree_before = host
        .last_tree()
        .cloned()
        .ok_or_else(|| String::from("compact notch tree missing before live ticks"))?;
    let mut live_updates_applied = 0usize;
    for tick in 0..NOTCH_PROTO_LIVE_TICKS as u32 {
        let seconds = 42 + tick;
        let phase = tick as f32 * 0.03;
        live_updates_applied += host.push_compact_live(
            &format!("0:{seconds:02}"),
            [
                0.5 + 0.4 * phase.sin(),
                0.6 + 0.3 * phase.cos(),
                0.4 + 0.2 * phase.sin(),
            ],
        );
    }
    let mut live_extra_commits = host.commit_count().saturating_sub(compact_commits_before);
    let compact_tree_after = host
        .last_tree()
        .cloned()
        .ok_or_else(|| String::from("compact notch tree missing after live ticks"))?;
    let mut live_diffs =
        Reconciler::diff(Some(&compact_tree_before), &compact_tree_after, &motion).len();

    // 300 expanded-media live ticks (elapsed + remaining + progress) with zero commits/diffs.
    revision = revision.wrapping_add(1);
    let media_spec = NotchPhaseSpec {
        phase: NotchPhase::ExpandedNotch,
        tab: NotchTab::Home,
        layout: CompactPillLayout::Full,
    };
    let media_machine = notch_machine(media_spec, &shelf);
    let media_input = NotchViewInput::from_machine(&media_machine);
    let media_report = host.apply(revision, &media_input, &motion);
    if let Some(error) = &media_report.backend_error {
        return Err(format!(
            "notch expanded apply backend error: {}",
            error.message()
        ));
    }
    metrics.phase_switches += 1;
    inspect_notch_state(&host, &motion, orphan_count, &mut metrics)?;
    let media_commits_before = host.commit_count();
    let media_tree_before = host
        .last_tree()
        .cloned()
        .ok_or_else(|| String::from("expanded notch tree missing before live ticks"))?;
    let live_binding_leaves = media_tree_before
        .nodes
        .iter()
        .filter(|node| matches!(node.kind, ViewKind::LiveLeaf { .. }))
        .count();
    for tick in 0..NOTCH_PROTO_LIVE_TICKS as u32 {
        let seconds = 42 + tick;
        let remaining_secs = 210u32.saturating_sub(seconds);
        let fraction = (seconds as f32 / 210.0).clamp(0.0, 1.0);
        live_updates_applied += host.push_media_live(
            &format!("0:{seconds:02}"),
            &format!("0:{remaining_secs:02}"),
            fraction,
        );
    }
    live_extra_commits += host.commit_count().saturating_sub(media_commits_before);
    let media_tree_after = host
        .last_tree()
        .cloned()
        .ok_or_else(|| String::from("expanded notch tree missing after live ticks"))?;
    live_diffs += Reconciler::diff(Some(&media_tree_before), &media_tree_after, &motion).len();
    let live_updates = host.live_update_count() as usize;
    let expected_live_updates = NOTCH_PROTO_LIVE_TICKS * 5;
    let commits = host.commit_count();
    let (teardown_handles, teardown_live_handles) = host.teardown();
    let max_cycle_ms = timed_cycles_ms.iter().copied().fold(0.0_f64, f64::max);
    let mean_cycle_ms = if timed_cycles_ms.is_empty() {
        0.0
    } else {
        timed_cycles_ms.iter().sum::<f64>() / timed_cycles_ms.len() as f64
    };
    let shoulder_click_through = shoulder_checks > 0 && shoulder_click_through;
    let ok = metrics.invariant_violations == 0
        && metrics.handle_violations == 0
        && metrics.orphan_handles == 0
        && live_updates_applied == expected_live_updates
        && live_updates == expected_live_updates
        && live_extra_commits == 0
        && live_diffs == 0
        && shoulder_click_through
        && teardown_handles == 0
        && teardown_live_handles == 0;

    Ok(NotchLayerProtoReport {
        ok,
        backend: backend_name.to_owned(),
        cycles: NOTCH_PROTO_CYCLES,
        phase_switches: metrics.phase_switches,
        commits,
        invariant_violations: metrics.invariant_violations,
        handle_violations: metrics.handle_violations,
        orphan_handles: metrics.orphan_handles,
        initial_mount_ms,
        timed_cycles_ms,
        max_cycle_ms,
        mean_cycle_ms,
        live_binding_leaves,
        live_updates,
        live_updates_applied,
        live_extra_commits,
        live_diffs,
        shoulder_click_through,
        teardown_handles,
        teardown_live_handles,
    })
}

fn run_notch_recording() -> Result<NotchLayerProtoReport, String> {
    run_notch_layer_with_backend(
        RecordingBackend::new(),
        "recording",
        recording_notch_orphans,
    )
}

#[cfg(target_os = "macos")]
fn layer_notch_orphans(backend: &LayerBackend, tree: &UiTree) -> usize {
    backend.orphan_keys(tree).len()
}

#[cfg(target_os = "macos")]
fn run_notch_layer() -> Result<NotchLayerProtoReport, String> {
    if objc2::MainThreadMarker::new().is_none() {
        return Err(String::from(
            "layer notch-layer-proto requires the main thread",
        ));
    }
    run_notch_layer_with_backend(LayerBackend::new(), "layer", layer_notch_orphans)
}

/// Runs the native Notch layer prototype against the requested backend mode.
///
/// `auto` selects `RecordingBackend` on Linux and the off-screen non-activating `LayerBackend`
/// on macOS. `recording` is always available; `layer` is macOS-only.
pub fn run_notch_layer_proto(backend_mode: &str) -> Result<NotchLayerProtoReport, String> {
    match backend_mode {
        "" | "auto" => {
            #[cfg(target_os = "macos")]
            {
                run_notch_layer()
            }
            #[cfg(not(target_os = "macos"))]
            {
                run_notch_recording()
            }
        }
        "recording" => run_notch_recording(),
        "layer" => {
            #[cfg(target_os = "macos")]
            {
                run_notch_layer()
            }
            #[cfg(not(target_os = "macos"))]
            {
                Err(String::from(
                    "layer backend is unavailable on this platform",
                ))
            }
        }
        other => Err(format!("unknown notch-layer-proto backend mode: {other}")),
    }
}
