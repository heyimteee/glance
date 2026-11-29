//! Seam-2 domain tests for the share state's scene/outcome contract.

use glance_core::share::{ActiveShareSession, ShareOutcome, ShareState, ShareTarget};

#[test]
fn share_scene_state_exposes_the_active_session_and_last_outcome() {
    let mut state = ShareState::new();
    assert!(!state.is_active());
    assert!(state.active().is_none());
    assert_eq!(state.active_session_id(), None);
    assert!(state.last_outcome().is_none());
    assert_eq!(state.revision(), 0);

    state.set_for_scene(
        Some(ActiveShareSession {
            session_id: 7,
            target: ShareTarget::AirDrop,
            item_count: 2,
        }),
        Some(ShareOutcome::Completed {
            target: ShareTarget::AirDrop,
            item_count: 2,
        }),
    );
    assert!(state.is_active());
    assert_eq!(state.active_session_id(), Some(7));
    assert_eq!(state.active().map(|session| session.item_count), Some(2));
    assert_eq!(
        state.last_outcome(),
        Some(&ShareOutcome::Completed {
            target: ShareTarget::AirDrop,
            item_count: 2
        })
    );
    assert_eq!(state.revision(), 1);

    state.set_for_scene(
        None,
        Some(ShareOutcome::Failed {
            target: ShareTarget::SystemShare,
            reason: "unavailable".into(),
        }),
    );
    assert!(!state.is_active());
    assert!(matches!(
        state.last_outcome(),
        Some(ShareOutcome::Failed { reason, .. }) if reason == "unavailable"
    ));
    assert_eq!(state.revision(), 2);
}
