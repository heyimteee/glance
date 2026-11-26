use glance_core::focus::{FrontmostApp, SettingsFocusPhase, SettingsFocusSession};

fn app(pid: i32, bundle: &str) -> FrontmostApp {
    FrontmostApp::new(pid, Some(bundle.into()))
}

#[test]
fn the_frontmost_app_is_restored_once_when_settings_closes() {
    let mut session = SettingsFocusSession::new();
    let previous = app(410, "com.apple.Safari");

    assert_eq!(session.phase(), SettingsFocusPhase::Idle);
    assert!(session.begin(Some(previous.clone())));
    assert_eq!(session.phase(), SettingsFocusPhase::Held);

    assert_eq!(session.closed(), Some(previous));
    assert_eq!(session.phase(), SettingsFocusPhase::Idle);
    assert_eq!(
        session.closed(),
        None,
        "a restore is handed out at most once"
    );
}

#[test]
fn a_close_without_a_capture_restores_nothing() {
    let mut session = SettingsFocusSession::new();

    assert!(!session.begin(None));
    assert_eq!(session.phase(), SettingsFocusPhase::Idle);
    assert_eq!(session.closed(), None);
}

#[test]
fn a_user_switch_invalidates_the_restore_target() {
    let mut session = SettingsFocusSession::new();
    session.begin(Some(app(410, "com.apple.Safari")));

    assert!(session.user_switched());
    assert_eq!(session.phase(), SettingsFocusPhase::Invalidated);
    assert_eq!(
        session.closed(),
        None,
        "the user chose another app; closing Settings must not steal focus back"
    );
    assert_eq!(session.phase(), SettingsFocusPhase::Idle);
}

#[test]
fn reopening_after_a_switch_captures_the_new_previous_app() {
    let mut session = SettingsFocusSession::new();
    session.begin(Some(app(410, "com.apple.Safari")));
    session.user_switched();

    let newest = app(512, "com.apple.Terminal");
    assert!(session.begin(Some(newest.clone())));
    assert_eq!(session.phase(), SettingsFocusPhase::Held);
    assert_eq!(session.closed(), Some(newest));
}

#[test]
fn recapturing_glance_itself_keeps_the_original_previous_app() {
    let mut session = SettingsFocusSession::new();
    let safari = app(410, "com.apple.Safari");
    session.begin(Some(safari.clone()));

    // Settings is already frontmost; the adapter passes `None` for Glance itself.
    assert!(!session.begin(None));
    assert_eq!(session.phase(), SettingsFocusPhase::Held);
    assert_eq!(session.closed(), Some(safari));
}

#[test]
fn beginning_again_from_another_app_replaces_the_previous_target() {
    let mut session = SettingsFocusSession::new();
    session.begin(Some(app(410, "com.apple.Safari")));

    let terminal = app(512, "com.apple.Terminal");
    assert!(session.begin(Some(terminal.clone())));
    assert_eq!(session.closed(), Some(terminal));
}

#[test]
fn a_switch_without_a_session_is_a_no_op() {
    let mut session = SettingsFocusSession::new();

    assert!(!session.user_switched());
    assert_eq!(session.phase(), SettingsFocusPhase::Idle);
    assert_eq!(session.closed(), None);
}

#[test]
fn a_frontmost_app_without_a_bundle_id_still_restores_by_pid() {
    let mut session = SettingsFocusSession::new();
    let bare = FrontmostApp::new(777, None);
    session.begin(Some(bare.clone()));

    assert_eq!(session.closed(), Some(bare));
}
