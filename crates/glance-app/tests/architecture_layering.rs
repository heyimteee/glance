//! Crate-layering contract for ADR 0015 §2 and #144.
//!
//! The foundation chain is `glance-design -> glance-core -> glance-ui-native`; higher crates are
//! the composition root or dev-only seams. This test parses the real `Cargo.toml` manifests and
//! checks their normal dependency direction mechanically.
//!
//! Only `[dependencies]` and target-specific `[target.*.dependencies]` participate in the
//! production dependency graph. Dev-dependencies are test-only and therefore exempt: in
//! particular `glance-app` already carries `glance-e2e` as a dev-dependency for its live parity
//! tests, and `glance-e2e` keeps `procwatch` solely as a macOS dev-dependency for the RSS reading
//! in `tests/notch_stress.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use toml::Value;

const WORKSPACE_CRATES: [(&str, &str); 5] = [
    ("glance-design", "crates/glance-design/Cargo.toml"),
    ("glance-core", "crates/glance-core/Cargo.toml"),
    ("glance-ui-native", "crates/glance-ui-native/Cargo.toml"),
    ("glance-app", "crates/glance-app/Cargo.toml"),
    ("glance-e2e", "crates/glance-e2e/Cargo.toml"),
];

const FORBIDDEN_CORE: &[&str] = &[
    "rune",
    "rune-core",
    "rune-motion",
    "rune-text",
    "procwatch",
    "objc2",
    "objc2-*",
    "glance-macos",
    "glance-ui",
    "glance-ui-native",
    "glance-app",
    "glance-gate",
    "glance-harness",
];

const FORBIDDEN_UI_NATIVE: &[&str] = &[
    "rune",
    "rune-text",
    "procwatch",
    "glance-ui",
    "glance-macos",
    "glance-app",
    "glance-gate",
    "glance-harness",
    "objc2-event-kit",
];

const FORBIDDEN_APP: &[&str] = &["glance-gate", "glance-harness", "glance-e2e"];

const FORBIDDEN_E2E: &[&str] = &[
    "procwatch",
    "rune",
    "objc2",
    "glance-macos",
    "glance-app",
    "glance-gate",
];

const DESIGN_PUB_MOD_BUDGET: usize = 8;
const UI_NATIVE_PUB_MOD_BUDGET: usize = 6;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct DependencyGraph {
    /// Crate name -> normal dependencies (including target-specific normal dependencies).
    normal_dependencies: BTreeMap<String, BTreeSet<String>>,
}

struct LayerRule {
    zero_normal: bool,
    allowed_workspace: Option<&'static [&'static str]>,
    forbidden: &'static [&'static str],
}

fn dependency_names(table: &toml::map::Map<String, Value>, into: &mut BTreeSet<String>) {
    for (key, value) in table {
        let package = value
            .as_table()
            .and_then(|entry| entry.get("package"))
            .and_then(Value::as_str);
        into.insert(package.unwrap_or(key).to_owned());
    }
}

fn collect_normal_dependencies(document: &Value) -> BTreeSet<String> {
    let mut dependencies = BTreeSet::new();
    if let Some(table) = document.get("dependencies").and_then(Value::as_table) {
        dependency_names(table, &mut dependencies);
    }
    if let Some(targets) = document.get("target").and_then(Value::as_table) {
        for target in targets.values() {
            if let Some(table) = target
                .as_table()
                .and_then(|target| target.get("dependencies"))
                .and_then(Value::as_table)
            {
                dependency_names(table, &mut dependencies);
            }
        }
    }
    dependencies
}

fn matches_pattern(name: &str, pattern: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == pattern,
    }
}

/// Pure checker over a dependency graph; returns one human-readable violation per bad edge.
fn validate_dependency_graph(graph: &DependencyGraph) -> Vec<String> {
    let rules: [(&str, LayerRule); 5] = [
        (
            "glance-design",
            LayerRule {
                zero_normal: true,
                allowed_workspace: None,
                forbidden: &[],
            },
        ),
        (
            "glance-core",
            LayerRule {
                zero_normal: false,
                allowed_workspace: Some(&["glance-design"]),
                forbidden: FORBIDDEN_CORE,
            },
        ),
        (
            "glance-ui-native",
            LayerRule {
                zero_normal: false,
                allowed_workspace: Some(&["glance-design", "glance-core"]),
                forbidden: FORBIDDEN_UI_NATIVE,
            },
        ),
        (
            "glance-app",
            LayerRule {
                zero_normal: false,
                allowed_workspace: None,
                forbidden: FORBIDDEN_APP,
            },
        ),
        (
            "glance-e2e",
            LayerRule {
                zero_normal: false,
                allowed_workspace: None,
                forbidden: FORBIDDEN_E2E,
            },
        ),
    ];

    let mut violations = Vec::new();
    for (crate_name, rule) in rules {
        let Some(dependencies) = graph.normal_dependencies.get(crate_name) else {
            violations.push(format!("{crate_name}: missing from dependency graph"));
            continue;
        };
        for dependency in dependencies {
            if rule.zero_normal {
                violations.push(format!(
                    "{crate_name} -> {dependency}: pure leaf must have zero normal dependencies (ADR 0015 §2 / #144)"
                ));
                continue;
            }
            if let Some(allowed) = rule.allowed_workspace
                && dependency.starts_with("glance-")
                && !allowed.contains(&dependency.as_str())
            {
                violations.push(format!(
                    "{crate_name} -> {dependency}: workspace dependency outside the allowed layer (allowed: {}) (ADR 0015 §2 / #144)",
                    allowed.join(", ")
                ));
                continue;
            }
            if rule
                .forbidden
                .iter()
                .any(|pattern| matches_pattern(dependency, pattern))
            {
                violations.push(format!(
                    "{crate_name} -> {dependency}: forbidden dependency (ADR 0015 §2 / #144)"
                ));
            }
        }
    }
    violations
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("glance-app manifest lives under crates/")
        .to_path_buf()
}

fn load_dependency_graph() -> DependencyGraph {
    let root = workspace_root();
    let mut graph = DependencyGraph::default();
    for (crate_name, manifest) in WORKSPACE_CRATES {
        let path = root.join(manifest);
        let source = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
        let document: Value = toml::from_str(&source)
            .unwrap_or_else(|error| panic!("invalid TOML in {}: {error}", path.display()));
        graph.normal_dependencies.insert(
            crate_name.to_owned(),
            collect_normal_dependencies(&document),
        );
    }
    graph
}

/// Counts top-level `pub mod` declarations, ignoring comments, strings, braces and `pub(...)`.
fn count_top_level_pub_mods(source: &str) -> usize {
    let bytes = source.as_bytes();
    let mut index = 0usize;
    let mut brace_depth = 0usize;
    let mut pending_pub = false;
    let mut count = 0usize;

    while index < bytes.len() {
        let byte = bytes[index];
        let next = bytes.get(index + 1).copied();

        if byte == b'/' && next == Some(b'/') {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if byte == b'/' && next == Some(b'*') {
            index += 2;
            let mut comment_depth = 1usize;
            while index < bytes.len() && comment_depth > 0 {
                if bytes[index] == b'/' && bytes.get(index + 1).copied() == Some(b'*') {
                    comment_depth += 1;
                    index += 2;
                } else if bytes[index] == b'*' && bytes.get(index + 1).copied() == Some(b'/') {
                    comment_depth -= 1;
                    index += 2;
                } else {
                    index += 1;
                }
            }
            continue;
        }
        if byte == b'"' {
            index += 1;
            while index < bytes.len() {
                match bytes[index] {
                    b'\\' => index += 2,
                    b'"' => {
                        index += 1;
                        break;
                    }
                    _ => index += 1,
                }
            }
            pending_pub = false;
            continue;
        }
        if byte == b'\'' {
            let is_char_literal =
                next == Some(b'\\') || bytes.get(index + 2).copied() == Some(b'\'');
            if is_char_literal {
                index += 1;
                while index < bytes.len() {
                    match bytes[index] {
                        b'\\' => index += 2,
                        b'\'' => {
                            index += 1;
                            break;
                        }
                        _ => index += 1,
                    }
                }
            } else {
                index += 1;
            }
            pending_pub = false;
            continue;
        }
        if byte.is_ascii_alphabetic() || byte == b'_' {
            let start = index;
            index += 1;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
            let identifier = &source[start..index];
            if brace_depth == 0 {
                if identifier == "pub" {
                    pending_pub = true;
                } else if pending_pub && identifier == "mod" {
                    count += 1;
                    pending_pub = false;
                } else {
                    pending_pub = false;
                }
            }
            continue;
        }
        if byte == b'{' {
            brace_depth += 1;
            pending_pub = false;
            index += 1;
            continue;
        }
        if byte == b'}' {
            brace_depth = brace_depth.saturating_sub(1);
            pending_pub = false;
            index += 1;
            continue;
        }
        if brace_depth == 0 && !byte.is_ascii_whitespace() {
            pending_pub = false;
        }
        index += 1;
    }
    count
}

#[test]
fn normal_dependencies_follow_adr_0015_layering() {
    let graph = load_dependency_graph();
    let violations = validate_dependency_graph(&graph);
    assert!(
        violations.is_empty(),
        "crate dependency layering violations:\n{}",
        violations.join("\n")
    );
}

#[test]
fn validate_dependency_graph_rejects_injected_violating_edges() {
    let baseline = load_dependency_graph();
    assert!(
        validate_dependency_graph(&baseline).is_empty(),
        "baseline graph must satisfy the layering contract"
    );

    let inject = |graph: &mut DependencyGraph, crate_name: &str, dependency: &str| {
        graph
            .normal_dependencies
            .get_mut(crate_name)
            .expect("rule crate exists in the graph")
            .insert(dependency.to_owned());
    };

    let mut graph = baseline.clone();
    inject(&mut graph, "glance-core", "rune");
    let violations = validate_dependency_graph(&graph);
    assert!(
        violations
            .iter()
            .any(|violation| violation.contains("glance-core -> rune")),
        "glance-core -> rune must fail; got {violations:?}"
    );

    let mut graph = baseline.clone();
    inject(&mut graph, "glance-design", "serde");
    let violations = validate_dependency_graph(&graph);
    assert!(
        violations
            .iter()
            .any(|violation| violation.contains("glance-design -> serde")),
        "glance-design -> serde must fail; got {violations:?}"
    );

    let mut graph = baseline.clone();
    inject(&mut graph, "glance-ui-native", "glance-ui");
    let violations = validate_dependency_graph(&graph);
    assert!(
        violations
            .iter()
            .any(|violation| violation.contains("glance-ui-native -> glance-ui")),
        "glance-ui-native -> glance-ui must fail; got {violations:?}"
    );

    let mut graph = baseline.clone();
    inject(&mut graph, "glance-app", "glance-harness");
    let violations = validate_dependency_graph(&graph);
    assert!(
        violations
            .iter()
            .any(|violation| violation.contains("glance-app -> glance-harness")),
        "glance-app -> glance-harness must fail; got {violations:?}"
    );

    let mut graph = baseline;
    inject(&mut graph, "glance-e2e", "procwatch");
    let violations = validate_dependency_graph(&graph);
    assert!(
        violations
            .iter()
            .any(|violation| violation.contains("glance-e2e -> procwatch")),
        "glance-e2e -> procwatch as a normal dependency must fail; got {violations:?}"
    );
}

#[test]
fn native_controllers_stay_rune_free_and_env_free() {
    let root = workspace_root();
    for relative in [
        "crates/glance-app/src/native_settings.rs",
        "crates/glance-app/src/native_notch.rs",
    ] {
        let path = root.join(relative);
        let source = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
        for forbidden in ["use rune", "rune::", "glance_ui::", "std::env::var"] {
            assert!(
                !source.contains(forbidden),
                "{relative} must not contain `{forbidden}` (ADR 0009 / ADR 0015 native controller purity)"
            );
        }
    }
}

#[test]
fn curated_public_module_facades_stay_within_budget() {
    let root = workspace_root();

    let design_source = fs::read_to_string(root.join("crates/glance-design/src/lib.rs"))
        .expect("read glance-design facade");
    let design_modules = count_top_level_pub_mods(&design_source);
    assert!(
        design_modules > 0 && design_modules <= DESIGN_PUB_MOD_BUDGET,
        "glance-design exposes {design_modules} top-level `pub mod` items (budget <= {DESIGN_PUB_MOD_BUDGET})"
    );

    let ui_native_source = fs::read_to_string(root.join("crates/glance-ui-native/src/lib.rs"))
        .expect("read glance-ui-native facade");
    let ui_native_modules = count_top_level_pub_mods(&ui_native_source);
    assert!(
        ui_native_modules > 0 && ui_native_modules <= UI_NATIVE_PUB_MOD_BUDGET,
        "glance-ui-native exposes {ui_native_modules} top-level `pub mod` items (budget <= {UI_NATIVE_PUB_MOD_BUDGET})"
    );
}
