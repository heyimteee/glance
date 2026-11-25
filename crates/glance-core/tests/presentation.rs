use glance_core::display::{NotchDimensions, NotchGeometry, Rect};
use glance_core::motion::{MotionSpec, MotionSpeed};
use glance_core::presentation::{PRIME_RETARGET_SECS, ShellPresentation, ShellPresentationMode};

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

    // The first committed frame consumes the priming state; the next poll retargets.
    let first = presentation.advance(10.0);
    assert!(first.priming_committed);
    assert!(
        !first.shape_advanced,
        "the first visible frame must render at the previous geometry"
    );
    assert_eq!(presentation.dimensions(), Some(closed()));

    let second = presentation.advance(1.0 / 120.0);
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

        presentation.advance(0.0);
        presentation.advance(1.0 / 120.0);
        let to_rect = geometry_of(&presentation);
        assert_eq!(
            to_rect.x * 2.0 + to_rect.width,
            NotchDimensions::OVERLAY_CANVAS_WIDTH
        );
        assert_eq!(to_rect.y, 0.0);
    }
}

#[test]
fn content_mounts_only_after_the_shell_is_substantially_open() {
    let mut presentation = ShellPresentation::default();
    presentation.begin_expand(closed(), expanded(), 5.0);
    presentation.advance(5.0);
    presentation.advance(1.0 / 120.0);

    assert_eq!(CONTENT_MOUNT_DELAY_SECS, 0.30);
    assert!(!presentation.shows_content(false));
    let mid = presentation.advance(5.0 + CONTENT_MOUNT_DELAY_SECS - 0.001);
    assert!(!mid.content_mounted);
    assert!(!presentation.shows_content(false));

    let mounted = presentation.advance(5.0 + CONTENT_MOUNT_DELAY_SECS);
    assert!(mounted.content_mounted);
    assert!(presentation.shows_content(false));
}

#[test]
fn reduced_motion_skips_the_priming_frame_and_shows_content_immediately() {
    let mut presentation = ShellPresentation::default();
    presentation.begin_expand(closed(), expanded(), 7.0);

    // The view asks with its Reduce Motion flag: the target shape is used at once and the
    // expanded body is present rather than waiting out the mount delay.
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
fn collapse_renders_the_target_shape_until_the_settle_deadline() {
    let mut presentation = ShellPresentation::default();
    presentation.begin_expand(compact(), expanded(), 20.0);
    presentation.advance(20.0);
    presentation.advance(1.0 / 120.0);

    presentation.begin_collapse(expanded(), compact(), 21.0);
    assert_eq!(presentation.mode(), ShellPresentationMode::Collapsing);
    assert_eq!(presentation.dimensions(), Some(compact()));
    assert_eq!(
        geometry_of(&presentation),
        Rect::new(180.0, 0.0, 320.0, 38.0)
    );
    assert!(!presentation.shows_content(false));

    assert_eq!(COLLAPSE_SETTLE_SECS, 0.26);
    let before = presentation.advance(21.0 + COLLAPSE_SETTLE_SECS - 0.001);
    assert!(!before.collapse_finished);
    assert_eq!(presentation.dimensions(), Some(compact()));

    let finished = presentation.advance(21.0 + COLLAPSE_SETTLE_SECS);
    assert!(finished.collapse_finished);
    assert_eq!(presentation.mode(), ShellPresentationMode::Idle);
    assert_eq!(presentation.dimensions(), None);
    assert_eq!(presentation.shell_rect(680.0), None);
}

#[test]
fn reopening_during_a_collapse_does_not_prime_from_an_empty_root() {
    let mut presentation = ShellPresentation::default();
    presentation.begin_expand(compact(), expanded(), 30.0);
    presentation.advance(30.0);
    presentation.advance(1.0 / 120.0);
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
    presentation.advance(40.0);
    assert_eq!(
        presentation.next_deadline(),
        Some(40.0 + PRIME_RETARGET_SECS),
        "the priming frame keeps its retarget deadline"
    );
    presentation.advance(40.0 + PRIME_RETARGET_SECS);
    assert_eq!(
        presentation.next_deadline(),
        Some(40.0 + CONTENT_MOUNT_DELAY_SECS)
    );
    presentation.advance(40.0 + CONTENT_MOUNT_DELAY_SECS);
    assert_eq!(presentation.next_deadline(), None);

    presentation.begin_collapse(expanded(), closed(), 41.0);
    assert_eq!(
        presentation.next_deadline(),
        Some(41.0 + COLLAPSE_SETTLE_SECS)
    );
    presentation.advance(41.0 + COLLAPSE_SETTLE_SECS);
    assert_eq!(presentation.next_deadline(), None);
}

#[test]
fn content_cannot_mount_while_the_priming_frame_is_still_pending() {
    let mut presentation = ShellPresentation::default();
    presentation.begin_expand(closed(), expanded(), 50.0);

    // A stalled first frame past the content deadline must still commit the old geometry
    // first, without mounting target-sized content under a closed shell.
    let first = presentation.advance(50.0 + CONTENT_MOUNT_DELAY_SECS);
    assert!(first.priming_committed);
    assert!(!first.content_mounted);
    assert!(!presentation.shows_content(false));
    assert_eq!(presentation.dimensions(), Some(closed()));

    let second = presentation.advance(50.0 + CONTENT_MOUNT_DELAY_SECS + PRIME_RETARGET_SECS);
    assert!(second.shape_advanced);
    assert!(second.content_mounted);
    assert_eq!(presentation.dimensions(), Some(expanded()));
    assert!(presentation.shows_content(false));
}

#[test]
fn content_and_collapse_deadlines_follow_the_shared_motion_speed() {
    let mut presentation = ShellPresentation::default();
    presentation.set_motion(MotionSpec::from_speed(MotionSpeed::new(2.0)));
    presentation.begin_expand(closed(), expanded(), 60.0);
    presentation.advance(60.0);
    presentation.advance(60.0 + PRIME_RETARGET_SECS);
    assert_eq!(
        presentation.next_deadline(),
        Some(60.0 + 0.15),
        "Snappy mounts content at half the Balanced delay"
    );
    presentation.advance(60.0 + 0.15);
    assert!(presentation.shows_content(false));

    presentation.begin_collapse(expanded(), compact(), 61.0);
    assert_eq!(
        presentation.next_deadline(),
        Some(61.0 + 0.13),
        "Snappy settles the collapse at half the Balanced delay"
    );
    let finished = presentation.advance(61.0 + 0.13);
    assert!(finished.collapse_finished);

    let mut calm = ShellPresentation::default();
    calm.set_motion(MotionSpec::from_speed(MotionSpeed::new(0.5)));
    calm.begin_expand(closed(), expanded(), 70.0);
    calm.advance(70.0);
    calm.advance(70.0 + PRIME_RETARGET_SECS);
    assert_eq!(calm.next_deadline(), Some(70.0 + 0.60));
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
