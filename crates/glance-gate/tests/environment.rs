//! The controlled stage environment: an allowlist plus the stage's declared values. A parent
//! `GLANCE_*` or `VSESSION_*` never reaches a stage unless the stage declares it.

use std::collections::{BTreeMap, BTreeSet};

use glance_gate::environment::stage_environment;

fn map(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

#[test]
fn an_undeclared_glance_or_vsession_variable_never_reaches_a_stage() {
    let parent = map(&[
        ("PATH", "/usr/bin:/bin"),
        ("HOME", "/Users/test"),
        ("USER", "test"),
        ("LANG", "en_US.UTF-8"),
        ("LC_ALL", "en_US.UTF-8"),
        ("GLANCE_SECRET", "leak"),
        ("VSESSION_FIXED", "/some/product.app"),
        ("RUNE_TRACE", "1"),
        ("DYLD_INSERT_LIBRARIES", "/tmp/evil.dylib"),
    ]);
    let declared = map(&[("GLANCE_VHOTKEYLEAK", "1")]);

    let environment = stage_environment(&parent, &declared);

    assert_eq!(
        environment.values.get("GLANCE_SECRET"),
        None,
        "an undeclared GLANCE_ value must not leak"
    );
    assert_eq!(
        environment.values.get("VSESSION_FIXED"),
        None,
        "a parent host override is not magic; the Host reads it and the stage declares its own"
    );
    assert_eq!(environment.values.get("RUNE_TRACE"), None);
    assert_eq!(environment.values.get("DYLD_INSERT_LIBRARIES"), None);
    assert_eq!(
        environment
            .values
            .get("GLANCE_VHOTKEYLEAK")
            .map(String::as_str),
        Some("1"),
        "a declared value reaches the stage"
    );
    assert_eq!(
        environment.values.get("PATH").map(String::as_str),
        Some("/usr/bin:/bin")
    );
    assert_eq!(
        environment.values.get("LANG").map(String::as_str),
        Some("en_US.UTF-8")
    );
    assert_eq!(
        environment.dropped,
        BTreeSet::from(["GLANCE_SECRET".to_owned(), "VSESSION_FIXED".to_owned()]),
        "dropped GLANCE_/VSESSION_ names are reported once; RUNE_/DYLD_ are silent"
    );
}

#[test]
fn a_declared_host_override_is_not_reported_as_dropped() {
    let parent = map(&[
        ("PATH", "/bin"),
        ("VSESSION_FIXED", "/host/Glance.app"),
        ("GLANCE_VHOTKEY", "0"),
    ]);
    let declared = map(&[
        ("VSESSION_FIXED", "/stage/Glance.app"),
        ("GLANCE_VHOTKEY", "1"),
    ]);

    let environment = stage_environment(&parent, &declared);

    assert_eq!(
        environment.values.get("VSESSION_FIXED").map(String::as_str),
        Some("/stage/Glance.app"),
        "the stage's declared value wins"
    );
    assert_eq!(
        environment.values.get("GLANCE_VHOTKEY").map(String::as_str),
        Some("1")
    );
    assert!(environment.dropped.is_empty());
}

#[test]
fn the_per_run_user_input_watch_is_never_a_stage_input() {
    // The runner injects GLANCE_USER_INPUT_WATCH straight into the spawned command, after the
    // stage environment is built. It is not allowlisted from the parent and not keyed: a per-run
    // temp path must never enter a stage definition or its key, or no away verdict could be
    // reused between runs.
    assert!(!glance_gate::environment::is_allowlisted(
        "GLANCE_USER_INPUT_WATCH"
    ));
    assert!(!glance_gate::environment::is_keyed(
        "GLANCE_USER_INPUT_WATCH"
    ));
    let parent = map(&[("GLANCE_USER_INPUT_WATCH", "/tmp/run-1/user-input.jsonl")]);
    let environment = stage_environment(&parent, &BTreeMap::new());
    assert_eq!(environment.values.get("GLANCE_USER_INPUT_WATCH"), None);
    assert!(environment.dropped.contains("GLANCE_USER_INPUT_WATCH"));
}

#[test]
fn only_the_allowlist_and_declared_values_are_passed() {
    let parent = map(&[
        ("PATH", "/bin"),
        ("HOME", "/Users/test"),
        ("USER", "test"),
        ("LOGNAME", "test"),
        ("SHELL", "/bin/zsh"),
        ("TMPDIR", "/var/folders/x"),
        (
            "DEVELOPER_DIR",
            "/Applications/Xcode.app/Contents/Developer",
        ),
        ("CARGO_HOME", "/Users/test/.cargo"),
        ("RUSTUP_HOME", "/Users/test/.rustup"),
        ("CARGO_TARGET_DIR", "/Users/test/target"),
        ("CARGO_BUILD_JOBS", "4"),
        ("LC_CTYPE", "UTF-8"),
        ("SSH_AUTH_SOCK", "/tmp/agent.sock"),
        ("RANDOM_PARENT_VALUE", "no"),
    ]);

    let environment = stage_environment(&parent, &BTreeMap::new());

    for name in [
        "PATH",
        "HOME",
        "USER",
        "LOGNAME",
        "SHELL",
        "TMPDIR",
        "DEVELOPER_DIR",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "CARGO_TARGET_DIR",
        "CARGO_BUILD_JOBS",
        "LC_CTYPE",
    ] {
        assert_eq!(
            environment.values.get(name).map(String::as_str),
            parent.get(name).map(String::as_str),
            "{name} is allowlisted"
        );
    }
    assert_eq!(
        environment.values.get("SSH_AUTH_SOCK"),
        None,
        "nothing in the gate needs SSH; do not pass an agent socket"
    );
    assert_eq!(environment.values.get("RANDOM_PARENT_VALUE"), None);
}
