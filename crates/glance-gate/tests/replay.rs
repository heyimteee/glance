//! Evidence tool, not a gate: replay the last commits on main through the affected map.
//!
//! Run with:
//!   cargo test -p glance-gate --test replay -- --ignored --nocapture
//!
//! The table shows how many hidden stages each commit would have selected. A source commit that
//! selects nothing is a map bug; the test fails on one.

mod support;

use std::path::PathBuf;

use glance_gate::affected::{Scope, Workspace, select};
use glance_gate::catalog::hidden_gate;
use support::host;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn git(args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root())
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
#[ignore = "evidence tool; run with --ignored --nocapture"]
fn replay_the_last_sixty_main_commits() {
    let log = git(&["log", "-60", "--format=%H%x09%s", "main"]);
    let workspace = Workspace::for_repo(&root()).expect("workspace metadata");
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = hidden_gate(&host);

    println!(
        "{:<10} {:>4} {:>5}  {:<48}  files",
        "commit", "scope", "stages", "subject"
    );
    let mut counts = Vec::new();
    let mut misses = Vec::new();
    let mut rows = 0;
    for line in log.lines() {
        let (commit, subject) = line.split_once('\t').expect("hash and subject");
        // `diff-tree` against the first parent shows a merge's branch changes; `git show` shows
        // no files for a merge and would make every merge look like a no-op.
        let parent = format!("{commit}^");
        let files = git(&[
            "diff-tree",
            "--no-commit-id",
            "--name-only",
            "-r",
            &parent,
            commit,
        ]);
        let paths: Vec<String> = files
            .lines()
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
        let selection = select(&table, &workspace, &paths);
        let scope = match &selection.scope {
            Scope::Everything => "all",
            Scope::Areas(areas) => {
                if areas.len() == 1 {
                    "area"
                } else {
                    "areas"
                }
            }
            Scope::Stages(_) => "stages",
            Scope::Nothing => "none",
        };
        let count = selection.stages.len();
        counts.push(count);
        rows += 1;
        println!(
            "{:<10} {:>4} {:>5}  {:<48}  {}",
            &commit[..8],
            scope,
            count,
            truncate(subject, 48),
            paths.len()
        );
        let source = paths.iter().any(|path| {
            path.starts_with("crates/")
                || path.starts_with("scripts/")
                || path.starts_with("tools/")
                || path == "Cargo.toml"
                || path == "Cargo.lock"
                || path == "release.toml"
        });
        let doc_or_test_only = paths.iter().all(|path| {
            path.ends_with(".md")
                || path.ends_with(".ids")
                || path.starts_with("docs/")
                || path.contains("/tests/")
                || path.starts_with("crates/glance-e2e/")
        });
        if source && selection.stages.is_empty() && !doc_or_test_only {
            misses.push(format!("{} {}", &commit[..8], subject));
        }
    }
    assert_eq!(rows, 60, "main has fewer than sixty commits");
    assert!(
        misses.is_empty(),
        "source commits selected no hidden stage: {misses:?}"
    );
    counts.sort_unstable();
    let median = counts[counts.len() / 2];
    let everything = table.stages.len() + table.deferred.len();
    println!(
        "\nselected stages over {rows} commits: min={} median={} max={} all-scope={}",
        counts[0],
        median,
        counts[counts.len() - 1],
        counts.iter().filter(|count| **count == everything).count()
    );
}

fn truncate(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_owned();
    }
    text.chars()
        .take(width.saturating_sub(1))
        .collect::<String>()
        + "…"
}
