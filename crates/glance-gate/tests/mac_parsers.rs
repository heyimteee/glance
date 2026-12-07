use glance_gate::guard::DeviceUse;
use glance_gate::guard::Guard;
use glance_gate::mac::{parse_hid_idle, parse_pgrep, parse_pmset, parse_screen_lock};

#[test]
fn pgrep_zero_is_running_one_is_not_running_anything_else_blocks() {
    assert_eq!(parse_pgrep(Some(0), "4242\n"), Ok(Some(4242)));
    assert!(parse_pgrep(Some(0), "").is_err());
    assert_eq!(parse_pgrep(Some(1), ""), Ok(None));
    assert!(parse_pgrep(Some(2), "").is_err());
    assert!(parse_pgrep(None, "").is_err());
}

#[test]
fn pmset_assertions_detect_microphone_camera_and_failure() {
    let recorded = "\
Assertion status system-wide:
   PreventUserIdleSystemSleep     1
   com.apple.audio.audio-in       1
   com.apple.cameracaptured-idle  1
";
    assert_eq!(
        parse_pmset(Some(recorded)),
        (DeviceUse::InUse, DeviceUse::InUse)
    );
    assert_eq!(parse_pmset(Some("")), (DeviceUse::Idle, DeviceUse::Idle));
    assert_eq!(parse_pmset(None), (DeviceUse::Unknown, DeviceUse::Unknown));
}

#[test]
fn screen_lock_absent_key_means_unlocked_but_unreadable_means_locked() {
    let unlocked = r#"
+-o Root  <class IORegistryEntry>
  {
    "IOConsoleUsers" = ({"kCGSSessionOnConsoleKey" = Yes})
  }
"#;
    assert!(!parse_screen_lock(Some(unlocked)));
    assert!(parse_screen_lock(Some(
        r#""IOConsoleUsers" = ({"CGSSessionScreenIsLocked" = Yes})"#
    )));
    assert!(parse_screen_lock(Some(
        r#""IOConsoleUsers" = ({"CGSSessionScreenIsLocked" = <true/>})"#
    )));
    // `ioreg` prints nested dictionaries without spaces, and other keys follow the lock key.
    for (value, locked) in [("Yes", true), ("No", false), ("?", true)] {
        let nested = format!(
            r#""IOConsoleUsers" = ({{"CGSSessionScreenIsLocked"={value},"kCGSSessionOnConsoleKey"=Yes}})"#
        );
        assert_eq!(parse_screen_lock(Some(&nested)), locked, "{nested}");
    }
    assert!(parse_screen_lock(Some("no console users entry")));
    assert!(parse_screen_lock(None));
}

#[test]
fn hid_idle_reads_nanoseconds_and_missing_is_none() {
    let recorded = r#"
    | {
    |   "HIDIdleTime" = 123456789
    | }
"#;
    assert_eq!(parse_hid_idle(Some(recorded)), Some(123_456_789));
    assert_eq!(parse_hid_idle(Some("no idle time")), None);
    assert_eq!(parse_hid_idle(None), None);
}

#[test]
fn the_watcher_directory_is_healthy_only_when_its_pid_is_alive_and_not_violated() {
    use glance_gate::guard::WatcherHealth;
    use glance_gate::mac::watcher_health;

    let dir = std::env::temp_dir().join(format!(
        "glance-gate-watcher-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("dir");
    assert_eq!(watcher_health(&dir), WatcherHealth::Missing);
    std::fs::write(dir.join("watch.pid"), std::process::id().to_string()).expect("pid");
    assert_eq!(watcher_health(&dir), WatcherHealth::Healthy);
    std::fs::write(dir.join("VIOLATION"), "").expect("violation");
    assert_eq!(watcher_health(&dir), WatcherHealth::Violation);
    std::fs::remove_file(dir.join("VIOLATION")).expect("remove violation");
    std::fs::write(dir.join("watch.pid"), "99999999").expect("bad pid");
    assert_eq!(watcher_health(&dir), WatcherHealth::Missing);
    let _removed = std::fs::remove_dir_all(dir);
}

#[test]
fn a_visible_sample_without_the_user_input_detector_blocks() {
    let root = std::env::temp_dir().join(format!(
        "glance-gate-no-detector-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let mut guard = glance_gate::mac::SystemGuard::new(root.clone());
    assert!(
        guard
            .sample(glance_gate::guard::GuardSample::Visible)
            .is_err()
    );
    let _removed = std::fs::remove_dir_all(root);
}
