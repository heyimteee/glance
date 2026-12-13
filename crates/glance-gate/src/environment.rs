//! The controlled environment every stage starts with.
//!
//! A stage inherits nothing unless it is on this allowlist or the stage declares it. In
//! particular a parent `GLANCE_*`, `VSESSION_*`, `RUNE_*` or `DYLD_*` never reaches a stage
//! undeclared. Host overrides such as `VSESSION_FIXED` are read by [`crate::plan::Host`] and
//! declared by each stage that needs them, so their resolved value is part of that stage's key.

use std::collections::{BTreeMap, BTreeSet};

/// Values passed through because the gate's tools need them to run at all.
const ALLOWLIST_EXACT: &[&str] = &[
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
    // Scratch root for scripts that default to /tmp/opencode (a temp location, not keyed).
    "GLANCE_TMP_ROOT",
    // Stage host description (a hidden macOS test session on a notch-less virtual display):
    "GLANCE_STAGE",
    "VSESSION_INJECT",
    "GLANCE_SIMULATED_NOTCH",
];

/// Allowlisted values that can change what a stage observes, so they are key inputs.
///
/// `PATH` decides which `python3`, `git`, `shasum` and `xcrun` a script runs. `HOME` decides the
/// virtual-session cache path the scripts check. `LANG`/`LC_*` can change locale-sensitive
/// output. `DEVELOPER_DIR` selects the Xcode toolchain, and `CARGO_HOME`/`RUSTUP_HOME`/
/// `CARGO_TARGET_DIR` select the Rust toolchain and artifacts a script builds with.
///
/// `GLANCE_STAGE`, `VSESSION_INJECT` and `GLANCE_SIMULATED_NOTCH` describe a Stage host (input
/// delivered in-process because macOS drops CGEventPostToPid off-console; a simulated notch on a
/// virtual display). They change what a stage observes, so a pass stored on the console never
/// stands in for a Stage run and vice versa.
///
/// `USER`, `LOGNAME`, `SHELL`, `TMPDIR` and `CARGO_BUILD_JOBS` are passed but not keyed: they
/// change identity, a temp location or build parallelism, not the pass/fail a stage observes.
const KEYED_EXACT: &[&str] = &[
    "PATH",
    "HOME",
    "DEVELOPER_DIR",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "CARGO_TARGET_DIR",
    "GLANCE_STAGE",
    "VSESSION_INJECT",
    "GLANCE_SIMULATED_NOTCH",
];

/// Names reported once when dropped. `RUNE_*`/`DYLD_*` and everything else are dropped silently.
const REPORTED_PREFIXES: &[&str] = &["GLANCE_", "VSESSION_"];

/// The environment one stage sees, plus the reported names it was denied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageEnvironment {
    pub values: BTreeMap<String, String>,
    pub dropped: BTreeSet<String>,
}

/// Build a stage environment from a parent environment and the stage's declared values.
pub fn stage_environment(
    parent: &BTreeMap<String, String>,
    declared: &BTreeMap<String, String>,
) -> StageEnvironment {
    let mut values = BTreeMap::new();
    let mut dropped = BTreeSet::new();
    for (name, value) in parent {
        if declared.contains_key(name) {
            // The declared value below wins; the parent one is not used.
            continue;
        }
        if is_allowlisted(name) {
            values.insert(name.clone(), value.clone());
        } else if REPORTED_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            dropped.insert(name.clone());
        }
    }
    values.extend(declared.iter().map(|(k, v)| (k.clone(), v.clone())));
    StageEnvironment { values, dropped }
}

pub fn is_allowlisted(name: &str) -> bool {
    ALLOWLIST_EXACT.contains(&name) || name == "LANG" || name.starts_with("LC_")
}

/// Whether an allowlisted value can change a result and therefore belongs in the key.
pub fn is_keyed(name: &str) -> bool {
    KEYED_EXACT.contains(&name) || name == "LANG" || name.starts_with("LC_")
}
