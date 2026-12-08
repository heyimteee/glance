//! A fixture that makes every real adapter path a temporary file. A test that starts a process
//! or uses a `System*` adapter constructs this and calls `assert_complete`; nothing can reach the
//! developer's `/Applications`, home, watcher or helper.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub struct MacSafe {
    pub root: PathBuf,
    pub home: PathBuf,
    pub ps: PathBuf,
    pub pmset: PathBuf,
    pub ioreg: PathBuf,
    pub open: PathBuf,
    pub quit_helper: PathBuf,
    pub watcher_dir: PathBuf,
    pub applications: PathBuf,
    pub temp: PathBuf,
}

impl MacSafe {
    /// A fixture under the system temp directory, for tests that do not own a repository root.
    pub fn temporary(label: &str) -> Self {
        Self::new(std::env::temp_dir().join(format!(
            "glance-gate-mac-safe-{label}-{}",
            std::process::id()
        )))
    }

    pub fn new(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref().to_path_buf();
        let home = root.join("mac-safe-home");
        let applications = root.join("mac-safe-Applications");
        let watcher_dir = root.join("mac-safe-watch");
        let temp = root.join("mac-safe-tmp");
        for dir in [&home, &applications, &watcher_dir, &temp] {
            std::fs::create_dir_all(dir).expect("mac-safe directory");
        }
        let script = |name: &str, body: &str| {
            let path = root.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("mac-safe script");
            let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&path, permissions).expect("chmod");
            path
        };
        Self {
            ps: script("mac-safe-ps", "exit 0"),
            pmset: script(
                "mac-safe-pmset",
                "printf 'Assertion status system-wide:\\n'",
            ),
            ioreg: script(
                "mac-safe-ioreg",
                "printf '\"IOConsoleUsers\" = ({ \"CGSSessionScreenIsLocked\"=No })'",
            ),
            open: script("mac-safe-open", "exit 0"),
            quit_helper: script("mac-safe-quit", "exit 0"),
            root,
            home,
            watcher_dir,
            applications,
            temp,
        }
    }

    /// Fail the test if any path a real adapter could use is absent. The fixture creates all of
    /// them, so this only fails when a test has bypassed the fixture.
    pub fn assert_complete(&self) {
        for path in [
            &self.ps,
            &self.pmset,
            &self.ioreg,
            &self.open,
            &self.quit_helper,
            &self.watcher_dir,
            &self.applications,
            &self.home,
            &self.temp,
        ] {
            assert!(
                path.exists(),
                "the mac-safe fixture is missing {}",
                path.display()
            );
        }
    }

    /// The parent environment a stage command may inherit. HOME, TMPDIR and the app search
    /// path all point inside the fixture; PATH is the developer's so `/bin/sh` still starts.
    pub fn parent_env(&self) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("HOME".to_owned(), self.home.to_string_lossy().into_owned()),
            (
                "TMPDIR".to_owned(),
                self.temp.to_string_lossy().into_owned(),
            ),
            (
                "PATH".to_owned(),
                std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned()),
            ),
        ])
    }
}
