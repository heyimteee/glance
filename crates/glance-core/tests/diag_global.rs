//! The process-wide log (`diag::start` + `Event::emit`) and the panic hook. One test only: the
//! log is global state, so this binary owns it.

use std::fs;
use std::time::Duration;

use glance_core::diag::{self, Config, Level, event};

#[test]
fn the_process_log_records_events_and_panics_once_started() {
    let dir = std::env::temp_dir().join(format!("glance-core-diag-global-{}", std::process::id()));
    fs::remove_dir_all(&dir).ok();
    let path = dir.join("Logs").join("Glance.log");

    // Before start: a no-op, no file.
    event(Level::Info, "early.line").emit();
    assert!(!diag::flush(Duration::from_millis(50)));
    assert!(!path.exists());

    assert!(diag::start(Config::new(&path)), "first start wins");
    assert!(
        !diag::start(Config::new(dir.join("other.log"))),
        "later starts are ignored"
    );

    event(Level::Info, "global.line").field("n", 1).emit();
    diag::install_panic_hook();
    let caught = std::panic::catch_unwind(|| panic!("boom {}", 7));
    assert!(caught.is_err());
    assert!(diag::flush(Duration::from_secs(2)));

    let log = fs::read_to_string(&path).expect("read log");
    assert!(log.contains(" code=global.line n=1"), "{log}");
    let panic_line = log
        .lines()
        .find(|line| line.contains(" lvl=error code=panic "))
        .unwrap_or_else(|| panic!("no panic line in {log}"));
    assert!(panic_line.contains(" message=h:"), "{panic_line}");
    assert!(
        !log.contains("boom 7"),
        "the panic message is personal and stays hashed: {log}"
    );
    assert!(
        panic_line.contains("location=") && panic_line.contains("diag_global.rs"),
        "{panic_line}"
    );
    assert!(
        diag::recent()
            .iter()
            .any(|line| line.contains("code=panic"))
    );
    assert!(!dir.join("other.log").exists());

    fs::remove_dir_all(&dir).ok();
}
