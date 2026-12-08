//! The rehearsal token. It is a content key over the same inputs #160 keys a stored verdict on:
//! the source tree, every script and tool the plan names, the app bundles, the away settings and
//! the plan itself. A token with `host_verified = false` records what was rehearsed but never
//! unlocks a run.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::away::AwaySettings;
use crate::plan::Plan;
use crate::schedule::ScheduleOptions;
use crate::stage::{Action, Input};

use super::walk;
use super::{Finding, Note, Request, Scope};

/// The token schema. A reader refuses a shape it does not know.
pub const TOKEN_SCHEMA: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Token {
    pub schema: u32,
    pub scope: Scope,
    /// `blake3:...` over the plan and the content of its inputs.
    pub key: String,
    /// True only when every host fact was read. A token written on Linux is never enough.
    pub host_verified: bool,
    /// When the rehearsal ran, Unix milliseconds. The key, not the age, expires it.
    pub created_ms: u64,
    /// How many host facts were left unchecked.
    pub unchecked: usize,
}

impl Token {
    pub fn new(
        scope: Scope,
        key: String,
        host_verified: bool,
        created_ms: u64,
        unchecked: usize,
    ) -> Self {
        Self {
            schema: TOKEN_SCHEMA,
            scope,
            key,
            host_verified,
            created_ms,
            unchecked,
        }
    }
}

/// Why a token cannot unlock a run. Every variant names the fix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenError {
    Missing {
        path: PathBuf,
        scope: Scope,
    },
    Unreadable {
        path: PathBuf,
        reason: String,
    },
    Schema {
        path: PathBuf,
        schema: u32,
    },
    Scope {
        path: PathBuf,
        found: Scope,
        wanted: Scope,
    },
    InputsChanged {
        path: PathBuf,
    },
    HostUnchecked {
        path: PathBuf,
    },
}

impl TokenError {
    pub fn fix(&self) -> String {
        match self {
            Self::Missing { scope, .. } => format!(
                "run `glance-gate rehearse --for {}` on this checkout",
                scope.as_str()
            ),
            Self::Unreadable { reason, .. } => {
                format!("remove the token and rehearse again ({reason})")
            }
            Self::Schema { .. } => "remove the old token and rehearse again".to_owned(),
            Self::Scope { wanted, .. } => format!(
                "rehearse for {}; a token never covers the other scope",
                wanted.as_str()
            ),
            Self::InputsChanged { .. } => {
                "the source, scripts, tools, app, settings or plan changed; rehearse again"
                    .to_owned()
            }
            Self::HostUnchecked { .. } => {
                "the rehearsal did not check every host fact; rehearse on the Mac".to_owned()
            }
        }
    }
}

impl std::fmt::Display for TokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing { path, scope } => write!(
                f,
                "no {} rehearsal token at {}",
                scope.as_str(),
                path.display()
            ),
            Self::Unreadable { path, reason } => {
                write!(f, "read rehearsal token {}: {reason}", path.display())
            }
            Self::Schema { path, schema } => write!(
                f,
                "rehearsal token {} has schema {schema}, not {TOKEN_SCHEMA}",
                path.display()
            ),
            Self::Scope {
                path,
                found,
                wanted,
            } => write!(
                f,
                "rehearsal token {} is for {}, not {}",
                path.display(),
                found.as_str(),
                wanted.as_str()
            ),
            Self::InputsChanged { path } => write!(
                f,
                "the rehearsal token {} does not cover these inputs",
                path.display()
            ),
            Self::HostUnchecked { path } => write!(
                f,
                "the rehearsal token {} was written without checking every host fact",
                path.display()
            ),
        }
    }
}

impl std::error::Error for TokenError {}

/// The content key. Missing files contribute a readable `unreadable:<reason>` marker; the token
/// then cannot be host-verified anyway, and the marker still changes when the input appears.
pub fn key(
    scope: Scope,
    plan: &Plan,
    settings: &AwaySettings,
    schedule: ScheduleOptions,
    root: &Path,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"glance-gate.rehearsal/v1\n");
    section(&mut hasher, "scope", scope.as_str());
    section(
        &mut hasher,
        "source.tree",
        &digest_or_marker(&digest_source_tree(root)),
    );
    section(&mut hasher, "plan", &plan_fingerprint(plan));
    section(&mut hasher, "settings", &canonical_settings(settings));
    section(
        &mut hasher,
        "schedule",
        &serde_json::to_string(&schedule).unwrap_or_else(|_| "unserialisable schedule".to_owned()),
    );
    let (scripts, tools, apps) = plan_inputs(plan, root);
    for path in scripts {
        section(
            &mut hasher,
            &format!("script:{}", path.display()),
            &digest_or_marker(&digest_file(&path)),
        );
    }
    for path in tools {
        section(
            &mut hasher,
            &format!("tool:{}", path.display()),
            &digest_or_marker(&digest_path(&path)),
        );
    }
    for (role, path) in apps {
        section(
            &mut hasher,
            &format!("app:{role}"),
            &digest_or_marker(&digest_path(&path)),
        );
    }
    format!("blake3:{}", hasher.finalize().to_hex())
}

fn section(hasher: &mut blake3::Hasher, name: &str, value: &str) {
    hasher.update(&(name.len() as u64).to_le_bytes());
    hasher.update(name.as_bytes());
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value.as_bytes());
}

fn digest_source_tree(root: &Path) -> Result<String, String> {
    crate::digest::source_tree(root)
        .ok_or_else(|| "the source tree is not a readable git checkout".to_owned())
}

fn digest_file(path: &Path) -> Result<String, String> {
    crate::digest::file(path).ok_or_else(|| format!("{} is not readable", path.display()))
}

fn digest_path(path: &Path) -> Result<String, String> {
    crate::digest::path(path).ok_or_else(|| format!("{} is not readable", path.display()))
}

fn digest_or_marker(value: &Result<String, String>) -> String {
    match value {
        Ok(digest) => digest.clone(),
        Err(reason) => format!("unreadable:{reason}"),
    }
}

fn plan_fingerprint(plan: &Plan) -> String {
    let mut copy = plan.clone();
    copy.run_id = "@run".to_owned();
    let words = copy
        .approval
        .as_ref()
        .map(|approval| approval.words().to_owned());
    copy.approval = None;
    let out = copy.out_dir.clone();
    copy.out_dir = Some(PathBuf::from("@out"));
    // Canonicalise only the structured approval argument and environment slots, never a global
    // substring replace: the default `prepare` words (or `"away"`) appear inside `prepared-away`
    // paths and must not rewrite them into `@approvald-away`.
    if let Some(words) = words.as_deref().filter(|words| !words.is_empty()) {
        for planned in &mut copy.stages {
            match &mut planned.stage.action {
                Action::Command { command } | Action::Scenario { command, .. } => {
                    canonicalise_approval_command(command, words);
                }
                Action::Check { .. } => {}
            }
        }
        for check in &mut copy.preflight {
            match &mut check.spec {
                crate::preflight::PreflightSpec::Command { command }
                | crate::preflight::PreflightSpec::OptionalCommand { command }
                | crate::preflight::PreflightSpec::CommandIfMissing { command, .. } => {
                    canonicalise_approval_command(command, words);
                }
                _ => {}
            }
        }
    }
    let mut text =
        serde_json::to_string(&copy).unwrap_or_else(|_| "unserialisable plan".to_owned());
    if let Some(out) = out {
        text = text.replace(&out.to_string_lossy().into_owned(), "@out");
    }
    text
}

fn canonicalise_approval_command(command: &mut crate::stage::CommandSpec, words: &str) {
    let prefixed = format!("--user-approved-away={words}");
    let mut index = 0;
    while index < command.args.len() {
        if command.args[index] == "--user-approved-away"
            && index + 1 < command.args.len()
            && command.args[index + 1] == words
        {
            command.args[index + 1] = "@approval".to_owned();
            index += 2;
            continue;
        }
        if command.args[index] == prefixed {
            command.args[index] = "--user-approved-away=@approval".to_owned();
        }
        index += 1;
    }
    if command
        .env
        .get("GLANCE_USER_APPROVED_AWAY")
        .map(String::as_str)
        == Some(words)
    {
        command.env.insert(
            "GLANCE_USER_APPROVED_AWAY".to_owned(),
            "@approval".to_owned(),
        );
    }
}

/// The away evidence directory and the run id are not verdict inputs: a rehearsal and a run
/// use different ones by design. The prepared directory is: the compiled tools and hidden
/// halves the away run will use are part of what the rehearsal covered.
fn canonical_settings(settings: &AwaySettings) -> String {
    let mut copy = settings.clone();
    copy.out_dir = PathBuf::from("@out");
    serde_json::to_string(&copy).unwrap_or_else(|_| "unserialisable settings".to_owned())
}

/// Every script, tool and app bundle the plan names. Sorted so two checkouts key the same.
fn plan_inputs(
    plan: &Plan,
    root: &Path,
) -> (BTreeSet<PathBuf>, BTreeSet<PathBuf>, Vec<(String, PathBuf)>) {
    let mut scripts = BTreeSet::new();
    let mut tools = BTreeSet::new();
    let mut apps = vec![
        ("fixed".to_owned(), plan.host.app.fixed.clone()),
        ("canary027".to_owned(), plan.host.app.canary027.clone()),
        ("pre076".to_owned(), plan.host.app.pre076.clone()),
        (
            "activation".to_owned(),
            plan.host.app.canary_activation.clone(),
        ),
        ("release".to_owned(), plan.host.app.release.clone()),
    ];
    apps.push(("identity".to_owned(), plan.host.app.identity.clone()));
    let tool_paths = [
        &plan.host.tools.dylib_build,
        &plan.host.tools.ctl_build,
        &plan.host.tools.scenario_build,
        &plan.host.tools.dylib,
        &plan.host.tools.ctl,
        &plan.host.tools.scenario,
        &plan.host.tools.focusprobe,
        &plan.host.tools.canary_identity,
        &plan.host.tools.hidden_consistency,
        &plan.host.tools.settings_seam,
        &plan.host.tools.settings_clipping,
        &plan.host.tools.settings_matrix,
        &plan.host.tools.soak,
        &plan.host.tools.verify_release_gate,
        &plan.host.tools.vsession_load,
        &plan.host.tools.footprint,
    ];
    for path in tool_paths {
        tools.insert(path.clone());
    }
    for stage in &plan.stages {
        for input in &stage.stage.inputs {
            if let Input::Script(path) = input {
                scripts.insert(root.join(path));
            }
        }
        let command = match &stage.stage.action {
            Action::Command { command } | Action::Scenario { command, .. } => Some(command),
            Action::Check { .. } => None,
        };
        let Some(command) = command else {
            continue;
        };
        for value in std::iter::once(&command.program).chain(command.args.iter()) {
            let path = Path::new(value);
            if path.is_absolute() {
                if path.starts_with(root) && is_script(path) {
                    scripts.insert(path.to_path_buf());
                } else if path.starts_with(root.join("tools")) {
                    tools.insert(path.to_path_buf());
                }
            } else if value.contains('/')
                && (value.starts_with("scripts/") || value.starts_with("tools/"))
            {
                let full = root.join(value);
                if is_script(&full) {
                    scripts.insert(full);
                } else {
                    tools.insert(full);
                }
            }
        }
    }
    (scripts, tools, apps)
}

fn is_script(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|value| value.to_str()),
        Some("sh" | "bash" | "py" | "swift")
    )
}

pub fn write(path: &Path, token: &Token) {
    if let Err(error) = crate::journal::ensure_parent(path) {
        eprintln!(
            "could not create the rehearsal token directory for {}: {error}",
            path.display()
        );
        return;
    }
    let Ok(text) = serde_json::to_string_pretty(token) else {
        return;
    };
    if let Err(error) = std::fs::write(path, format!("{text}\n")) {
        eprintln!(
            "could not write rehearsal token {}: {error}",
            path.display()
        );
    }
}

pub fn read(path: &Path) -> Result<Token, TokenError> {
    let text = std::fs::read_to_string(path).map_err(|error| TokenError::Unreadable {
        path: path.to_path_buf(),
        reason: error.to_string(),
    })?;
    serde_json::from_str(&text).map_err(|error| TokenError::Unreadable {
        path: path.to_path_buf(),
        reason: error.to_string(),
    })
}

/// Read and check a token against the current inputs.
pub fn verify_path(path: &Path, scope: Scope, key: &str) -> Result<Token, TokenError> {
    if !path.exists() {
        return Err(TokenError::Missing {
            path: path.to_path_buf(),
            scope,
        });
    }
    let token = read(path)?;
    if token.schema != TOKEN_SCHEMA {
        return Err(TokenError::Schema {
            path: path.to_path_buf(),
            schema: token.schema,
        });
    }
    if token.scope != scope {
        return Err(TokenError::Scope {
            path: path.to_path_buf(),
            found: token.scope,
            wanted: scope,
        });
    }
    if token.key != key {
        return Err(TokenError::InputsChanged {
            path: path.to_path_buf(),
        });
    }
    if !token.host_verified {
        return Err(TokenError::HostUnchecked {
            path: path.to_path_buf(),
        });
    }
    Ok(token)
}

/// The same check a release command (#174) will use: the token for this scope and these inputs
/// must exist and every host fact must have been checked.
pub fn verify(request: &Request<'_>) -> Result<Token, TokenError> {
    verify_path(
        &request.token_path(),
        request.scope,
        &key(
            request.scope,
            request.plan,
            request.settings,
            request.schedule,
            request.root,
        ),
    )
}

/// Check the token and then read the host facts that change between the rehearsal and the run
/// (locks, another gate, disk, approval). A token never replaces these.
pub fn require_start(request: &Request<'_>) -> Result<Token, Vec<Finding>> {
    let mut findings = Vec::new();
    let mut notes: Vec<Note> = Vec::new();
    let token = match verify(request) {
        Ok(token) => Some(token),
        Err(error) => {
            findings.push(Finding::new(
                "token.missing",
                error.to_string(),
                error.fix(),
            ));
            None
        }
    };
    walk::check_runtime(request, &mut findings, &mut notes);
    match (findings.is_empty(), token) {
        (true, Some(token)) => Ok(token),
        (true, None) => Err(vec![Finding::new(
            "token.missing",
            "the token could not be verified".to_owned(),
            "rehearse again".to_owned(),
        )]),
        (false, _) => Err(findings),
    }
}
