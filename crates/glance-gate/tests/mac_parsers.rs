mod support;

use glance_gate::guard::DeviceUse;
use glance_gate::guard::Guard;
use glance_gate::mac::{parse_assertions, parse_discord_ps, parse_screen_lock};

use support::mac_safe::MacSafe;

#[test]
fn pmset_assertions_detect_microphone_camera_and_failure() {
    let recorded = "\
Assertion status system-wide:
   PreventUserIdleSystemSleep     1
   com.apple.audio.audio-in       1
   com.apple.cameracaptured-idle  1
";
    let assertions = parse_assertions(Some(recorded));
    assert_eq!(assertions.microphone, DeviceUse::InUse);
    assert_eq!(assertions.camera, DeviceUse::InUse);
    let idle = parse_assertions(Some(""));
    assert_eq!(idle.microphone, DeviceUse::Idle);
    assert_eq!(idle.camera, DeviceUse::Idle);
    let unknown = parse_assertions(None);
    assert_eq!(unknown.microphone, DeviceUse::Unknown);
    assert_eq!(unknown.camera, DeviceUse::Unknown);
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
    let safe = MacSafe::new(&root);
    safe.assert_complete();
    let mut guard =
        glance_gate::mac::SystemGuard::with_watcher_dir(root.clone(), safe.watcher_dir.clone())
            .with_commands(&safe.ps, &safe.pmset, &safe.ioreg);
    assert!(
        guard
            .sample(glance_gate::guard::GuardSample::Visible)
            .is_err()
    );
    let _removed = std::fs::remove_dir_all(root);
}

#[test]
fn discord_is_found_by_bundle_path_or_by_its_command_name() {
    let ps =
        "  100 /usr/libexec/something\n  4242 /Applications/Discord.app/Contents/MacOS/Discord\n";
    assert_eq!(parse_discord_ps(ps), Some(4242));
    let helper = "  7 /Applications/Discord.app/Contents/Frameworks/Discord Helper (Renderer)\n";
    assert_eq!(parse_discord_ps(helper), Some(7));
    for name in [
        "  9 Discord\n",
        "  9 /opt/discord\n",
        "  9 /usr/local/bin/discord\n",
    ] {
        assert_eq!(parse_discord_ps(name), Some(9), "{name}");
    }
    assert_eq!(
        parse_discord_ps(
            "  1 /usr/bin/glance\n  2 /Applications/Glance.app/Contents/MacOS/Glance\n"
        ),
        None
    );
}

#[test]
fn the_production_glance_executable_is_found_by_its_bundle() {
    use glance_gate::plan::AwayApproval;
    use glance_gate::user_app::{
        UserGlancePlan, UserGlanceState, parse_running_glance, plan_user_glance, reopen_command,
    };

    let ps = " 35449 /Applications/Glance.app/Contents/MacOS/GlanceProduction --flag\n\
              13 /Users/tristan/dev/glance-v13/phase2/dist/GlanceProduction.app/Contents/MacOS/GlanceProduction\n";
    let state = parse_running_glance(ps, std::path::Path::new("/Applications/Glance.app"));
    let UserGlanceState::Running(running) = &state else {
        panic!("GlanceProduction from /Applications is the user's Glance: {state:?}");
    };
    assert_eq!(running.pid, 35449);
    assert_eq!(
        running.app_bundle(),
        Some(std::path::PathBuf::from("/Applications/Glance.app"))
    );
    assert_eq!(
        reopen_command(running).args,
        vec!["-g", "-a", "/Applications/Glance.app"]
    );
    let allowed = AwayApproval::new_at("the user said away", 1_766_000_000_000)
        .expect("approval")
        .allowing_quitting_user_glance();
    assert_eq!(
        plan_user_glance(&state, &allowed).expect("allowed"),
        UserGlancePlan::QuitAndReopen
    );
    // The classic executable name still matches identically.
    assert_eq!(
        parse_running_glance(
            " 12 /Applications/Glance.app/Contents/MacOS/Glance\n",
            std::path::Path::new("/Applications/Glance.app")
        ),
        UserGlanceState::Running(glance_gate::user_app::RunningUserGlance {
            pid: 12,
            executable: std::path::PathBuf::from("/Applications/Glance.app/Contents/MacOS/Glance"),
        })
    );
    for line in [
        " 13 /Users/tristan/dev/glance-v13/phase2/dist/GlanceProduction.app/Contents/MacOS/GlanceProduction\n",
        " 14 /Applications/Other.app/Contents/MacOS/Other\n",
        " 15 /Applications/Glance.app/Contents/MacOS/sub/GlanceProduction\n",
    ] {
        assert_eq!(
            parse_running_glance(line, std::path::Path::new("/Applications/Glance.app")),
            UserGlanceState::NotRunning,
            "{line}"
        );
    }
}

#[test]
fn the_bundle_executable_name_is_read_best_effort_from_the_plist() {
    use glance_gate::rehearse::facts::{Fact, bundle_executable};

    let root = std::env::temp_dir().join(format!("glance-gate-bundle-exe-{}", std::process::id()));
    let app = root.join("Glance.app");
    std::fs::create_dir_all(app.join("Contents")).expect("bundle Contents");
    // No plist yet: Missing, which the user-app inspector treats as "any direct child".
    assert_eq!(bundle_executable(&app), Fact::Missing);
    std::fs::write(
        app.join("Contents/Info.plist"),
        "<plist><dict><key>CFBundleExecutable</key><string>GlanceProduction</string></dict></plist>\n",
    )
    .expect("plist");
    assert_eq!(
        bundle_executable(&app),
        Fact::Known("GlanceProduction".to_owned())
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn the_portable_true_and_false_programs_exist_and_exit_as_named() {
    // macOS 27 has /usr/bin/true|false but no /bin/true|false; Linux has both. The helper
    // picks /usr/bin when present, so this runs unchanged on either host.
    let true_program = support::true_program();
    let false_program = support::false_program();
    assert!(
        std::path::Path::new(true_program).exists(),
        "{true_program}"
    );
    assert!(
        std::path::Path::new(false_program).exists(),
        "{false_program}"
    );
    let true_status = std::process::Command::new(true_program)
        .status()
        .expect("true runs");
    assert!(true_status.success(), "true exits 0: {true_status}");
    let false_status = std::process::Command::new(false_program)
        .status()
        .expect("false runs");
    assert_eq!(
        false_status.code(),
        Some(1),
        "false exits 1: {false_status}"
    );
}

#[test]
fn a_playing_video_is_another_process_display_assertion_not_caffeinate() {
    let video = "\n   pid 999(QuickTime Player): [0x1] 00:01:00 PreventUserIdleDisplaySleep named: \"video\"\n";
    assert!(parse_assertions(Some(video)).video_playing);
    let caffeinate = "\n   pid 12(caffeinate): [0x1] 00:01:00 PreventUserIdleDisplaySleep named: \"caffeinate\"\n";
    assert!(!parse_assertions(Some(caffeinate)).video_playing);
    assert!(!parse_assertions(Some("")).video_playing);
    assert!(!parse_assertions(None).video_playing);
}

#[test]
fn the_hidden_watcher_stops_on_stop_and_comes_back_on_restart() {
    use std::os::unix::fs::PermissionsExt;

    let dir = std::env::temp_dir().join(format!(
        "glance-gate-watcher-stop-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("dir");
    let safe = MacSafe::new(&dir);
    safe.assert_complete();
    let watcher = dir.join("hidden-watch");
    std::fs::write(
        &watcher,
        format!(
            "#!/bin/sh\necho $$ > \"{}/watch.pid\"\nwhile [ ! -e \"{}/STOP\" ]; do sleep 0.05; done\n",
            dir.display(),
            dir.display()
        ),
    )
    .expect("watch script");
    let mut permissions = std::fs::metadata(&watcher).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&watcher, permissions).expect("chmod");
    // Start the watcher from a shell that exits at once, so it is not this process's child and
    // a killed watcher can be reaped by init exactly as the morning script's watcher is.
    std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("\"{}\" >/dev/null 2>&1 &", watcher.display()))
        .status()
        .expect("start");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !dir.join("watch.pid").exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let mut guard = glance_gate::mac::SystemGuard::with_watcher_dir(dir.clone(), dir.clone())
        .with_commands(&safe.ps, &safe.pmset, &safe.ioreg);
    guard.stop_watcher().expect("stop");
    assert!(dir.join("STOP").exists());
    assert!(!dir.join("watch.pid").exists());
    assert_ne!(
        glance_gate::mac::watcher_health(&dir),
        glance_gate::guard::WatcherHealth::Healthy
    );
    guard.restart_watcher().expect("restart");
    assert!(!dir.join("STOP").exists());
    assert_eq!(
        glance_gate::mac::watcher_health(&dir),
        glance_gate::guard::WatcherHealth::Healthy
    );
    let pid: i32 = std::fs::read_to_string(dir.join("watch.pid"))
        .expect("pid")
        .trim()
        .parse()
        .expect("number");
    drop(
        std::process::Command::new("/bin/kill")
            .arg(pid.to_string())
            .status(),
    );
    drop(std::fs::remove_dir_all(dir));
}

#[test]
fn a_hung_or_unknown_guard_probe_blocks_within_two_seconds() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    let dir = std::env::temp_dir().join(format!(
        "glance-gate-probe-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("dir");
    let safe = MacSafe::new(&dir);
    safe.assert_complete();
    let script = |name: &str, body: &str| {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("script");
        let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).expect("chmod");
        path
    };
    let pmset_ok = script("pmset-ok", "printf 'Assertion status system-wide:\\n'");
    let ioreg_ok = script(
        "ioreg-ok",
        "echo '\"IOConsoleUsers\" = ({\"kCGSSessionOnConsoleKey\"=Yes})'",
    );
    let pmset_bad = script("pmset-bad", "echo garbage");
    let ps_slow = script("ps-slow", "sleep 5");
    let ps_ok = script("ps-ok", "exit 0");

    let mut guard =
        glance_gate::mac::SystemGuard::with_watcher_dir(dir.clone(), safe.watcher_dir.clone())
            .with_commands(&ps_slow, &pmset_ok, &ioreg_ok);
    let started = Instant::now();
    assert!(
        guard
            .sample(glance_gate::guard::GuardSample::HiddenStart)
            .is_err()
    );
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "the 2 s limit did not fire: {:?}",
        started.elapsed()
    );

    let mut guard =
        glance_gate::mac::SystemGuard::with_watcher_dir(dir.clone(), safe.watcher_dir.clone())
            .with_commands(&ps_ok, &pmset_bad, &ioreg_ok);
    assert!(
        guard
            .sample(glance_gate::guard::GuardSample::HiddenStart)
            .is_err()
    );
    drop(std::fs::remove_dir_all(dir));
}

#[test]
fn the_one_user_input_detector_starts_and_writes_its_watch_file() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!(
        "glance-gate-detector-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let safe = MacSafe::new(&dir);
    safe.assert_complete();
    let detector = dir.join("tools/vsession/user-input/build/user-input-detect");
    std::fs::create_dir_all(detector.parent().expect("parent")).expect("detector dir");
    std::fs::write(
        &detector,
        "#!/bin/sh\nwatch=\"\"\nwhile [ $# -gt 0 ]; do [ \"$1\" = --watch-out ] && watch=$2; shift; done\nprintf '{\"ts\":1,\"x\":1,\"y\":2,\"type\":5,\"pid\":7}\\n' > \"$watch\"\nexec sleep 30\n",
    )
    .expect("detector");
    let mut permissions = std::fs::metadata(&detector)
        .expect("metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&detector, permissions).expect("chmod");
    let watch = dir.join("user-input.jsonl");
    let mut guard = glance_gate::mac::SystemGuard::with_watcher_dir(dir.clone(), dir.clone())
        .with_commands(&safe.ps, &safe.pmset, &safe.ioreg);
    guard.start_user_input(&watch).expect("start");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !watch.metadata().map(|m| m.len() > 0).unwrap_or(false)
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        std::fs::read_to_string(&watch)
            .expect("watch")
            .contains("\"type\":5"),
        "the detector did not write its watch file"
    );
    drop(guard);
    drop(std::fs::remove_dir_all(dir));
}

#[test]
fn a_running_detector_keeps_its_watch_file_until_it_exits() {
    // SHOULD-1 depends on this behaviour: `start_user_input` never moves a live detector's file,
    // because the process was told its `--watch-out` at spawn. A caller must ask
    // `user_input_alive` first; after the detector exits, the next start adopts the new path.
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!(
        "glance-gate-detector-lifetime-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let safe = MacSafe::new(&dir);
    safe.assert_complete();
    let detector = dir.join("tools/vsession/user-input/build/user-input-detect");
    std::fs::create_dir_all(detector.parent().expect("parent")).expect("detector dir");
    std::fs::write(
        &detector,
        "#!/bin/sh\nwatch=\"\"\nwhile [ $# -gt 0 ]; do [ \"$1\" = --watch-out ] && watch=$2; shift; done\n\
         while [ ! -f \"$watch.stop\" ]; do sleep 0.02; done\nexit 0\n",
    )
    .expect("detector");
    let mut permissions = std::fs::metadata(&detector)
        .expect("metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&detector, permissions).expect("chmod");

    let watch_dir = dir.join("watch");
    std::fs::create_dir_all(&watch_dir).expect("watch dir");
    let first = watch_dir.join("first.jsonl");
    let second = watch_dir.join("second.jsonl");
    let mut guard = glance_gate::mac::SystemGuard::with_watcher_dir(dir.clone(), dir.clone())
        .with_commands(&safe.ps, &safe.pmset, &safe.ioreg);
    // The fake detector was written a moment ago: under a parallel test run another thread's
    // fork can still hold its write handle, and exec then fails with ETXTBSY (os error 26). Retry
    // only that, briefly; any other error still fails the test.
    let mut started = guard.start_user_input(&first);
    for _ in 0..20 {
        match &started {
            Err(error) if error.to_string().contains("os error 26") => {
                std::thread::sleep(std::time::Duration::from_millis(50));
                started = guard.start_user_input(&first);
            }
            _ => break,
        }
    }
    started.expect("first detector");
    assert_eq!(guard.user_input_watch(), Some(first.as_path()));
    guard
        .start_user_input(&second)
        .expect("a second start is a no-op");
    assert_eq!(
        guard.user_input_watch(),
        Some(first.as_path()),
        "a running detector keeps the file it was spawned with"
    );
    assert!(!second.exists(), "the no-op must not create a second file");

    std::fs::write(first.with_extension("jsonl.stop"), b"stop\n").expect("stop file");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while guard.user_input_alive() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(!guard.user_input_alive(), "the detector exited");
    guard
        .start_user_input(&second)
        .expect("a replacement detector");
    assert_eq!(
        guard.user_input_watch(),
        Some(second.as_path()),
        "a dead detector is replaced at the new path"
    );
    drop(guard);
    drop(std::fs::remove_dir_all(dir));
}

#[test]
fn without_a_detector_the_hidden_run_stays_strict() {
    let dir = std::env::temp_dir().join(format!(
        "glance-gate-no-detector-start-{}",
        std::process::id()
    ));
    let safe = MacSafe::new(&dir);
    safe.assert_complete();
    let mut guard = glance_gate::mac::SystemGuard::with_watcher_dir(dir.clone(), dir.clone())
        .with_commands(&safe.ps, &safe.pmset, &safe.ioreg);
    assert!(
        guard
            .start_user_input(&dir.join("user-input.jsonl"))
            .is_err(),
        "a missing detector must not look like a working one"
    );
    drop(std::fs::remove_dir_all(dir));
}
