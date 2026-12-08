//! Stored verdicts: one pass per (stage definition, resolved input fingerprints).
//!
//! The key is pure. A stage's command paths are canonicalised to the declared input names before
//! hashing, and each input contributes a content fingerprint, so two checkouts with identical
//! bytes key the same and an mtime never changes a key. An input that cannot be read yields no
//! key; the stage then runs and is reported as not storable.
//!
//! Only passes are recorded. A later failure with the same key removes the stored pass. Corrupt
//! and old-schema entries are ignored and reported, never trusted.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::stage::{InputValue, Stage};

/// The stored-entry schema. A file written by another schema is reported and ignored.
pub const STORE_SCHEMA_VERSION: u32 = 1;

const KEY_VERSION: &str = "glance-gate.verdict/v1";

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

/// One resolved input. `reference` is the literal path the stage definition uses for this input;
/// the key replaces it with the input name so a different checkout path does not change the key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedInput {
    pub key: String,
    pub reference: Option<String>,
    pub value: ResolvedValue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedValue {
    /// A content digest (or, for a fact such as the macOS build, the fact itself).
    Content(String),
    /// The input could not be read. Its stage has no key and must run.
    Unreadable { reason: String },
}

impl ResolvedInput {
    pub fn content(
        key: impl Into<String>,
        reference: Option<String>,
        value: impl Into<String>,
    ) -> Self {
        Self {
            key: key.into(),
            reference,
            value: ResolvedValue::Content(value.into()),
        }
    }

    pub fn fact(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self::content(key, None, value)
    }

    pub fn unreadable(
        key: impl Into<String>,
        reference: Option<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            key: key.into(),
            reference,
            value: ResolvedValue::Unreadable {
                reason: reason.into(),
            },
        }
    }

    /// The typed value recorded in the journal and in a stored pass.
    pub fn record(&self) -> InputValue {
        InputValue {
            key: self.key.clone(),
            value: match &self.value {
                ResolvedValue::Content(value) => value.clone(),
                ResolvedValue::Unreadable { reason } => format!("unreadable: {reason}"),
            },
        }
    }
}

/// One pass key. The digest is stable across runs, machines and checkouts.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct StageKey(String);

impl StageKey {
    pub fn from_digest(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for StageKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a stage has no key. `key` names the input that could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyError {
    pub key: String,
    pub reason: String,
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "input {} could not be read: {}", self.key, self.reason)
    }
}

impl std::error::Error for KeyError {}

/// The pure key. It hashes the stage definition, with each declared path reference replaced by
/// `@<input key>`, then the ordered resolved input fingerprints. Any unreadable input is an
/// error, never a partial key.
pub fn stage_key(stage: &Stage, inputs: &[ResolvedInput]) -> Result<StageKey, KeyError> {
    for input in inputs {
        if let ResolvedValue::Unreadable { reason } = &input.value {
            return Err(KeyError {
                key: input.key.clone(),
                reason: reason.clone(),
            });
        }
    }

    let mut replacements: Vec<(&str, String)> = inputs
        .iter()
        .filter_map(|input| {
            input
                .reference
                .as_deref()
                .map(|reference| (reference, format!("@{}", input.key)))
        })
        .collect();
    // A shorter path can be a prefix of a longer one; replace the longest first.
    replacements.sort_by_key(|left| std::cmp::Reverse(left.0.len()));

    let mut definition = serde_json::to_value(stage).map_err(|error| KeyError {
        key: "stage".to_owned(),
        reason: format!("serialise the stage definition: {error}"),
    })?;
    canonicalise(&mut definition, &replacements);
    let definition = serde_json::to_vec(&definition).map_err(|error| KeyError {
        key: "stage".to_owned(),
        reason: format!("serialise the canonical stage definition: {error}"),
    })?;

    let mut hasher = blake3::Hasher::new();
    hasher.update(KEY_VERSION.as_bytes());
    hasher.update(&(definition.len() as u64).to_le_bytes());
    hasher.update(&definition);
    for input in inputs {
        let ResolvedValue::Content(value) = &input.value else {
            return Err(KeyError {
                key: input.key.clone(),
                reason: "unreadable".to_owned(),
            });
        };
        hasher.update(&(input.key.len() as u64).to_le_bytes());
        hasher.update(input.key.as_bytes());
        hasher.update(&(value.len() as u64).to_le_bytes());
        hasher.update(value.as_bytes());
    }
    Ok(StageKey(hasher.finalize().to_hex().to_string()))
}

fn canonicalise(value: &mut serde_json::Value, replacements: &[(&str, String)]) {
    match value {
        serde_json::Value::String(text) => {
            for (from, to) in replacements {
                if text.contains(from) {
                    *text = text.replace(from, to);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                canonicalise(item, replacements);
            }
        }
        serde_json::Value::Object(map) => {
            for item in map.values_mut() {
                canonicalise(item, replacements);
            }
        }
        _ => {}
    }
}

/// One evidence file a stage produced, with the content it had when the stage passed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceDigest {
    pub path: String,
    pub digest: String,
}

/// A pass that was proven by an earlier run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredPass {
    pub schema: u32,
    pub key: String,
    pub stage_id: String,
    pub run_id: String,
    /// Unix milliseconds, so a report can say when the pass was proven.
    pub recorded_unix_ms: u64,
    /// The exact resolved inputs: content digests and host facts.
    pub inputs: Vec<InputValue>,
    /// The tool fingerprints from `inputs`, keyed by tool name.
    pub tools: BTreeMap<String, String>,
    /// Files the stage produced. A kept pass is only valid while these still exist with the
    /// recorded content.
    #[serde(default)]
    pub evidence: Vec<EvidenceDigest>,
    pub harness_protocol: u32,
    pub gate_version: String,
}

/// The part of a stored pass a result table and journal need.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredProof {
    pub run_id: String,
    pub recorded_unix_ms: u64,
}

impl From<&StoredPass> for StoredProof {
    fn from(pass: &StoredPass) -> Self {
        Self {
            run_id: pass.run_id.clone(),
            recorded_unix_ms: pass.recorded_unix_ms,
        }
    }
}

/// An entry that could not be trusted. Reported, never used.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IgnoredEntry {
    pub path: String,
    pub reason: String,
}

/// The result of one lookup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lookup {
    pub pass: Option<StoredPass>,
    pub ignored: Vec<IgnoredEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreError {
    pub message: String,
}

impl StoreError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for StoreError {}

/// The lookup seam. `VerdictStore` is the cross-run store; #161's journal resumer implements the
/// same trait and answers from the stage keys already recorded in an interrupted run.
pub trait StoredVerdicts {
    fn lookup(&mut self, key: &StageKey) -> Result<Lookup, StoreError>;
    fn record(&mut self, pass: StoredPass) -> Result<(), StoreError>;
    fn remove(&mut self, key: &StageKey) -> Result<(), StoreError>;

    /// Invalid user-input attempts the journal being resumed already recorded, per stage id. A
    /// resumed run continues the same attempt sequence, so the runner seeds its three-attempt
    /// cap from this. The cross-run store has no attempt history; its default is empty.
    fn prior_attempts(&self) -> BTreeMap<String, u32> {
        BTreeMap::new()
    }
}

/// One JSON file per key in a directory. Writes go to a temporary file, are flushed, and are
/// renamed into place, so a reader never sees a half-written entry.
pub struct VerdictStore {
    dir: PathBuf,
}

impl VerdictStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, key: &StageKey) -> PathBuf {
        self.dir.join(format!("{}.json", key.as_str()))
    }
}

impl StoredVerdicts for VerdictStore {
    fn lookup(&mut self, key: &StageKey) -> Result<Lookup, StoreError> {
        let path = self.path(key);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Lookup::default());
            }
            Err(error) => {
                return Err(StoreError::new(format!("read {}: {error}", path.display())));
            }
        };
        let pass: StoredPass = match serde_json::from_slice(&bytes) {
            Ok(pass) => pass,
            Err(error) => {
                return Ok(Lookup {
                    pass: None,
                    ignored: vec![IgnoredEntry {
                        path: path.display().to_string(),
                        reason: format!("unreadable stored pass: {error}"),
                    }],
                });
            }
        };
        if pass.schema != STORE_SCHEMA_VERSION {
            return Ok(Lookup {
                pass: None,
                ignored: vec![IgnoredEntry {
                    path: path.display().to_string(),
                    reason: format!(
                        "stored schema {} is not this runner's schema {STORE_SCHEMA_VERSION}",
                        pass.schema
                    ),
                }],
            });
        }
        if pass.key != key.as_str() {
            return Ok(Lookup {
                pass: None,
                ignored: vec![IgnoredEntry {
                    path: path.display().to_string(),
                    reason: "the entry's key does not match its file name".to_owned(),
                }],
            });
        }
        Ok(Lookup {
            pass: Some(pass),
            ignored: Vec::new(),
        })
    }

    fn record(&mut self, pass: StoredPass) -> Result<(), StoreError> {
        fs::create_dir_all(&self.dir)
            .map_err(|error| StoreError::new(format!("create {}: {error}", self.dir.display())))?;
        let key = StageKey(pass.key.clone());
        let path = self.path(&key);
        let temp = self.dir.join(format!(
            ".{}.{}.{}.tmp",
            pass.key,
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        let written = (|| -> Result<(), StoreError> {
            let mut file = File::create(&temp)
                .map_err(|error| StoreError::new(format!("create {}: {error}", temp.display())))?;
            serde_json::to_writer(&mut file, &pass)
                .map_err(|error| StoreError::new(format!("serialise a stored pass: {error}")))?;
            file.write_all(b"\n")
                .map_err(|error| StoreError::new(format!("write {}: {error}", temp.display())))?;
            file.sync_all()
                .map_err(|error| StoreError::new(format!("flush {}: {error}", temp.display())))?;
            fs::rename(&temp, &path).map_err(|error| {
                StoreError::new(format!(
                    "rename {} to {}: {error}",
                    temp.display(),
                    path.display()
                ))
            })
        })();
        if written.is_err() {
            let _ignored = fs::remove_file(&temp);
        }
        written
    }

    fn remove(&mut self, key: &StageKey) -> Result<(), StoreError> {
        let path = self.path(key);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(StoreError::new(format!(
                "remove {}: {error}",
                path.display()
            ))),
        }
    }
}
