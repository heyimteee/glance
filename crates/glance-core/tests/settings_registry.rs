//! Seam: the declarative settings registry drives config keys/defaults, validation repairs,
//! `AppConfig::diff`, the Settings UI metadata view, and legacy TOML compatibility.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use glance_core::config::{AppConfig, CompactPillLayout, ConfigStore, FullscreenAutoHide};
use glance_core::motion::MotionSpeed;
use glance_core::settings_registry::{
    CONFIG_SCHEMA_VERSION, SETTING_REGISTRY, SettingControl, SettingId, SettingPage, SettingRange,
    SettingValue, page_settings, try_descriptor,
};
use glance_core::store::{StoreLoadStatus, StoreRepair};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-settings-registry-{}-{tag}-{id}",
            std::process::id()
        ));
        drop(fs::remove_dir_all(&dir));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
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
fn registry_covers_every_persisted_config_key_and_default() {
    let config = AppConfig::default();
    // TOML omits a `None` optional value; populate it so every persisted key is serialized.
    let mut complete = config.clone();
    complete.preferred_display_uuid = Some("UUID-TEST".into());
    let encoded = complete.to_toml_string().expect("serialize defaults");
    let parsed: toml::Value = toml::from_str(&encoded).expect("parse defaults toml");
    let keys: BTreeSet<&str> = parsed
        .as_table()
        .expect("config table")
        .keys()
        .map(String::as_str)
        .collect();
    let registry_keys: BTreeSet<&str> = SETTING_REGISTRY
        .iter()
        .map(|descriptor| descriptor.key())
        .collect();

    assert_eq!(
        keys, registry_keys,
        "every persisted AppConfig key must have exactly one registry row"
    );
    assert_eq!(
        SETTING_REGISTRY.len(),
        registry_keys.len(),
        "registry keys must be unique"
    );
    for descriptor in SETTING_REGISTRY {
        assert_eq!(descriptor.id.key(), descriptor.key());
        assert_eq!(
            config.setting_value(descriptor.id),
            descriptor.default,
            "AppConfig::default must come from the registry default for {}",
            descriptor.key()
        );
    }
    assert!(
        !registry_keys.contains("selected_calendar_ids"),
        "the dead legacy key must not be part of the registry"
    );
    let registry_ids: BTreeSet<SettingId> = SETTING_REGISTRY
        .iter()
        .map(|descriptor| descriptor.id)
        .collect();
    assert_eq!(
        registry_ids,
        SettingId::ALL.iter().copied().collect(),
        "the typed id list and the registry table must agree"
    );
    for id in SettingId::ALL {
        assert_eq!(SettingId::from_key(id.key()), Some(*id));
    }
}

#[test]
fn validation_and_clamps_are_driven_by_registry_bounds() {
    for id in [
        SettingId::HoverDelayMs,
        SettingId::LeaveDelayMs,
        SettingId::DeepDormantSecs,
    ] {
        let descriptor = try_descriptor(id).expect("descriptor exists");
        let (min, max) = descriptor
            .unsigned_bounds()
            .expect("unsigned setting has bounds");
        assert_eq!(
            descriptor.range,
            SettingRange::Unsigned { min, max },
            "bounds must come from one descriptor field"
        );

        if min > 0 {
            let mut below = AppConfig::default();
            below.set_setting_value(id, SettingValue::Unsigned(min - 1));
            let repairs = below.validate_in_place();
            assert_eq!(
                below.setting_value(id),
                SettingValue::Unsigned(min),
                "below-{} must clamp to the registry min for {}",
                min,
                descriptor.key()
            );
            assert!(
                repairs.contains(&StoreRepair::new(descriptor.key(), min - 1, min)),
                "clamp repair must come from the registry row for {}: {repairs:?}",
                descriptor.key()
            );
        }

        let mut above = AppConfig::default();
        above.set_setting_value(id, SettingValue::Unsigned(max.saturating_add(1)));
        let repairs = above.validate_in_place();
        assert_eq!(
            above.setting_value(id),
            SettingValue::Unsigned(max),
            "above-{} must clamp to the registry max for {}",
            max,
            descriptor.key()
        );
        assert!(
            repairs.contains(&StoreRepair::new(
                descriptor.key(),
                max.saturating_add(1),
                max
            )),
            "clamp repair must come from the registry row for {}: {repairs:?}",
            descriptor.key()
        );
    }

    // Schema-version validation comes from the schema-version descriptor.
    let schema = try_descriptor(SettingId::SchemaVersion).expect("schema descriptor");
    assert_eq!(
        schema.default,
        SettingValue::SchemaVersion(CONFIG_SCHEMA_VERSION)
    );
    for invalid in [0, CONFIG_SCHEMA_VERSION + 3] {
        let mut config = AppConfig {
            schema_version: invalid,
            ..AppConfig::default()
        };
        let repairs = config.validate_in_place();
        assert_eq!(config.schema_version, CONFIG_SCHEMA_VERSION);
        assert!(repairs.contains(&StoreRepair::new(
            "schema_version",
            invalid,
            CONFIG_SCHEMA_VERSION
        )));
    }

    // Optional-text repair comes from its descriptor rule.
    let display = try_descriptor(SettingId::PreferredDisplayUuid).expect("display descriptor");
    let mut config = AppConfig::default();
    config.set_setting_value(
        SettingId::PreferredDisplayUuid,
        SettingValue::OptionalText(Some("   ".into())),
    );
    let repairs = config.validate_in_place();
    assert_eq!(config.preferred_display_uuid, None);
    assert!(repairs.contains(&StoreRepair::new("preferred_display_uuid", "empty", "none")));
    assert!(
        display.rule != glance_core::settings_registry::SettingRule::None,
        "display descriptor declares its repair rule"
    );

    // Raw-float validation uses the registry's motion-speed range.
    let motion = try_descriptor(SettingId::MotionSpeed).expect("motion descriptor");
    let SettingRange::Float { min, max } = motion.range else {
        panic!("motion speed must declare a float range");
    };
    let high = AppConfig::from_toml_str(&format!("motion_speed = {}\n", f64::from(max) + 1.0))
        .expect("parse out-of-range motion speed");
    assert_eq!(high.motion_speed.get(), max);
    let low = AppConfig::from_toml_str(&format!("motion_speed = {}\n", f64::from(min) - 1.0))
        .expect("parse out-of-range motion speed");
    assert_eq!(low.motion_speed.get(), min);
}

#[test]
fn app_config_diff_reports_exact_changed_settings() {
    let base = AppConfig::default();
    assert!(base.diff(&base).is_empty());

    let mut changed = base.clone();
    changed.hover_delay_ms = 250;
    changed.preferred_display_uuid = Some("UUID-STUDIO-27".into());
    changed.motion_speed = MotionSpeed::new(2.0);
    changed.compact_pill_layout = CompactPillLayout::Minimal;

    let diff = base.diff(&changed);
    let ids: BTreeSet<SettingId> = diff.iter().map(|entry| entry.id).collect();
    assert_eq!(
        ids,
        BTreeSet::from([
            SettingId::HoverDelayMs,
            SettingId::PreferredDisplayUuid,
            SettingId::MotionSpeed,
            SettingId::CompactPillLayout,
        ]),
        "diff must report exactly the changed settings"
    );

    let hover = diff
        .iter()
        .find(|entry| entry.id == SettingId::HoverDelayMs)
        .expect("hover diff");
    assert_eq!(hover.key(), "hover_delay_ms");
    assert_eq!(hover.old, SettingValue::Unsigned(100));
    assert_eq!(hover.new, SettingValue::Unsigned(250));

    let display = diff
        .iter()
        .find(|entry| entry.id == SettingId::PreferredDisplayUuid)
        .expect("display diff");
    assert_eq!(display.key(), "preferred_display_uuid");
    assert_eq!(display.old, SettingValue::OptionalText(None));
    assert_eq!(
        display.new,
        SettingValue::OptionalText(Some("UUID-STUDIO-27".into()))
    );

    let motion = diff
        .iter()
        .find(|entry| entry.id == SettingId::MotionSpeed)
        .expect("motion diff");
    assert_eq!(motion.old, SettingValue::MotionSpeed(MotionSpeed::new(1.0)));
    assert_eq!(motion.new, SettingValue::MotionSpeed(MotionSpeed::new(2.0)));

    let compact = diff
        .iter()
        .find(|entry| entry.id == SettingId::CompactPillLayout)
        .expect("compact diff");
    assert_eq!(
        compact.old,
        SettingValue::CompactPillLayout(CompactPillLayout::Full)
    );
    assert_eq!(
        compact.new,
        SettingValue::CompactPillLayout(CompactPillLayout::Minimal)
    );

    // Every registry entry is diffable on its own.
    for descriptor in SETTING_REGISTRY {
        let mut single = base.clone();
        let original = single.setting_value(descriptor.id);
        let alternate = alternate_value(&original);
        assert_ne!(alternate, original);
        single.set_setting_value(descriptor.id, alternate.clone());
        let diff = base.diff(&single);
        assert_eq!(
            diff.len(),
            1,
            "changing only {} must report exactly one diff",
            descriptor.key()
        );
        assert_eq!(diff[0].id, descriptor.id);
        assert_eq!(diff[0].old, original);
        assert_eq!(diff[0].new, alternate);
    }
}

fn alternate_value(value: &SettingValue) -> SettingValue {
    match value {
        SettingValue::SchemaVersion(v) => SettingValue::SchemaVersion(v + 1),
        SettingValue::Unsigned(v) => SettingValue::Unsigned(v + 1),
        SettingValue::Bool(v) => SettingValue::Bool(!v),
        SettingValue::OptionalText(v) => SettingValue::OptionalText(match v {
            Some(_) => None,
            None => Some("alternate".into()),
        }),
        SettingValue::FullscreenAutoHide(v) => SettingValue::FullscreenAutoHide(match v {
            FullscreenAutoHide::Never => FullscreenAutoHide::NowPlayingOnly,
            FullscreenAutoHide::NowPlayingOnly => FullscreenAutoHide::AnyApp,
            FullscreenAutoHide::AnyApp => FullscreenAutoHide::Never,
        }),
        SettingValue::MotionSpeed(v) => {
            SettingValue::MotionSpeed(MotionSpeed::new(if (v.get() - 2.0).abs() < f32::EPSILON {
                0.5
            } else {
                2.0
            }))
        }
        SettingValue::CompactPillLayout(v) => SettingValue::CompactPillLayout(match v {
            CompactPillLayout::Full => CompactPillLayout::Minimal,
            CompactPillLayout::Minimal => CompactPillLayout::None,
            CompactPillLayout::None => CompactPillLayout::Full,
        }),
    }
}

#[test]
fn ui_metadata_view_covers_every_preference_once() {
    let general = page_settings(SettingPage::General);
    let media = page_settings(SettingPage::MediaAndCalendar);
    assert!(page_settings(SettingPage::MemoryAndPerformance).is_empty());

    let ids: Vec<SettingId> = general
        .iter()
        .chain(media.iter())
        .map(|row| row.id)
        .collect();
    let unique: BTreeSet<SettingId> = ids.iter().copied().collect();
    assert_eq!(
        ids.len(),
        unique.len(),
        "a setting must not appear on more than one page"
    );
    let preferences: BTreeSet<SettingId> = SETTING_REGISTRY
        .iter()
        .filter(|descriptor| descriptor.id != SettingId::SchemaVersion)
        .map(|descriptor| descriptor.id)
        .collect();
    assert_eq!(
        unique, preferences,
        "every persisted preference must render on exactly one page"
    );

    for rows in [&general, &media] {
        assert!(
            rows.windows(2).all(|pair| pair[0].order <= pair[1].order),
            "rows must be ordered by descriptor order"
        );
        for row in rows {
            assert!(!row.label.is_empty(), "{} needs a label", row.key);
            assert!(!row.detail.is_empty(), "{} needs detail", row.key);
            assert!(!row.section.is_empty(), "{} needs a section", row.key);
            assert!(!row.ui_id.is_empty(), "{} needs a UI id", row.key);
            assert!(
                !matches!(row.control, SettingControl::Internal),
                "rendered row {} must have a control",
                row.key
            );
            let descriptor = try_descriptor(row.id).expect("descriptor exists");
            assert_eq!(descriptor.ui_metadata().as_ref(), Some(row));
            if matches!(
                row.control,
                SettingControl::Segmented(_) | SettingControl::Presets { .. }
            ) {
                let labels = descriptor.option_labels().expect("option labels");
                assert!(!labels.is_empty());
                assert!(
                    descriptor.index_of(row.default).is_some(),
                    "default for {} must exist among its control options",
                    row.key
                );
            }
        }
    }
}

#[test]
fn legacy_config_with_selected_calendar_ids_loads_cleanly() {
    let tmp = TempDir::new("legacy-calendar-ids");
    let path = tmp.path().join("config.toml");
    fs::write(
        &path,
        r#"
            hover_delay_ms = 200
            calendar_enabled = true
            selected_calendar_ids = ["cal-work", "cal-personal"]
        "#,
    )
    .expect("write legacy config");

    let store = ConfigStore::new(&path);
    let detailed = store.load_detailed();
    assert_eq!(detailed.status, StoreLoadStatus::Loaded);
    assert_eq!(detailed.value.hover_delay_ms, 200);
    assert!(detailed.value.calendar_enabled);
    assert!(
        detailed.repairs.is_empty(),
        "the removed dead key must load cleanly with no repairs: {:?}",
        detailed.repairs
    );
    let strict = store.load().expect("strict load accepts legacy key");
    assert_eq!(strict, detailed.value);

    let parsed =
        AppConfig::from_toml_str("hover_delay_ms = 150\nselected_calendar_ids = [\"cal-work\"]\n")
            .expect("legacy key ignored by serde");
    assert_eq!(parsed.hover_delay_ms, 150);

    store.save(&detailed.value).expect("save upgraded config");
    let saved = fs::read_to_string(&path).expect("read saved config");
    assert!(
        !saved.contains("selected_calendar_ids"),
        "the removed field must not be written back: {saved}"
    );
    assert_eq!(store.load().expect("reload saved config"), detailed.value);
}
