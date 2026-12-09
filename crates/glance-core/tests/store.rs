use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use glance_core::diag;
use glance_core::store::{
    AsyncStoreWriter, AsyncWriterConfig, CoalescedSaver, Store, StoreError, StoreLoadError,
    StoreLoadStatus, StoreRepair,
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);
static DIAG_LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

fn ensure_diag_started() -> &'static Path {
    DIAG_LOG_PATH
        .get_or_init(|| {
            let dir =
                std::env::temp_dir().join(format!("glance-store-diag-{}", std::process::id()));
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
            "glance-store-test-{}-{tag}-{id}",
            std::process::id()
        ));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SampleDoc {
    #[serde(default)]
    count: u32,
    #[serde(default)]
    label: String,
}

impl Default for SampleDoc {
    fn default() -> Self {
        Self {
            count: 10,
            label: String::from("default"),
        }
    }
}

fn clamp_sample(doc: &mut SampleDoc) -> Vec<StoreRepair> {
    let mut repairs = Vec::new();
    let clamped = doc.count.clamp(1, 100);
    if clamped != doc.count {
        repairs.push(StoreRepair::new("count", doc.count, clamped));
        doc.count = clamped;
    }
    if doc.label.trim().is_empty() {
        repairs.push(StoreRepair::new("label", "empty", "default"));
        doc.label = String::from("default");
    }
    repairs
}

#[test]
fn atomic_json_save_creates_parent_dirs_preserves_backup_and_leaves_no_temp_files() {
    let tmp = TempDir::new("atomic");
    let nested_dir = tmp.path().join("nested").join("store");
    let file_path = nested_dir.join("prefs.json");
    let store: Store<SampleDoc> = Store::json(&file_path, 1).with_name("sample_atomic");

    let first = SampleDoc {
        count: 25,
        label: String::from("first"),
    };
    store.save(&first).expect("save first doc");
    assert!(file_path.exists());
    assert!(
        !store.backup_path().exists(),
        "first save has no prior file to back up"
    );

    let raw_first = fs::read_to_string(&file_path).expect("read first JSON");
    assert!(
        raw_first.contains("\"schema_version\": 1"),
        "saved JSON must stamp schema_version: {raw_first}"
    );

    let second = SampleDoc {
        count: 77,
        label: String::from("second"),
    };
    store.save(&second).expect("save second doc");

    assert_eq!(store.load_strict().expect("reload second"), second);
    assert!(
        store.backup_path().exists(),
        "overwrite must preserve prior valid document in .bak"
    );
    let backup_raw = fs::read_to_string(store.backup_path()).expect("read .bak");
    let (backup_doc, _, _) = store.decode_str(&backup_raw).expect("decode .bak");
    assert_eq!(backup_doc, first);

    let mut entries: Vec<String> = fs::read_dir(&nested_dir)
        .expect("read dir")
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
        vec!["prefs.json".to_string(), "prefs.json.bak".to_string()],
        "atomic save must leave zero orphan temp files"
    );
}

#[test]
fn backup_recovery_restores_last_known_good_when_primary_is_missing_or_corrupt() {
    let log_path = ensure_diag_started();
    let tmp = TempDir::new("backup-recovery");
    let file_path = tmp.path().join("state.json");
    let store: Store<SampleDoc> = Store::json(&file_path, 1).with_name("sample_backup");

    let v1 = SampleDoc {
        count: 42,
        label: String::from("good-v1"),
    };
    let v2 = SampleDoc {
        count: 84,
        label: String::from("good-v2"),
    };
    store.save(&v1).expect("save v1");
    store.save(&v2).expect("save v2 (v1 now in .bak)");

    // Case 1: Primary missing -> recovers from .bak.
    fs::remove_file(&file_path).expect("remove primary");
    let missing_primary = store.load_or_default(clamp_sample);
    assert_eq!(missing_primary.value, v1);
    assert_eq!(
        missing_primary.status,
        StoreLoadStatus::RecoveredFromBackup { reason: None }
    );
    assert!(missing_primary.quarantined.is_none());

    // Case 2: Primary corrupted -> quarantines corrupt primary and recovers from .bak.
    fs::write(&file_path, "{broken json").expect("corrupt primary");
    let corrupt_primary = store.load_or_default(clamp_sample);
    assert_eq!(corrupt_primary.value, v1);
    assert_eq!(
        corrupt_primary.status,
        StoreLoadStatus::RecoveredFromBackup {
            reason: Some(StoreLoadError::Parse),
        }
    );
    let quarantined = corrupt_primary
        .quarantined
        .expect("corrupt primary must be quarantined");
    assert!(quarantined.exists());
    assert_eq!(
        fs::read_to_string(&quarantined).expect("read quarantine"),
        "{broken json"
    );

    assert!(diag::flush(Duration::from_secs(2)));
    let log = fs::read_to_string(log_path).expect("read diag log");
    assert!(
        log.lines()
            .any(|line| line.contains(" code=store.quarantine ")
                && line.contains(" store=sample_backup ")
                && line.contains(" reason=parse")),
        "quarantine event must be logged:\n{log}"
    );
    assert!(
        log.lines()
            .any(|line| line.contains(" code=store.recovered_from_backup ")
                && line.contains(" store=sample_backup ")),
        "backup recovery must be logged:\n{log}"
    );
}

#[test]
fn saving_over_a_corrupt_primary_does_not_clobber_a_valid_backup() {
    let tmp = TempDir::new("keep-good-bak");
    let file_path = tmp.path().join("state.json");
    let store: Store<SampleDoc> = Store::json(&file_path, 1).with_name("sample_keep_bak");

    let v1 = SampleDoc {
        count: 11,
        label: String::from("v1"),
    };
    let v2 = SampleDoc {
        count: 22,
        label: String::from("v2"),
    };
    store.save(&v1).expect("save v1");
    store.save(&v2).expect("save v2");

    // Corrupt primary directly on disk, then overwrite via save(v3).
    fs::write(&file_path, "<<<garbage>>>").expect("corrupt primary");
    let v3 = SampleDoc {
        count: 33,
        label: String::from("v3"),
    };
    store.save(&v3).expect("save v3 over corrupt primary");

    // `.bak` must still contain valid `v1`, never `<<<garbage>>>`.
    let backup_raw = fs::read_to_string(store.backup_path()).expect("read .bak");
    let (backup_doc, _, _) = store.decode_str(&backup_raw).expect("backup stays valid");
    assert_eq!(backup_doc, v1);
    assert_eq!(store.load_strict().expect("load v3"), v3);
}

#[test]
fn corrupt_json_and_invalid_utf8_are_quarantined_logged_and_fall_back_to_default() {
    let log_path = ensure_diag_started();
    let tmp = TempDir::new("corrupt-and-utf8");

    // Corrupt JSON without backup.
    let json_path = tmp.path().join("broken.json");
    let json_store: Store<SampleDoc> = Store::json(&json_path, 1).with_name("sample_corrupt_json");
    fs::write(&json_path, "{\"count\": \"nope\"").expect("write bad json");
    let loaded = json_store.load_or_default(clamp_sample);
    assert_eq!(loaded.value, SampleDoc::default());
    assert_eq!(
        loaded.status,
        StoreLoadStatus::RecoveredFromCorrupt {
            reason: StoreLoadError::Parse,
        }
    );
    let q_json = loaded.quarantined.expect("corrupt json quarantined");
    assert!(q_json.exists());
    assert!(
        q_json
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("broken.json.corrupt-"))
    );
    assert_eq!(
        fs::read_to_string(&q_json).expect("read quarantined json"),
        "{\"count\": \"nope\""
    );

    // Invalid UTF-8 bytes without backup.
    let utf8_path = tmp.path().join("binary.json");
    let utf8_store: Store<SampleDoc> = Store::json(&utf8_path, 1).with_name("sample_bad_utf8");
    let bad_bytes = [0xff, 0xfe, 0x00, 0x80];
    fs::write(&utf8_path, bad_bytes).expect("write invalid utf8");
    let loaded_utf8 = utf8_store.load_or_default(clamp_sample);
    assert_eq!(loaded_utf8.value, SampleDoc::default());
    assert_eq!(
        loaded_utf8.status,
        StoreLoadStatus::RecoveredFromCorrupt {
            reason: StoreLoadError::InvalidUtf8,
        }
    );
    let q_utf8 = loaded_utf8.quarantined.expect("invalid utf8 quarantined");
    assert_eq!(
        fs::read(&q_utf8).expect("read quarantined bytes"),
        bad_bytes
    );

    assert!(diag::flush(Duration::from_secs(2)));
    let log = fs::read_to_string(log_path).expect("read diag log");
    assert!(
        log.lines()
            .any(|line| line.contains(" code=store.quarantine ")
                && line.contains(" store=sample_corrupt_json ")
                && line.contains(" reason=parse")
                && line.contains(" path=h:")),
        "corrupt json quarantine must log hashed path and reason:\n{log}"
    );
    assert!(
        log.lines()
            .any(|line| line.contains(" code=store.quarantine ")
                && line.contains(" store=sample_bad_utf8 ")
                && line.contains(" reason=invalid_utf8")),
        "invalid utf8 quarantine must log:\n{log}"
    );
    assert!(
        !log.contains(&json_path.display().to_string()),
        "raw filesystem path must never leak into public log fields:\n{log}"
    );
}

// REG-T117-2: see docs/regressions.md
#[test]
fn legacy_unversioned_files_load_and_upgrade_while_future_schema_versions_are_quarantined() {
    let log_path = ensure_diag_started();
    let tmp = TempDir::new("schema-version");
    let path = tmp.path().join("doc.json");
    let store: Store<SampleDoc> = Store::json(&path, 1).with_name("sample_schema");

    // Legacy file omitting `schema_version` loads cleanly.
    fs::write(&path, r#"{"count": 55, "label": "legacy"}"#).expect("write legacy json");
    let legacy = store.load_or_default(clamp_sample);
    assert_eq!(legacy.status, StoreLoadStatus::Loaded);
    assert!(legacy.was_legacy_unversioned());
    assert_eq!(legacy.loaded_schema_version, None);
    assert_eq!(
        legacy.value,
        SampleDoc {
            count: 55,
            label: String::from("legacy"),
        }
    );

    // Saving upgrades the file to carry `schema_version: 1`.
    store.save(&legacy.value).expect("upgrade on save");
    let upgraded_raw = fs::read_to_string(&path).expect("read upgraded json");
    assert!(upgraded_raw.contains("\"schema_version\": 1"));
    let reloaded = store.load_or_default(clamp_sample);
    assert_eq!(reloaded.loaded_schema_version, Some(1));
    assert!(!reloaded.was_legacy_unversioned());

    // Future schema version `99` fails strict load and is quarantined on recovery load.
    let future_path = tmp.path().join("future.json");
    let future_store: Store<SampleDoc> = Store::json(&future_path, 1).with_name("sample_future");
    let future_payload = r#"{"schema_version": 99, "count": 50, "new_v99_field": [1, 2, 3]}"#;
    fs::write(&future_path, future_payload).expect("write future schema doc");

    let strict_err = future_store
        .load_strict()
        .expect_err("future schema version must be rejected");
    assert!(matches!(
        strict_err,
        StoreError::IncompatibleSchema {
            found: 99,
            supported: 1
        }
    ));

    let recovered = future_store.load_or_default(clamp_sample);
    assert_eq!(recovered.value, SampleDoc::default());
    assert_eq!(
        recovered.status,
        StoreLoadStatus::RecoveredFromCorrupt {
            reason: StoreLoadError::IncompatibleSchema {
                found: 99,
                supported: 1,
            },
        }
    );
    let quarantined = recovered
        .quarantined
        .expect("future schema file must be quarantined instead of clobbered");
    assert_eq!(
        fs::read_to_string(&quarantined).expect("read quarantined future file"),
        future_payload
    );

    // Schema version `0` is also invalid and quarantined.
    let zero_path = tmp.path().join("zero.json");
    let zero_store: Store<SampleDoc> = Store::json(&zero_path, 1).with_name("sample_zero_ver");
    fs::write(&zero_path, r#"{"schema_version": 0, "count": 5}"#).expect("write v0");
    let zero_loaded = zero_store.load_or_default(clamp_sample);
    assert_eq!(
        zero_loaded.status,
        StoreLoadStatus::RecoveredFromCorrupt {
            reason: StoreLoadError::IncompatibleSchema {
                found: 0,
                supported: 1,
            },
        }
    );
    assert!(zero_loaded.quarantined.is_some());

    assert!(diag::flush(Duration::from_secs(2)));
    let log = fs::read_to_string(log_path).expect("read diag log");
    assert!(
        log.lines()
            .any(|line| line.contains(" code=store.quarantine ")
                && line.contains(" store=sample_future ")
                && line.contains(" reason=incompatible_schema")
                && line.contains(" found_version=99")
                && line.contains(" supported_version=1")),
        "future schema quarantine must log version metadata:\n{log}"
    );
}

#[test]
fn validation_hook_clamps_values_reports_repairs_and_logs_via_diag() {
    let log_path = ensure_diag_started();
    let tmp = TempDir::new("validation");
    let path = tmp.path().join("validated.json");
    let store: Store<SampleDoc> = Store::json(&path, 1).with_name("sample_validate");
    fs::write(
        &path,
        r#"{"schema_version": 1, "count": 9999, "label": "   "}"#,
    )
    .expect("write out-of-range json");

    let loaded = store.load_or_default(clamp_sample);
    assert_eq!(loaded.status, StoreLoadStatus::Loaded);
    assert_eq!(
        loaded.value,
        SampleDoc {
            count: 100,
            label: String::from("default"),
        }
    );
    assert_eq!(
        loaded.repairs,
        vec![
            StoreRepair::new("count", 9999, 100),
            StoreRepair::new("label", "empty", "default"),
        ]
    );

    assert!(diag::flush(Duration::from_secs(2)));
    let log = fs::read_to_string(log_path).expect("read diag log");
    assert!(
        log.lines()
            .any(|line| line.contains(" code=store.repaired ")
                && line.contains(" store=sample_validate ")
                && line.contains(" field=count ")
                && line.contains(" from=9999 ")
                && line.contains(" to=100")),
        "repair event must be logged:\n{log}"
    );
}

// REG-T117-1: see docs/regressions.md
#[test]
fn coalesced_async_writer_never_blocks_caller_coalesces_burst_and_flushes_latest() {
    let tmp = TempDir::new("coalesce");
    let path = tmp.path().join("burst.json");
    let store: Store<SampleDoc> = Store::json(&path, 1).with_name("sample_burst");
    let writer: CoalescedSaver<SampleDoc> = AsyncStoreWriter::start_with_config(
        store.clone(),
        AsyncWriterConfig {
            debounce: Duration::from_millis(120),
            max_coalesce: Duration::from_millis(300),
            shutdown_timeout: Duration::from_secs(2),
        },
    )
    .expect("start async writer");

    let burst_start = Instant::now();
    for i in 1..=50u32 {
        writer.enqueue(SampleDoc {
            count: i,
            label: format!("detent-{i}"),
        });
    }
    let burst_elapsed = burst_start.elapsed();
    assert!(
        burst_elapsed < Duration::from_millis(15),
        "50 rapid enqueues must not block the calling thread (took {burst_elapsed:?})"
    );

    assert!(
        writer.flush(Duration::from_secs(2)),
        "flush must complete within timeout"
    );

    let metrics = writer.metrics();
    assert_eq!(metrics.enqueued_count, 50);
    assert_eq!(
        metrics.main_thread_saves, 0,
        "zero disk writes may run on the caller thread"
    );
    assert!(
        metrics.writes_completed >= 1 && metrics.writes_completed <= 3,
        "50 rapid updates must coalesce to 1-3 disk writes, got {}",
        metrics.writes_completed
    );
    assert_eq!(metrics.writes_failed, 0);

    let persisted = store.load_strict().expect("load persisted burst");
    assert_eq!(
        persisted,
        SampleDoc {
            count: 50,
            label: String::from("detent-50"),
        }
    );
}

#[test]
fn async_writer_coalesces_burst_over_debounce_window_without_explicit_flush() {
    let tmp = TempDir::new("debounce-natural");
    let path = tmp.path().join("debounce.json");
    let store: Store<SampleDoc> = Store::json(&path, 1).with_name("sample_debounce");
    let writer = AsyncStoreWriter::start_with_config(
        store.clone(),
        AsyncWriterConfig {
            debounce: Duration::from_millis(80),
            max_coalesce: Duration::from_millis(250),
            shutdown_timeout: Duration::from_secs(2),
        },
    )
    .expect("start async writer");

    let start = Instant::now();
    for i in 1..=50u32 {
        writer.enqueue(SampleDoc {
            count: i,
            label: format!("step-{i}"),
        });
    }
    assert!(
        start.elapsed() < Duration::from_millis(5),
        "50 enqueues must complete in < 5 ms on caller thread"
    );

    // Wait for the debounce timer to fire naturally without calling `flush()`.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if writer.metrics().writes_completed >= 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "debounced background write never fired"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    let metrics = writer.metrics();
    assert_eq!(metrics.enqueued_count, 50);
    assert_eq!(metrics.main_thread_saves, 0);
    assert!(
        metrics.writes_completed <= 2,
        "50 rapid updates must coalesce to 1-2 background writes, got {}",
        metrics.writes_completed
    );
    assert_eq!(
        store.load_strict().expect("read debounced doc"),
        SampleDoc {
            count: 50,
            label: String::from("step-50"),
        }
    );
}

#[test]
fn async_writer_drop_drains_final_value_even_with_long_debounce() {
    let tmp = TempDir::new("drop-drain");
    let path = tmp.path().join("drain.json");
    let store: Store<SampleDoc> = Store::json(&path, 1).with_name("sample_drain");

    {
        let writer = AsyncStoreWriter::start_with_config(
            store.clone(),
            AsyncWriterConfig {
                // Intentionally long debounce: Drop must wake immediately and persist!
                debounce: Duration::from_secs(10),
                max_coalesce: Duration::from_secs(10),
                shutdown_timeout: Duration::from_secs(2),
            },
        )
        .expect("start writer");

        writer.enqueue(SampleDoc {
            count: 1,
            label: String::from("first"),
        });
        writer.enqueue(SampleDoc {
            count: 99,
            label: String::from("final-before-quit"),
        });
        assert_eq!(writer.metrics().main_thread_saves, 0);
    }

    let persisted = store
        .load_strict()
        .expect("Drop must flush the final value before returning");
    assert_eq!(
        persisted,
        SampleDoc {
            count: 99,
            label: String::from("final-before-quit"),
        }
    );
}

#[test]
fn async_writer_logs_background_save_failures_without_blocking() {
    let log_path = ensure_diag_started();
    let tmp = TempDir::new("async-fail");
    // Point the store at a directory so `rename` fails in the background worker.
    let dir_target = tmp.path().join("unwritable-dir");
    fs::create_dir_all(&dir_target).expect("create dir");
    let store: Store<SampleDoc> = Store::json(&dir_target, 1).with_name("sample_fail");

    let writer = AsyncStoreWriter::start_with_config(
        store,
        AsyncWriterConfig {
            debounce: Duration::from_millis(10),
            max_coalesce: Duration::from_millis(50),
            shutdown_timeout: Duration::from_secs(2),
        },
    )
    .expect("start writer");

    writer.enqueue(SampleDoc::default());
    assert!(writer.flush(Duration::from_secs(2)));
    let metrics = writer.metrics();
    assert_eq!(metrics.writes_failed, 1);
    assert_eq!(metrics.writes_completed, 0);
    assert_eq!(metrics.main_thread_saves, 0);

    assert!(diag::flush(Duration::from_secs(2)));
    let log = fs::read_to_string(log_path).expect("read diag log");
    assert!(
        log.lines()
            .any(|line| line.contains(" code=store.save_failed ")
                && line.contains(" store=sample_fail ")),
        "background save failure must be logged:\n{log}"
    );
}

#[test]
fn async_writer_and_config_saver_are_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<AsyncStoreWriter<SampleDoc>>();
    assert_send_sync::<glance_core::config::ConfigSaver>();
}
