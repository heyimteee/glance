//! Structural Mac safety: a test that starts a process or uses a `System*` adapter must build
//! the `MacSafe` fixture and assert it is complete. Without that, a test can reach the real
//! `ps`/`pmset`/`ioreg`/`open`, the real quit helper, the real watcher directory, `/Applications`
//! or the developer's home.

use std::path::Path;

const ADAPTERS: &[&str] = &[
    "SystemGuard",
    "ProcessExecutor",
    "SystemUserGlance",
    "SystemClock",
    "SystemFacts",
];

const CONSTRUCTORS: &[&str] = &["MacSafe::new", "MacSafe::temporary"];

#[test]
fn every_adapter_test_uses_the_mac_safe_fixture() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut offenders = Vec::new();
    for entry in std::fs::read_dir(&tests).expect("tests directory") {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|value| value.to_str()) != Some("rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("test source");
        if !ADAPTERS.iter().any(|adapter| text.contains(adapter)) {
            continue;
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name == "mac_safe.rs" {
            continue;
        }
        let constructed = CONSTRUCTORS.iter().any(|needle| text.contains(needle));
        if !constructed || !text.contains("assert_complete") {
            offenders.push(format!(
                "{name} must construct MacSafe and call assert_complete"
            ));
        }
    }
    assert!(
        offenders.is_empty(),
        "adapter tests must use the mac-safe fixture: {offenders:?}"
    );
}
