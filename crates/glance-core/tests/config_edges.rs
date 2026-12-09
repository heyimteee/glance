//! Persistence seam edges: strict load errors, corrupt/unreadable fallback, atomic-save failure
//! cleanup and the config error contract. Expected messages/behaviour are the v1.3.0 spec.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use glance_core::config::{
    AppConfig, ConfigError, ConfigLoadStatus, ConfigStore, config_path_for_home,
    default_config_path,
};
use glance_core::data_root::DataRoot;
use glance_core::machine::NotchConfig;

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "glance-config-edges-{}-{tag}-{id}",
            std::process::id()
        ));
        drop(fs::remove_dir_all(&path));
        fs::create_dir_all(&path).expect("temp dir");
        Self(path)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

#[test]
fn config_errors_display_and_expose_their_sources() {
    use std::error::Error as _;
    let missing = ConfigError::MissingHomeDir;
    assert!(missing.to_string().contains("HOME"));
    assert!(missing.source().is_none());

    let io = ConfigError::Io {
        path: PathBuf::from("/tmp/x.toml"),
        source: std::io::Error::other("boom"),
    };
    assert!(io.to_string().contains("/tmp/x.toml"));
    assert!(io.source().is_some());

    let parse = AppConfig::from_toml_str("hover_delay_ms = \"nope\"").expect_err("parse error");
    assert!(parse.to_string().contains("parse"));
    assert!(parse.source().is_some());

    let incompatible =
        AppConfig::from_toml_str("schema_version = 42").expect_err("future schema version error");
    assert!(matches!(
        incompatible,
        ConfigError::IncompatibleSchema {
            found: 42,
            supported: 1
        }
    ));
    assert!(incompatible.to_string().contains("42"));
    assert!(incompatible.source().is_none());
}

#[test]
fn paths_default_location_and_notch_config_conversion_match_the_spec() {
    let home = Path::new("/Users/example");
    assert_eq!(
        config_path_for_home(home),
        PathBuf::from("/Users/example/Library/Application Support/Glance/config.toml")
    );
    let default = default_config_path().expect("HOME is set in the test environment");
    let resolved = DataRoot::resolve().expect("test data root");
    assert_eq!(default, resolved.config_path());
    assert!(
        !resolved.is_production(),
        "an unbundled test process must never resolve the production data root"
    );
    assert!(
        !default.ends_with("Library/Application Support/Glance/config.toml"),
        "an unbundled test process resolved the production config: {}",
        default.display()
    );
    let store = ConfigStore::default_location().expect("default location");
    assert_eq!(store.path(), default.as_path());

    let config = AppConfig {
        hover_delay_ms: 250,
        deep_dormant_secs: 45,
        ..AppConfig::default()
    };
    let notch: NotchConfig = (&config).into();
    assert_eq!(notch.hover_delay.as_millis(), 250);
    assert_eq!(notch.deep_dormant_timeout.as_secs(), 45);
}

#[test]
fn strict_load_reports_missing_and_unreadable_files() {
    let tmp = TempDir::new("strict");
    let store = ConfigStore::new(tmp.path().join("missing.toml"));
    let err = store.load().expect_err("missing file is an error");
    assert!(matches!(err, ConfigError::Io { .. }));

    let dir_as_file = tmp.path().join("config.toml");
    fs::create_dir_all(&dir_as_file).expect("dir at config path");
    let loaded = store_with(&dir_as_file).load_or_default();
    assert_eq!(loaded.config, AppConfig::default());
    assert!(matches!(
        loaded.status,
        ConfigLoadStatus::RecoveredFromCorrupt { .. }
    ));
}

fn store_with(path: &Path) -> ConfigStore {
    ConfigStore::new(path)
}

#[test]
fn atomic_save_cleans_up_when_the_parent_or_destination_is_unwritable() {
    let tmp = TempDir::new("save-errors");
    let parent_file = tmp.path().join("not-a-dir");
    fs::write(&parent_file, b"x").expect("parent file");
    let store = ConfigStore::new(parent_file.join("config.toml"));
    let err = store
        .save(&AppConfig::default())
        .expect_err("parent is a file");
    assert!(matches!(err, ConfigError::Io { .. }));
    assert!(!store.path().exists());

    // A directory at the destination makes the final rename fail and removes the temp file.
    let destination_dir = tmp.path().join("destination-dir");
    fs::create_dir_all(&destination_dir).expect("destination dir");
    let store = ConfigStore::new(&destination_dir);
    let err = store
        .save(&AppConfig::default())
        .expect_err("rename onto a directory");
    assert!(matches!(err, ConfigError::Io { .. }));
    let leftovers: Vec<_> = fs::read_dir(tmp.path())
        .expect("read temp")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name())
        .filter(|name| name.to_string_lossy().contains(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "no temp files may remain: {leftovers:?}"
    );
}

#[test]
fn a_bare_file_name_saves_in_the_current_directory() {
    let name = format!(".glance-config-edge-{}.toml", std::process::id());
    let store = ConfigStore::new(&name);
    let config = AppConfig {
        hover_delay_ms: 333,
        ..AppConfig::default()
    };
    store.save(&config).expect("bare relative save");
    assert_eq!(store.load().expect("reload").hover_delay_ms, 333);
    drop(fs::remove_file(&name));
}
