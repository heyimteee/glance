//! Explicit `RevealHolds` / `DismissalFence` and `SurfaceState` at the step seam (#125, #127).
//!
//! These tests drive `NotchSession<FakePlatform>` through the public event seam and assert the
//! previously-overloaded `hovered`/`dismissed`/`close_fenced`/`gpu_released`/`prewarmed_surface`
//! state as explicit holds and resource tiers after every step.

mod common;

use std::path::PathBuf;
use std::time::Duration;

use glance_core::config::AppConfig;
use glance_core::display::{DisplayFullscreenState, DisplayGeometry, Rect};
use glance_core::drop::DropZone;
use glance_core::machine::{
    DismissalFence, NotchConfig, NotchPhase, NotchSession, RevealHolds, SurfaceState,
};
use glance_core::platform::{
    FakePlatform, OverlayInputMode, PlatformCommand, PlatformEvent, TimerKind,
};

fn macbook_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MACBOOK-UUID".into(),
        display_id: 42,
        name: Some("Built-in Retina Display".into()),
        frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 657.0,
        aux_top_right_width: 657.0,
        is_primary: true,
    }
}

fn session_with(hover_delay: Duration, leave_delay: Duration) -> NotchSession<FakePlatform> {
    NotchSession::start(
        NotchConfig {
            hover_delay,
            leave_delay,
            deep_dormant_timeout: Duration::from_secs(60),

            hover_wake_in_fullscreen: true,
        },
        FakePlatform::new(vec![macbook_display()]),
    )
}

fn session() -> NotchSession<FakePlatform> {
    session_with(Duration::from_millis(100), Duration::from_millis(300))
}

fn fire(session: &mut NotchSession<FakePlatform>, kind: TimerKind) {
    if let Some(event) = session.platform_mut().fire_timer(kind) {
        session.dispatch(event);
    } else {
        panic!("expected a pending {kind:?} timer");
    }
}

// REG-025 / REG-T125-2: dismissal fence is separate from reveal holds and only a real edge
// or outside re-arm releases it.
#[test]
fn dismissal_fence_is_separate_from_holds_and_a_parked_cursor_respects_it() {
    let mut session = session();
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(
        session.machine().reveal_holds(),
        RevealHolds::POINTER,
        "a real pointer entry is the pointer reveal hold"
    );
    assert_eq!(session.machine().dismissal_fence(), DismissalFence::None);
    fire(&mut session, TimerKind::HoverEnter);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);

    // Escape is a deliberate dismissal while the pointer is parked on the notch.
    session.dispatch(PlatformEvent::EscapePressed);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::NONE);
    assert_eq!(
        session.machine().dismissal_fence(),
        DismissalFence::UntilPointerLeaves
    );
    assert!(session.machine().is_pointer_inside());

    // A parked-cursor re-arm must not be treated as a new pointer entry.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert_eq!(
        session.machine().dismissal_fence(),
        DismissalFence::UntilPointerLeaves
    );
    assert_eq!(session.machine().reveal_holds(), RevealHolds::NONE);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::SyntheticHoverEnter)
            .is_none(),
        "a fenced parked cursor must not synthesize a reveal"
    );

    // A real inside -> outside re-arm clears the fence.
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: false,
    });
    assert_eq!(session.machine().dismissal_fence(), DismissalFence::None);
    assert!(!session.machine().is_pointer_inside());
    assert_eq!(session.machine().reveal_holds(), RevealHolds::NONE);

    // The next real entry clears any fence and assigns the pointer hold.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(session.machine().dismissal_fence(), DismissalFence::None);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::POINTER);
    fire(&mut session, TimerKind::HoverEnter);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
}

// REG-025: dismissing with the pointer away must not set a fence; a real entry opens.
#[test]
fn dismissal_with_pointer_outside_leaves_no_fence_and_hover_works() {
    let mut session = session();
    session.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::EXPLICIT_OPEN);
    assert!(!session.machine().is_hovered());

    session.dispatch(PlatformEvent::EscapePressed);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert_eq!(session.machine().dismissal_fence(), DismissalFence::None);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::NONE);

    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: false,
    });
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::POINTER);
    fire(&mut session, TimerKind::HoverEnter);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
}

// REG-T125-2: compact-pill parked-cursor re-arm respects the fence until a real leave.
#[test]
fn compact_parked_cursor_rearm_respects_the_fence_and_clears_on_real_leave() {
    let mut session = session();
    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert_eq!(session.machine().reveal_holds(), RevealHolds::POINTER);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_some()
    );
    session.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);

    session.dispatch(PlatformEvent::EscapePressed);
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::NONE);
    assert_eq!(
        session.machine().dismissal_fence(),
        DismissalFence::UntilPointerLeaves
    );

    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert_eq!(session.machine().reveal_holds(), RevealHolds::NONE);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_none(),
        "a parked cursor inside the fenced pill must not arm the reveal delay"
    );

    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: false,
    });
    assert_eq!(session.machine().dismissal_fence(), DismissalFence::None);
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert_eq!(session.machine().reveal_holds(), RevealHolds::POINTER);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_some()
    );
}

#[test]
fn parked_cursor_wake_prewarms_surface_without_pointer_hold_until_synthetic_entry() {
    let mut session = session();
    fire(&mut session, TimerKind::DeepDormant);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert_eq!(session.machine().surface_state(), SurfaceState::Released);

    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert_eq!(
        session.machine().reveal_holds(),
        RevealHolds::NONE,
        "prewarm during the synthetic debounce is not a pointer reveal yet"
    );
    assert_eq!(session.machine().surface_state(), SurfaceState::Prewarmed);
    assert!(session.machine().has_prewarmed_surface());
    assert!(!session.machine().is_gpu_released());
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);

    fire(&mut session, TimerKind::SyntheticHoverEnter);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::POINTER);
    assert_eq!(session.machine().surface_state(), SurfaceState::Prewarmed);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_some()
    );

    fire(&mut session, TimerKind::HoverEnter);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(session.machine().surface_state(), SurfaceState::Live);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::POINTER);
    assert!(session.platform().overlay_visible());
}

#[test]
fn parked_cursor_wake_outside_before_synthetic_parks_the_prewarmed_surface() {
    let mut session = session();
    fire(&mut session, TimerKind::DeepDormant);
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert_eq!(session.machine().surface_state(), SurfaceState::Prewarmed);

    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: false,
    });
    assert_eq!(session.machine().surface_state(), SurfaceState::Released);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::NONE);
    assert!(session.platform().gpu_parked());
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::SyntheticHoverEnter)
            .is_none()
    );
}

// REG-T139-2: re-entry during the collapse grace cancels the leave deadline and keeps the
// pointer hold; a stale leave attempt cannot collapse it.
#[test]
fn collapse_reentry_cancels_leave_and_preserves_the_pointer_hold() {
    let mut session = session();
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    fire(&mut session, TimerKind::HoverEnter);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::POINTER);

    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::NONE);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    let (stale_attempt, _) = session
        .platform()
        .pending_timer(TimerKind::HoverLeave)
        .expect("leaving arms the collapse grace");

    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::POINTER);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_none(),
        "re-entry cancels the collapse grace"
    );

    // A late leave completion from before the re-entry is fenced by its attempt token.
    session.dispatch(PlatformEvent::TimerFired {
        kind: TimerKind::HoverLeave,
        attempt: stale_attempt,
    });
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::POINTER);

    session.dispatch(PlatformEvent::PointerLeftNotch);
    fire(&mut session, TimerKind::HoverLeave);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::NONE);

    // Re-entering after the collapse starts a fresh pointer hold and reveal.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::POINTER);
    fire(&mut session, TimerKind::HoverEnter);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
}

#[test]
fn shelf_paste_stages_a_confirmation_hold_that_never_owns_cmd_v() {
    let mut session = session();
    session.dispatch(PlatformEvent::ShelfTextsPasted {
        texts: vec!["staged confirmation".into()],
    });
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(
        session.machine().reveal_holds(),
        RevealHolds::STAGED_CONFIRMATION,
        "a paste result reveals through the staged-confirmation hold, not pointer"
    );
    assert!(session.machine().is_hovered());
    assert!(!session.machine().is_pointer_inside());
    assert!(!session.machine().is_shelf_paste_shortcut_registered());
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::SetShelfPasteShortcut { enabled: true })
    );

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfPasteHotkeyPressed);
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::ReadShelfPasteboard),
        "a staged paste hold must not accept the pointer-scoped Cmd+V"
    );

    // A real pointer entry adds the pointer hold and then owns Cmd+V.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(
        session.machine().reveal_holds(),
        RevealHolds::POINTER.union(RevealHolds::STAGED_CONFIRMATION)
    );
    assert!(session.machine().is_shelf_paste_shortcut_registered());

    // Leaving clears both hover-side holds and arms the ordinary collapse grace.
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::NONE);
    assert!(!session.machine().is_shelf_paste_shortcut_registered());
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    fire(&mut session, TimerKind::HoverLeave);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::NONE);
}

#[test]
fn drop_close_fence_share_preview_and_explicit_open_are_distinct_holds() {
    // Explicit open.
    let mut explicit = session();
    explicit.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(
        explicit.machine().reveal_holds(),
        RevealHolds::EXPLICIT_OPEN
    );
    assert_eq!(explicit.machine().phase(), NotchPhase::ExpandedNotch);
    explicit.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(explicit.machine().reveal_holds(), RevealHolds::NONE);
    assert_eq!(explicit.machine().phase(), NotchPhase::WarmDormant);

    // Preview hold is owned by its deadline and cancels on a real pointer entry.
    let mut preview = session();
    preview.dispatch(PlatformEvent::PreviewNotch { duration_ms: 1000 });
    assert_eq!(preview.machine().reveal_holds(), RevealHolds::PREVIEW);
    assert_eq!(preview.machine().phase(), NotchPhase::ExpandedNotch);
    preview.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(preview.machine().reveal_holds(), RevealHolds::POINTER);
    assert!(
        preview
            .platform()
            .pending_timer(TimerKind::PreviewToggle)
            .is_none()
    );

    // Drop hold blocks collapse; staging the dropped files replaces it with the staged hold.
    let mut drop = session();
    drop.dispatch(PlatformEvent::DragEnteredNotch);
    assert_eq!(drop.machine().reveal_holds(), RevealHolds::DROP);
    assert_eq!(drop.machine().phase(), NotchPhase::ExpandedNotch);
    drop.dispatch(PlatformEvent::PointerEnteredNotch);
    drop.dispatch(PlatformEvent::PointerLeftNotch);
    assert!(
        drop.platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_none(),
        "the active drop hold blocks collapse"
    );
    drop.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::Shelf,
        paths: vec![PathBuf::from("/tmp/walk-drop.pdf")],
    });
    assert_eq!(
        drop.machine().reveal_holds(),
        RevealHolds::STAGED_CONFIRMATION
    );
    drop.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(drop.machine().reveal_holds(), RevealHolds::NONE);
    fire(&mut drop, TimerKind::HoverLeave);
    assert_eq!(drop.machine().phase(), NotchPhase::WarmDormant);

    // Close fence hold.
    let mut fenced = session();
    fenced.dispatch(PlatformEvent::ToggleNotch);
    fenced.dispatch(PlatformEvent::PointerEnteredNotch);
    fenced.dispatch(PlatformEvent::SetCloseFence { fenced: true });
    assert!(
        fenced
            .machine()
            .reveal_holds()
            .contains(RevealHolds::CLOSE_FENCE)
    );
    fenced.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(fenced.machine().reveal_holds(), RevealHolds::CLOSE_FENCE);
    assert!(
        fenced
            .platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_none()
    );
    fenced.dispatch(PlatformEvent::SetCloseFence { fenced: false });
    assert_eq!(fenced.machine().reveal_holds(), RevealHolds::NONE);
    assert!(
        fenced
            .platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_some()
    );
    fire(&mut fenced, TimerKind::HoverLeave);
    assert_eq!(fenced.machine().phase(), NotchPhase::WarmDormant);

    // Share hold.
    let mut share = session();
    share.dispatch(PlatformEvent::ToggleNotch);
    share.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::AirDrop,
        paths: vec![PathBuf::from("/tmp/walk-share.pdf")],
    });
    assert_eq!(share.machine().reveal_holds(), RevealHolds::SHARE_ACTIVE);
    assert!(share.machine().is_close_fenced());
    assert!(share.machine().share().is_active());
    let session_id = share
        .machine()
        .share()
        .active_session_id()
        .expect("active share session");
    share.dispatch(PlatformEvent::ShareCompleted { session_id });
    assert_eq!(share.machine().reveal_holds(), RevealHolds::NONE);
    assert!(
        share
            .platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_some()
    );
    fire(&mut share, TimerKind::HoverLeave);
    assert_eq!(share.machine().phase(), NotchPhase::WarmDormant);
}

#[test]
fn force_deep_dormant_fence_survives_parked_rearm_until_a_real_leave() {
    let mut session = session();
    // Let the warm shell release its device first so the parked-cursor wake has to prewarm.
    fire(&mut session, TimerKind::GpuRelease);
    assert_eq!(session.machine().surface_state(), SurfaceState::Released);
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert_eq!(session.machine().reveal_holds(), RevealHolds::NONE);
    assert_eq!(session.machine().surface_state(), SurfaceState::Prewarmed);

    session.dispatch(PlatformEvent::ForceDeepDormant);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert_eq!(session.machine().surface_state(), SurfaceState::Released);
    assert_eq!(
        session.machine().dismissal_fence(),
        DismissalFence::UntilPointerLeaves
    );
    assert_eq!(session.machine().reveal_holds(), RevealHolds::NONE);

    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert_eq!(
        session.machine().dismissal_fence(),
        DismissalFence::UntilPointerLeaves
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::SyntheticHoverEnter)
            .is_none()
    );
    assert_eq!(session.machine().surface_state(), SurfaceState::Released);

    // The real leave clears the fence and allows the next parked-cursor wake.
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(session.machine().dismissal_fence(), DismissalFence::None);
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert_eq!(session.machine().surface_state(), SurfaceState::Prewarmed);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::SyntheticHoverEnter)
            .is_some()
    );
    fire(&mut session, TimerKind::SyntheticHoverEnter);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::POINTER);
    fire(&mut session, TimerKind::HoverEnter);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(session.machine().surface_state(), SurfaceState::Live);
}

#[test]
fn explicit_holds_and_surface_survive_settings_open_close() {
    let mut session = session();
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    fire(&mut session, TimerKind::HoverEnter);
    session.dispatch(PlatformEvent::PreviewNotch { duration_ms: 1000 });
    assert!(
        session
            .machine()
            .reveal_holds()
            .contains(RevealHolds::POINTER)
    );
    assert!(
        session
            .machine()
            .reveal_holds()
            .contains(RevealHolds::PREVIEW)
    );

    session.dispatch(PlatformEvent::SettingsOpened);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::NONE);
    assert_eq!(session.machine().surface_state(), SurfaceState::Released);

    session.dispatch(PlatformEvent::SettingsClosed);
    assert_eq!(session.machine().surface_state(), SurfaceState::Released);
    assert!(!session.machine().has_prewarmed_surface());
    assert!(!session.platform().overlay_visible());
    assert_eq!(session.machine().reveal_holds(), RevealHolds::NONE);
}

#[test]
fn settings_open_from_deep_keeps_deep_phase_and_released_surface() {
    let mut session = session();
    fire(&mut session, TimerKind::DeepDormant);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert_eq!(session.machine().surface_state(), SurfaceState::Released);
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::SettingsOpened);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert_eq!(session.machine().surface_state(), SurfaceState::Released);
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::ReleaseGpuSurface),
        "an already released surface needs no redundant release"
    );

    session.dispatch(PlatformEvent::SettingsClosed);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert_eq!(session.machine().surface_state(), SurfaceState::Released);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::DeepDormant)
            .is_none(),
        "DeepDormant has no quiet deadline"
    );
}

#[test]
fn preview_hold_is_cleared_by_its_own_deadline_and_fences_the_parked_cursor() {
    let mut session = session();
    session.dispatch(PlatformEvent::PreviewNotch { duration_ms: 1000 });
    assert_eq!(session.machine().reveal_holds(), RevealHolds::PREVIEW);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::PreviewToggle)
            .is_some()
    );

    // The preview deadline collapses without a pointer hold and leaves no dismissal fence
    // because the pointer was never inside.
    fire(&mut session, TimerKind::PreviewToggle);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert_eq!(session.machine().reveal_holds(), RevealHolds::NONE);
    assert_eq!(session.machine().dismissal_fence(), DismissalFence::None);
}

#[test]
fn randomized_reveal_holds_and_surface_walk_preserves_invariants() {
    common::for_each_seed(0x50A5_1251_2700_0127, walk_reveal_holds_and_surface);
}

fn walk_reveal_holds_and_surface(mut seed: u64) {
    const STEPS: u32 = 600;
    let mut session = NotchSession::start_with_config(
        AppConfig {
            hover_delay_ms: 100,
            leave_delay_ms: 250,
            deep_dormant_secs: 60,
            ..AppConfig::default()
        },
        FakePlatform::new(vec![macbook_display()]),
    );

    let mut next_u32 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as u32
    };

    for step in 0..STEPS {
        let roll = next_u32() % 100;
        let event = match roll {
            0..=8 => PlatformEvent::PointerEnteredNotch,
            9..=15 => PlatformEvent::PointerLeftNotch,
            16..=21 => PlatformEvent::PointerWakeArmed {
                pointer_inside: next_u32() & 1 == 0,
            },
            22..=27 => PlatformEvent::ToggleNotch,
            28..=31 => PlatformEvent::EscapePressed,
            32..=35 => PlatformEvent::PreviewNotch { duration_ms: 400 },
            36..=41 => PlatformEvent::SettingsOpened,
            42..=47 => PlatformEvent::SettingsClosed,
            48..=51 => PlatformEvent::SetCloseFence {
                fenced: next_u32() & 1 == 0,
            },
            52..=57 => PlatformEvent::DropSessionChanged {
                active: next_u32() & 1 == 0,
                zone: if next_u32() & 1 == 0 {
                    Some(DropZone::Shelf)
                } else {
                    Some(DropZone::AirDrop)
                },
            },
            58..=61 => PlatformEvent::DropFilesDropped {
                zone: if next_u32() & 1 == 0 {
                    DropZone::AirDrop
                } else {
                    DropZone::Shelf
                },
                paths: vec![PathBuf::from(format!("/tmp/glance-walk-{step}.pdf"))],
            },
            62..=65 => PlatformEvent::ShelfTextsPasted {
                texts: vec![format!("walk text {step}")],
            },
            66..=69 => PlatformEvent::DropPayloadRejected {
                zone: DropZone::AirDrop,
                message: String::from("rejected"),
            },
            70..=74 => PlatformEvent::MediaActivityChanged {
                active: next_u32() & 1 == 0,
            },
            75..=77 => PlatformEvent::FullscreenStateChanged(vec![DisplayFullscreenState {
                display_uuid: "MACBOOK-UUID".into(),
                is_fullscreen: true,
                app_bundle_ids: vec!["com.apple.Safari".into()],
            }]),
            78..=80 => PlatformEvent::FullscreenStateChanged(Vec::new()),
            81..=84 => PlatformEvent::DisplaysChanged(Vec::new()),
            85..=89 => PlatformEvent::DisplaysChanged(vec![macbook_display()]),
            90..=92 => PlatformEvent::ForceDeepDormant,
            93..=96 => {
                if let Some(id) = session.machine().share().active_session_id() {
                    match next_u32() % 3 {
                        0 => PlatformEvent::ShareCompleted { session_id: id },
                        1 => PlatformEvent::ShareCancelled { session_id: id },
                        _ => PlatformEvent::ShareFailed {
                            session_id: id,
                            reason: String::from("walk"),
                        },
                    }
                } else {
                    PlatformEvent::ToggleNotch
                }
            }
            _ => {
                let kinds = [
                    TimerKind::HoverEnter,
                    TimerKind::SyntheticHoverEnter,
                    TimerKind::HoverLeave,
                    TimerKind::DeepDormant,
                    TimerKind::GpuRelease,
                    TimerKind::PreviewToggle,
                ];
                let kind = kinds[(next_u32() as usize) % kinds.len()];
                if next_u32() & 1 == 0 {
                    if let Some(event) = session.platform_mut().fire_timer(kind) {
                        event
                    } else {
                        common::stale_timer_event(session.platform(), kind, next_u32() % 7)
                    }
                } else {
                    common::stale_timer_event(session.platform(), kind, next_u32() % 7)
                }
            }
        };

        session.dispatch(event.clone());
        assert_reveal_and_surface_invariants(&session, step, &event);
    }
}

fn assert_reveal_and_surface_invariants(
    session: &NotchSession<FakePlatform>,
    step: u32,
    event: &PlatformEvent,
) {
    let m = session.machine();
    let p = session.platform();
    let holds = m.reveal_holds();
    let context = format!(
        "step {step} after {event:?}: phase={:?} surface={:?} holds={holds:?}",
        m.phase(),
        m.surface_state()
    );

    assert_eq!(
        holds.bits() & !RevealHolds::ALL.bits(),
        0,
        "{context}: unknown hold bits"
    );
    assert_eq!(holds.is_empty(), holds == RevealHolds::NONE, "{context}");
    assert_eq!(
        holds.contains(RevealHolds::DROP),
        m.is_dragging(),
        "{context}: DROP bit must match drop state"
    );
    assert_eq!(
        holds.contains(RevealHolds::SHARE_ACTIVE),
        m.share().is_active(),
        "{context}: SHARE_ACTIVE bit must match share state"
    );
    assert_eq!(
        m.is_close_fenced(),
        holds.contains(RevealHolds::CLOSE_FENCE) || holds.contains(RevealHolds::SHARE_ACTIVE),
        "{context}: close fence derivation"
    );
    assert_eq!(
        m.is_hovered(),
        holds.intersects(RevealHolds::POINTER.union(RevealHolds::STAGED_CONFIRMATION)),
        "{context}: hovered compatibility derivation"
    );
    if holds.contains(RevealHolds::POINTER) {
        assert!(
            m.is_pointer_inside(),
            "{context}: POINTER hold needs presence"
        );
    }
    for single in [
        RevealHolds::STAGED_CONFIRMATION,
        RevealHolds::EXPLICIT_OPEN,
        RevealHolds::PREVIEW,
        RevealHolds::SHARE_ACTIVE,
    ] {
        if holds.contains(single) {
            assert_eq!(
                m.phase(),
                NotchPhase::ExpandedNotch,
                "{context}: {single:?} must be an expanded hold"
            );
        }
    }

    assert_eq!(
        m.has_dismissal_fence(),
        m.dismissal_fence() == DismissalFence::UntilPointerLeaves,
        "{context}: fence accessor"
    );
    if m.has_dismissal_fence() {
        assert!(
            m.is_pointer_inside(),
            "{context}: fence requires pointer presence"
        );
    }

    match m.surface_state() {
        SurfaceState::Released => {
            assert!(m.is_gpu_released(), "{context}");
            assert!(!m.has_prewarmed_surface(), "{context}");
            assert!(p.gpu_parked(), "{context}: released surface must be parked");
            assert!(!p.surface_warm(), "{context}: released surface not warm");
        }
        SurfaceState::Prewarmed => {
            assert!(!m.is_gpu_released(), "{context}");
            assert!(m.has_prewarmed_surface(), "{context}");
            assert!(m.phase().is_dormant(), "{context}: prewarm stays dormant");
            assert!(
                !p.gpu_parked() && p.surface_warm() && !p.overlay_visible(),
                "{context}: prewarmed surface is hidden but allocated"
            );
        }
        SurfaceState::Live => {
            assert!(!m.is_gpu_released(), "{context}");
            assert!(!m.has_prewarmed_surface(), "{context}");
            assert!(
                !p.gpu_parked() && p.surface_warm(),
                "{context}: live surface"
            );
        }
    }
    if m.is_visible() {
        assert_eq!(
            m.surface_state(),
            SurfaceState::Live,
            "{context}: visible phase requires a live surface"
        );
    }
    if m.phase() == NotchPhase::DeepDormant {
        assert!(
            matches!(
                m.surface_state(),
                SurfaceState::Released | SurfaceState::Prewarmed
            ),
            "{context}: DeepDormant has no live surface"
        );
    }

    assert_eq!(
        p.overlay_visible(),
        m.is_visible(),
        "{context}: overlay visibility must match phase"
    );

    if m.is_display_suspended() {
        assert_eq!(
            m.phase(),
            NotchPhase::DeepDormant,
            "{context}: suspended phase"
        );
        assert_eq!(
            m.surface_state(),
            SurfaceState::Released,
            "{context}: suspended surface"
        );
        assert!(holds.is_empty(), "{context}: suspended holds");
        assert!(
            !p.passive_edge_monitor_enabled(),
            "{context}: suspended monitor"
        );
        assert!(p.pending_timers().is_empty(), "{context}: suspended timers");
        assert!(p.gpu_parked() && !p.overlay_visible(), "{context}");
    }

    let expected_monitor =
        (m.is_dormant() || m.is_compact_pill()) && !m.settings_open() && !m.is_display_suspended();
    assert_eq!(
        p.passive_edge_monitor_enabled(),
        expected_monitor,
        "{context}: passive monitor gate"
    );

    if m.settings_open() && m.is_display_suspended() {
        assert_eq!(m.phase(), NotchPhase::DeepDormant, "{context}");
        assert_eq!(m.surface_state(), SurfaceState::Released, "{context}");
        assert!(holds.is_empty(), "{context}");
    }

    if m.phase() == NotchPhase::CompactPill && !m.settings_open() {
        assert_eq!(
            p.overlay_input(),
            if m.is_pointer_inside() {
                OverlayInputMode::Regions
            } else {
                OverlayInputMode::None
            },
            "{context}: compact input follows pointer presence"
        );
    }
    if m.phase() == NotchPhase::ExpandedNotch {
        assert!(!m.is_display_suspended(), "{context}");
        assert_eq!(
            p.overlay_input(),
            OverlayInputMode::Regions,
            "{context}: expanded input"
        );
    }

    assert_eq!(
        p.shelf_paste_shortcut_registered(),
        m.is_shelf_paste_shortcut_registered(),
        "{context}: shortcut mirror"
    );
    if m.is_shelf_paste_shortcut_registered() {
        assert_eq!(m.phase(), NotchPhase::ExpandedNotch, "{context}");
        assert!(
            holds.contains(RevealHolds::POINTER),
            "{context}: only POINTER hold owns Cmd+V"
        );
    }
}
