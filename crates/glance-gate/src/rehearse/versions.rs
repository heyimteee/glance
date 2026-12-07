//! Version labels, the package lock, tags, app plists and the calibration record. Every place a
//! release names its version must agree with `Cargo.toml`; a tag that already exists is refused.

use std::path::Path;

use crate::stage::AppRole;

use super::facts::{Fact, HostFacts};
use super::{Finding, Note, Request, Scope};

pub(crate) fn check(
    request: &Request<'_>,
    facts: &dyn HostFacts,
    findings: &mut Vec<Finding>,
    notes: &mut Vec<Note>,
) {
    let root = request.root;
    let version = match workspace_version(root) {
        Ok(version) => version,
        Err(error) => {
            findings.push(
                Finding::new(
                    "version.cargo",
                    error,
                    "restore Cargo.toml [workspace.package] version".to_owned(),
                )
                .incident("2026-12-07: the v1.3.5 bump missed labels; three commits finished it (9186711, 593d813, c530ba5)"),
            );
            return;
        }
    };

    check_cargo_lock(root, &version, findings);
    check_ceilings(root, findings);
    check_assignment(
        root,
        "scripts/bundle-macos.sh",
        "VERSION",
        &version,
        "version.bundle",
        findings,
    );
    check_assignment(
        root,
        "scripts/package-dmg.sh",
        "VERSION",
        &version,
        "version.dmg",
        findings,
    );
    check_settings_label(root, &version, findings);
    check_gate_banners(root, &version, findings);
    check_changelog(root, &version, findings);
    check_readme_badge(root, &version, notes);
    check_plist_template(root, &version, findings);
    check_tags(root, &version, facts, findings, notes);
    check_calibration(request, facts, findings, notes);
}

fn workspace_version(root: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|error| format!("read Cargo.toml: {error}"))?;
    let workspace = text
        .split("[workspace.package]")
        .nth(1)
        .ok_or_else(|| "Cargo.toml has no [workspace.package]".to_owned())?;
    workspace
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("version = ")
                .map(|value| value.trim().trim_matches('"').to_owned())
        })
        .ok_or_else(|| "Cargo.toml has no workspace version".to_owned())
}

fn check_cargo_lock(root: &Path, version: &str, findings: &mut Vec<Finding>) {
    let text = match std::fs::read_to_string(root.join("Cargo.lock")) {
        Ok(text) => text,
        Err(error) => {
            findings.push(
                Finding::new(
                    "version.cargo-lock",
                    format!("read Cargo.lock: {error}"),
                    "run `cargo update --workspace --offline` or restore the lockfile".to_owned(),
                )
                .incident("2026-12-07: the version bump changed Cargo.toml and Cargo.lock together; a stale lock breaks --locked"),
            );
            return;
        }
    };
    let packages = lock_versions(&text);
    for name in [
        "glance-app",
        "glance-core",
        "glance-e2e",
        "glance-gate",
        "glance-macos",
        "glance-ui",
    ] {
        match packages.get(name) {
            Some(found) if found == version => {}
            Some(found) => findings.push(
                Finding::new(
                    "version.cargo-lock",
                    format!("Cargo.lock has {name} {found}, Cargo.toml says {version}"),
                    "update Cargo.lock with the workspace version".to_owned(),
                )
                .incident("2026-12-07: the version bump changed Cargo.toml and Cargo.lock together; a stale lock breaks --locked"),
            ),
            None => findings.push(
                Finding::new(
                    "version.cargo-lock",
                    format!("Cargo.lock has no package {name}"),
                    "regenerate Cargo.lock".to_owned(),
                )
                .incident("2026-12-07: the version bump changed Cargo.toml and Cargo.lock together; a stale lock breaks --locked"),
            ),
        }
    }
}

fn check_ceilings(root: &Path, findings: &mut Vec<Finding>) {
    let path = root.join("release.toml");
    match std::fs::read_to_string(&path) {
        Ok(text) if text.contains("schema = 1") => {}
        Ok(_) => findings.push(Finding::new(
            "version.ceilings",
            "release.toml has no schema = 1".to_owned(),
            "restore the committed ceilings file from release.toml's history".to_owned(),
        )),
        Err(error) => findings.push(Finding::new(
            "version.ceilings",
            format!("read release.toml: {error}"),
            "restore the committed ceilings file; the gate cannot certify without it".to_owned(),
        )),
    }
}

fn lock_versions(text: &str) -> std::collections::BTreeMap<String, String> {
    let mut versions = std::collections::BTreeMap::new();
    let mut name: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "[[package]]" {
            name = None;
            continue;
        }
        if let Some(value) = trimmed.strip_prefix("name = ") {
            name = Some(value.trim().trim_matches('"').to_owned());
        } else if let Some(value) = trimmed.strip_prefix("version = ")
            && let Some(package) = name.clone()
        {
            versions.insert(package, value.trim().trim_matches('"').to_owned());
            name = None;
        }
    }
    versions
}

fn check_assignment(
    root: &Path,
    relative: &str,
    key: &str,
    version: &str,
    code: &str,
    findings: &mut Vec<Finding>,
) {
    let path = root.join(relative);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            findings.push(Finding::new(
                code,
                format!("read {relative}: {error}"),
                format!("restore {relative}"),
            ));
            return;
        }
    };
    let prefix = format!("{key}=\"");
    let found = text.lines().find_map(|line| {
        line.trim()
            .strip_prefix(&prefix)
            .and_then(|rest| rest.split('"').next())
            .map(str::to_owned)
    });
    match found {
        Some(found) if found == version => {}
        Some(found) => findings.push(
            Finding::new(
                code,
                format!("{relative} sets {key}={found}, Cargo.toml says {version}"),
                format!("set {key}=\"{version}\" in {relative}"),
            )
            .incident("2026-12-07: the v1.3.5 bump missed labels; three commits finished it (9186711, 593d813, c530ba5)"),
        ),
        None => findings.push(Finding::new(
            code,
            format!("{relative} has no {key}=\"...\" label"),
            format!("set {key}=\"{version}\" in {relative}"),
        )),
    }
}

fn check_settings_label(root: &Path, version: &str, findings: &mut Vec<Finding>) {
    let relative = "crates/glance-core/src/settings.rs";
    let text = match std::fs::read_to_string(root.join(relative)) {
        Ok(text) => text,
        Err(error) => {
            findings.push(Finding::new(
                "version.settings",
                format!("read {relative}: {error}"),
                format!("restore {relative}"),
            ));
            return;
        }
    };
    let marker = "APP_VERSION_LABEL: &str = ";
    let found = text
        .split(marker)
        .nth(1)
        .and_then(|tail| tail.split('"').nth(1))
        .map(str::to_owned);
    match found {
        Some(found) if found == version => {}
        Some(found) => findings.push(
            Finding::new(
                "version.settings",
                format!("Settings announces {found}, Cargo.toml says {version}"),
                format!("set APP_VERSION_LABEL = \"{version}\""),
            )
            .incident("2026-12-07: the v1.3.5 bump missed the Settings label; fixed at 593d813"),
        ),
        None => findings.push(Finding::new(
            "version.settings",
            "the Settings version label is missing".to_owned(),
            format!("set APP_VERSION_LABEL = \"{version}\""),
        )),
    }
}

fn check_gate_banners(root: &Path, version: &str, findings: &mut Vec<Finding>) {
    let relative = "scripts/verify-release-gate.sh";
    let text = match std::fs::read_to_string(root.join(relative)) {
        Ok(text) => text,
        Err(error) => {
            findings.push(Finding::new(
                "version.gate-banner",
                format!("read {relative}: {error}"),
                format!("restore {relative}"),
            ));
            return;
        }
    };
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') || !trimmed.contains("echo ") {
            continue;
        }
        for token in version_tokens(line) {
            if token != version {
                findings.push(
                    Finding::new(
                        "version.gate-banner",
                        format!(
                            "{relative}:{} announces v{token}, Cargo.toml says {version}",
                            index + 1
                        ),
                        format!("change the banner on line {} to v{version}", index + 1),
                    )
                    .incident("2026-12-07: the release gate was still announcing the previous version after the v1.3.5 bump"),
                );
            }
        }
    }
}

fn version_tokens(line: &str) -> Vec<String> {
    let bytes = line.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'v'
            && (index == 0 || !bytes[index - 1].is_ascii_alphanumeric())
            && bytes.get(index + 1).is_some_and(u8::is_ascii_digit)
        {
            let start = index + 1;
            let mut end = start;
            while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b'.') {
                end += 1;
            }
            let token = &line[start..end];
            if token.split('.').count() >= 2 {
                tokens.push(token.trim_end_matches('.').to_owned());
            }
            index = end;
            continue;
        }
        index += 1;
    }
    tokens
}

fn check_changelog(root: &Path, version: &str, findings: &mut Vec<Finding>) {
    let text = match std::fs::read_to_string(root.join("CHANGELOG.md")) {
        Ok(text) => text,
        Err(error) => {
            findings.push(Finding::new(
                "version.changelog",
                format!("read CHANGELOG.md: {error}"),
                "restore the changelog".to_owned(),
            ));
            return;
        }
    };
    let heading = text
        .lines()
        .find(|line| line.trim_start().starts_with("## v"));
    let Some(heading) = heading else {
        findings.push(Finding::new(
            "version.changelog",
            "CHANGELOG.md has no release section".to_owned(),
            format!("add a `## v{version}` section"),
        ));
        return;
    };
    let found = heading
        .trim()
        .trim_start_matches("## v")
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .next()
        .unwrap_or_default();
    if found != version {
        findings.push(
            Finding::new(
                "version.changelog",
                format!("the top changelog section is v{found}, Cargo.toml says {version}"),
                format!("add the v{version} release notes"),
            )
            .incident("2026-12-07: the changelog and gate banner were finished after the version bump (c530ba5)"),
        );
    }
}

fn check_readme_badge(root: &Path, version: &str, notes: &mut Vec<Note>) {
    let Ok(text) = std::fs::read_to_string(root.join("README.md")) else {
        return;
    };
    let Some(line) = text
        .lines()
        .find(|line| line.contains("Status-Active%20Development%20%28v"))
    else {
        return;
    };
    let Some(start) = line.find("%28v") else {
        return;
    };
    let tail = &line[start + 4..];
    let found = tail.split('%').next().unwrap_or_default();
    if found != version {
        notes.push(Note::new(
            "version.readme-badge",
            format!(
                "the README badge still says v{found}; the release prep updates it to v{version}"
            ),
        ));
    }
}

fn check_plist_template(root: &Path, version: &str, findings: &mut Vec<Finding>) {
    let relative = "scripts/bundle-macos.sh";
    let Ok(text) = std::fs::read_to_string(root.join(relative)) else {
        return;
    };
    for key in ["CFBundleShortVersionString", "CFBundleVersion"] {
        let marker = format!("<key>{key}</key>");
        let Some(start) = text.find(&marker) else {
            findings.push(Finding::new(
                "version.plist-template",
                format!("{relative} has no {key} in the Info.plist template"),
                format!("add {key} to the template"),
            ));
            continue;
        };
        let tail = &text[start..];
        let Some(value_start) = tail.find("<string>") else {
            continue;
        };
        let value = &tail[value_start + "<string>".len()..];
        let Some(value_end) = value.find("</string>") else {
            continue;
        };
        let value = value[..value_end].trim();
        if value == "${VERSION}" || value == "$VERSION" {
            continue;
        }
        if value != version {
            findings.push(
                Finding::new(
                    "version.plist-template",
                    format!("{relative} writes {key}={value}, Cargo.toml says {version}"),
                    format!("use ${{VERSION}} for {key}"),
                )
                .incident("2026-12-07: the Info.plist labels are part of the version bump"),
            );
        }
    }
}

fn check_tags(
    root: &Path,
    version: &str,
    facts: &dyn HostFacts,
    findings: &mut Vec<Finding>,
    notes: &mut Vec<Note>,
) {
    match facts.tags(root) {
        Fact::Known(tags) => {
            let release = format!("v{version}");
            if tags.iter().any(|tag| tag == &release) {
                findings.push(
                    Finding::new(
                        "version.tag-taken",
                        format!("tag {release} already exists"),
                        format!("bump the version, or confirm {release} was never published before reusing it"),
                    )
                    .incident("2026-12-07: the release tag is the last irreversible step; v1.3.5 must be free"),
                );
            }
        }
        Fact::Missing => notes.push(Note::new(
            "host.tags",
            "this directory has no git tags to check",
        )),
        Fact::Unreadable(reason) => notes.push(Note::new("host.tags", reason)),
    }
}

fn check_calibration(
    request: &Request<'_>,
    facts: &dyn HostFacts,
    findings: &mut Vec<Finding>,
    notes: &mut Vec<Note>,
) {
    let fixed = request.plan.host.app.get(AppRole::Fixed);
    let app_commit = std::fs::read_to_string(fixed.join("Contents/Resources/GlanceCommit"))
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    match facts.calibration(request.root) {
        Fact::Known(records) => {
            if records.is_empty() {
                match request.scope {
                    Scope::Release => findings.push(Finding::new(
                        "version.calibration-missing",
                        "there is no calibration record for --final".to_owned(),
                        "record one with `verify-release-gate.sh --recalibrate` in an away run"
                            .to_owned(),
                    )),
                    Scope::Away => notes.push(Note::new(
                        "version.calibration",
                        "no record yet; this away run writes one",
                    )),
                }
                return;
            }
            let Some(app_commit) = app_commit else {
                notes.push(Note::new(
                    "host.app",
                    format!("cannot read the fixed app commit under {}", fixed.display()),
                ));
                return;
            };
            if !records
                .iter()
                .any(|record| record.app_commit.as_deref() == Some(app_commit.as_str()))
            {
                let recorded = records
                    .iter()
                    .filter_map(|record| record.app_commit.clone())
                    .collect::<Vec<_>>()
                    .join(", ");
                let detail = if recorded.is_empty() {
                    "the calibration record has no app provenance".to_owned()
                } else {
                    format!(
                        "the calibration record is for app commit {recorded}, the fixed app is {app_commit}"
                    )
                };
                if request.scope == Scope::Release {
                    findings.push(
                        Finding::new(
                            "version.calibration-commit",
                            detail,
                            "re-record the calibration for this app commit".to_owned(),
                        )
                        .incident("2026-12-07: --final refuses a record whose app provenance does not match"),
                    );
                } else {
                    notes.push(Note::new("version.calibration", detail));
                }
            }
        }
        Fact::Missing => match request.scope {
            Scope::Release => findings.push(Finding::new(
                "version.calibration-missing",
                "there is no calibration record for --final".to_owned(),
                "record one with `verify-release-gate.sh --recalibrate` in an away run".to_owned(),
            )),
            Scope::Away => notes.push(Note::new(
                "version.calibration",
                "no record yet; this away run writes one",
            )),
        },
        Fact::Unreadable(reason) => notes.push(Note::new("host.calibration", reason)),
    }
}
