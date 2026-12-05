//! The in-app diagnostic log must be a plain append-only file with one line per step.

use std::fs;

use glance_core::diag;

#[test]
fn diagnostic_lines_are_appended_with_scope_and_timestamp() {
    let path = std::env::temp_dir().join(format!(
        "glance-diag-test-{}-{}.log",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    ));
    diag::init(&path);
    diag::log("calendar", "enable enabled=true");
    diag::log(
        "calendar",
        "grant kind=Events granted=true applied=Authorized",
    );

    let text = fs::read_to_string(&path).expect("diagnostic file");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "one line per step: {text}");
    for line in &lines {
        assert!(line.starts_with("t="), "timestamp prefix: {line}");
        assert!(line.contains(" calendar: "), "scope in line: {line}");
    }
    assert!(lines[0].contains("enable enabled=true"));
    assert!(lines[1].contains("applied=Authorized"));
    fs::remove_file(path).ok();
}
