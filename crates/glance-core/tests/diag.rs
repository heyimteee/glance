//! The diagnostic log, tested through its public interface: a `Logger` writing to a file in a
//! temporary directory. Lines are read back from disk exactly as a user would hand them over.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use glance_core::diag::{Config, Level, Logger, event};

static SEQ: AtomicU32 = AtomicU32::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-core-diag-{}-{tag}-{id}",
            std::process::id()
        ));
        // A test killed earlier may have left its directory behind.
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn log(&self) -> PathBuf {
        self.0.join("Glance.log")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

fn lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Lines written by events (the session header is skipped).
fn event_lines(path: &Path) -> Vec<String> {
    lines(path)
        .into_iter()
        .filter(|line| !line.contains(" code=diag.session_start"))
        .collect()
}

fn flushed(logger: &Logger) {
    assert!(
        logger.flush(Duration::from_secs(2)),
        "log writer did not drain"
    );
}

#[test]
fn an_event_is_one_line_with_level_code_and_fields() {
    let dir = TempDir::new("format");
    let logger = Logger::start(Config::new(dir.log())).expect("start logger");

    logger.emit(
        event(Level::Info, "calendar.fetch")
            .field("week", 1)
            .field("note", "two words")
            .field("text", "line one\nline \"two\""),
    );
    flushed(&logger);

    let written = event_lines(&dir.log());
    assert_eq!(written.len(), 1, "one event, one line: {written:?}");
    let line = &written[0];
    let (stamp, rest) = line.split_once(' ').expect("timestamp then fields");
    assert!(stamp.starts_with("t="), "{line}");
    assert!(stamp[2..].parse::<u64>().is_ok(), "{line}");
    assert_eq!(
        rest,
        r#"lvl=info code=calendar.fetch week=1 note="two words" text="line one\nline \"two\"""#
    );
}

#[test]
fn personal_values_are_hashed_by_default_and_stable() {
    let dir = TempDir::new("private");
    let logger = Logger::start(Config::new(dir.log())).expect("start logger");

    for _ in 0..2 {
        logger.emit(event(Level::Info, "media.selected").private("title", "Secret Song"));
    }
    logger.emit(event(Level::Info, "media.selected").private("title", "Other Song"));
    flushed(&logger);

    let raw = fs::read_to_string(dir.log()).expect("read log");
    assert!(!raw.contains("Secret Song"), "title leaked: {raw}");
    let titles: Vec<String> = event_lines(&dir.log())
        .iter()
        .map(|line| {
            line.split(" title=")
                .nth(1)
                .expect("title field")
                .to_owned()
        })
        .collect();
    assert!(
        titles[0].starts_with("h:") && titles[0].len() == 14,
        "{titles:?}"
    );
    assert_eq!(titles[0], titles[1], "same value, same hash");
    assert_ne!(titles[0], titles[2], "different value, different hash");
}

fn rotated(dir: &TempDir) -> PathBuf {
    dir.0.join("Glance.log.1")
}

#[test]
fn an_oversized_log_is_rotated_at_start_not_wiped() {
    let dir = TempDir::new("rotate-start");
    let previous = "t=1 lvl=info code=old.line n=1\n".repeat(40);
    fs::write(dir.log(), &previous).expect("seed old log");
    let mut config = Config::new(dir.log());
    config.max_file_bytes = 512;
    let logger = Logger::start(config).expect("start logger");

    logger.emit(event(Level::Info, "fresh.line"));
    flushed(&logger);

    assert_eq!(
        fs::read_to_string(rotated(&dir)).expect("rotated log"),
        previous
    );
    let fresh = event_lines(&dir.log());
    assert_eq!(fresh.len(), 1, "{fresh:?}");
    assert!(fresh[0].contains("code=fresh.line"));
}

#[test]
fn a_growing_log_rotates_and_keeps_the_previous_file() {
    let dir = TempDir::new("rotate-grow");
    let mut config = Config::new(dir.log());
    config.max_file_bytes = 300;
    let logger = Logger::start(config).expect("start logger");

    for n in 0..12 {
        logger.emit(event(Level::Info, "grow.line").field("n", n));
    }
    flushed(&logger);

    let current = lines(&dir.log());
    let previous = lines(&rotated(&dir));
    assert!(!previous.is_empty(), "rotation happened");
    for file in [&current, &previous] {
        let bytes: usize = file.iter().map(|line| line.len() + 1).sum();
        assert!(bytes <= 300, "file stays bounded: {bytes}");
    }
    // The newest lines are never lost: the last event is in the current file, and the
    // lines in the two files are contiguous.
    let numbers: Vec<u32> = previous
        .iter()
        .chain(current.iter())
        .filter_map(|line| line.split(" n=").nth(1)?.parse().ok())
        .collect();
    assert_eq!(numbers.last(), Some(&11));
    assert!(
        numbers.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "{numbers:?}"
    );
}

#[cfg(unix)]
#[test]
fn the_log_is_readable_only_by_its_owner() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new("mode");
    fs::write(dir.log(), "t=1 lvl=info code=old.line\n").expect("seed old log");
    fs::set_permissions(dir.log(), fs::Permissions::from_mode(0o644)).expect("chmod");
    let mut config = Config::new(dir.log());
    config.max_file_bytes = 64;
    let logger = Logger::start(config).expect("start logger");
    for n in 0..8 {
        logger.emit(event(Level::Info, "mode.line").field("n", n));
    }
    flushed(&logger);

    for path in [dir.log(), rotated(&dir)] {
        let mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{}", path.display());
    }
}

// REG-153: see docs/regressions.md
#[test]
fn a_blocked_writer_drops_events_without_blocking_the_caller() {
    let dir = TempDir::new("gate");
    let mut config = Config::new(dir.log());
    config.queue_depth = 2;
    let (gate_tx, gate_rx) = std::sync::mpsc::channel();
    config.writer_gate = Some(gate_rx);
    let logger = std::sync::Arc::new(Logger::start(config).expect("start logger"));

    let total = 10u64;
    let emitter = std::sync::Arc::clone(&logger);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for n in 0..total {
            emitter.emit(event(Level::Debug, "burst.line").field("n", n));
        }
        done_tx.send(()).ok();
    });
    assert!(
        done_rx.recv_timeout(Duration::from_secs(5)).is_ok(),
        "emit returned while the writer was blocked and the queue was full"
    );
    assert!(
        logger.dropped() > 0,
        "the full queue counted drops while the writer was blocked"
    );

    drop(gate_tx);
    flushed(&logger);

    let written = event_lines(&dir.log());
    let kept = written
        .iter()
        .filter(|line| line.contains("code=burst.line"))
        .count() as u64;
    let dropped: u64 = written
        .iter()
        .filter(|line| line.contains("code=diag.dropped"))
        .filter_map(|line| line.split(" count=").nth(1)?.parse::<u64>().ok())
        .sum();
    assert_eq!(kept + dropped, total, "every event is written or counted");
    assert_eq!(logger.dropped(), 0, "the drop report clears the counter");
}

// REG-153: see docs/regressions.md
#[test]
fn a_runaway_session_stops_at_its_byte_cap_and_keeps_the_early_lines() {
    let dir = TempDir::new("cap");
    let mut config = Config::new(dir.log());
    config.max_file_bytes = 64 * 1024;
    config.max_bytes_per_session = 200;
    let logger = Logger::start(config).expect("start logger");

    for n in 0..50 {
        logger.emit(event(Level::Info, "loop.line").field("n", n));
    }
    flushed(&logger);

    let written = event_lines(&dir.log());
    let kept: Vec<&String> = written
        .iter()
        .filter(|line| line.contains("code=loop.line"))
        .collect();
    assert!(!kept.is_empty(), "{written:?}");
    assert!(
        kept.len() < 50,
        "the session cap stops the loop: {written:?}"
    );
    assert!(
        kept[0].ends_with(" n=0"),
        "the earliest lines survive: {written:?}"
    );
    let kept_bytes: usize = kept.iter().map(|line| line.len() + 1).sum();
    assert!(
        kept_bytes <= 200 + glance_core::diag::MAX_LINE_BYTES,
        "accepted lines stay near the byte cap: {kept_bytes}"
    );
    let caps = written
        .iter()
        .filter(|line| line.contains("code=diag.cap_reached"))
        .count();
    assert_eq!(caps, 1, "{written:?}");
}

// REG-153: see docs/regressions.md
#[test]
fn the_first_lines_survive_the_session_byte_cap_across_rotation() {
    let dir = TempDir::new("cap-rotate");
    let mut config = Config::new(dir.log());
    // The default relationship: the session cap matches the file cap, so the first part of
    // the session is in .1 when the cap is reached.
    config.max_file_bytes = 1024;
    config.max_bytes_per_session = 1024;
    let logger = Logger::start(config).expect("start logger");

    for n in 0..100 {
        logger.emit(event(Level::Info, "cap.line").field("n", n));
    }
    flushed(&logger);

    let all: Vec<String> = event_lines(&rotated(&dir))
        .into_iter()
        .chain(event_lines(&dir.log()))
        .collect();
    assert!(
        all.iter().any(|line| line.ends_with(" n=0")),
        "the first-written line survives in .1/current: {all:?}"
    );
    assert!(
        all.iter()
            .any(|line| line.contains("code=diag.cap_reached")),
        "the session cap is reported: {all:?}"
    );
    assert!(
        all.iter()
            .filter(|line| line.contains("code=cap.line"))
            .count()
            < 100,
        "the cap stops the loop: {all:?}"
    );
}

#[test]
fn recent_lines_are_kept_in_memory_newest_last() {
    let dir = TempDir::new("ring");
    let mut config = Config::new(dir.log());
    config.recent_capacity = 3;
    let logger = Logger::start(config).expect("start logger");

    for n in 0..10 {
        logger.emit(event(Level::Info, "ring.line").field("n", n));
    }

    let recent = logger.recent();
    let numbers: Vec<&str> = recent
        .iter()
        .filter_map(|line| line.split(" n=").nth(1))
        .collect();
    assert_eq!(numbers, ["7", "8", "9"], "{recent:?}");
}

#[test]
fn each_session_starts_with_a_header_naming_the_process() {
    let dir = TempDir::new("header");
    for _ in 0..2 {
        let logger = Logger::start(Config::new(dir.log())).expect("start logger");
        logger.emit(event(Level::Info, "session.line"));
        flushed(&logger);
    }

    let all = lines(&dir.log());
    let headers: Vec<&String> = all
        .iter()
        .filter(|line| line.contains(" code=diag.session_start"))
        .collect();
    assert_eq!(headers.len(), 2, "{all:?}");
    assert!(
        all[0].contains(" code=diag.session_start"),
        "header comes first"
    );
    assert!(headers[0].contains(&format!(" pid={}", std::process::id())));
}

// REG-153: see docs/regressions.md
#[cfg(unix)]
#[test]
fn hashes_are_keyed_per_install_and_the_key_never_enters_the_log() {
    use std::os::unix::fs::PermissionsExt;

    let hash_in = |dir: &TempDir| -> String {
        let logger = Logger::start(Config::new(dir.log())).expect("start logger");
        logger.emit(event(Level::Info, "media.selected").private("title", "Secret Song"));
        flushed(&logger);
        event_lines(&dir.log())[0]
            .split(" title=")
            .nth(1)
            .expect("title field")
            .to_owned()
    };

    let first_install = TempDir::new("hash-first");
    let other_install = TempDir::new("hash-other");
    let first_hash = hash_in(&first_install);
    let later_hash = hash_in(&first_install);
    let other_hash = hash_in(&other_install);

    assert_eq!(
        first_hash, later_hash,
        "the same install keeps its hash across sessions"
    );
    assert_ne!(
        first_hash, other_hash,
        "a different install must not produce the same hash"
    );
    assert_eq!(first_hash.len(), 14, "h: plus 12 hex: {first_hash}");
    assert!(first_hash.starts_with("h:"), "{first_hash}");
    assert!(
        first_hash[2..].bytes().all(|b| b.is_ascii_hexdigit()),
        "{first_hash}"
    );

    let key_path = first_install.0.join(".diag-key");
    let key = fs::read_to_string(&key_path).expect("key file next to the log");
    let key_mode = fs::metadata(&key_path)
        .expect("key metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(key_mode, 0o600, "the key is owner-only");
    assert_eq!(key.trim().len(), 32, "128-bit hex key: {key}");
    let log = fs::read_to_string(first_install.log()).expect("read log");
    assert!(
        !log.contains(key.trim()),
        "the key must never enter the log"
    );
}

// REG-153: see docs/regressions.md
#[test]
fn a_failed_rotation_stops_writing_and_fails_flush() {
    let dir = TempDir::new("rotate-fail");
    let mut config = Config::new(dir.log());
    config.max_file_bytes = 128;
    // Renaming Glance.log onto an existing directory always fails.
    fs::create_dir_all(rotated(&dir)).expect("make .1 a directory");
    let logger = Logger::start(config).expect("start logger");

    for n in 0..20 {
        logger.emit(event(Level::Info, "rotate.line").field("n", n));
    }
    assert!(
        !logger.flush(Duration::from_secs(2)),
        "flush reports the rotation failure"
    );
    assert!(
        fs::metadata(dir.log()).expect("current log").len() < 1024,
        "writing stops instead of growing the unrotated file"
    );
    assert!(rotated(&dir).is_dir(), "the failed target is untouched");
}

#[cfg(target_os = "linux")]
#[test]
fn a_header_write_error_is_returned_from_start() {
    let err = match Logger::start(Config::new("/dev/full")) {
        Ok(_) => panic!("a full device rejects the header"),
        Err(err) => err,
    };
    assert_eq!(
        err.kind(),
        io::ErrorKind::StorageFull,
        "the real write error is preserved"
    );
}

// REG-153: see docs/regressions.md
#[test]
fn recent_lines_are_only_those_actually_queued() {
    let dir = TempDir::new("recent-queued");
    let mut config = Config::new(dir.log());
    config.queue_depth = 1;
    config.recent_capacity = 8;
    let (gate_tx, gate_rx) = std::sync::mpsc::channel();
    config.writer_gate = Some(gate_rx);
    let logger = Logger::start(config).expect("start logger");

    for n in 0..4 {
        logger.emit(event(Level::Info, "queued.line").field("n", n));
    }
    let recent = logger.recent();
    assert_eq!(
        recent.len(),
        1,
        "only the queued line is recent: {recent:?}"
    );
    drop(gate_tx);
    flushed(&logger);
}

// REG-153: see docs/regressions.md
#[cfg(unix)]
#[test]
fn startup_rotation_tightens_the_old_log_and_the_logs_directory() {
    use std::os::unix::fs::PermissionsExt;

    let mode = |path: &Path| {
        fs::metadata(path)
            .unwrap_or_else(|_| panic!("metadata for {}", path.display()))
            .permissions()
            .mode()
            & 0o777
    };

    let dir = TempDir::new("mode-startup");
    let logs = dir.0.join("Logs");
    fs::create_dir_all(&logs).expect("old Logs directory");
    fs::set_permissions(&logs, fs::Permissions::from_mode(0o755)).expect("chmod Logs");
    let log_path = logs.join("Glance.log");
    fs::write(&log_path, "t=1 lvl=info code=old.line\n".repeat(40)).expect("seed old log");
    fs::set_permissions(&log_path, fs::Permissions::from_mode(0o644)).expect("chmod old log");

    let mut config = Config::new(&log_path);
    config.max_file_bytes = 512;
    let logger = Logger::start(config).expect("start logger");
    flushed(&logger);

    assert_eq!(mode(&log_path), 0o600, "the new log is owner-only");
    assert_eq!(
        mode(&logs.join("Glance.log.1")),
        0o600,
        "the rotated log was tightened before the rename"
    );
    assert_eq!(mode(&logs), 0o700, "the Logs directory is owner-only");
    drop(logger);

    // A fresh install creates the directory owner-only too.
    fs::remove_dir_all(&logs).expect("remove old Logs");
    let logger = Logger::start(Config::new(&log_path)).expect("start logger");
    flushed(&logger);
    assert_eq!(mode(&logs), 0o700, "a created Logs directory is owner-only");
    assert_eq!(mode(&log_path), 0o600);
}

// REG-153: see docs/regressions.md
#[test]
fn an_oversized_value_renders_one_bounded_utf8_line_per_file() {
    let dir = TempDir::new("line-cap");
    let mut config = Config::new(dir.log());
    config.max_file_bytes = 512;
    let logger = Logger::start(config).expect("start logger");

    // Multi-byte characters prove the cut lands on a UTF-8 boundary.
    let huge = "é".repeat(512 * 1024);
    for _ in 0..2 {
        logger.emit(event(Level::Info, "big.line").field("value", &huge));
    }
    flushed(&logger);

    for path in [dir.log(), rotated(&dir)] {
        let raw = fs::read_to_string(&path).expect("the log stays valid UTF-8");
        for line in raw.lines() {
            assert!(
                line.len() <= glance_core::diag::MAX_LINE_BYTES,
                "one line stays bounded ({} bytes)",
                line.len()
            );
        }
        assert!(
            !raw.contains(&huge),
            "the 1 MiB value is never written whole"
        );
    }
    assert!(
        fs::read_to_string(dir.log())
            .expect("current log")
            .contains(" truncated=true"),
        "the cut is marked in the event"
    );
}

// REG-153: see docs/regressions.md
#[test]
fn io_errors_log_a_kind_and_a_hashed_path_never_the_display() {
    let dir = TempDir::new("error-fields");
    let logger = Logger::start(Config::new(dir.log())).expect("start logger");

    let config_error = glance_core::config::ConfigError::Io {
        path: PathBuf::from("/home/tester/Library/Application Support/Glance/config.toml"),
        source: io::Error::from(io::ErrorKind::PermissionDenied),
    };
    let shelf_error = glance_core::shelf::ShelfError::Io {
        path: PathBuf::from("/Users/tester/Library/Application Support/Glance/shelf.json"),
        source: io::Error::from(io::ErrorKind::StorageFull),
    };
    logger.emit(event(Level::Error, "config.save_failed").error(&config_error));
    logger.emit(event(Level::Error, "shelf.save_failed").error(&shelf_error));
    flushed(&logger);

    let raw = fs::read_to_string(dir.log()).expect("read log");
    assert!(
        !raw.contains("/home/") && !raw.contains("/Users/"),
        "an absolute path never appears in clear: {raw}"
    );
    let written = event_lines(&dir.log());
    assert!(
        written[0].contains(" kind=io io_kind=PermissionDenied path=h:"),
        "{}",
        written[0]
    );
    assert!(
        written[1].contains(" kind=io io_kind=StorageFull path=h:"),
        "{}",
        written[1]
    );
}

#[test]
fn a_panic_before_start_is_a_noop() {
    let dir = TempDir::new("panic-early");
    glance_core::diag::install_panic_hook();
    let caught = std::panic::catch_unwind(|| panic!("before the log starts"));
    assert!(caught.is_err());
    assert!(!dir.log().exists(), "no log is created");
    assert!(
        glance_core::diag::recent().is_empty(),
        "nothing is remembered"
    );
}

// REG-153: see docs/regressions.md
#[test]
fn concurrent_emits_from_four_threads_reconcile() {
    let dir = TempDir::new("concurrent");
    let logger = std::sync::Arc::new(Logger::start(Config::new(dir.log())).expect("start logger"));
    let per_thread = 250u64;

    std::thread::scope(|scope| {
        for thread in 0..4u64 {
            let logger = std::sync::Arc::clone(&logger);
            scope.spawn(move || {
                for n in 0..per_thread {
                    logger.emit(
                        event(Level::Info, "concurrent.line")
                            .field("thread", thread)
                            .field("n", n),
                    );
                }
            });
        }
    });
    flushed(&logger);

    let written = event_lines(&dir.log());
    let kept = written
        .iter()
        .filter(|line| line.contains("code=concurrent.line"))
        .count() as u64;
    let dropped: u64 = written
        .iter()
        .filter(|line| line.contains("code=diag.dropped"))
        .filter_map(|line| line.split(" count=").nth(1)?.parse::<u64>().ok())
        .sum();
    assert_eq!(kept + dropped, 4 * per_thread, "every emit reconciles");
}

#[test]
#[ignore = "prints the hover-decision emit cost; run with --ignored --nocapture"]
fn hover_decision_emit_cost() {
    let dir = TempDir::new("emit-cost");
    let mut config = Config::new(dir.log());
    // Deep enough that the measured emits take the normal queue path, not the drop path.
    config.queue_depth = 32_768;
    let logger = Logger::start(config).expect("start logger");
    logger.emit(event(Level::Debug, "hover.decision").field("warm", true));
    flushed(&logger);

    let iterations = 20_000u32;
    let started = std::time::Instant::now();
    for _ in 0..iterations {
        logger.emit(
            event(Level::Debug, "hover.decision")
                .field("source", "pointer")
                .field("decision", "arm")
                .field("reason", "warm-dormant"),
        );
    }
    let elapsed = started.elapsed();
    println!(
        "hover.decision emit: {:.1} ns/emit over {iterations} events",
        elapsed.as_nanos() as f64 / f64::from(iterations)
    );
    flushed(&logger);
}

#[test]
fn personal_values_are_plain_only_when_revealed() {
    let dir = TempDir::new("reveal");
    let mut config = Config::new(dir.log());
    config.reveal_private = true;
    let logger = Logger::start(config).expect("start logger");

    logger.emit(event(Level::Info, "media.selected").private("title", "Secret Song"));
    flushed(&logger);

    assert!(event_lines(&dir.log())[0].ends_with(r#"title="Secret Song""#));
}
