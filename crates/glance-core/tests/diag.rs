//! The diagnostic log, tested through its public interface: a `Logger` writing to a file in a
//! temporary directory. Lines are read back from disk exactly as a user would hand them over.

use std::fs;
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
        titles[0].starts_with("h:") && titles[0].len() == 10,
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

// REG-153: hover decisions (and every other event) never touch the filesystem on the
// caller's thread; a full queue drops and counts instead of blocking.
#[test]
fn a_full_queue_drops_events_without_blocking_and_reports_the_count() {
    let dir = TempDir::new("drop");
    let mut config = Config::new(dir.log());
    config.queue_depth = 1;
    let logger = Logger::start(config).expect("start logger");

    let total = 5_000u64;
    let started = std::time::Instant::now();
    for n in 0..total {
        logger.emit(event(Level::Debug, "burst.line").field("n", n));
    }
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "emit must not block"
    );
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
}

#[test]
fn a_runaway_session_stops_at_its_cap_and_keeps_the_early_lines() {
    let dir = TempDir::new("cap");
    let mut config = Config::new(dir.log());
    config.max_lines_per_session = 5;
    let logger = Logger::start(config).expect("start logger");

    for n in 0..50 {
        logger.emit(event(Level::Info, "loop.line").field("n", n));
        flushed(&logger);
    }

    let written = event_lines(&dir.log());
    let kept: Vec<&String> = written
        .iter()
        .filter(|line| line.contains("code=loop.line"))
        .collect();
    assert_eq!(kept.len(), 5, "{written:?}");
    assert!(kept[0].ends_with(" n=0"), "the earliest lines survive");
    let caps = written
        .iter()
        .filter(|line| line.contains("code=diag.cap_reached"))
        .count();
    assert_eq!(caps, 1, "{written:?}");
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
