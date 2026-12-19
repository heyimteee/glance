//! The affected-check map: changed paths to hidden stages, with facts from cargo metadata.

mod support;

use std::collections::BTreeSet;
use std::path::PathBuf;

use glance_gate::affected::{
    AffectedError, Area, Disposition, Scope, Workspace, changed_paths, classify, select,
};
use glance_gate::catalog::hidden_gate;
use glance_gate::plan::Host;
use glance_gate::stage::{Action, ScenarioExpectation};
use support::host;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixture_workspace() -> Workspace {
    let metadata = serde_json::json!({
        "workspace_root": "/repo",
        "packages": [
            {
                "name": "glance-core",
                "manifest_path": "/repo/crates/glance-core/Cargo.toml",
                "dependencies": []
            },
            {
                "name": "glance-ui",
                "manifest_path": "/repo/crates/glance-ui/Cargo.toml",
                "dependencies": [{"name": "glance-core", "kind": null}]
            },
            {
                "name": "glance-macos",
                "manifest_path": "/repo/crates/glance-macos/Cargo.toml",
                "dependencies": [{"name": "glance-core", "kind": null}]
            },
            {
                "name": "glance-app",
                "manifest_path": "/repo/crates/glance-app/Cargo.toml",
                "dependencies": [
                    {"name": "glance-core", "kind": null},
                    {"name": "glance-ui", "kind": null},
                    {"name": "glance-macos", "kind": null},
                    {"name": "glance-e2e", "kind": "dev"}
                ]
            },
            {
                "name": "glance-e2e",
                "manifest_path": "/repo/crates/glance-e2e/Cargo.toml",
                "dependencies": [{"name": "glance-core", "kind": null}]
            },
            {
                "name": "glance-gate",
                "manifest_path": "/repo/crates/glance-gate/Cargo.toml",
                "dependencies": []
            }
        ]
    });
    Workspace::from_metadata(&metadata).expect("fixture metadata")
}

fn table(host: &Host) -> glance_gate::plan::StageTable {
    hidden_gate(host)
}

fn selected(table: &glance_gate::plan::StageTable, paths: &[&str]) -> Vec<String> {
    let paths: Vec<String> = paths.iter().map(|path| (*path).to_owned()).collect();
    select(table, &fixture_workspace(), &paths)
        .stages
        .into_iter()
        .map(|stage| stage.stage_id)
        .collect()
}

fn everything(host: &Host) -> BTreeSet<String> {
    let table = table(host);
    let mut all: BTreeSet<String> = table.stages.iter().map(|s| s.id.clone()).collect();
    all.extend(table.deferred.iter().map(|d| d.stage.id.clone()));
    all
}

#[test]
fn a_settings_window_edit_selects_settings_checks_but_not_notch_or_shelf() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = table(&host);
    let stages = selected(&table, &["crates/glance-macos/src/settings_window.rs"]);

    assert!(
        stages.contains(&"scenario.reg-t155.fixed".to_owned()),
        "Settings focus check missing: {stages:?}"
    );
    assert!(
        stages.contains(&"scenario.settings-close-focus.fixed".to_owned()),
        "Settings close check missing: {stages:?}"
    );
    assert!(
        stages.contains(&"script.settings-seam".to_owned()),
        "the typed Settings seam is a Settings window check: {stages:?}"
    );
    assert!(
        !stages.contains(&"scenario.reg157.cold-first-hover".to_owned()),
        "a Settings window edit must not select the notch cold-hover check: {stages:?}"
    );
    assert!(
        !stages.contains(&"scenario.shelf-hotkey.fixed.1".to_owned()),
        "a Settings window edit must not select the Shelf hotkey check: {stages:?}"
    );
    assert!(
        stages.contains(&"scenario.reg076.fixed".to_owned()),
        "Settings routing checks are missing: {stages:?}"
    );
    assert!(
        stages.contains(&"script.settings-matrix".to_owned()),
        "the Settings matrix is missing: {stages:?}"
    );
    // Soak, probe and deferred memory have no known area, so they belong to both and are
    // selected; quick names them out.
    assert!(stages.contains(&"soak.chained-10".to_owned()));
}

#[test]
fn a_notch_shell_edit_selects_notch_checks_and_not_settings_focus() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = table(&host);
    let stages = selected(&table, &["crates/glance-ui/src/notch_shell.rs"]);

    assert!(
        stages.contains(&"scenario.hidden-flow.fixed".to_owned()),
        "the notch flow check is missing: {stages:?}"
    );
    assert!(
        stages.contains(&"scenario.reg157.cold-first-hover".to_owned()),
        "the cold first hover check is missing: {stages:?}"
    );
    assert!(
        stages.contains(&"scenario.activation.fixed".to_owned()),
        "activation goes through the notch: {stages:?}"
    );
    assert!(
        stages.contains(&"scenario.menu-settings.fixed".to_owned()),
        "the status menu goes through the notch/tray: {stages:?}"
    );
    assert!(
        stages.contains(&"scenario.shelf-hotkey.leak-canary.1".to_owned()),
        "the product-app Shelf canary is a Notch check: {stages:?}"
    );
    assert!(
        !stages.contains(&"scenario.reg-t155.fixed".to_owned()),
        "a notch shell edit must not select the Settings key check: {stages:?}"
    );
    assert!(
        stages.contains(&"release-gate.hidden-memory".to_owned()),
        "a stage with no known area belongs to both: {stages:?}"
    );
}

#[test]
fn a_settings_view_edit_selects_every_settings_check_including_the_matrix() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = table(&host);
    let stages = selected(
        &table,
        &["crates/glance-macos/src/settings_window/views.rs"],
    );
    for expected in [
        "scenario.preflight.fixed",
        "scenario.hidden-flow.fixed",
        "scenario.reg027.fixed",
        "scenario.reg076.fixed",
        "scenario.activation.fixed",
        "scenario.reg-t155.fixed",
        "scenario.settings-close-focus.fixed",
        "scenario.menu-settings.fixed",
        "scenario.settings-size.fixed",
        "scenario.settings-scroll.fixed.1",
        "script.settings-seam",
        "script.settings-clipping",
        "script.settings-matrix",
    ] {
        assert!(
            stages.contains(&expected.to_owned()),
            "{expected} missing: {stages:?}"
        );
    }
    assert!(
        !stages.contains(&"scenario.reg157.cold-first-hover".to_owned()),
        "a Settings view is not a notch check: {stages:?}"
    );
    assert!(
        !stages.contains(&"scenario.activation.canary".to_owned()),
        "a canary-only tool test stays with Everything: {stages:?}"
    );
}

#[test]
fn notch_and_shelf_files_select_the_same_stages() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = table(&host);
    let notch = selected(&table, &["crates/glance-ui/src/notch_shell.rs"]);
    let shelf = selected(&table, &["crates/glance-ui/src/shelf.rs"]);
    let hotkey = selected(&table, &["crates/glance-ui/src/hotkey.rs"]);
    assert_eq!(notch, shelf);
    assert_eq!(notch, hotkey);
}

#[test]
fn an_unknown_new_scenario_is_selected_by_both_areas() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let mut table = table(&host);
    let mut stage = table
        .stages
        .iter()
        .find(|stage| stage.id == "scenario.hidden-flow.fixed")
        .cloned()
        .expect("hidden-flow");
    stage.id = "scenario.brand-new.fixed".to_owned();
    stage.name = "brand new".to_owned();
    stage.action = Action::Scenario {
        command: stage_command(&stage),
        scenario: "brand-new".to_owned(),
        expectation: ScenarioExpectation::Pass,
    };
    table.stages.push(stage);

    let settings = selected(&table, &["crates/glance-macos/src/settings_window.rs"]);
    let notch = selected(&table, &["crates/glance-ui/src/notch_shell.rs"]);
    assert!(
        settings.contains(&"scenario.brand-new.fixed".to_owned()),
        "a new scenario must not be skipped by Settings: {settings:?}"
    );
    assert!(
        notch.contains(&"scenario.brand-new.fixed".to_owned()),
        "a new scenario must not be skipped by Notch: {notch:?}"
    );
}

fn stage_command(stage: &glance_gate::stage::Stage) -> glance_gate::stage::CommandSpec {
    match &stage.action {
        Action::Command { command } | Action::Scenario { command, .. } => command.clone(),
        Action::Check { .. } => glance_gate::stage::CommandSpec::new(support::true_program()),
    }
}

#[test]
fn an_unknown_path_selects_every_hidden_stage() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = table(&host);
    let selection = select(
        &table,
        &fixture_workspace(),
        &["some/unknown/place.xyz".to_owned()],
    );

    assert_eq!(selection.scope, Scope::Everything);
    let got: BTreeSet<String> = selection
        .stages
        .iter()
        .map(|stage| stage.stage_id.clone())
        .collect();
    assert_eq!(got, everything(&host));
}

#[test]
fn shared_manifests_tools_and_the_runner_select_everything() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = table(&host);
    let all = everything(&host);
    for path in [
        "Cargo.toml",
        "Cargo.lock",
        "release.toml",
        "crates/glance-macos/build.rs",
        "crates/glance-gate/src/lib.rs",
        "crates/glance-core/src/machine.rs",
        "scripts/check-logic.sh",
        "scripts/bundle-macos.sh",
        "tools/vsession/scenario/Sources/Scenarios.swift",
    ] {
        let selection = select(&table, &fixture_workspace(), &[path.to_owned()]);
        let got: BTreeSet<String> = selection
            .stages
            .iter()
            .map(|stage| stage.stage_id.clone())
            .collect();
        assert_eq!(
            got, all,
            "{path} must select every hidden stage, got {got:?}"
        );
    }
}

#[test]
fn a_docs_only_change_selects_nothing_and_leaves_the_check_to_quick() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = table(&host);

    let readme = select(&table, &fixture_workspace(), &["README.md".to_owned()]);
    assert!(
        readme.stages.is_empty(),
        "README selected stages: {readme:?}"
    );
    assert!(
        readme.notes.is_empty(),
        "check-docs is a quick step, not a not-run note: {:?}",
        readme.notes
    );

    let ledger = select(
        &table,
        &fixture_workspace(),
        &["docs/regressions.md".to_owned()],
    );
    assert!(
        ledger.stages.is_empty(),
        "the ledger selected stages: {ledger:?}"
    );
    assert!(
        ledger.notes.is_empty(),
        "check-regressions is a quick step, not a not-run note: {:?}",
        ledger.notes
    );

    let history = select(
        &table,
        &fixture_workspace(),
        &["docs/history/v1-plan.md".to_owned()],
    );
    assert!(history.stages.is_empty());
    assert_eq!(history.scope, Scope::Nothing);

    let crate_readme = select(
        &table,
        &fixture_workspace(),
        &["crates/glance-ui/README.md".to_owned()],
    );
    assert!(
        crate_readme.stages.is_empty(),
        "a crate README selected stages: {crate_readme:?}"
    );
    assert_eq!(crate_readme.scope, Scope::Nothing);
}

#[test]
fn a_test_only_crate_change_selects_nothing() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = table(&host);
    let selection = select(
        &table,
        &fixture_workspace(),
        &["crates/glance-e2e/tests/notch_e2e.rs".to_owned()],
    );
    assert!(selection.stages.is_empty(), "{selection:?}");
    assert_eq!(selection.scope, Scope::Nothing);
}

#[test]
fn an_app_wiring_edit_selects_every_hidden_stage() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = table(&host);
    let selection = select(
        &table,
        &fixture_workspace(),
        &["crates/glance-app/src/main.rs".to_owned()],
    );
    assert_eq!(selection.scope, Scope::Everything);
    let got: BTreeSet<String> = selection
        .stages
        .iter()
        .map(|stage| stage.stage_id.clone())
        .collect();
    assert_eq!(got, everything(&host));
}

#[test]
fn a_test_source_a_hidden_stage_builds_selects_that_stage() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = table(&host);
    let path = "crates/glance-macos/tests/settings_interaction_live.rs";
    let disposition = classify(&fixture_workspace(), path);
    assert!(
        matches!(disposition, Disposition::Stages { .. }),
        "{disposition:?}"
    );
    assert!(disposition.stages().contains("script.settings-matrix"));
    let stages = selected(&table, &[path]);
    assert_eq!(stages, vec!["script.settings-matrix".to_owned()]);
}

#[test]
fn every_test_source_a_stage_script_builds_is_mapped() {
    let root = root();
    let host = Host::for_repo(root.clone());
    let table = table(&host);
    let workspace = Workspace::for_repo(&root).expect("workspace metadata");
    let mut found = 0;
    for stage in &table.stages {
        let glance_gate::stage::Action::Command { command } = &stage.action else {
            continue;
        };
        let script = std::path::Path::new(&command.program);
        let Ok(text) = std::fs::read_to_string(script) else {
            continue;
        };
        for (package, test) in cargo_test_refs(&text) {
            let source = format!("crates/{package}/tests/{test}.rs");
            if !root.join(&source).exists() {
                continue;
            }
            found += 1;
            let selection = select(&table, &workspace, std::slice::from_ref(&source));
            assert!(
                selection.stage_ids().contains(&stage.id.as_str()),
                "{} builds {}, but a change to it selects {:?}",
                stage.id,
                source,
                selection.stage_ids()
            );
        }
    }
    assert!(found > 0, "no hidden-stage test source was discovered");
}

/// `cargo test -p PKG ... --test NAME` references in a script.
fn cargo_test_refs(text: &str) -> Vec<(String, String)> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let mut refs = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if *token != "--test" {
            continue;
        }
        let Some(name) = tokens.get(index + 1) else {
            continue;
        };
        let mut package = None;
        for back in (index.saturating_sub(12)..index).rev() {
            if tokens[back] == "-p" {
                package = tokens.get(back + 1).copied();
                break;
            }
        }
        if let Some(package) = package {
            refs.push((package.to_owned(), (*name).to_owned()));
        }
    }
    refs
}

#[test]
fn test_sources_quick_does_not_run_are_named() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = table(&host);
    let hover = select(
        &table,
        &fixture_workspace(),
        &["crates/glance-macos/tests/hover_live.rs".to_owned()],
    );
    assert!(hover.stages.is_empty());
    assert!(
        hover
            .notes
            .iter()
            .any(|note| note.contains("quick does not build or run")),
        "{:?}",
        hover.notes
    );

    let core = select(
        &table,
        &fixture_workspace(),
        &["crates/glance-core/tests/media_time.rs".to_owned()],
    );
    assert!(
        core.notes.iter().any(|note| note.contains("logic step")),
        "{:?}",
        core.notes
    );

    let notch = select(
        &table,
        &fixture_workspace(),
        &["crates/glance-e2e/tests/notch_e2e.rs".to_owned()],
    );
    assert!(
        notch.notes.iter().any(|note| note.contains("logic step")),
        "{:?}",
        notch.notes
    );
}

#[test]
fn every_hidden_stage_is_reachable_from_a_known_area() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = table(&host);
    let paths = [
        "crates/glance-app/src/main.rs",
        "crates/glance-ui/src/notch_shell.rs",
        "crates/glance-ui/src/shelf.rs",
        "crates/glance-macos/src/settings_window.rs",
        "crates/glance-macos/src/settings_window/geometry.rs",
        "crates/glance-macos/src/settings_window/views.rs",
        "crates/glance-macos/src/settings_window/harness.rs",
        "crates/glance-macos/src/window.rs",
        "Cargo.toml",
    ];
    let mut reached = BTreeSet::new();
    for path in paths {
        for stage in selected(&table, &[path]) {
            reached.insert(stage);
        }
    }
    for stage in everything(&host) {
        assert!(
            reached.contains(&stage),
            "hidden stage {stage} is not reachable from any source area"
        );
    }
}

#[test]
fn every_source_file_under_a_product_crate_is_mapped_or_falls_to_everything() {
    let workspace = Workspace::for_repo(&root()).expect("the real workspace metadata");
    let files = repository_files("crates");
    assert!(files.len() > 50, "the file scan found too few files");

    for path in &files {
        let disposition = classify(&workspace, path);
        assert!(
            !disposition.reason().trim().is_empty(),
            "{path} has an empty reason"
        );
        if matches!(disposition, Disposition::Nothing { .. }) {
            assert!(
                disposition.reason().contains("test-only")
                    || disposition.reason().contains("document"),
                "{path} is ignored for an unrecognised reason: {disposition:?}"
            );
        }
        if path.starts_with("crates/glance-core/src/")
            || path.starts_with("crates/glance-gate/src/")
        {
            assert!(
                disposition.is_everything(),
                "{path} is a core or runner file and must fall to everything, got {disposition:?}"
            );
        } else if is_product_source(path) {
            assert!(
                matches!(
                    disposition,
                    Disposition::Areas { .. } | Disposition::Everything { .. }
                ),
                "{path} is product source but was silently ignored: {disposition:?}"
            );
        } else if path.contains("/tests/") || path.starts_with("crates/glance-e2e/") {
            // A manifest is always fail-safe everything, even in a test-only crate. A test that a
            // hidden stage builds is named directly.
            let is_manifest = path.ends_with("/Cargo.toml");
            assert!(
                matches!(
                    disposition,
                    Disposition::Nothing { .. } | Disposition::Stages { .. }
                ) || (is_manifest && disposition.is_everything()),
                "{path} is test-only and must select nothing or its stage, got {disposition:?}"
            );
        }
    }
}

fn is_product_source(path: &str) -> bool {
    ["glance-app", "glance-ui", "glance-macos"]
        .iter()
        .any(|crate_name| {
            path.starts_with(&format!("crates/{crate_name}/src/"))
                || path == format!("crates/{crate_name}/Cargo.toml")
        })
}

fn repository_files(prefix: &str) -> Vec<String> {
    let output = std::process::Command::new("git")
        .args(["-C"])
        .arg(root())
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            prefix,
        ])
        .output()
        .expect("git ls-files");
    assert!(output.status.success(), "git ls-files failed");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_map_selects_the_guard_for_known_regression_fix_files() {
    // Each row is a regression whose fixing commit touched product source. The expected stage is
    // the hidden guard named by docs/regressions.md. If a fix file stops selecting its guard, the
    // map has narrowed too far.
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = table(&host);
    let regressions: &[(&str, &[&str], &str)] = &[
        (
            "REG-155",
            &[
                "crates/glance-core/src/settings.rs",
                "crates/glance-app/src/main.rs",
                "crates/glance-macos/src/settings_window.rs",
                "crates/glance-macos/src/settings_window/views.rs",
            ],
            "scenario.reg-t155.fixed",
        ),
        (
            "REG-076",
            &[
                "crates/glance-macos/src/settings_window.rs",
                "crates/glance-macos/src/settings_window/pages.rs",
                "crates/glance-macos/src/settings_window/views.rs",
            ],
            "scenario.settings-scroll.fixed.1",
        ),
        (
            "REG-T105-1",
            &[
                "crates/glance-core/src/settings_geometry.rs",
                "crates/glance-macos/src/settings_window.rs",
                "crates/glance-macos/src/settings_window/geometry.rs",
                "crates/glance-macos/src/settings_window/pages.rs",
            ],
            "script.settings-clipping",
        ),
        (
            "REG-T148-1",
            &[
                "crates/glance-macos/src/settings_window.rs",
                "scripts/settings-interaction-matrix.sh",
            ],
            "script.settings-matrix",
        ),
        (
            "REG-047",
            &[
                "crates/glance-macos/src/window.rs",
                "crates/glance-macos/src/drop.rs",
            ],
            "scenario.shelf-hotkey.leak-canary.1",
        ),
        (
            "REG-195",
            &[
                "crates/glance-macos/src/settings_window.rs",
                "crates/glance-macos/src/settings_window/views.rs",
            ],
            "scenario.settings-close-focus.fixed",
        ),
        (
            "REG-157",
            &["tools/vsession/scenario/Sources/Scenarios.swift"],
            "scenario.reg157.cold-first-hover",
        ),
    ];

    for (id, files, expected) in regressions {
        let stages = selected(&table, files);
        assert!(
            stages.iter().any(|stage| stage == expected),
            "{id}: {expected} is not selected for {files:?}; selected {stages:?}"
        );
    }
}

#[test]
fn every_ledger_row_with_a_hidden_guard_and_a_parseable_fix_selects_its_guard() {
    let root = root();
    let ledger = std::fs::read_to_string(root.join("docs/regressions.md")).expect("ledger");
    let workspace = Workspace::for_repo(&root).expect("workspace metadata");
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = table(&host);
    let mut covered = Vec::new();
    let mut skipped = 0;
    for line in ledger.lines() {
        if line.starts_with("## Retired entries") {
            break;
        }
        if !line.starts_with("| REG-") {
            continue;
        }
        let cells: Vec<&str> = line.split('|').collect();
        if cells.len() < 7 {
            continue;
        }
        let id = cells[1].trim();
        let tests = cells[4];
        let mut guards = guard_stages(tests);
        let all_text = cells[2..7].join(" ");
        let sources = parseable_sources(&root, &workspace, &all_text);
        if guards.is_empty() {
            for source in &sources {
                if let Disposition::Stages { stages, .. } = classify(&workspace, source) {
                    guards.extend(stages.iter().cloned());
                }
            }
        }
        if guards.is_empty() || sources.is_empty() {
            skipped += 1;
            continue;
        }
        let mut found = false;
        for source in &sources {
            let selection = select(&table, &workspace, std::slice::from_ref(source));
            let selected: BTreeSet<&str> = selection.stage_ids().into_iter().collect();
            for guard in &guards {
                if selected.contains(guard.as_str()) {
                    found = true;
                } else {
                    panic!("{id}: {source} does not select guard {guard}: {selected:?}");
                }
            }
        }
        assert!(found, "{id}: no guard selected");
        covered.push(format!(
            "{id} -> {}",
            guards.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    println!("ledger rows covered: {} (skipped {skipped})", covered.len());
    for row in &covered {
        println!("  {row}");
    }
    assert!(
        covered.len() >= 6,
        "only {} ledger rows were covered: {covered:?}",
        covered.len()
    );
}

/// Hidden stage ids named by the ledger's guard column.
fn guard_stages(tests: &str) -> BTreeSet<String> {
    let mut guards = BTreeSet::new();
    for (script, stage) in [
        (
            "scripts/settings-interaction-matrix.sh",
            "script.settings-matrix",
        ),
        ("scripts/vsession-settings-seam.sh", "script.settings-seam"),
        (
            "scripts/vsession-settings-clipping-repro.sh",
            "script.settings-clipping",
        ),
        (
            "scripts/vsession-hidden-consistency.sh",
            "hidden.consistency",
        ),
        ("scripts/vsession-soak.sh", "soak.chained-10"),
    ] {
        if tests.contains(script) {
            guards.insert(stage.to_owned());
        }
    }
    // The matrix binary is built by settings-interaction-matrix.sh.
    if tests.contains("settings_interaction_live") {
        guards.insert("script.settings-matrix".to_owned());
    }
    // Only the hidden Gate script names its scenarios; do not read scenario words from prose.
    if let Some(after_gate) = tests.split("vsession-mac-gate.sh").nth(1) {
        let lower = after_gate.to_lowercase();
        for (needle, stage) in [
            ("reg-t155", "scenario.reg-t155.fixed"),
            ("settings-scroll", "scenario.settings-scroll.fixed.1"),
            ("shelf-hotkey", "scenario.shelf-hotkey.leak-canary.1"),
            ("reg027", "scenario.reg027.fixed"),
            ("reg076", "scenario.reg076.fixed"),
            ("activation", "scenario.activation.fixed"),
            ("hidden-flow", "scenario.hidden-flow.fixed"),
            ("cold first hover", "scenario.reg157.cold-first-hover"),
            (
                "gear-click-right-after-wake",
                "scenario.reg157.cold-first-hover",
            ),
            ("settings-size", "scenario.settings-size.fixed"),
            (
                "settings-close-focus",
                "scenario.settings-close-focus.fixed",
            ),
            ("close focus", "scenario.settings-close-focus.fixed"),
            ("menu-settings", "scenario.menu-settings.fixed"),
        ] {
            if lower.contains(needle) {
                guards.insert(stage.to_owned());
            }
        }
    }
    guards
}

/// Source files named in a ledger row that the map can classify: product source or a test source
/// a hidden stage builds.
fn parseable_sources(root: &std::path::Path, workspace: &Workspace, text: &str) -> Vec<String> {
    let mut sources = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('`') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('`') else {
            break;
        };
        let span = &after[..end];
        let path = span
            .split("::")
            .next()
            .unwrap_or(span)
            .split('(')
            .next()
            .unwrap_or(span)
            .trim();
        if path.starts_with("crates/")
            && path.ends_with(".rs")
            && root.join(path).exists()
            && (path.contains("/src/")
                || matches!(classify(workspace, path), Disposition::Stages { .. }))
        {
            sources.push(path.to_owned());
        }
        rest = &after[end + 1..];
    }
    sources.sort();
    sources.dedup();
    sources
}

#[test]
fn cargo_metadata_decides_which_crates_are_product_test_or_unknown() {
    let workspace = fixture_workspace();
    assert!(workspace.is_product_crate("glance-ui"));
    assert!(workspace.is_product_crate("glance-core"));
    assert!(!workspace.is_product_crate("glance-e2e"));
    assert!(!workspace.is_product_crate("glance-gate"));

    let app = classify(&workspace, "crates/glance-ui/src/notch_shell.rs");
    assert!(matches!(app, Disposition::Areas { .. }));

    let e2e = classify(&workspace, "crates/glance-e2e/src/live.rs");
    assert!(matches!(e2e, Disposition::Nothing { .. }));

    let unknown_crate = classify(&workspace, "crates/glance-new/src/lib.rs");
    assert!(unknown_crate.is_everything(), "{unknown_crate:?}");

    let unknown_file = classify(&workspace, "crates/glance-ui/src/surprise.rs");
    assert!(unknown_file.is_everything(), "{unknown_file:?}");

    let area = classify(&workspace, "crates/glance-ui/src/notch_shell.rs");
    assert!(
        area.areas().contains(&Area::Notch),
        "notch_shell.rs must map to Notch: {area:?}"
    );
}

#[test]
fn changed_paths_includes_committed_uncommitted_and_untracked_files() {
    let dir = scratch_repo();
    std::fs::write(dir.join("committed.txt"), "one\n").expect("write committed");
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "first"]);
    std::fs::write(dir.join("committed.txt"), "two\n").expect("edit committed");
    std::fs::write(dir.join("untracked.txt"), "new\n").expect("write untracked");

    let mut paths = changed_paths(&dir, "HEAD").expect("changed paths");
    paths.sort();
    assert_eq!(
        paths,
        vec!["committed.txt".to_owned(), "untracked.txt".to_owned()]
    );
}

#[test]
fn changed_paths_includes_committed_changes_since_the_base_and_deletions() {
    let dir = scratch_repo();
    std::fs::write(dir.join("kept.txt"), "one\n").expect("write kept");
    std::fs::write(dir.join("gone.txt"), "one\n").expect("write gone");
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "base"]);
    std::fs::write(dir.join("kept.txt"), "two\n").expect("edit kept");
    std::fs::remove_file(dir.join("gone.txt")).expect("delete gone");
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "second"]);

    let paths = changed_paths(&dir, "HEAD~1").expect("changed paths");
    assert!(paths.contains(&"kept.txt".to_owned()), "{paths:?}");
    assert!(paths.contains(&"gone.txt".to_owned()), "{paths:?}");
}

fn scratch_repo() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "glance-gate-affected-{}-{}",
        std::process::id(),
        unique()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch repo");
    git(&dir, &["init", "-q"]);
    git(&dir, &["config", "user.email", "gate@example.invalid"]);
    git(&dir, &["config", "user.name", "Gate"]);
    dir
}

fn unique() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn an_affected_error_prints_its_message() {
    let error = AffectedError::new("no git");
    assert_eq!(error.to_string(), "no git");
}
