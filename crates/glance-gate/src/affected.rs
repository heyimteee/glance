//! Which hidden stages a change set can affect. The rule is fail-safe: an unknown path, a shared
//! or core file, a manifest, a build script, a tool or the runner selects every hidden stage.
//! Docs select nothing, but the report names the checks that read them.
//!
//! The facts come from `cargo metadata`: a crate is a product crate when `glance-app` reaches it
//! through normal dependencies. The small typed table below maps a source area inside a product
//! crate to the stage groups it can change. The map is deliberately over-inclusive; the replay
//! test widens it when a past regression's fix files would not select their guard.

use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

use crate::plan::StageTable;
use crate::stage::{Action, AppRole, Input, ScenarioExpectation, Stage, Tier};

/// The semantic area of a source change. A source file with no known area is fail-safe and
/// selects every hidden stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Area {
    Settings,
    Notch,
}

impl Area {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Notch => "notch",
        }
    }
}

/// How the map treats one changed path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Disposition {
    /// The path cannot change a hidden stage.
    Nothing { reason: String },
    /// The path can change the named stage groups.
    Areas {
        areas: BTreeSet<Area>,
        reason: String,
    },
    /// The path is a test or example source that a named stage builds or runs.
    Stages {
        stages: BTreeSet<String>,
        reason: String,
    },
    /// The path can change everything: an unknown or shared file, a manifest, build script, tool
    /// or the gate runner.
    Everything { reason: String },
}

impl Disposition {
    pub fn reason(&self) -> &str {
        match self {
            Self::Nothing { reason } => reason,
            Self::Areas { reason, .. } => reason,
            Self::Stages { reason, .. } => reason,
            Self::Everything { reason } => reason,
        }
    }

    pub fn areas(&self) -> &BTreeSet<Area> {
        static EMPTY: BTreeSet<Area> = BTreeSet::new();
        match self {
            Self::Areas { areas, .. } => areas,
            _ => &EMPTY,
        }
    }

    pub fn stages(&self) -> &BTreeSet<String> {
        static EMPTY: BTreeSet<String> = BTreeSet::new();
        match self {
            Self::Stages { stages, .. } => stages,
            _ => &EMPTY,
        }
    }

    pub fn is_everything(&self) -> bool {
        matches!(self, Self::Everything { .. })
    }
}

/// The union of all changed paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    Nothing,
    Areas(BTreeSet<Area>),
    Stages(BTreeSet<String>),
    Everything,
}

/// One changed path and what it means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedPath {
    pub path: String,
    pub disposition: Disposition,
}

/// One hidden stage the change set can affect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedStage {
    pub stage_id: String,
    /// Present when the stage is deferred in the gate table.
    pub deferred: Option<String>,
    /// The changed paths that selected it, each with its reason.
    pub reasons: Vec<String>,
}

/// The map's answer: the per-path dispositions, the union scope, and the selected stages in table
/// order. `notes` names the checks that read changed docs but are not part of quick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub changes: Vec<ChangedPath>,
    pub scope: Scope,
    /// Stages named directly by a test-source mapping; they apply even when other paths select
    /// areas.
    pub direct: BTreeSet<String>,
    pub stages: Vec<SelectedStage>,
    /// Test or example sources no quick step and no hidden stage runs. A change that only names
    /// these is "nothing checked", never a pass.
    pub unchecked: Vec<String>,
    pub notes: Vec<String>,
}

impl Selection {
    pub fn stage_ids(&self) -> Vec<&str> {
        self.stages
            .iter()
            .map(|stage| stage.stage_id.as_str())
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.stages.is_empty()
    }
}

/// A workspace crate from `cargo metadata --no-deps`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrateFacts {
    pub name: String,
    /// Repo-relative crate directory, for example `crates/glance-ui`.
    pub root: String,
    pub normal_deps: Vec<String>,
    pub dev_deps: Vec<String>,
}

/// The workspace dependency facts. Built once from `cargo metadata`; the map itself is pure.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Workspace {
    crates: Vec<CrateFacts>,
}

impl Workspace {
    pub fn from_metadata(metadata: &Value) -> Result<Self, AffectedError> {
        let workspace_root = metadata
            .get("workspace_root")
            .and_then(Value::as_str)
            .ok_or_else(|| AffectedError::new("cargo metadata has no workspace_root"))?;
        let packages = metadata
            .get("packages")
            .and_then(Value::as_array)
            .ok_or_else(|| AffectedError::new("cargo metadata has no packages"))?;
        let mut crates = Vec::with_capacity(packages.len());
        for package in packages {
            let name = package
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| AffectedError::new("a package has no name"))?;
            let manifest = package
                .get("manifest_path")
                .and_then(Value::as_str)
                .ok_or_else(|| AffectedError::new("a package has no manifest_path"))?;
            let manifest = Path::new(manifest);
            let manifest_dir = manifest
                .parent()
                .ok_or_else(|| AffectedError::new("a manifest has no parent directory"))?;
            let root = manifest_dir.strip_prefix(workspace_root).map_err(|_| {
                AffectedError::new(format!(
                    "{name} is outside the workspace root {workspace_root}"
                ))
            })?;
            let root = root.to_string_lossy().replace('\\', "/");
            let mut normal_deps = Vec::new();
            let mut dev_deps = Vec::new();
            for dependency in package
                .get("dependencies")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let dep_name = dependency
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if dep_name.is_empty() {
                    continue;
                }
                match dependency.get("kind").and_then(Value::as_str) {
                    None => normal_deps.push(dep_name.to_owned()),
                    Some("dev") => dev_deps.push(dep_name.to_owned()),
                    Some(_) => {}
                }
            }
            crates.push(CrateFacts {
                name: name.to_owned(),
                root,
                normal_deps,
                dev_deps,
            });
        }
        Ok(Self { crates })
    }

    pub fn for_repo(root: &Path) -> Result<Self, AffectedError> {
        let output = Command::new("cargo")
            .current_dir(root)
            .args([
                "metadata",
                "--no-deps",
                "--format-version",
                "1",
                "--offline",
            ])
            .output()
            .map_err(|error| AffectedError::new(format!("cargo metadata: {error}")))?;
        if !output.status.success() {
            return Err(AffectedError::new(format!(
                "cargo metadata failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let metadata: Value = serde_json::from_slice(&output.stdout)
            .map_err(|error| AffectedError::new(format!("parse cargo metadata: {error}")))?;
        Self::from_metadata(&metadata)
    }

    pub fn crate_named(&self, name: &str) -> Option<&CrateFacts> {
        self.crates.iter().find(|krate| krate.name == name)
    }

    pub fn crate_for(&self, path: &str) -> Option<&CrateFacts> {
        self.crates.iter().find(|krate| {
            path == krate.root
                || path
                    .strip_prefix(krate.root.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
        })
    }

    /// The app and every crate it reaches through normal dependencies.
    pub fn product_crates(&self) -> BTreeSet<String> {
        let mut product = BTreeSet::new();
        let mut queue = vec!["glance-app".to_owned()];
        while let Some(name) = queue.pop() {
            if !product.insert(name.clone()) {
                continue;
            }
            if let Some(krate) = self.crate_named(&name) {
                queue.extend(krate.normal_deps.iter().cloned());
            }
        }
        product
    }

    pub fn is_product_crate(&self, name: &str) -> bool {
        self.product_crates().contains(name)
    }

    /// A crate the app only uses from its dev-dependencies: its code never enters the app binary.
    pub fn is_test_only_crate(&self, name: &str) -> bool {
        if self.is_product_crate(name) {
            return false;
        }
        self.product_crates().iter().any(|product| {
            self.crate_named(product)
                .is_some_and(|krate| krate.dev_deps.iter().any(|dep| dep == name))
        })
    }
}

/// Paths changed since `base` (a merge base with HEAD when possible), plus every uncommitted and
/// untracked file. Deleted paths are included; renames show both sides.
pub fn changed_paths(root: &Path, base: &str) -> Result<Vec<String>, AffectedError> {
    let base = base.trim();
    if base.is_empty() {
        return Err(AffectedError::new("the base ref is empty"));
    }
    let base_commit = git(
        root,
        &["rev-parse", "--verify", &format!("{base}^{{commit}}")],
    )?;
    let base_commit = base_commit.trim();
    // A branch tip may contain commits the working tree does not; the merge base is the branch
    // point, so a diff from it is this change, not the other branch's work.
    let merge_base =
        git(root, &["merge-base", base_commit, "HEAD"]).unwrap_or_else(|_| base_commit.to_owned());
    let merge_base = merge_base.trim();
    let diff = git(
        root,
        &["diff", "--name-only", "--no-renames", merge_base, "--"],
    )?;
    let untracked = git(root, &["ls-files", "--others", "--exclude-standard"])?;
    let mut paths: BTreeSet<String> = BTreeSet::new();
    for line in diff.lines().chain(untracked.lines()) {
        let line = line.trim();
        if !line.is_empty() {
            paths.insert(line.to_owned());
        }
    }
    Ok(paths.into_iter().collect())
}

fn git(root: &Path, args: &[&str]) -> Result<String, AffectedError> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .map_err(|error| AffectedError::new(format!("git {}: {error}", args.join(" "))))?;
    if !output.status.success() {
        return Err(AffectedError::new(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The whole map: classify every path, union the scopes, and select the hidden stages each area
/// can change. Pure; the caller passes git and cargo facts.
pub fn select(table: &StageTable, workspace: &Workspace, paths: &[String]) -> Selection {
    let mut changes = Vec::with_capacity(paths.len());
    let mut notes = Vec::new();
    let mut everything = false;
    let mut areas = BTreeSet::new();
    let mut direct = BTreeSet::new();
    let mut unchecked = Vec::new();
    for path in paths {
        let disposition = classify(workspace, path);
        if let Some(note) = test_note(path) {
            notes.push(note);
        }
        if test_source_not_run(path) {
            unchecked.push(path.clone());
        }
        match &disposition {
            Disposition::Everything { .. } => everything = true,
            Disposition::Areas { areas: found, .. } => areas.extend(found.iter().copied()),
            Disposition::Stages { stages: found, .. } => direct.extend(found.iter().cloned()),
            Disposition::Nothing { .. } => {}
        }
        changes.push(ChangedPath {
            path: path.clone(),
            disposition,
        });
    }
    notes.sort();
    notes.dedup();
    let scope = if everything {
        Scope::Everything
    } else if !areas.is_empty() {
        Scope::Areas(areas.clone())
    } else if !direct.is_empty() {
        Scope::Stages(direct.clone())
    } else {
        Scope::Nothing
    };

    let mut stages = Vec::new();
    let mut consider = |stage: &Stage, deferred: Option<&str>| {
        if stage.tier != Tier::Hidden {
            return;
        }
        let is_direct = direct.contains(&stage.id);
        let selected = match &scope {
            Scope::Everything => true,
            Scope::Nothing => is_direct,
            Scope::Areas(areas) => {
                is_direct
                    || (!is_tool_canary(stage)
                        && stage_areas(stage).iter().any(|area| areas.contains(area)))
            }
            Scope::Stages(_) => is_direct,
        };
        if !selected {
            return;
        }
        let reasons: Vec<String> = changes
            .iter()
            .filter_map(|change| match &change.disposition {
                Disposition::Everything { reason } => Some(format!("{}: {reason}", change.path)),
                Disposition::Areas { areas: changed, .. } => {
                    let stage_areas = stage_areas(stage);
                    (is_direct || changed.iter().any(|area| stage_areas.contains(area)))
                        .then(|| format!("{}: {}", change.path, change.disposition.reason()))
                }
                Disposition::Stages { stages, .. } => stages
                    .contains(&stage.id)
                    .then(|| format!("{}: {}", change.path, change.disposition.reason())),
                Disposition::Nothing { .. } => None,
            })
            .collect();
        stages.push(SelectedStage {
            stage_id: stage.id.clone(),
            deferred: deferred.map(str::to_owned),
            reasons,
        });
    };
    for stage in &table.stages {
        consider(stage, None);
    }
    for entry in &table.deferred {
        consider(&entry.stage, Some(&entry.reason));
    }

    Selection {
        changes,
        scope,
        direct,
        stages,
        unchecked,
        notes,
    }
}

/// Classify one repo-relative path. The order matters: manifests and build scripts first, then
/// test-only paths, then the product-core rule, then the typed source-area table.
pub fn classify(workspace: &Workspace, path: &str) -> Disposition {
    let path = path.trim_start_matches("./").replace('\\', "/");
    if path.is_empty() {
        return Disposition::Everything {
            reason: "empty path; refusing to guess".to_owned(),
        };
    }
    if path == "Cargo.toml"
        || path.ends_with("/Cargo.toml")
        || path == "Cargo.lock"
        || path == "release.toml"
        || path == "build.rs"
        || path.ends_with("/build.rs")
        || path.starts_with(".cargo/")
        || path.starts_with("rust-toolchain")
    {
        return Disposition::Everything {
            reason: "the workspace, a manifest, a lockfile, the ceilings or a build script changed"
                .to_owned(),
        };
    }
    if path.starts_with("scripts/")
        || path.starts_with("tools/")
        || path.starts_with(".github/")
        || path.starts_with("assets/")
        || path.starts_with("vendor/")
    {
        return Disposition::Everything {
            reason: "a gate script, a harness tool or a bundled resource changed".to_owned(),
        };
    }
    if path.starts_with("crates/") {
        return classify_crate_path(workspace, &path);
    }
    if path.ends_with(".md")
        || path.ends_with(".ids")
        || path.starts_with("docs/")
        || path.starts_with("design/")
    {
        return Disposition::Nothing {
            reason: "docs do not change an app artifact or a hidden check".to_owned(),
        };
    }
    Disposition::Everything {
        reason: "unknown path; refusing to skip a hidden check".to_owned(),
    }
}

fn classify_crate_path(workspace: &Workspace, path: &str) -> Disposition {
    let Some(krate) = workspace.crate_for(path) else {
        return Disposition::Everything {
            reason: "a crate path outside cargo metadata; refusing to skip a hidden check"
                .to_owned(),
        };
    };
    let relative = path
        .strip_prefix(krate.root.as_str())
        .unwrap_or_default()
        .trim_start_matches('/');
    if let Some(stages) = stage_test_source(path) {
        return Disposition::Stages {
            stages: stages.iter().map(|stage| (*stage).to_owned()).collect(),
            reason: "a hidden stage builds or runs this test source".to_owned(),
        };
    }
    if relative.starts_with("tests/")
        || relative.contains("/tests/")
        || relative.starts_with("benches/")
        || relative.contains("/benches/")
    {
        return Disposition::Nothing {
            reason: "a test-only file; hidden stages never run it".to_owned(),
        };
    }
    if relative.ends_with(".md") {
        return Disposition::Nothing {
            reason: "a crate document; it changes no app artifact or hidden check".to_owned(),
        };
    }
    if krate.name == "glance-gate" {
        return Disposition::Everything {
            reason: "the gate runner's own logic changed".to_owned(),
        };
    }
    if krate.name == "glance-core" {
        return Disposition::Everything {
            reason: "the core crate is shared by every app behavior".to_owned(),
        };
    }
    if !workspace.is_product_crate(&krate.name) {
        return if workspace.is_test_only_crate(&krate.name) {
            Disposition::Nothing {
                reason: "a test-only crate; its code never enters the app binary".to_owned(),
            }
        } else {
            Disposition::Everything {
                reason: "a workspace crate that is not reachable from glance-app".to_owned(),
            }
        };
    }
    match source_area(&krate.name, relative) {
        Some(area) => Disposition::Areas {
            areas: area,
            reason: format!("{} changed", krate.name),
        },
        None => Disposition::Everything {
            reason: "a product-crate file with no typed source area".to_owned(),
        },
    }
}

/// The typed source table. Keep it small: a file belongs to a stage group only when the group is
/// the behavior the file owns. Shared files return `None`, which the caller turns into
/// `Everything`.
fn source_area(crate_name: &str, relative: &str) -> Option<BTreeSet<Area>> {
    let areas: &[Area] = match (crate_name, relative) {
        ("glance-macos", "src/settings_window.rs") => &[Area::Settings],
        ("glance-macos", relative) if relative.starts_with("src/settings_window/") => {
            &[Area::Settings]
        }
        (
            "glance-macos",
            "src/hover.rs" | "src/shelf.rs" | "src/pasteboard.rs" | "src/drop.rs"
            | "src/airdrop.rs" | "src/quicklook.rs" | "src/trash.rs",
        ) => &[Area::Notch],
        ("glance-ui", "src/notch_shell.rs" | "src/shelf.rs" | "src/hotkey.rs") => &[Area::Notch],
        _ => return None,
    };
    Some(areas.iter().copied().collect())
}

/// The stage groups a stage belongs to. A canary that runs a patched canary app is a tool test,
/// not a product check, so an area never selects it; only `Everything` does.
fn stage_areas(stage: &Stage) -> BTreeSet<Area> {
    let mut areas = BTreeSet::new();
    match &stage.action {
        Action::Scenario { scenario, .. } => match scenario.as_str() {
            // The flow starts at the notch and ends in Settings.
            "hidden-flow" | "activation" | "menu-settings" | "preflight" => {
                areas.insert(Area::Settings);
                areas.insert(Area::Notch);
            }
            "reg027"
            | "reg076"
            | "reg-t155"
            | "settings-close-focus"
            | "settings-size"
            | "settings-scroll" => {
                areas.insert(Area::Settings);
            }
            "gear-click-right-after-wake"
            | "gear-click-right-after-wake-negative"
            | "shelf-hotkey" => {
                areas.insert(Area::Notch);
            }
            // A new scenario belongs to both areas; it must never be skipped silently.
            _ => {
                areas.insert(Area::Settings);
                areas.insert(Area::Notch);
            }
        },
        Action::Command { .. } | Action::Check { .. } => match stage.id.as_str() {
            "hidden.consistency" => {
                areas.insert(Area::Notch);
            }
            id if id.starts_with("script.settings-") => {
                areas.insert(Area::Settings);
            }
            // Soak, probe, deferred and any new command/check belong to both.
            _ => {
                areas.insert(Area::Settings);
                areas.insert(Area::Notch);
            }
        },
    }
    areas
}

fn is_tool_canary(stage: &Stage) -> bool {
    let Action::Scenario { expectation, .. } = &stage.action else {
        return false;
    };
    if !matches!(expectation, ScenarioExpectation::Canary { .. }) {
        return false;
    }
    stage.inputs.iter().any(|input| match input {
        Input::App(role) => *role != AppRole::Fixed,
        _ => false,
    })
}

/// Test and example sources a hidden stage builds or runs. Kept as a typed table because the
/// script scan in `tests/affected.rs` derives the same pairs and fails if one is missing.
fn stage_test_source(path: &str) -> Option<&'static [&'static str]> {
    match path {
        "crates/glance-macos/tests/settings_interaction_live.rs" => {
            Some(&["script.settings-matrix"])
        }
        _ => None,
    }
}

/// A test or example source that no quick step reads: no logic check, no hidden stage, no
/// docs/regression check. A change to only these proves nothing.
pub fn test_source_not_run(path: &str) -> bool {
    stage_test_source(path).is_none()
        && !path.starts_with("crates/glance-core/tests/")
        && path != "crates/glance-e2e/tests/notch_e2e.rs"
        && (path.contains("/tests/") || path.contains("/benches/") || path.contains("/examples/"))
}

/// What a changed test file means for quick. Test sources that the logic check runs are covered;
/// every other test source is named as not run, so a green quick is never read as their pass.
fn test_note(path: &str) -> Option<String> {
    if stage_test_source(path).is_some() {
        return None;
    }
    if path.starts_with("crates/glance-core/tests/") {
        return Some(format!(
            "scripts/check-logic.sh runs the glance-core tests; {path} is covered by the logic step"
        ));
    }
    if path == "crates/glance-e2e/tests/notch_e2e.rs" {
        return Some(format!(
            "scripts/check-logic.sh runs the notch_e2e suite; {path} is covered by the logic step"
        ));
    }
    if path.contains("/tests/") || path.contains("/benches/") || path.contains("/examples/") {
        return Some(format!(
            "{path}: a test or example source quick does not build or run; run the gate or a \
             dedicated live test"
        ));
    }
    None
}

/// Every repo-relative path under `crates/` that the classifier sees. Used by the map tests.
pub fn crate_paths(root: &Path) -> Result<Vec<String>, AffectedError> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "crates",
        ])
        .output()
        .map_err(|error| AffectedError::new(format!("git ls-files: {error}")))?;
    if !output.status.success() {
        return Err(AffectedError::new("git ls-files failed"));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

/// The map's error. `Display` is one sentence for the CLI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AffectedError {
    message: String,
}

impl AffectedError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for AffectedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AffectedError {}

/// The default base when the caller does not name one.
pub fn default_base(root: &Path) -> String {
    let main = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--verify", "main^{commit}"])
        .output();
    match main {
        Ok(output) if output.status.success() => "main".to_owned(),
        _ => "HEAD".to_owned(),
    }
}
