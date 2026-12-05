//! Hover-scoped `Cmd+V` paste (#60).
//!
//! Glance claims the system-wide paste shortcut only while the notch is hover-expanded, so a
//! user can hover and paste from any app without clicking the notch or giving it focus. The
//! pure machine owns the lifecycle; the platform adapter owns the native registration.

use std::time::Duration;

use glance_core::display::{DisplayGeometry, Rect};
use glance_core::hotkey::{
    ShelfPasteShortcut, ShelfPasteShortcutBackend, ShelfPasteShortcutChange,
};
use glance_core::machine::{NotchConfig, NotchPhase, NotchSession};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent};

fn macbook_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MACBOOK-HOTKEY-UUID".into(),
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

fn fast_config(leave_delay: Duration) -> NotchConfig {
    NotchConfig {
        hover_delay: Duration::ZERO,
        leave_delay,
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    }
}

fn new_session(leave_delay: Duration) -> NotchSession<FakePlatform> {
    NotchSession::start(
        fast_config(leave_delay),
        FakePlatform::new(vec![macbook_display()]),
    )
}

fn has_paste_shortcut(session: &NotchSession<FakePlatform>, enabled: bool) -> bool {
    session
        .platform()
        .commands()
        .contains(&PlatformCommand::SetShelfPasteShortcut { enabled })
}

#[derive(Debug, Default)]
struct RecordingShortcutBackend {
    registered: Vec<u32>,
    unregistered: Vec<u32>,
}

impl ShelfPasteShortcutBackend for RecordingShortcutBackend {
    type Token = u32;

    fn register(&mut self) -> Result<Self::Token, glance_core::hotkey::ShelfPasteShortcutError> {
        let token = u32::try_from(self.registered.len() + 1).unwrap_or(u32::MAX);
        self.registered.push(token);
        Ok(token)
    }

    fn unregister(&mut self, token: Self::Token) {
        self.unregistered.push(token);
    }
}

/// Drives the core controller from the machine's commands, exactly as the app sink does.
fn apply_hotkey_commands(
    session: &mut NotchSession<FakePlatform>,
    shortcut: &mut ShelfPasteShortcut<RecordingShortcutBackend>,
) {
    for command in session.platform().commands() {
        if let PlatformCommand::SetShelfPasteShortcut { enabled } = command {
            let _ = shortcut.set_enabled(*enabled);
        }
    }
    session.platform_mut().clear_commands();
}

#[test]
fn the_core_lifecycle_drives_a_fake_shortcut_backend_register_and_unregister_once() {
    let mut session = new_session(Duration::from_millis(300));
    let mut shortcut = ShelfPasteShortcut::new(RecordingShortcutBackend::default());

    session.dispatch(PlatformEvent::PointerEnteredNotch);
    apply_hotkey_commands(&mut session, &mut shortcut);
    assert_eq!(
        shortcut.set_enabled(true),
        ShelfPasteShortcutChange::Unchanged
    );
    assert!(shortcut.is_registered());
    assert_eq!(shortcut.backend().registered, vec![1]);

    session.dispatch(PlatformEvent::PointerLeftNotch);
    apply_hotkey_commands(&mut session, &mut shortcut);
    assert!(!shortcut.is_registered());
    assert_eq!(shortcut.backend().unregistered, vec![1]);

    // Re-hovering claims a fresh token; the backend never sees duplicate releases.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    apply_hotkey_commands(&mut session, &mut shortcut);
    assert!(shortcut.is_registered());
    assert_eq!(shortcut.backend().registered, vec![1, 2]);
    assert_eq!(shortcut.backend().unregistered, vec![1]);
}

#[test]
fn hotkey_paste_from_home_switches_to_the_shelf_and_reads_the_clipboard_without_keys() {
    let mut session = new_session(Duration::from_millis(300));
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(
        session.machine().active_tab(),
        glance_core::machine::NotchTab::Home
    );
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::ShelfPasteHotkeyPressed);

    assert_eq!(
        session.machine().active_tab(),
        glance_core::machine::NotchTab::Shelf,
        "the scoped Cmd+V must reveal where the paste landed"
    );
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::ReadShelfPasteboard),
        "the hotkey hands the clipboard read to the platform adapter"
    );
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::RequestOverlayKeys),
        "the hotkey never takes keyboard focus: the paste flows through the Shelf path itself"
    );
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
}

#[test]
fn a_hotkey_activation_after_leave_or_without_hover_is_ignored() {
    let mut session = new_session(Duration::from_millis(300));

    // No registration, no activation.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfPasteHotkeyPressed);
    assert_eq!(
        session.machine().active_tab(),
        glance_core::machine::NotchTab::Home
    );
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::ReadShelfPasteboard)
    );

    // A queued Carbon activation arriving after the pointer left must be a no-op, even though
    // the notch is still in its leave grace.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    session.dispatch(PlatformEvent::PointerLeftNotch);
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfPasteHotkeyPressed);
    assert_eq!(
        session.machine().active_tab(),
        glance_core::machine::NotchTab::Home
    );
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::ReadShelfPasteboard)
    );
}

#[test]
fn an_explicit_toggle_expand_without_the_pointer_does_not_capture_cmd_v() {
    let mut session = new_session(Duration::from_millis(300));
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::ToggleNotch);

    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(
        !session.platform().shelf_paste_shortcut_registered(),
        "a menu-bar/tray expand with the pointer elsewhere must leave Cmd+V with the app"
    );
    assert!(!has_paste_shortcut(&session, true));

    // Moving the pointer into the already-expanded notch is a hover: the scoped shortcut
    // starts, and leaving again stops it.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(session.platform().shelf_paste_shortcut_registered());
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert!(!session.platform().shelf_paste_shortcut_registered());
}

#[test]
fn a_paste_result_that_reveals_the_notch_without_the_pointer_does_not_capture_cmd_v() {
    let mut session = new_session(Duration::from_millis(300));
    session.platform_mut().clear_commands();

    // The explicit Shelf path can outlive the pointer (an async pasteboard read replies after
    // the pointer left). Revealing the notch for that result must not fabricate a hover.
    session.dispatch(PlatformEvent::ShelfTextsPasted {
        texts: vec!["late paste".into()],
    });

    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(
        !session.machine().is_shelf_paste_shortcut_registered(),
        "a synthetic keep-open hover is not a pointer hover"
    );
    assert!(!session.platform().shelf_paste_shortcut_registered());
    assert!(!has_paste_shortcut(&session, true));
}

#[test]
fn hovering_the_notch_to_expand_registers_the_scoped_cmd_v_shortcut_without_taking_keys() {
    let mut session = new_session(Duration::from_millis(300));
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::PointerEnteredNotch);

    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(
        session.machine().is_shelf_paste_shortcut_registered(),
        "hover-expanded is the only state that owns Cmd+V"
    );
    assert!(
        session.platform().shelf_paste_shortcut_registered(),
        "the platform adapter must hold the native registration"
    );
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SetShelfPasteShortcut { enabled: true }),
        "hover expand must register the scoped Cmd+V shortcut"
    );
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::RequestOverlayKeys),
        "the scoped shortcut must never take keyboard focus from the frontmost app"
    );
}

// REG-047: see docs/regressions.md
#[test]
fn every_collapse_dormant_suspend_and_quit_path_releases_the_shortcut() {
    // Escape collapses while the pointer is still over the notch: the shortcut must go with
    // the expanded state, not with the pointer.
    let mut escaped = new_session(Duration::from_millis(300));
    escaped.dispatch(PlatformEvent::PointerEnteredNotch);
    escaped.platform_mut().clear_commands();
    escaped.dispatch(PlatformEvent::EscapePressed);
    assert!(!escaped.machine().is_shelf_paste_shortcut_registered());
    assert!(!escaped.platform().shelf_paste_shortcut_registered());

    // Force Deep Dormant parks the surface while the pointer may still be in the band.
    let mut forced = new_session(Duration::from_millis(300));
    forced.dispatch(PlatformEvent::PointerEnteredNotch);
    forced.platform_mut().clear_commands();
    forced.dispatch(PlatformEvent::ForceDeepDormant);
    assert_eq!(forced.machine().phase(), NotchPhase::DeepDormant);
    assert!(!forced.machine().is_shelf_paste_shortcut_registered());
    assert!(!forced.platform().shelf_paste_shortcut_registered());

    // A display suspend tears the hover session down.
    let mut suspended = new_session(Duration::from_millis(300));
    suspended.dispatch(PlatformEvent::PointerEnteredNotch);
    suspended.platform_mut().clear_commands();
    suspended.dispatch(PlatformEvent::DisplaysChanged(Vec::new()));
    assert!(suspended.machine().is_display_suspended());
    assert!(!suspended.machine().is_shelf_paste_shortcut_registered());
    assert!(!suspended.platform().shelf_paste_shortcut_registered());

    // Collapsing into the compact pill releases it just like warm dormant.
    let mut compact = new_session(Duration::from_millis(300));
    compact.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    compact.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(compact.machine().phase(), NotchPhase::ExpandedNotch);
    compact.platform_mut().clear_commands();
    compact.dispatch(PlatformEvent::ForceDeepDormant);
    assert!(!compact.platform().shelf_paste_shortcut_registered());

    // Quit releases before the app terminates (the host would drop it anyway, but the pure
    // machine states the contract).
    let mut quitting = new_session(Duration::from_millis(300));
    quitting.dispatch(PlatformEvent::PointerEnteredNotch);
    quitting.platform_mut().clear_commands();
    quitting.dispatch(PlatformEvent::TrayAction(
        glance_core::platform::TrayAction::Quit,
    ));
    assert!(!quitting.machine().is_shelf_paste_shortcut_registered());
    assert!(!quitting.platform().shelf_paste_shortcut_registered());
}

#[test]
fn leaving_the_hovered_notch_releases_cmd_v_before_the_collapse_delay() {
    let mut session = new_session(Duration::from_millis(300));
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(has_paste_shortcut(&session, true));

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::PointerLeftNotch);

    assert_eq!(
        session.machine().phase(),
        NotchPhase::ExpandedNotch,
        "the notch is still open during the leave grace"
    );
    assert!(
        session
            .platform()
            .pending_timer(glance_core::platform::TimerKind::HoverLeave)
            .is_some(),
        "the collapse delay is scheduled, not elapsed"
    );
    assert!(
        !session.machine().is_shelf_paste_shortcut_registered(),
        "the core must forget the shortcut the moment the pointer leaves"
    );
    assert!(
        !session.platform().shelf_paste_shortcut_registered(),
        "the native registration must be released before the collapse delay, so the app \
         underneath gets Cmd+V back immediately"
    );
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SetShelfPasteShortcut { enabled: false }),
        "pointer leave must emit the release immediately"
    );
}
