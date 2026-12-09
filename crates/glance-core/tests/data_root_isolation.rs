//! Data-root isolation (#84): the shipped bundle id keeps the user's existing
//! `~/Library/Application Support/Glance` location, every other identity gets its own
//! non-production folder, and an explicit temp root wins for harnesses. A dev build can
//! never read or write the production config through the config seam.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use glance_core::config::{AppConfig, ConfigLoadStatus, ConfigStore, config_path_for_home};
use glance_core::data_root::{
    DATA_DIR_ENV, DataRoot, DataRootError, PRODUCTION_BUNDLE_ID, PRODUCTION_FOLDER,
};
use glance_core::drop_payload::drop_cache_path_for_home;
use glance_core::shelf::shelf_path_for_home;

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "glance-data-root-{}-{tag}-{id}",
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

fn application_support(home: &Path) -> PathBuf {
    home.join("Library").join("Application Support")
}

#[test]
fn the_production_bundle_keeps_every_existing_path() {
    let home = Path::new("/Users/example");
    let root = DataRoot::for_bundle(home, Some(PRODUCTION_BUNDLE_ID));

    assert!(root.is_production());
    assert_eq!(
        root.root(),
        application_support(home).join(PRODUCTION_FOLDER)
    );
    assert_eq!(root.config_path(), config_path_for_home(home));
    assert_eq!(root.shelf_path(), shelf_path_for_home(home));
    assert_eq!(root.drop_cache_dir(), drop_cache_path_for_home(home));
}

// REG-101: see docs/regressions.md
#[test]
fn every_non_production_identity_resolves_somewhere_else() {
    let home = Path::new("/Users/example");
    let production = DataRoot::for_bundle(home, Some(PRODUCTION_BUNDLE_ID));
    let identities = [
        "com.heyimteee.glance.dev",
        "com.heyimteee.glance.dev.gate",
        "com.heyimteee.glance.dev.probe",
        "com.example.other",
        "Glance",
        "glance",
        "Glance Dev",
        "",
    ];
    let mut roots = Vec::new();
    for bundle_id in identities {
        let root = DataRoot::for_bundle(home, Some(bundle_id));
        assert_ne!(
            root.root(),
            production.root(),
            "bundle {bundle_id:?} must not resolve to the production data root"
        );
        assert_ne!(
            root.config_path(),
            production.config_path(),
            "bundle {bundle_id:?} must not resolve to the production config"
        );
        assert!(!root.is_production());
        assert!(
            root.root().starts_with(application_support(home)),
            "bundle {bundle_id:?} stays under Application Support"
        );
        roots.push(root.root().to_path_buf());
    }

    let unbundled = DataRoot::for_bundle(home, None);
    assert!(!unbundled.is_production());
    assert_ne!(unbundled.root(), production.root());
    assert_eq!(
        unbundled.root(),
        application_support(home).join("Glance Dev"),
        "an unbundled test binary must fall back to a clearly non-production folder"
    );
}

#[test]
fn distinct_dev_identities_get_distinct_folders() {
    let home = Path::new("/Users/example");
    let gate = DataRoot::for_bundle(home, Some("com.heyimteee.glance.dev.gate"));
    let plain = DataRoot::for_bundle(home, Some("com.heyimteee.glance.dev"));
    let probe = DataRoot::for_bundle(home, Some("com.heyimteee.glance.dev.probe"));
    assert_ne!(gate.root(), plain.root());
    assert_ne!(gate.root(), probe.root());
    assert_ne!(plain.root(), probe.root());
}

#[test]
fn a_hostile_bundle_id_cannot_escape_application_support() {
    let home = Path::new("/Users/example");
    let root = DataRoot::for_bundle(home, Some("../../../../tmp/evil"));
    assert!(root.root().starts_with(application_support(home)));
    assert!(
        !root
            .root()
            .components()
            .any(|part| part.as_os_str() == ".."),
        "bundle-derived folder must not contain a parent traversal: {}",
        root.root().display()
    );
}

// REG-100: see docs/regressions.md
#[test]
fn an_explicit_data_dir_wins_for_harnesses() {
    let home = Path::new("/Users/example");
    let temp = TempDir::new("explicit");
    let root = DataRoot::resolve_from(home, Some(PRODUCTION_BUNDLE_ID), Some(temp.path()))
        .expect("explicit root");
    assert_eq!(root.root(), temp.path());
    assert!(!root.is_production());
    assert_eq!(root.config_path(), temp.path().join("config.toml"));
}

#[test]
fn an_explicit_data_dir_must_be_absolute() {
    let home = Path::new("/Users/example");
    let err = DataRoot::resolve_from(
        home,
        Some("com.heyimteee.glance.dev"),
        Some(Path::new("tmp/glance")),
    )
    .expect_err("relative override must be refused");
    assert!(matches!(err, DataRootError::RelativeOverride));
}

#[test]
fn a_dev_identity_cannot_be_pointed_at_the_production_root() {
    let home = Path::new("/Users/example");
    let production = DataRoot::for_bundle(home, Some(PRODUCTION_BUNDLE_ID));
    let err = DataRoot::resolve_from(
        home,
        Some("com.heyimteee.glance.dev"),
        Some(production.root()),
    )
    .expect_err("a dev identity must refuse the production data root");
    assert!(matches!(err, DataRootError::ProductionOverride { .. }));

    let disguised = production
        .root()
        .join("..")
        .join(PRODUCTION_FOLDER)
        .join("nested");
    let err = DataRoot::resolve_from(home, Some("com.heyimteee.glance.dev"), Some(&disguised))
        .expect_err("a ..-disguised production path must be refused");
    assert!(matches!(err, DataRootError::ProductionOverride { .. }));
}

// REG-151: see docs/regressions.md
#[test]
fn a_nonexistent_leaf_under_a_symlinked_production_ancestor_is_refused() {
    let home = TempDir::new("symlink-home");
    let production = DataRoot::production_dir(home.path());
    fs::create_dir_all(&production).expect("production dir");
    let link = application_support(home.path()).join("GlanceLink");
    std::os::unix::fs::symlink(&production, &link).expect("production symlink");

    // The leaf does not exist yet, so canonicalize(override) fails. The nearest existing
    // ancestor is the symlink; resolving it must still see the production directory.
    let override_path = link.join("NewLeaf");
    assert!(!override_path.exists());
    let err = DataRoot::resolve_from(
        home.path(),
        Some("com.heyimteee.glance.dev"),
        Some(&override_path),
    )
    .expect_err("a missing leaf under a symlinked production ancestor must be refused");
    assert!(matches!(err, DataRootError::ProductionOverride { .. }));
}

#[test]
fn the_data_dir_environment_variable_is_the_documented_override() {
    assert_eq!(DATA_DIR_ENV, "GLANCE_DATA_DIR");
}

// REG-100: see docs/regressions.md
#[test]
fn a_dev_build_writing_config_never_touches_the_production_file() {
    let home = TempDir::new("headless-home");
    let production_path = config_path_for_home(home.path());
    fs::create_dir_all(production_path.parent().expect("production parent"))
        .expect("create production dir");
    let production_bytes = b"hover_delay_ms = 111\nleave_delay_ms = 222\n";
    fs::write(&production_path, production_bytes).expect("seed production config");

    let dev_root = DataRoot::for_bundle(home.path(), Some("com.heyimteee.glance.dev"));
    let dev_store = ConfigStore::new(dev_root.config_path());
    let first_launch = dev_store.load_or_default();
    assert_eq!(first_launch.config, AppConfig::default());
    assert_eq!(first_launch.status, ConfigLoadStatus::Missing);
    let dev_config = AppConfig {
        hover_delay_ms: 555,
        calendar_enabled: true,
        ..AppConfig::default()
    };
    dev_store.save(&dev_config).expect("save dev config");

    assert_eq!(
        fs::read(&production_path).expect("read production config"),
        production_bytes,
        "the .dev build mutated the user's production config"
    );
    assert_eq!(
        dev_store.load().expect("read dev config").hover_delay_ms,
        555
    );
    assert_ne!(dev_store.path(), production_path.as_path());
}

// REG-100: see docs/regressions.md
#[test]
fn a_dev_build_never_creates_the_production_data_directory() {
    let home = TempDir::new("headless-absent");
    let production = DataRoot::for_bundle(home.path(), Some(PRODUCTION_BUNDLE_ID));
    assert!(!production.root().exists());

    let dev_root = DataRoot::for_bundle(home.path(), Some("com.heyimteee.glance.dev.gate"));
    let store = ConfigStore::new(dev_root.config_path());
    store
        .save(&AppConfig {
            universal_media_remote: false,
            ..AppConfig::default()
        })
        .expect("save dev config");

    assert!(
        !production.root().exists(),
        "writing a dev config created the production data directory"
    );
    assert!(!production.config_path().exists());
}
