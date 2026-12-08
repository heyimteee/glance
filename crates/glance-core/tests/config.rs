use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use glance_core::config::{
    AppConfig, CompactPillLayout, ConfigLoadStatus, ConfigStore, FullscreenAutoHide,
    config_path_for_home,
};
use glance_core::machine::NotchConfig;
use glance_core::motion::{MotionSpeed, MotionSpeedTier};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-config-test-{}-{tag}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_dir_all(&self.0) {
            eprintln!("temp dir cleanup {}: {err}", self.0.display());
        }
    }
}

#[test]
fn default_config_uses_safe_low_memory_defaults() {
    let cfg = AppConfig::default();

    assert_eq!(cfg.hover_delay_ms, 100);
    assert_eq!(cfg.leave_delay_ms, 300);
    assert_eq!(cfg.deep_dormant_secs, 60);
    assert!(cfg.show_menu_bar_icon);
    assert!(!cfg.exclude_from_capture);
    assert_eq!(cfg.preferred_display_uuid, None);
    assert!(cfg.auto_switch_display);
    assert_eq!(cfg.fullscreen_auto_hide, FullscreenAutoHide::AnyApp);
    assert!(!cfg.calendar_enabled);
    assert!(cfg.selected_calendar_ids.is_empty());
    assert!(
        cfg.universal_media_remote,
        "Browser & System Media is enabled by default for fresh installs"
    );
    assert_eq!(
        cfg.motion_speed,
        MotionSpeed::new(1.0),
        "motion defaults to Balanced"
    );
    assert_eq!(
        cfg.compact_pill_layout,
        CompactPillLayout::Full,
        "the shipped compact pill is the default"
    );

    assert_eq!(
        cfg.notch_config(),
        NotchConfig {
            hover_delay: Duration::from_millis(100),
            leave_delay: Duration::from_millis(300),
            deep_dormant_timeout: Duration::from_secs(60),

            hover_wake_in_fullscreen: true,
        }
    );
    assert_eq!(cfg.deep_dormant_timeout(), Duration::from_secs(60));
}

#[test]
fn toml_round_trips_every_v1_field_and_enum_variant() {
    for mode in [
        FullscreenAutoHide::Never,
        FullscreenAutoHide::NowPlayingOnly,
        FullscreenAutoHide::AnyApp,
    ] {
        let original = AppConfig {
            hover_delay_ms: 140,
            leave_delay_ms: 420,
            deep_dormant_secs: 90,
            show_menu_bar_icon: false,
            exclude_from_capture: true,
            preferred_display_uuid: Some("37D8832A-2D66-02CA-B9F7-8F30A301B230".into()),
            auto_switch_display: false,
            fullscreen_auto_hide: mode,
            calendar_enabled: true,
            selected_calendar_ids: vec!["cal-work".into(), "cal-personal".into()],
            universal_media_remote: true,
            motion_speed: MotionSpeed::new(1.5),
            compact_pill_layout: CompactPillLayout::Minimal,
        };

        let encoded = original.to_toml_string().expect("serialize config to TOML");
        let decoded = AppConfig::from_toml_str(&encoded).expect("parse serialized TOML");
        assert_eq!(decoded, original);
    }
}

#[test]
fn partial_and_forward_compatible_toml_fills_missing_fields_with_defaults() {
    let raw = r#"
        hover_delay_ms = 100
        exclude_from_capture = true
        fullscreen_auto_hide = "now_playing_only"
        future_v2_option = "ignored-gracefully"
    "#;

    let decoded = AppConfig::from_toml_str(raw).expect("parse partial TOML");
    assert_eq!(decoded.hover_delay_ms, 100);
    assert_eq!(decoded.leave_delay_ms, 300);
    assert_eq!(decoded.deep_dormant_secs, 60);
    assert!(decoded.show_menu_bar_icon);
    assert!(decoded.exclude_from_capture);
    assert_eq!(decoded.preferred_display_uuid, None);
    assert!(decoded.auto_switch_display);
    assert_eq!(
        decoded.fullscreen_auto_hide,
        FullscreenAutoHide::NowPlayingOnly
    );
    assert!(!decoded.calendar_enabled);
    assert!(decoded.selected_calendar_ids.is_empty());
    assert!(decoded.universal_media_remote);
    assert_eq!(decoded.motion_speed, MotionSpeed::default());
    assert_eq!(
        decoded.compact_pill_layout,
        CompactPillLayout::Full,
        "an older config without the key keeps the shipped full pill"
    );
}

#[test]
fn compact_pill_layout_persists_and_defaults_to_full() {
    assert_eq!(
        AppConfig::default().compact_pill_layout,
        CompactPillLayout::Full
    );
    for layout in [
        CompactPillLayout::Full,
        CompactPillLayout::Minimal,
        CompactPillLayout::None,
    ] {
        let config = AppConfig {
            compact_pill_layout: layout,
            ..AppConfig::default()
        };
        let encoded = config.to_toml_string().expect("serialize compact layout");
        let decoded = AppConfig::from_toml_str(&encoded).expect("parse compact layout");
        assert_eq!(decoded.compact_pill_layout, layout);
    }
}

#[test]
fn existing_users_keep_their_stored_browser_system_media_preference() {
    let raw = r#"
        hover_delay_ms = 100
        universal_media_remote = false
    "#;
    let decoded = AppConfig::from_toml_str(raw).expect("parse stored preference");
    assert!(
        !decoded.universal_media_remote,
        "an explicitly stored opt-out must survive the new default"
    );
}

#[test]
fn motion_speed_persists_alongside_an_independent_hover_delay() {
    let raw = r#"
        hover_delay_ms = 240
        motion_speed = 2.0
    "#;
    let decoded = AppConfig::from_toml_str(raw).expect("parse stored motion speed");
    assert_eq!(decoded.motion_speed, MotionSpeed::new(2.0));
    assert_eq!(decoded.motion_speed.tier(), MotionSpeedTier::Snappy);
    assert_eq!(
        decoded.hover_delay_ms, 240,
        "hover reveal delay stays separate from animation speed"
    );
    assert_eq!(
        decoded.notch_config().hover_delay,
        Duration::from_millis(240)
    );
    assert_eq!(decoded.motion_speed.get(), 2.0);

    let clamped_high =
        AppConfig::from_toml_str("motion_speed = 9.0").expect("parse out-of-range speed");
    assert_eq!(clamped_high.motion_speed.get(), 2.0);
    let clamped_low =
        AppConfig::from_toml_str("motion_speed = 0.1").expect("parse out-of-range speed");
    assert_eq!(clamped_low.motion_speed.get(), 0.5);

    let original = AppConfig {
        motion_speed: MotionSpeed::new(0.5),
        ..AppConfig::default()
    };
    let encoded = original.to_toml_string().expect("serialize motion speed");
    assert!(
        encoded.contains("motion_speed = 0.5"),
        "motion_speed must persist as a plain TOML float: {encoded}"
    );
    let decoded = AppConfig::from_toml_str(&encoded).expect("parse serialized motion speed");
    assert_eq!(decoded, original);
}

#[test]
fn macos_application_support_path_matches_spec() {
    let path = config_path_for_home(Path::new("/Users/example"));
    assert_eq!(
        path,
        PathBuf::from("/Users/example/Library/Application Support/Glance/config.toml")
    );
}

#[test]
fn store_returns_defaults_on_first_launch_without_creating_files() {
    let tmp = TempDir::new("missing");
    let config_path = tmp.path().join("Glance").join("config.toml");
    let store = ConfigStore::new(&config_path);

    let loaded = store.load_or_default();
    assert_eq!(loaded.config, AppConfig::default());
    assert_eq!(loaded.status, ConfigLoadStatus::Missing);
    assert!(
        !config_path.exists(),
        "read-only first launch load should not touch disk"
    );
}

#[test]
fn store_saves_atomically_creates_parent_dirs_and_leaves_no_temp_files() {
    let tmp = TempDir::new("atomic");
    let config_dir = tmp.path().join("Application Support").join("Glance");
    let config_path = config_dir.join("config.toml");
    let store = ConfigStore::new(&config_path);

    let first = AppConfig {
        hover_delay_ms: 120,
        leave_delay_ms: 450,
        deep_dormant_secs: 45,
        show_menu_bar_icon: false,
        exclude_from_capture: true,
        preferred_display_uuid: Some("DISPLAY-UUID-1".into()),
        auto_switch_display: false,
        fullscreen_auto_hide: FullscreenAutoHide::Never,
        calendar_enabled: true,
        selected_calendar_ids: vec!["work".into()],
        universal_media_remote: true,
        motion_speed: MotionSpeed::new(0.75),
        compact_pill_layout: CompactPillLayout::Full,
    };

    store.save(&first).expect("save first config");
    assert!(config_path.exists());

    let loaded_first = store.load_or_default();
    assert_eq!(loaded_first.status, ConfigLoadStatus::Loaded);
    assert_eq!(loaded_first.config, first);

    // Overwrite atomically with a second configuration and ensure zero leftover temp files.
    let second = AppConfig {
        exclude_from_capture: false,
        show_menu_bar_icon: true,
        ..first.clone()
    };
    store.save(&second).expect("save second config");

    let loaded_second = store.load_or_default();
    assert_eq!(loaded_second.status, ConfigLoadStatus::Loaded);
    assert_eq!(loaded_second.config, second);

    let entries: Vec<String> = fs::read_dir(&config_dir)
        .expect("read config dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        entries,
        vec!["config.toml".to_string()],
        "atomic save must leave zero orphan temp files"
    );
}

#[test]
fn store_recovers_gracefully_from_corrupt_file_and_recovers_on_subsequent_save() {
    let tmp = TempDir::new("corrupt");
    let config_path = tmp.path().join("config.toml");
    fs::write(&config_path, "hover_delay_ms = \"not-a-number\"\n[[[broken")
        .expect("write corrupt config");

    let store = ConfigStore::new(&config_path);
    let loaded = store.load_or_default();
    assert_eq!(loaded.config, AppConfig::default());
    assert!(
        matches!(loaded.status, ConfigLoadStatus::RecoveredFromCorrupt { .. }),
        "expected RecoveredFromCorrupt status, got {:?}",
        loaded.status
    );

    // Saving fresh preferences cleanly replaces the corrupt file atomically.
    let repaired = AppConfig {
        exclude_from_capture: true,
        ..AppConfig::default()
    };
    store.save(&repaired).expect("atomic overwrite succeeds");

    let reloaded = store.load_or_default();
    assert_eq!(reloaded.status, ConfigLoadStatus::Loaded);
    assert_eq!(reloaded.config, repaired);
}
