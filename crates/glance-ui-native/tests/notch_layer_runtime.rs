//! Native notch runtime tests (#131): phase transitions through SurfaceSession<RecordingBackend>
//! with zero invariant violations/orphans, NotchEnter/NotchExit animations, and 300 live ticks
//! producing zero extra commits and zero diffs.

use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDayBounds, CalendarItem, CalendarItemKind,
    CalendarWeekSnapshot,
};
use glance_core::config::{AppConfig, CompactPillLayout};
use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchMachine, NotchPhase, NotchTab};
use glance_core::media::{MediaProvider, MediaTrack, PlaybackState, RepeatMode};
use glance_core::shelf::ShelfEntry;
use glance_core::ui::*;
use glance_design::geometry::Size;
use glance_design::motion::{MotionContext, MotionKind};
use glance_design::shape::Shape;
use glance_ui_native::backend::UiBackend;
use glance_ui_native::recording::RecordingBackend;
use glance_ui_native::runtime::SurfaceSession;

const GEOMETRY: NotchGeometry = NotchGeometry::macbook_pro_default();

fn media_track() -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::AppleMusic,
        source_bundle_id: Some("com.apple.Music".into()),
        source_label: "Apple Music".into(),
        track_id: "runtime-track".into(),
        title: "Runtime Calm".into(),
        artist: "Surface Session".into(),
        album: "Native".into(),
        duration_secs: 210.0,
        position_secs: 42.0,
        position_timestamp_secs: 0.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle: Some(true),
        repeat: Some(RepeatMode::One),
        artwork_key: Some("artwork:runtime".into()),
    }
}

fn calendar_week() -> CalendarWeekSnapshot {
    let day = 86_400i64;
    let bounds: Vec<CalendarDayBounds> = (0..7)
        .map(|index| CalendarDayBounds {
            start_epoch_secs: index * day,
            end_epoch_secs: (index + 1) * day,
            utc_offset_secs: 0,
            weekday_label: format!("Day{}", index + 1),
            date_label: format!("{}", index + 1),
        })
        .collect();
    let items = vec![CalendarItem {
        id: "runtime-reminder".into(),
        calendar_id: "reminders".into(),
        title: "Runtime follow-up".into(),
        color: CalendarColor::DEFAULT_GREEN,
        start_epoch_secs: 3_600,
        end_epoch_secs: 3_600,
        is_all_day: false,
        kind: CalendarItemKind::Reminder { completed: false },
        utc_offset_secs: None,
    }];
    CalendarWeekSnapshot::new(0, day, bounds, items, 1_000)
}

fn machine(
    phase: NotchPhase,
    tab: NotchTab,
    layout: CompactPillLayout,
    shelf: Vec<ShelfEntry>,
) -> NotchMachine {
    let config = AppConfig {
        compact_pill_layout: layout,
        calendar_enabled: true,
        ..AppConfig::default()
    };
    let mut machine = NotchMachine::from_app_config(config, GEOMETRY);
    machine.set_phase_for_scene(phase);
    machine.set_active_tab(tab);
    machine.set_media_for_scene(Some(media_track()), None, 0.0);
    machine.set_calendar_for_scene(CalendarAuthStatus::Authorized, Some(calendar_week()), 1_000);
    machine.shelf_mut().set_for_scene(shelf, Vec::new());
    machine
}

fn viewport_for(phase: NotchPhase) -> Size {
    let (width, height) = match phase {
        NotchPhase::DeepDormant | NotchPhase::WarmDormant => {
            NotchDimensions::warm_dormant_canvas_size()
        }
        NotchPhase::CompactPill => NotchDimensions::compact_pill_canvas_size(),
        NotchPhase::ExpandedNotch => NotchDimensions::overlay_canvas_size(),
    };
    Size::new(width, height)
}

fn render_machine(
    session: &mut SurfaceSession<RecordingBackend>,
    revision: u64,
    machine: &NotchMachine,
    motion: &MotionContext,
) -> UiTree {
    let input = NotchViewInput::from_machine(machine);
    let view = notch_view(&input, motion);
    let report = session.render(revision, viewport_for(machine.phase()), view, motion, None);
    assert!(
        report.is_clean(),
        "revision {revision} phase {:?} violations: {:?}",
        machine.phase(),
        report.violations
    );
    assert!(report.backend_error.is_none());
    let tree = session.last_tree().expect("rendered notch tree").clone();
    assert_eq!(session.handle_count(), tree.nodes.len());
    assert_eq!(session.backend().missing_handle_keys(&tree), Vec::new());
    assert_eq!(session.backend().orphan_keys(&tree), Vec::new());
    assert_eq!(session.backend().verify_handles(&tree), Vec::new());
    assert_eq!(
        session.live_handle_count(),
        session.backend().live_handle_count()
    );
    tree
}

#[test]
fn notch_phase_transitions_are_clean_and_animate_enter_and_exit() {
    let motion = MotionContext::new(false);
    let mut session = SurfaceSession::new(RecordingBackend::new());
    let shelf = vec![ShelfEntry::from_path("/tmp/runtime-shelf.txt")];

    let warm_closed = machine(
        NotchPhase::WarmDormant,
        NotchTab::Home,
        CompactPillLayout::Full,
        shelf.clone(),
    );
    let tree = render_machine(&mut session, 1, &warm_closed, &motion);
    assert!(matches!(
        tree.root().map(|node| node.visual.shape),
        Some(Shape::NotchSilhouette(_))
    ));

    let compact = machine(
        NotchPhase::CompactPill,
        NotchTab::Home,
        CompactPillLayout::Full,
        shelf.clone(),
    );
    render_machine(&mut session, 2, &compact, &motion);

    let expanded_home = machine(
        NotchPhase::ExpandedNotch,
        NotchTab::Home,
        CompactPillLayout::Full,
        shelf.clone(),
    );
    render_machine(&mut session, 3, &expanded_home, &motion);

    let expanded_shelf = machine(
        NotchPhase::ExpandedNotch,
        NotchTab::Shelf,
        CompactPillLayout::Full,
        shelf.clone(),
    );
    render_machine(&mut session, 4, &expanded_shelf, &motion);

    let compact_again = machine(
        NotchPhase::CompactPill,
        NotchTab::Home,
        CompactPillLayout::Full,
        shelf,
    );
    render_machine(&mut session, 5, &compact_again, &motion);

    let deep_closed = machine(
        NotchPhase::DeepDormant,
        NotchTab::Home,
        CompactPillLayout::Full,
        Vec::new(),
    );
    render_machine(&mut session, 6, &deep_closed, &motion);

    let animations = session.backend().animations();
    assert!(
        animations
            .iter()
            .any(|(key, kind, _)| key.as_str() == "notch-root" && *kind == MotionKind::NotchEnter),
        "expand must animate the notch silhouette with NotchEnter: {animations:?}"
    );
    assert!(
        animations
            .iter()
            .any(|(key, kind, _)| key.as_str() == "notch-root" && *kind == MotionKind::NotchExit),
        "close must animate the notch silhouette with NotchExit: {animations:?}"
    );
    assert!(
        animations
            .iter()
            .any(|(_, kind, _)| *kind == MotionKind::TabCapsule),
        "switching Home -> Shelf must animate the TabCapsule indicator: {animations:?}"
    );
    assert_eq!(session.live_handle_count(), 0);
    session.teardown();
    assert_eq!(session.handle_count(), 0);
    assert_eq!(session.backend().live_handle_count(), 0);
}

#[test]
fn three_hundred_live_ticks_produce_zero_extra_commits_and_diffs() {
    let motion = MotionContext::new(false);
    let mut session = SurfaceSession::new(RecordingBackend::new());
    let shelf = vec![ShelfEntry::text("live shelf note").expect("fixture shelf text")];

    let expanded_home = machine(
        NotchPhase::ExpandedNotch,
        NotchTab::Home,
        CompactPillLayout::Full,
        shelf.clone(),
    );
    let home_tree = render_machine(&mut session, 1, &expanded_home, &motion);
    assert_eq!(session.live_handle_count(), 3);
    let home_commits = session.commit_count();
    let home_backend_commits = session.backend().total_commits();
    let home_created = session.backend().created_handles().len();
    let home_removed = session.backend().removed_handles().len();
    let elapsed = LiveBindingKey::new(NOTCH_LIVE_MEDIA_ELAPSED);
    let remaining = LiveBindingKey::new(NOTCH_LIVE_MEDIA_REMAINING);
    let progress = LiveBindingKey::new(NOTCH_LIVE_MEDIA_PROGRESS);
    for tick in 0..300u32 {
        let seconds = 42 + tick;
        assert!(session.push_live(&elapsed, LiveValue::Text(format!("0:{seconds:02}"))));
        let remaining_secs = 210u32.saturating_sub(seconds);
        assert!(session.push_live(
            &remaining,
            LiveValue::Text(format!("0:{remaining_secs:02}"))
        ));
        let fraction = (seconds as f32 / 210.0).clamp(0.0, 1.0);
        assert!(session.push_live(&progress, LiveValue::Progress(fraction)));
    }
    assert_eq!(session.live_update_count(), 900);
    assert_eq!(session.backend().live_updates().len(), 900);
    assert_eq!(session.commit_count(), home_commits);
    assert_eq!(session.backend().total_commits(), home_backend_commits);
    assert_eq!(session.backend().created_handles().len(), home_created);
    assert_eq!(session.backend().removed_handles().len(), home_removed);
    assert!(session.backend().updated_handles().is_empty());
    let home_after = session
        .last_tree()
        .expect("home tree after live ticks")
        .clone();
    assert_eq!(home_after, home_tree);
    assert_eq!(
        Reconciler::diff(Some(&home_tree), &home_after, &motion),
        PatchList::new()
    );
    assert_eq!(session.backend().verify_handles(&home_after), Vec::new());
    assert_eq!(session.backend().orphan_keys(&home_after), Vec::new());

    let compact = machine(
        NotchPhase::CompactPill,
        NotchTab::Home,
        CompactPillLayout::Full,
        shelf,
    );
    let compact_tree = render_machine(&mut session, 2, &compact, &motion);
    assert_eq!(session.live_handle_count(), 2);
    let compact_commits = session.commit_count();
    let compact_backend_commits = session.backend().total_commits();
    let compact_created = session.backend().created_handles().len();
    let compact_removed = session.backend().removed_handles().len();
    let compact_time = LiveBindingKey::new(NOTCH_LIVE_COMPACT_TIME);
    let compact_synth = LiveBindingKey::new(NOTCH_LIVE_COMPACT_SYNTH);
    for tick in 0..300u32 {
        let seconds = 42 + tick;
        assert!(session.push_live(&compact_time, LiveValue::Text(format!("0:{seconds:02}"))));
        let phase = tick as f32 * 0.03;
        assert!(session.push_live(
            &compact_synth,
            LiveValue::SynthBars([
                0.5 + 0.4 * phase.sin(),
                0.6 + 0.3 * phase.cos(),
                0.4 + 0.2 * phase.sin(),
            ])
        ));
    }
    assert_eq!(session.live_update_count(), 1_500);
    assert_eq!(session.backend().live_updates().len(), 1_500);
    assert_eq!(session.commit_count(), compact_commits);
    assert_eq!(session.backend().total_commits(), compact_backend_commits);
    assert_eq!(session.backend().created_handles().len(), compact_created);
    assert_eq!(session.backend().removed_handles().len(), compact_removed);
    let compact_after = session
        .last_tree()
        .expect("compact tree after live ticks")
        .clone();
    assert_eq!(compact_after, compact_tree);
    assert_eq!(
        Reconciler::diff(Some(&compact_tree), &compact_after, &motion),
        PatchList::new()
    );
    assert_eq!(session.backend().verify_handles(&compact_after), Vec::new());
    assert_eq!(session.backend().orphan_keys(&compact_after), Vec::new());

    session.teardown();
    assert_eq!(session.handle_count(), 0);
    assert_eq!(session.live_handle_count(), 0);
}
