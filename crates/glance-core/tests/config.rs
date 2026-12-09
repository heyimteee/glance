use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use glance_core::config::{
    AppConfig, CONFIG_SCHEMA_VERSION, CompactPillLayout, ConfigError, ConfigLoadError,
    ConfigLoadStatus, ConfigStore, DEEP_DORMANT_SECS_MAX, DEEP_DORMANT_SECS_MIN,
    FullscreenAutoHide, HOVER_DELAY_MS_MAX, LEAVE_DELAY_MS_MAX, config_path_for_home,
};
use glance_core::diag;
use glance_core::machine::NotchConfig;
use glance_core::motion::{MotionSpeed, MotionSpeedTier};
use glance_core::store::{AsyncWriterConfig, StoreLoadError, StoreLoadStatus, StoreRepair};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);
static DIAG_LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

fn ensure_diag_started() -> &'static Path {
    DIAG_LOG_PATH
        .get_or_init(|| {
            let dir =
                std::env::temp_dir().join(format!("glance-config-diag-{}", std::process::id()));
            fs::remove_dir_all(&dir).ok();
            let path = dir.join("Glance.log");
            let _started = diag::start(diag::Config::new(&path));
            path
        })
        .as_path()
}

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
            schema_version: CONFIG_SCHEMA_VERSION,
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
        schema_version: CONFIG_SCHEMA_VERSION,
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

    let mut entries: Vec<String> = fs::read_dir(&config_dir)
        .expect("read config dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    entries.sort();
    assert_eq!(
        entries,
        vec!["config.toml".to_string(), "config.toml.bak".to_string()],
        "atomic save must leave zero orphan temp files and preserve .bak"
    );
    let backup_raw = fs::read_to_string(store.backup_path()).expect("read config backup");
    assert_eq!(
        AppConfig::from_toml_str(&backup_raw).expect("parse backup"),
        first,
        ".bak must preserve the previous valid configuration"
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

// REG-T117-2: see docs/regressions.md
#[test]
fn out_of_range_config_values_are_clamped_on_load_with_repairs_reported_and_logged() {
    let log_path = ensure_diag_started();
    let tmp = TempDir::new("clamp-on-load");
    let config_path = tmp.path().join("config.toml");
    fs::write(
        &config_path,
        r#"
            hover_delay_ms = 999999
            leave_delay_ms = 50000
            deep_dormant_secs = 0
            motion_speed = 9.0
            preferred_display_uuid = "   "
            selected_calendar_ids = ["", "work", "work", "  "]
        "#,
    )
    .expect("write out-of-range config");

    let store = ConfigStore::new(&config_path);
    let detailed = store.load_detailed();
    assert_eq!(detailed.status, StoreLoadStatus::Loaded);
    assert_eq!(detailed.value.hover_delay_ms, HOVER_DELAY_MS_MAX);
    assert_eq!(detailed.value.leave_delay_ms, LEAVE_DELAY_MS_MAX);
    assert_eq!(detailed.value.deep_dormant_secs, DEEP_DORMANT_SECS_MIN);
    assert_eq!(detailed.value.motion_speed, MotionSpeed::new(2.0));
    assert_eq!(detailed.value.preferred_display_uuid, None);
    assert_eq!(
        detailed.value.selected_calendar_ids,
        vec![String::from("work")]
    );

    assert!(detailed.repairs.contains(&StoreRepair::new(
        "hover_delay_ms",
        999_999u64,
        HOVER_DELAY_MS_MAX
    )));
    assert!(detailed.repairs.contains(&StoreRepair::new(
        "leave_delay_ms",
        50_000u64,
        LEAVE_DELAY_MS_MAX
    )));
    assert!(detailed.repairs.contains(&StoreRepair::new(
        "deep_dormant_secs",
        0u64,
        DEEP_DORMANT_SECS_MIN
    )));
    assert!(detailed.repairs.contains(&StoreRepair::new(
        "preferred_display_uuid",
        "empty",
        "none"
    )));
    assert!(
        detailed
            .repairs
            .iter()
            .any(|repair| repair.field == "motion_speed")
    );
    assert!(
        detailed
            .repairs
            .iter()
            .any(|repair| repair.field == "selected_calendar_ids")
    );

    // Upper-bound deep_dormant_secs also clamps via strict `load()`.
    fs::write(&config_path, "deep_dormant_secs = 9999\n").expect("write huge deep_dormant");
    let strict = store.load().expect("strict load clamps too");
    assert_eq!(strict.deep_dormant_secs, DEEP_DORMANT_SECS_MAX);

    // Non-finite motion_speed falls back to Balanced and is reported as a repair.
    fs::write(&config_path, "motion_speed = nan\n").expect("write nan motion_speed");
    let nan_load = store.load_detailed();
    assert_eq!(nan_load.value.motion_speed, MotionSpeed::DEFAULT);
    assert!(
        nan_load
            .repairs
            .contains(&StoreRepair::new("motion_speed", "non_finite", "1")),
        "nan motion_speed must be reported, got {:?}",
        nan_load.repairs
    );

    assert!(diag::flush(Duration::from_secs(2)));
    let log = fs::read_to_string(log_path).expect("read diag log");
    assert!(
        log.lines()
            .any(|line| line.contains(" code=store.repaired ")
                && line.contains(" store=config ")
                && line.contains(" field=hover_delay_ms ")
                && line.contains(" from=999999 ")
                && line.contains(" to=600")),
        "hover_delay_ms clamp must be logged via diag:\n{log}"
    );
    assert!(
        log.lines()
            .any(|line| line.contains(" code=store.repaired ")
                && line.contains(" store=config ")
                && line.contains(" field=deep_dormant_secs ")
                && line.contains(" from=0 ")
                && line.contains(" to=15")),
        "deep_dormant_secs clamp must be logged via diag:\n{log}"
    );
}

// REG-T117-2: see docs/regressions.md
#[test]
fn legacy_unversioned_config_loads_and_upgrades_while_future_schema_is_quarantined() {
    let log_path = ensure_diag_started();
    let tmp = TempDir::new("schema-upgrade");
    let config_path = tmp.path().join("config.toml");
    // Legacy v1.3.x config has no `schema_version` key.
    fs::write(
        &config_path,
        "hover_delay_ms = 200\ndeep_dormant_secs = 120\ncalendar_enabled = true\n",
    )
    .expect("write legacy config");

    let store = ConfigStore::new(&config_path);
    let legacy = store.load_detailed();
    assert_eq!(legacy.status, StoreLoadStatus::Loaded);
    assert!(legacy.was_legacy_unversioned());
    assert_eq!(legacy.value.schema_version, CONFIG_SCHEMA_VERSION);
    assert_eq!(legacy.value.hover_delay_ms, 200);
    assert_eq!(legacy.value.deep_dormant_secs, 120);
    assert!(legacy.value.calendar_enabled);

    // Saving writes `schema_version = 1`.
    store.save(&legacy.value).expect("upgrade config on save");
    let saved_raw = fs::read_to_string(&config_path).expect("read upgraded config");
    assert!(
        saved_raw.contains("schema_version = 1"),
        "upgraded config must persist schema_version:\n{saved_raw}"
    );

    // Future schema_version is rejected strictly and quarantined safely on recovery load.
    let future_path = tmp.path().join("future.toml");
    let future_raw = "schema_version = 99\nhover_delay_ms = 200\n";
    fs::write(&future_path, future_raw).expect("write future config");
    let future_store = ConfigStore::new(&future_path);
    assert!(matches!(
        future_store.load(),
        Err(ConfigError::IncompatibleSchema {
            found: 99,
            supported: CONFIG_SCHEMA_VERSION
        })
    ));

    let recovered = future_store.load_detailed();
    assert_eq!(recovered.value, AppConfig::default());
    assert_eq!(
        recovered.status,
        StoreLoadStatus::RecoveredFromCorrupt {
            reason: StoreLoadError::IncompatibleSchema {
                found: 99,
                supported: CONFIG_SCHEMA_VERSION,
            },
        }
    );
    let quarantined = recovered
        .quarantined
        .expect("future config must be quarantined");
    assert_eq!(
        fs::read_to_string(&quarantined).expect("read quarantined future config"),
        future_raw
    );

    assert!(diag::flush(Duration::from_secs(2)));
    let log = fs::read_to_string(log_path).expect("read diag log");
    assert!(
        log.lines()
            .any(|line| line.contains(" code=store.quarantine ")
                && line.contains(" store=config ")
                && line.contains(" reason=incompatible_schema")
                && line.contains(" found_version=99")),
        "incompatible config schema must be logged:\n{log}"
    );
}

// REG-T117-2: see docs/regressions.md
#[test]
fn corrupt_config_is_quarantined_logged_and_recovers_from_backup_when_present() {
    let log_path = ensure_diag_started();
    let tmp = TempDir::new("corrupt-quarantine");
    let config_path = tmp.path().join("config.toml");
    let store = ConfigStore::new(&config_path);

    let good_v1 = AppConfig {
        hover_delay_ms: 250,
        deep_dormant_secs: 120,
        ..AppConfig::default()
    };
    let good_v2 = AppConfig {
        hover_delay_ms: 350,
        deep_dormant_secs: 180,
        ..AppConfig::default()
    };
    store.save(&good_v1).expect("save v1");
    store.save(&good_v2).expect("save v2 so v1 is in .bak");

    fs::write(&config_path, "hover_delay_ms = [[[broken").expect("corrupt config.toml");

    let loaded = store.load_or_default();
    assert_eq!(loaded.config, good_v1);
    assert_eq!(
        loaded.status,
        ConfigLoadStatus::RecoveredFromBackup {
            reason: Some(ConfigLoadError::Parse),
        }
    );

    let quarantined_files: Vec<_> = fs::read_dir(tmp.path())
        .expect("read dir")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("config.toml.corrupt-"))
        .collect();
    assert_eq!(
        quarantined_files.len(),
        1,
        "corrupt config.toml must be preserved as a quarantine file: {quarantined_files:?}"
    );

    assert!(diag::flush(Duration::from_secs(2)));
    let log = fs::read_to_string(log_path).expect("read diag log");
    assert!(
        log.lines()
            .any(|line| line.contains(" code=store.quarantine ")
                && line.contains(" store=config ")
                && line.contains(" reason=parse")),
        "corrupt config quarantine must be logged:\n{log}"
    );
}

// REG-T117-1: see docs/regressions.md
#[test]
fn config_saver_coalesces_rapid_slider_drag_burst_off_the_main_thread() {
    let tmp = TempDir::new("config-saver-burst");
    let config_path = tmp.path().join("config.toml");
    let store = ConfigStore::new(&config_path);
    let saver = store
        .saver_with_config(AsyncWriterConfig {
            debounce: Duration::from_millis(120),
            max_coalesce: Duration::from_millis(300),
            shutdown_timeout: Duration::from_secs(2),
        })
        .expect("start config saver");

    let start = Instant::now();
    for detent in 0..50u64 {
        let hover_ms = (detent * 10).min(HOVER_DELAY_MS_MAX);
        saver.enqueue(AppConfig {
            hover_delay_ms: hover_ms,
            ..AppConfig::default()
        });
    }
    let enqueue_elapsed = start.elapsed();
    assert!(
        enqueue_elapsed < Duration::from_millis(15),
        "50 slider-drag enqueues must never block the main thread (took {enqueue_elapsed:?})"
    );

    assert!(saver.flush(Duration::from_secs(2)), "flush must finish");
    let metrics = saver.metrics();
    assert_eq!(metrics.enqueued_count, 50);
    assert_eq!(metrics.main_thread_saves, 0);
    assert!(
        metrics.writes_completed >= 1 && metrics.writes_completed <= 3,
        "expected coalesced background writes (1..=3), got {}",
        metrics.writes_completed
    );

    let persisted = store.load().expect("reload persisted config");
    assert_eq!(persisted.hover_delay_ms, 490);
}
