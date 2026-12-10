use glance_core::config::CompactPillLayout;
use glance_core::display::{NotchDimensions, NotchGeometry, Rect};
use glance_core::motion::{MotionSpec, MotionSpeed};
use glance_core::platform::PlatformCommand;
use glance_core::presentation::{
    PRIME_RETARGET_SECS, ShellPresentation, ShellPresentationMode, defer_until_collapse_lands,
};

const CONTENT_MOUNT_DELAY_SECS: f64 = MotionSpec::STANDARD.content_mount_delay_secs;
const COLLAPSE_SETTLE_SECS: f64 = MotionSpec::STANDARD.collapse_settle_secs;

fn closed() -> NotchDimensions {
    NotchDimensions::closed(NotchGeometry::macbook_pro_default())
}

fn compact() -> NotchDimensions {
    NotchDimensions::compact_pill(NotchGeometry::macbook_pro_default())
}

fn expanded() -> NotchDimensions {
    NotchDimensions::expanded()
}

fn geometry_of(presentation: &ShellPresentation) -> Rect {
    presentation
        .shell_rect(NotchDimensions::OVERLAY_CANVAS_WIDTH)
        .expect("visible presentation must expose shell geometry")
}

// REG-T125-1: see docs/regressions.md
#[test]
fn two_polls_before_a_rendered_frame_must_not_retarget_the_shell() {
    let mut presentation = ShellPresentation::default();
    presentation.begin_expand(closed(), expanded(), 10.0);

    // Two `poll`s can run before Rune renders the priming commit: a resting wake polls alone and
    // the frame it asks for is skipped while a cold surface is created, or an update expands and
    // the next frame's poll arrives before the commit. Neither may retarget the shell `to` before
    // a frame has actually rendered `from`, or the first painted frame snaps open.
    let first = presentation.advance(10.0, false);
    assert!(first.prime_pending);
    assert!(!first.shape_advanced);
    let second = presentation.advance(10.0 + PRIME_RETARGET_SECS, false);
    assert!(
        second.prime_pending,
        "a poll before the render must keep asking for the priming frame"
    );
    assert!(
        !second.shape_advanced,
        "the shell must not retarget before the priming frame has been rendered"
    );
    assert_eq!(presentation.mode(), ShellPresentationMode::Priming);
    assert_eq!(presentation.dimensions(), Some(closed()));

    // The frame that renders `from` is now behind us: the next poll retargets and the grow
    // measures its settle deadline from the frame that actually starts it.
    let flipped = presentation.advance(10.4, true);
    assert!(flipped.shape_advanced);
    assert_eq!(presentation.mode(), ShellPresentationMode::Growing);
    assert_eq!(presentation.dimensions(), Some(expanded()));
    let due = presentation
        .growth_settle_deadline()
        .expect("the grow has a settle deadline");
    assert!(
        (due - (10.4 + 0.36)).abs() < 1e-6,
        "the settle deadline measures from the rendered retarget, not begin_expand: {due}"
    );
}

// REG-020: see docs/regressions.md
#[test]
fn first_expanded_frame_keeps_previous_geometry_centered_in_the_new_canvas() {
    let mut presentation = ShellPresentation::default();
    presentation.begin_expand(closed(), expanded(), 10.0);

    assert_eq!(presentation.mode(), ShellPresentationMode::Priming);
    assert_eq!(presentation.dimensions(), Some(closed()));
    assert_eq!(
        geometry_of(&presentation),
        Rect::new(233.0, 0.0, 214.0, 38.0)
    );

    // The frame that renders `from` consumes the priming state; the next poll retargets.
    let first = presentation.advance(10.0, false);
    assert!(first.prime_pending);
    assert!(
        !first.shape_advanced,
        "the first visible frame must render at the previous geometry"
    );
    assert_eq!(presentation.dimensions(), Some(closed()));

    let second = presentation.advance(1.0 / 120.0, true);
    assert!(second.shape_advanced);
    assert_eq!(presentation.mode(), ShellPresentationMode::Growing);
    assert_eq!(
        geometry_of(&presentation),
        Rect::new(20.0, 0.0, 640.0, 190.0)
    );
}

#[test]
fn previous_compact_geometry_is_centered_and_both_growth_axes_share_one_center() {
    for from in [closed(), compact(), expanded()] {
        let mut presentation = ShellPresentation::default();
        presentation.begin_expand(from, expanded(), 0.0);
        let from_rect = geometry_of(&presentation);
        assert_eq!(
            from_rect.x * 2.0 + from_rect.width,
            NotchDimensions::OVERLAY_CANVAS_WIDTH,
            "the priming frame must be horizontally centered"
        );
        assert_eq!(from_rect.y, 0.0, "the shell stays flush with the top edge");

        presentation.advance(0.0, false);
        presentation.advance(1.0 / 120.0, true);
        let to_rect = geometry_of(&presentation);
        assert_eq!(
            to_rect.x * 2.0 + to_rect.width,
            NotchDimensions::OVERLAY_CANVAS_WIDTH
        );
        assert_eq!(to_rect.y, 0.0);
    }
}

// REG-116: see docs/regressions.md
#[test]
fn content_is_present_on_the_first_visible_grow_frame() {
    let mut presentation = ShellPresentation::default();
    presentation.begin_expand(closed(), expanded(), 5.0);

    assert_eq!(
        CONTENT_MOUNT_DELAY_SECS, 0.0,
        "the blank content gate is gone"
    );
    assert!(
        presentation.shows_content(false),
        "the body is eligible on the priming commit, before any frame is rendered"
    );
    assert_eq!(presentation.dimensions(), Some(closed()));

    let first = presentation.advance(5.0, false);
    assert!(first.prime_pending);
    assert!(presentation.shows_content(false));
    assert_eq!(
        presentation.dimensions(),
        Some(closed()),
        "the first visible frame still primes at the previous geometry"
    );

    let grown = presentation.advance(5.0 + PRIME_RETARGET_SECS, true);
    assert!(grown.shape_advanced);
    assert!(presentation.shows_content(false));
}

// REG-127: see docs/regressions.md
#[test]
fn reduced_motion_skips_the_priming_frame_and_shows_content_immediately() {
    let mut presentation = ShellPresentation::default();
    presentation.begin_expand(closed(), expanded(), 7.0);

    // The view asks with its Reduce Motion flag: the target shape is used at once and the
    // expanded body is present on the first commit.
    assert_eq!(presentation.dimensions_for_motion(true), Some(expanded()));
    assert!(presentation.shows_content(true));
    assert_eq!(
        presentation
            .shell_rect_for_motion(NotchDimensions::OVERLAY_CANVAS_WIDTH, true)
            .expect("visible"),
        Rect::new(20.0, 0.0, 640.0, 190.0)
    );
}

#[test]
fn reduced_motion_collapse_finishes_on_the_first_advance_without_the_260ms_hold() {
    let mut presentation = ShellPresentation::default();
    presentation.set_motion(MotionSpec::reduced());
    presentation.begin_expand(compact(), expanded(), 20.0);
    presentation.advance(20.0, false);
    presentation.advance(20.0 + PRIME_RETARGET_SECS, true);

    assert!(presentation.begin_collapse(expanded(), closed(), 21.0));
    assert_eq!(
        presentation.next_deadline(),
        Some(21.0),
        "Reduce Motion must hand off immediately, not after the full-motion settle"
    );
    let tick = presentation.advance(21.0, true);
    assert!(tick.collapse_finished);
    assert_eq!(presentation.mode(), ShellPresentationMode::Idle);
    assert_eq!(presentation.dimensions(), None);
}

#[test]
fn collapse_renders_the_target_shape_until_the_settle_deadline() {
    let mut presentation = ShellPresentation::default();
    presentation.begin_expand(compact(), expanded(), 20.0);
    presentation.advance(20.0, false);
    presentation.advance(1.0 / 120.0, true);

    presentation.begin_collapse(expanded(), compact(), 21.0);
    assert_eq!(presentation.mode(), ShellPresentationMode::Collapsing);
    assert_eq!(presentation.dimensions(), Some(compact()));
    assert_eq!(
        geometry_of(&presentation),
        Rect::new(110.0, 0.0, 460.0, 38.0)
    );
    assert!(
        presentation.shows_content(false),
        "content stays mounted in place while the shell shrinks over it"
    );

    assert_eq!(COLLAPSE_SETTLE_SECS, 0.26);
    let before = presentation.advance(21.0 + COLLAPSE_SETTLE_SECS - 0.001, true);
    assert!(!before.collapse_finished);
    assert_eq!(presentation.dimensions(), Some(compact()));

    let finished = presentation.advance(21.0 + COLLAPSE_SETTLE_SECS, true);
    assert!(finished.collapse_finished);
    assert_eq!(presentation.mode(), ShellPresentationMode::Idle);
    assert_eq!(presentation.dimensions(), None);
    assert_eq!(presentation.shell_rect(680.0), None);
}

#[test]
fn reopening_during_a_collapse_does_not_prime_from_an_empty_root() {
    let mut presentation = ShellPresentation::default();
    presentation.begin_expand(compact(), expanded(), 30.0);
    presentation.advance(30.0, false);
    presentation.advance(1.0 / 120.0, true);
    presentation.begin_collapse(expanded(), compact(), 31.0);

    presentation.begin_expand(compact(), expanded(), 31.1);
    assert_eq!(
        presentation.mode(),
        ShellPresentationMode::Growing,
        "a shell that is already visible must not restart with a priming frame"
    );
    assert_eq!(presentation.dimensions(), Some(expanded()));
}

#[test]
fn deadlines_expose_exactly_one_shot_wakes() {
    let mut presentation = ShellPresentation::default();
    presentation.begin_expand(closed(), expanded(), 40.0);
    assert_eq!(
        presentation.next_deadline(),
        Some(40.0 + PRIME_RETARGET_SECS)
    );
    presentation.advance(40.0, false);
    assert_eq!(
        presentation.next_deadline(),
        Some(40.0 + PRIME_RETARGET_SECS),
        "the priming frame keeps its retarget deadline"
    );
    let grown = presentation.advance(40.0 + PRIME_RETARGET_SECS, true);
    assert!(grown.shape_advanced);
    assert!(
        presentation.content_ready(),
        "content was already eligible on the priming frame"
    );
    assert_eq!(
        presentation.next_deadline(),
        None,
        "the removed mount gate must not leave a scheduled wake"
    );

    presentation.begin_collapse(expanded(), closed(), 41.0);
    assert_eq!(
        presentation.next_deadline(),
        Some(41.0 + COLLAPSE_SETTLE_SECS)
    );
    presentation.advance(41.0 + COLLAPSE_SETTLE_SECS, true);
    assert_eq!(presentation.next_deadline(), None);
}

#[test]
fn a_stalled_priming_frame_still_offers_content_at_the_closed_geometry() {
    let mut presentation = ShellPresentation::default();
    presentation.begin_expand(closed(), expanded(), 50.0);

    // Even on a long stall the body is mounted immediately; the view clips it to the closed
    // shell's bounds, so it cannot spill or force target-sized content under a closed shell.
    let first = presentation.advance(50.0 + 1.0, false);
    assert!(first.prime_pending);
    assert!(presentation.shows_content(false));
    assert_eq!(presentation.dimensions(), Some(closed()));

    let second = presentation.advance(50.0 + 1.0 + PRIME_RETARGET_SECS, true);
    assert!(second.shape_advanced);
    assert_eq!(presentation.dimensions(), Some(expanded()));
    assert!(presentation.shows_content(false));
}

#[test]
fn first_frame_content_is_speed_independent_and_collapse_follows_the_shared_speed() {
    for speed in [0.5, 1.0, 2.0] {
        let mut presentation = ShellPresentation::default();
        presentation.set_motion(MotionSpec::from_speed(MotionSpeed::new(speed)));
        presentation.begin_expand(closed(), expanded(), 60.0);
        assert!(
            presentation.shows_content(false),
            "{speed}x: the body must be eligible on the first visible frame"
        );
        presentation.advance(60.0, false);
        assert!(presentation.shows_content(false));
        assert_eq!(
            presentation.next_deadline(),
            Some(60.0 + PRIME_RETARGET_SECS),
            "{speed}x: only the priming retarget may schedule a wake"
        );
    }

    let mut snappy = ShellPresentation::default();
    snappy.set_motion(MotionSpec::from_speed(MotionSpeed::new(2.0)));
    snappy.begin_expand(compact(), expanded(), 61.0);
    snappy.advance(61.0, false);
    snappy.advance(61.0 + PRIME_RETARGET_SECS, true);
    snappy.begin_collapse(expanded(), compact(), 62.0);
    assert_eq!(
        snappy.next_deadline(),
        Some(62.0 + 0.13),
        "Snappy settles the collapse at half the Balanced delay"
    );
    let finished = snappy.advance(62.0 + 0.13, true);
    assert!(finished.collapse_finished);

    let mut calm = ShellPresentation::default();
    calm.set_motion(MotionSpec::from_speed(MotionSpeed::new(0.5)));
    calm.begin_expand(compact(), expanded(), 70.0);
    calm.advance(70.0, false);
    calm.advance(70.0 + PRIME_RETARGET_SECS, true);
    calm.begin_collapse(expanded(), compact(), 71.0);
    assert_eq!(calm.next_deadline(), Some(71.0 + 0.52));
}

#[test]
fn growth_settle_deadline_is_read_only_evidence_after_the_priming_frame() {
    let mut presentation = ShellPresentation::default();
    assert_eq!(presentation.growth_settle_deadline(), None);
    presentation.begin_expand(closed(), expanded(), 80.0);
    let due = presentation
        .growth_settle_deadline()
        .expect("the grow has a settle deadline");
    assert!((due - (80.0 + PRIME_RETARGET_SECS + 0.36)).abs() < 1e-6);
    presentation.advance(80.0, false);
    presentation.advance(80.0 + PRIME_RETARGET_SECS, true);
    assert!(!presentation.growth_settled());
    assert_eq!(presentation.growth_settle_deadline(), Some(due));
    let landed = presentation.advance(due, true);
    assert!(landed.growth_settled);
    assert!(presentation.growth_settled());
    presentation.begin_collapse(expanded(), compact(), 81.0);
    assert_eq!(presentation.growth_settle_deadline(), None);
    assert!(presentation.growth_settled());
}

#[test]
fn idle_presentation_has_no_geometry_or_deadline() {
    let presentation = ShellPresentation::default();
    assert_eq!(presentation.mode(), ShellPresentationMode::Idle);
    assert_eq!(presentation.dimensions(), None);
    assert!(!presentation.is_visible());
    assert_eq!(presentation.shell_rect(680.0), None);
    assert_eq!(presentation.next_deadline(), None);
}

// REG-T139-2: see docs/regressions.md
#[test]
fn the_passive_monitor_arms_with_the_collapse_instead_of_after_it() {
    // A collapsing shell has no hit region, so the passive monitor is the only pointer source
    // while the spring shrinks. Holding its arm until the shell lands loses a re-entry made
    // during those 260 ms and then debounces the parked-cursor path twice (120 ms + hover delay).
    assert!(!defer_until_collapse_lands(
        &PlatformCommand::SetPassiveEdgeMonitor { enabled: true }
    ));
    assert!(!defer_until_collapse_lands(
        &PlatformCommand::SetPassiveEdgeMonitor { enabled: false }
    ));
    // The surface handoff still waits for the shrink: the overlay must not resize or hide
    // under the shell that is still painting.
    assert!(defer_until_collapse_lands(
        &PlatformCommand::EnterWarmDormant
    ));
    assert!(defer_until_collapse_lands(&PlatformCommand::ShowOverlay));
    assert!(defer_until_collapse_lands(
        &PlatformCommand::ResizeOverlay {
            width: 460.0,
            height: 38.0,
        }
    ));
}

/// Steady compact core rect (shoulders excluded) centered in the 680 pt canvas: the exact
/// screen rect the compact wings occupy before and after the transition.
fn steady_compact_core_rect(dims: NotchDimensions) -> Rect {
    let hit = dims.hit_rect_in_canvas(NotchDimensions::OVERLAY_CANVAS_WIDTH);
    Rect::new(
        hit.x + dims.top_corner_radius,
        0.0,
        dims.core_width,
        dims.height,
    )
}

// REG-T185-1: see docs/regressions.md
#[test]
fn compact_to_expanded_crossfade_keeps_compact_put_and_never_overlaps_expanded() {
    let geometry = NotchGeometry::macbook_pro_default();
    for layout in [CompactPillLayout::Full, CompactPillLayout::Minimal] {
        let compact_dims = NotchDimensions::compact_pill_for_layout(geometry, layout);
        let steady = steady_compact_core_rect(compact_dims);
        let mut presentation = ShellPresentation::default();
        presentation.begin_expand_from_compact_pill(compact_dims, expanded(), 10.0);

        // Priming frame: compact content is still fully present at its exact steady screen
        // rect; the expanded body must not be visible yet.
        let priming = presentation.crossfade(10.0, false);
        assert_eq!(
            priming.compact_opacity, 1.0,
            "{layout:?}: priming must keep compact fully visible"
        );
        assert_eq!(
            priming.expanded_opacity, 0.0,
            "{layout:?}: priming must not show expanded content over the compact wings"
        );
        assert_eq!(
            presentation.compact_core_rect(NotchDimensions::OVERLAY_CANVAS_WIDTH),
            Some(steady),
            "{layout:?}: the priming compact rect must be the steady compact rect"
        );

        presentation.advance(10.0, false);
        let grown = presentation.advance(10.0 + PRIME_RETARGET_SECS, true);
        assert!(grown.shape_advanced);
        let grow_start = 10.0 + PRIME_RETARGET_SECS;
        let duration = f64::from(MotionSpec::STANDARD.notch_enter.duration);

        let mut prev_compact = 1.0_f32;
        let mut prev_expanded = 0.0_f32;
        for step in 0..=100_u32 {
            let progress = step as f32 / 100.0;
            let now = grow_start + f64::from(progress) * duration;
            let crossfade = presentation.crossfade(now, false);

            // Zero horizontal shift: the compact core rect (and therefore every wing element
            // laid out inside it) stays at its exact steady screen coordinates, centre fixed
            // on the canvas centre, at every progress value.
            let rect = presentation
                .compact_core_rect(NotchDimensions::OVERLAY_CANVAS_WIDTH)
                .expect("compact rect during the open crossfade");
            assert_eq!(
                rect, steady,
                "{layout:?} progress={progress}: compact wings must not move"
            );
            assert!(
                (rect.x + rect.width * 0.5 - NotchDimensions::OVERLAY_CANVAS_WIDTH * 0.5).abs()
                    < 1e-4,
                "{layout:?} progress={progress}: compact centre must stay on the canvas centre"
            );

            // Compact fades monotonically 1 -> 0 and is gone by the fade-end progress.
            assert!(
                crossfade.compact_opacity <= prev_compact + 1e-6,
                "{layout:?} progress={progress}: compact opacity must not rise"
            );
            prev_compact = crossfade.compact_opacity;
            assert!(
                (0.0..=1.0).contains(&crossfade.compact_opacity),
                "{layout:?} progress={progress}: compact opacity out of range"
            );
            if progress >= glance_core::presentation::COMPACT_FADE_END_PROGRESS {
                assert_eq!(
                    crossfade.compact_opacity, 0.0,
                    "{layout:?} progress={progress}: compact must be fully faded by fade end"
                );
            }

            // Expanded fades in monotonically only after compact reached 0: the two are
            // never both visible at any progress value (zero collision invariant).
            assert!(
                crossfade.expanded_opacity >= prev_expanded - 1e-6,
                "{layout:?} progress={progress}: expanded opacity must not fall"
            );
            prev_expanded = crossfade.expanded_opacity;
            if progress <= glance_core::presentation::COMPACT_FADE_END_PROGRESS {
                assert_eq!(
                    crossfade.expanded_opacity, 0.0,
                    "{layout:?} progress={progress}: expanded must stay hidden while compact fades"
                );
            }
            assert!(
                crossfade.compact_opacity == 0.0 || crossfade.expanded_opacity == 0.0,
                "{layout:?} progress={progress}: compact and expanded must never overlap"
            );
        }

        let settled = presentation.crossfade(grow_start + duration, false);
        assert_eq!(settled.compact_opacity, 0.0);
        assert_eq!(settled.expanded_opacity, 1.0);
    }
}

// REG-T185-1: see docs/regressions.md
#[test]
fn compact_to_expanded_under_reduce_motion_is_an_immediate_clean_switch() {
    let geometry = NotchGeometry::macbook_pro_default();
    for layout in [CompactPillLayout::Full, CompactPillLayout::Minimal] {
        let compact_dims = NotchDimensions::compact_pill_for_layout(geometry, layout);
        let mut presentation = ShellPresentation::default();
        presentation.set_motion(MotionSpec::reduced());
        presentation.begin_expand_from_compact_pill(compact_dims, expanded(), 10.0);

        // At every sampled instant (priming included) Reduce Motion has already switched:
        // compact gone, expanded present, never both visible, no slide window at all.
        for now in [10.0, 10.0 + PRIME_RETARGET_SECS, 10.05, 11.0] {
            let crossfade = presentation.crossfade(now, true);
            assert_eq!(
                crossfade.compact_opacity, 0.0,
                "{layout:?} now={now}: Reduce Motion must not fade compact over time"
            );
            assert_eq!(
                crossfade.expanded_opacity, 1.0,
                "{layout:?} now={now}: Reduce Motion must show expanded at once"
            );
        }
        // The shell itself settles directly on the expanded target (existing cf5b98b path).
        assert_eq!(
            presentation.dimensions_for_motion(true),
            Some(expanded()),
            "{layout:?}: Reduce Motion skips the priming frame"
        );
    }
}

// REG-T185-1: see docs/regressions.md
#[test]
fn expanded_to_compact_crossfade_never_overlaps_and_lands_on_the_compact_rect() {
    let geometry = NotchGeometry::macbook_pro_default();
    for layout in [CompactPillLayout::Full, CompactPillLayout::Minimal] {
        let compact_dims = NotchDimensions::compact_pill_for_layout(geometry, layout);
        let steady = steady_compact_core_rect(compact_dims);
        let mut presentation = ShellPresentation::default();
        presentation.begin_expand(compact_dims, expanded(), 0.0);
        presentation.advance(0.0, false);
        presentation.advance(PRIME_RETARGET_SECS, true);
        assert!(presentation.begin_collapse(expanded(), compact_dims, 20.0));

        let settle = MotionSpec::STANDARD.collapse_settle_secs;
        let mut prev_expanded = 1.0_f32;
        let mut prev_compact = 0.0_f32;
        for step in 0..=100_u32 {
            let progress = step as f32 / 100.0;
            let now = 20.0 + f64::from(progress) * settle;
            let crossfade = presentation.crossfade(now, false);

            let rect = presentation
                .compact_core_rect(NotchDimensions::OVERLAY_CANVAS_WIDTH)
                .expect("compact landing rect during the collapse crossfade");
            assert_eq!(
                rect, steady,
                "{layout:?} progress={progress}: the compact landing rect must not move"
            );
            assert!(
                crossfade.expanded_opacity <= prev_expanded + 1e-6,
                "{layout:?} progress={progress}: expanded must fade out monotonically"
            );
            prev_expanded = crossfade.expanded_opacity;
            assert!(
                crossfade.compact_opacity >= prev_compact - 1e-6,
                "{layout:?} progress={progress}: compact must fade in monotonically"
            );
            prev_compact = crossfade.compact_opacity;
            assert!(
                crossfade.compact_opacity == 0.0 || crossfade.expanded_opacity == 0.0,
                "{layout:?} progress={progress}: collapse must never show both contents"
            );
            if progress >= 0.5 {
                assert_eq!(
                    crossfade.expanded_opacity, 0.0,
                    "{layout:?} progress={progress}: expanded must be gone by mid-collapse"
                );
            }
            if progress <= 0.5 {
                assert_eq!(
                    crossfade.compact_opacity, 0.0,
                    "{layout:?} progress={progress}: compact must stay hidden until expanded clears"
                );
            }
        }
        let landed = presentation.crossfade(20.0 + settle, false);
        assert_eq!(landed.compact_opacity, 1.0);
        assert_eq!(landed.expanded_opacity, 0.0);

        // Reduce Motion collapse: immediate clean switch to compact values.
        let reduced = presentation.crossfade(20.0, true);
        assert_eq!(reduced.compact_opacity, 1.0);
        assert_eq!(reduced.expanded_opacity, 0.0);
    }
}
