//! Fail-closed one-command release planning (#174). Pure: it decides and renders, it never
//! writes a file, tags, pushes or copies. Publishing is the caller's job, and it may only
//! run the actions a [`ReleasePlan`] carries.
//!
//! The field names are the real record's, checked against
//! `scripts/vsession-calibration.py` (schema 6) and `scripts/check-release.sh`:
//! - the certified binary is `provenance.app_code_sha256` in the record; callers pass it as
//!   `certified_record_app_code_sha256` and `binary_sha256` (the same value, refused unless
//!   they agree with the prepared and DMG-embedded hashes too);
//! - `memory_open_mb` / `close10_mb` are the visible Settings numbers
//!   (`visible_memory.timing`, aliased in the record as `open_mb` / `after_mb`);
//! - the round counts are `required_real_cursor_rounds` (default 10, explicit switch >= 3)
//!   and the rounds actually seen, as `vsession-calibration.py check` compares them;
//! - `graphics_mb`, `hidden_proof_run` and `dmg_sha256` are NOT calibration-record fields
//!   (graphics is the `release.toml` ceiling enforced by the product gate, the proof run is
//!   `glance-gate proved` output, the DMG hash is printed by `package-dmg.sh`). The caller
//!   supplies them from those steps; missing or failed still refuses the release.
//!
//! The tag message carries the ADR 0008 record: version, date, gate commit, DMG SHA-256
//! and size, and the Rune rev while it exists. ADR 0008 names no metric list, so the
//! certified numbers ride along below that record instead of replacing it.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The outcome of one step that must have passed before anything may publish.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Passed,
    Failed,
    Interrupted,
    Cancelled,
    Missing,
}

/// The five prior steps. Anything other than [`StepStatus::Passed`] refuses the release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepOutcomes {
    pub prepare: StepStatus,
    pub away: StepStatus,
    pub check_release: StepStatus,
    pub final_: StepStatus,
    pub package_dmg: StepStatus,
}

impl StepOutcomes {
    pub fn all_passed() -> Self {
        Self {
            prepare: StepStatus::Passed,
            away: StepStatus::Passed,
            check_release: StepStatus::Passed,
            final_: StepStatus::Passed,
            package_dmg: StepStatus::Passed,
        }
    }

    fn in_order(&self) -> [(&'static str, StepStatus); 5] {
        [
            ("prepare", self.prepare),
            ("away", self.away),
            ("check-release", self.check_release),
            ("final", self.final_),
            ("package-dmg", self.package_dmg),
        ]
    }
}

/// Everything the caller has already established. Metrics are `Option` so that "missing"
/// is a value the planner refuses by name, never a default.
#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseInput {
    /// `vX.Y.Z` or `X.Y.Z`; normalized to the tag form.
    pub version: String,
    /// The commit the calibration record certifies (`provenance.app_commit`).
    pub certified_commit: String,
    /// `HEAD` at planning time. Must equal `certified_commit`: nothing lands after
    /// certification.
    pub git_head: String,
    pub working_tree_clean: bool,
    /// SHA-256 of the prepared binary.
    pub prepared_binary_sha256: String,
    /// The record's `provenance.app_code_sha256`.
    pub certified_record_app_code_sha256: String,
    /// SHA-256 of the binary embedded in the packaged DMG.
    pub dmg_embedded_binary_sha256: String,
    pub steps: StepOutcomes,
    pub open_ms: Option<u64>,
    pub first_frame_ms: Option<u64>,
    pub memory_open_mb: Option<f64>,
    pub close10_mb: Option<f64>,
    /// From the final evidence, not the calibration record (see module docs).
    pub graphics_mb: Option<f64>,
    /// Real-cursor rounds actually seen (the record's `real_current.runs`).
    pub real_cursor_rounds: Option<u32>,
    /// The record's `required_real_cursor_rounds`.
    pub required_real_cursor_rounds: Option<u32>,
    /// The hidden-proof run id from `glance-gate proved`.
    pub hidden_proof_run: Option<String>,
    /// From `package-dmg.sh` output, not the calibration record.
    pub dmg_sha256: Option<String>,
    /// The certified binary hash, restated for the notes; must equal the record's.
    pub binary_sha256: Option<String>,
    pub dmg_size_bytes: Option<u64>,
    /// `YYYY-MM-DD`; release-date validation is the caller's clock, presence is ours.
    pub release_date: String,
    /// While it exists (ADR 0008); omitted from the tag message when `None`.
    pub rune_rev: Option<String>,
    pub downloads_dir: PathBuf,
}

/// One publish action. A plan is the only source of these, in this order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublishAction {
    TagAnnotated {
        name: String,
        message: String,
    },
    PushTag {
        name: String,
    },
    InstallDmg {
        to: PathBuf,
        sha256: String,
    },
    InstallDmgSha256 {
        to: PathBuf,
        sha256: String,
        dmg_name: String,
    },
}

/// A verified release. Building one is the last step of [`plan_release`], after every
/// refusal has had its chance, so an `Err` carries zero publish actions by construction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleasePlan {
    /// Tag form: `vX.Y.Z`.
    pub version: String,
    pub dmg_name: String,
    pub dmg_path: PathBuf,
    pub dmg_sha256_path: PathBuf,
    pub certified_commit: String,
    pub binary_sha256: String,
    pub dmg_sha256: String,
    pub dmg_size_bytes: u64,
    pub hidden_proof_run: String,
    pub tag_message: String,
    pub release_notes: String,
    pub publish_actions: Vec<PublishAction>,
}

/// Why a release was refused. Every variant is a stop: no tag, no push, no copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReleaseError {
    PriorStepNotPassed {
        step: &'static str,
        status: StepStatus,
    },
    DirtyTree,
    HeadMismatch {
        certified_commit: String,
        git_head: String,
    },
    InvalidCommit {
        certified_commit: String,
    },
    ShaMismatch {
        field: &'static str,
        expected: String,
        actual: String,
    },
    InvalidSha256 {
        field: &'static str,
        value: String,
    },
    MissingMetric {
        field: &'static str,
    },
    InvalidMetric {
        field: &'static str,
        reason: String,
    },
    EmptyField {
        field: &'static str,
    },
    InvalidVersion {
        version: String,
    },
    DownloadsCollision {
        path: PathBuf,
    },
}

impl fmt::Display for ReleaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PriorStepNotPassed { step, status } => {
                write!(f, "prior step {step} did not pass ({status:?})")
            }
            Self::DirtyTree => write!(f, "working tree is not clean"),
            Self::HeadMismatch {
                certified_commit,
                git_head,
            } => write!(
                f,
                "HEAD {git_head} is not the certified commit {certified_commit}"
            ),
            Self::InvalidCommit { certified_commit } => {
                write!(
                    f,
                    "certified commit {certified_commit:?} is not a hex commit"
                )
            }
            Self::ShaMismatch {
                field,
                expected,
                actual,
            } => write!(f, "{field} {actual} does not match {expected}"),
            Self::InvalidSha256 { field, value } => {
                write!(f, "{field} {value:?} is not a lowercase SHA-256 hex digest")
            }
            Self::MissingMetric { field } => write!(f, "certified metric {field} is missing"),
            Self::InvalidMetric { field, reason } => {
                write!(f, "certified metric {field} is invalid: {reason}")
            }
            Self::EmptyField { field } => write!(f, "{field} is empty"),
            Self::InvalidVersion { version } => {
                write!(f, "version {version:?} is not vMAJOR.MINOR.PATCH")
            }
            Self::DownloadsCollision { path } => {
                write!(
                    f,
                    "{} already exists; refusing to overwrite it",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for ReleaseError {}

/// The validated, normalized core every renderer shares.
struct Validated {
    version: String,
    dmg_name: String,
    dmg_path: PathBuf,
    dmg_sha256_path: PathBuf,
    binary_sha256: String,
    dmg_sha256: String,
}

fn normalize_version(version: &str) -> Result<String, ReleaseError> {
    let bare = version.strip_prefix('v').unwrap_or(version);
    let parts: Vec<&str> = bare.split('.').collect();
    let valid = parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    if !valid {
        return Err(ReleaseError::InvalidVersion {
            version: version.to_owned(),
        });
    }
    Ok(format!("v{bare}"))
}

/// `Glance-vX.Y.Z-arm64.dmg`, the name `scripts/package-dmg.sh` builds.
fn dmg_name(version: &str) -> String {
    format!("Glance-{version}-arm64.dmg")
}

/// The existing destination in `downloads_dir` for `version`, if any. The DMG is checked
/// first, then its `.sha256` sidecar; a refusal names the exact path it protects.
pub fn verify_downloads_target(
    downloads_dir: &Path,
    version: &str,
) -> Result<(PathBuf, PathBuf), ReleaseError> {
    let version = normalize_version(version)?;
    let dmg_path = downloads_dir.join(dmg_name(&version));
    let dmg_sha256_path = downloads_dir.join(format!("{}.sha256", dmg_name(&version)));
    for path in [&dmg_path, &dmg_sha256_path] {
        if path.exists() {
            return Err(ReleaseError::DownloadsCollision { path: path.clone() });
        }
    }
    Ok((dmg_path, dmg_sha256_path))
}

fn check_sha(field: &'static str, value: &str) -> Result<(), ReleaseError> {
    let valid = value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if valid {
        Ok(())
    } else {
        Err(ReleaseError::InvalidSha256 {
            field,
            value: value.to_owned(),
        })
    }
}

fn required<T>(field: &'static str, value: &Option<T>) -> Result<T, ReleaseError>
where
    T: Clone,
{
    value.clone().ok_or(ReleaseError::MissingMetric { field })
}

fn check_mb(field: &'static str, value: f64) -> Result<f64, ReleaseError> {
    if value.is_finite() && value >= 0.0 {
        Ok(value)
    } else {
        Err(ReleaseError::InvalidMetric {
            field,
            reason: format!("{value:?} is not a finite, non-negative MB reading"),
        })
    }
}

fn fmt_mb(value: f64) -> String {
    format!("{value}")
}

/// Validate in a fixed order: version, prior steps, clean tree, commit identity, the
/// binary hashes (presence, form, then equality with the record's), the certified
/// numbers, and only then the Downloads destinations.
fn validate(input: &ReleaseInput) -> Result<Validated, ReleaseError> {
    let version = normalize_version(&input.version)?;

    for (step, status) in input.steps.in_order() {
        if status != StepStatus::Passed {
            return Err(ReleaseError::PriorStepNotPassed { step, status });
        }
    }

    if !input.working_tree_clean {
        return Err(ReleaseError::DirtyTree);
    }

    let commit_ok = (7..=40).contains(&input.certified_commit.len())
        && input
            .certified_commit
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !commit_ok {
        return Err(ReleaseError::InvalidCommit {
            certified_commit: input.certified_commit.clone(),
        });
    }
    if input.git_head != input.certified_commit {
        return Err(ReleaseError::HeadMismatch {
            certified_commit: input.certified_commit.clone(),
            git_head: input.git_head.clone(),
        });
    }

    let binary_sha256 = required("binary_sha256", &input.binary_sha256)?;
    let dmg_sha256 = required("dmg_sha256", &input.dmg_sha256)?;
    check_sha("prepared_binary_sha256", &input.prepared_binary_sha256)?;
    check_sha(
        "certified_record_app_code_sha256",
        &input.certified_record_app_code_sha256,
    )?;
    check_sha(
        "dmg_embedded_binary_sha256",
        &input.dmg_embedded_binary_sha256,
    )?;
    check_sha("binary_sha256", &binary_sha256)?;
    check_sha("dmg_sha256", &dmg_sha256)?;
    let certified = &input.certified_record_app_code_sha256;
    for (field, actual) in [
        ("prepared_binary_sha256", &input.prepared_binary_sha256),
        (
            "dmg_embedded_binary_sha256",
            &input.dmg_embedded_binary_sha256,
        ),
        ("binary_sha256", &binary_sha256),
    ] {
        if actual != certified {
            return Err(ReleaseError::ShaMismatch {
                field,
                expected: certified.clone(),
                actual: actual.clone(),
            });
        }
    }

    required("open_ms", &input.open_ms)?;
    required("first_frame_ms", &input.first_frame_ms)?;
    check_mb(
        "memory_open_mb",
        required("memory_open_mb", &input.memory_open_mb)?,
    )?;
    check_mb("close10_mb", required("close10_mb", &input.close10_mb)?)?;
    check_mb("graphics_mb", required("graphics_mb", &input.graphics_mb)?)?;
    let rounds = required("real_cursor_rounds", &input.real_cursor_rounds)?;
    let required_rounds = required(
        "required_real_cursor_rounds",
        &input.required_real_cursor_rounds,
    )?;
    if required_rounds < 3 {
        return Err(ReleaseError::InvalidMetric {
            field: "required_real_cursor_rounds",
            reason: format!("{required_rounds} is below the schema-6 floor of 3 rounds"),
        });
    }
    if rounds < required_rounds {
        return Err(ReleaseError::InvalidMetric {
            field: "real_cursor_rounds",
            reason: format!("{rounds} rounds is below the required {required_rounds}"),
        });
    }
    let hidden_proof_run = required("hidden_proof_run", &input.hidden_proof_run)?;
    if hidden_proof_run.trim().is_empty() {
        return Err(ReleaseError::EmptyField {
            field: "hidden_proof_run",
        });
    }
    if required("dmg_size_bytes", &input.dmg_size_bytes)? == 0 {
        return Err(ReleaseError::InvalidMetric {
            field: "dmg_size_bytes",
            reason: "0 is not a packaged DMG size".to_owned(),
        });
    }
    if input.release_date.trim().is_empty() {
        return Err(ReleaseError::EmptyField {
            field: "release_date",
        });
    }

    let (dmg_path, dmg_sha256_path) = verify_downloads_target(&input.downloads_dir, &version)?;
    Ok(Validated {
        dmg_name: dmg_name(&version),
        version,
        dmg_path,
        dmg_sha256_path,
        binary_sha256,
        dmg_sha256,
    })
}

fn tag_message(input: &ReleaseInput, v: &Validated) -> String {
    let mut message = format!(
        "Glance {}\n\nDate: {}\nGate commit: {}\nDMG SHA-256: {}\nDMG size: {} bytes\n",
        v.version,
        input.release_date,
        input.certified_commit,
        v.dmg_sha256,
        input.dmg_size_bytes.unwrap_or_default(),
    );
    if let Some(rune_rev) = &input.rune_rev
        && !rune_rev.trim().is_empty()
    {
        message.push_str(&format!("Rune rev: {rune_rev}\n"));
    }
    message.push_str(&format!(
        "\nCertified numbers:\n\
         open_ms={}\n\
         first_frame_ms={}\n\
         memory_open_mb={}\n\
         close10_mb={}\n\
         graphics_mb={}\n\
         real_cursor_rounds={}/{}\n\
         hidden_proof_run={}\n\
         binary_sha256={}\n",
        input.open_ms.unwrap_or_default(),
        input.first_frame_ms.unwrap_or_default(),
        fmt_mb(input.memory_open_mb.unwrap_or_default()),
        fmt_mb(input.close10_mb.unwrap_or_default()),
        fmt_mb(input.graphics_mb.unwrap_or_default()),
        input.real_cursor_rounds.unwrap_or_default(),
        input.required_real_cursor_rounds.unwrap_or_default(),
        input.hidden_proof_run.as_deref().unwrap_or_default(),
        v.binary_sha256,
    ));
    message
}

/// The annotated-tag message (ADR 0008 record plus the certified numbers). Refuses on
/// exactly the same evidence as [`plan_release`].
pub fn render_tag_message(input: &ReleaseInput) -> Result<String, ReleaseError> {
    let v = validate(input)?;
    Ok(tag_message(input, &v))
}

/// The release notes, built only from verified input. Refuses on exactly the same
/// evidence as [`plan_release`].
pub fn render_release_notes(input: &ReleaseInput) -> Result<String, ReleaseError> {
    let v = validate(input)?;
    Ok(format!(
        "# Glance {}\n\n\
         Certified commit: {}\n\
         DMG: {} ({} bytes)\n\
         dmg_sha256={}\n\
         binary_sha256={}\n\n\
         Certified numbers (from the calibration record / final evidence):\n\n\
         - open_ms={}\n\
         - first_frame_ms={}\n\
         - memory_open_mb={}\n\
         - close10_mb={}\n\
         - graphics_mb={}\n\
         - real_cursor_rounds={}/{}\n\
         - hidden_proof_run={}\n",
        v.version,
        input.certified_commit,
        v.dmg_name,
        input.dmg_size_bytes.unwrap_or_default(),
        v.dmg_sha256,
        v.binary_sha256,
        input.open_ms.unwrap_or_default(),
        input.first_frame_ms.unwrap_or_default(),
        fmt_mb(input.memory_open_mb.unwrap_or_default()),
        fmt_mb(input.close10_mb.unwrap_or_default()),
        fmt_mb(input.graphics_mb.unwrap_or_default()),
        input.real_cursor_rounds.unwrap_or_default(),
        input.required_real_cursor_rounds.unwrap_or_default(),
        input.hidden_proof_run.as_deref().unwrap_or_default(),
    ))
}

/// Plan a release, or refuse it whole. Validation runs to completion before a single
/// publish action is constructed, so any refusal emits zero actions.
pub fn plan_release(input: &ReleaseInput) -> Result<ReleasePlan, ReleaseError> {
    let v = validate(input)?;
    let message = tag_message(input, &v);
    let notes = render_release_notes(input)?;
    let publish_actions = vec![
        PublishAction::TagAnnotated {
            name: v.version.clone(),
            message: message.clone(),
        },
        PublishAction::PushTag {
            name: v.version.clone(),
        },
        PublishAction::InstallDmg {
            to: v.dmg_path.clone(),
            sha256: v.dmg_sha256.clone(),
        },
        PublishAction::InstallDmgSha256 {
            to: v.dmg_sha256_path.clone(),
            sha256: v.dmg_sha256.clone(),
            dmg_name: v.dmg_name.clone(),
        },
    ];
    Ok(ReleasePlan {
        version: v.version,
        dmg_name: v.dmg_name,
        dmg_path: v.dmg_path,
        dmg_sha256_path: v.dmg_sha256_path,
        certified_commit: input.certified_commit.clone(),
        binary_sha256: v.binary_sha256,
        dmg_sha256: v.dmg_sha256,
        dmg_size_bytes: input.dmg_size_bytes.unwrap_or_default(),
        hidden_proof_run: input.hidden_proof_run.clone().unwrap_or_default(),
        tag_message: message,
        release_notes: notes,
        publish_actions,
    })
}
