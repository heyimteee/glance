//! Pure ephemeral share-helper protocol (#184).
//!
//! The main Glance process spawns *itself* (`current_exe --glance-share-helper`) for one
//! AirDrop / System Share presentation and nothing else. The helper reads one
//! [`ShareHelperRequest`] as a single JSON line from stdin, presents the native sheet, writes
//! one [`ShareHelperOutcome`] JSON line to stdout, and exits immediately. When the helper
//! process dies, macOS ExtensionKit can tear down the per-host `AirDrop` and
//! `QuickLookUIService` XPC processes it spawned, so they linger at 0 MB while idle instead
//! of for the life of the main process.
//!
//! This module owns the wire format and the lifetime rules, with no OS dependencies:
//!
//! - Paths travel inside the JSON body, never in argv, so arbitrary Unicode paths (spaces,
//!   quotes, newlines) survive intact and nothing leaks into `ps` arguments.
//! - [`ShareHelperGuard`] protects the staged paths for exactly the helper's lifetime:
//!   terminal handling is exactly-once, stale sessions can never release a live share, and a
//!   crash, a non-zero exit, missing output, or a parent-requested cancel all release the
//!   paths exactly once while mapping to the existing `ShareCompleted` / `ShareCancelled` /
//!   `ShareFailed` platform events.
//! - [`outcome_for_child_output`] is the single mapping from a finished child to an outcome:
//!   only a clean exit (`0`) with parseable output may report what the output claims; every
//!   other shape is a failure, never a completion.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::display::Rect;
use crate::platform::PlatformEvent;
use crate::share::{ShareAnchor, ShareFileSpec, ShareTarget};
use crate::shelf::normalize_path;

/// CLI flag selecting ephemeral share-helper mode. Kept argv-only (no paths) by design.
pub const SHARE_HELPER_FLAG: &str = "--glance-share-helper";

/// `true` iff some argument is exactly [`SHARE_HELPER_FLAG`].
pub fn args_contain_share_helper(args: impl IntoIterator<Item = OsString>) -> bool {
    args.into_iter()
        .any(|arg| arg.to_str() == Some(SHARE_HELPER_FLAG))
}

/// Sharing surface the ephemeral helper must present.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShareHelperTarget {
    /// Direct AirDrop (`NSSharingServiceNameSendViaAirDrop`), picker fallback inside the helper.
    AirDrop,
    /// Native system share picker (`NSSharingServicePicker`).
    SystemPicker,
}

impl From<ShareTarget> for ShareHelperTarget {
    fn from(target: ShareTarget) -> Self {
        match target {
            ShareTarget::AirDrop => Self::AirDrop,
            ShareTarget::SystemShare => Self::SystemPicker,
        }
    }
}

impl ShareHelperTarget {
    /// The core sharing target this helper target maps back to.
    pub const fn to_share_target(self) -> ShareTarget {
        match self {
            Self::AirDrop => ShareTarget::AirDrop,
            Self::SystemPicker => ShareTarget::SystemShare,
        }
    }
}

/// One ephemeral share session, serialized as a single JSON line on the helper's stdin.
///
/// `bookmark_b64s` is parallel to `paths` and preserves any security-scoped `NSURL` bookmark
/// carried by the matching [`ShareFileSpec`]; it is either empty (no bookmarks) or exactly as
/// long as `paths` (enforced by [`ShareHelperRequest::validate`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShareHelperRequest {
    pub session_id: u64,
    pub target: ShareHelperTarget,
    pub paths: Vec<PathBuf>,
    #[serde(default)]
    pub bookmark_b64s: Vec<Option<String>>,
    pub anchor_rect: Option<Rect>,
}

impl ShareHelperRequest {
    /// Builds a request from raw paths with no security-scoped bookmarks.
    pub fn new(
        session_id: u64,
        target: ShareHelperTarget,
        paths: Vec<PathBuf>,
        anchor_rect: Option<Rect>,
    ) -> Self {
        Self {
            session_id,
            target,
            paths,
            bookmark_b64s: Vec::new(),
            anchor_rect,
        }
    }

    /// Builds a request from the platform seam's share items, normalizing and deduplicating
    /// paths exactly like the core share state machine and preserving bookmarks in order.
    pub fn from_share_items(
        session_id: u64,
        target: ShareTarget,
        items: &[ShareFileSpec],
        anchor: Option<ShareAnchor>,
    ) -> Self {
        let mut seen = HashSet::with_capacity(items.len());
        let mut paths = Vec::with_capacity(items.len());
        let mut bookmark_b64s = Vec::with_capacity(items.len());
        for item in items {
            if item.path.as_os_str().is_empty() {
                continue;
            }
            let normalized = normalize_path(&item.path);
            if seen.insert(normalized.to_string_lossy().into_owned()) {
                paths.push(normalized);
                bookmark_b64s.push(item.bookmark_b64.clone());
            }
        }
        Self {
            session_id,
            target: ShareHelperTarget::from(target),
            paths,
            bookmark_b64s,
            anchor_rect: anchor.map(|anchor| Rect::new(anchor.x, anchor.y, 1.0, 1.0)),
        }
    }

    /// Reconstructs the platform seam's share items (`bookmark_b64s` padded with `None`
    /// when absent or short).
    pub fn share_file_specs(&self) -> Vec<ShareFileSpec> {
        self.paths
            .iter()
            .enumerate()
            .map(|(index, path)| ShareFileSpec {
                path: path.clone(),
                bookmark_b64: self.bookmark_b64s.get(index).cloned().unwrap_or_default(),
            })
            .collect()
    }

    /// Rejects requests that can never present a sheet: no paths, or a bookmark list that
    /// does not line up with the paths.
    pub fn validate(&self) -> Result<(), ShareHelperProtocolError> {
        if self.paths.is_empty() {
            return Err(ShareHelperProtocolError::EmptyPaths);
        }
        if !self.bookmark_b64s.is_empty() && self.bookmark_b64s.len() != self.paths.len() {
            return Err(ShareHelperProtocolError::MismatchedBookmarks {
                paths: self.paths.len(),
                bookmarks: self.bookmark_b64s.len(),
            });
        }
        Ok(())
    }

    /// Serializes the request as one JSON line (no trailing newline).
    pub fn encode(&self) -> Result<String, ShareHelperProtocolError> {
        serde_json::to_string(self)
            .map_err(|err| ShareHelperProtocolError::InvalidJson(err.to_string()))
    }

    /// Parses a request from one JSON document (surrounding whitespace is ignored).
    pub fn decode(input: &str) -> Result<Self, ShareHelperProtocolError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(ShareHelperProtocolError::EmptyInput);
        }
        serde_json::from_str(trimmed)
            .map_err(|err| ShareHelperProtocolError::InvalidJson(err.to_string()))
    }
}

/// Terminal outcome of one helper session, serialized as one JSON line on its stdout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShareHelperOutcome {
    /// The share completed (`sharingService:didShareItems:`).
    Completed,
    /// The user dismissed the sheet or picker without sharing.
    Cancelled,
    /// The share failed or was unavailable; `reason` is user-presentable, never a path dump
    /// produced by this module.
    Failed { reason: String },
}

impl ShareHelperOutcome {
    /// Serializes the outcome as one JSON value (no trailing newline).
    pub fn encode(&self) -> Result<String, ShareHelperProtocolError> {
        serde_json::to_string(self)
            .map_err(|err| ShareHelperProtocolError::InvalidJson(err.to_string()))
    }

    /// Parses an outcome from one JSON document (surrounding whitespace is ignored).
    pub fn decode(input: &str) -> Result<Self, ShareHelperProtocolError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(ShareHelperProtocolError::EmptyInput);
        }
        serde_json::from_str(trimmed)
            .map_err(|err| ShareHelperProtocolError::InvalidJson(err.to_string()))
    }

    /// Maps this outcome to the existing platform event for `session_id`.
    pub fn to_platform_event(&self, session_id: u64) -> PlatformEvent {
        match self {
            Self::Completed => PlatformEvent::ShareCompleted { session_id },
            Self::Cancelled => PlatformEvent::ShareCancelled { session_id },
            Self::Failed { reason } => PlatformEvent::ShareFailed {
                session_id,
                reason: reason.clone(),
            },
        }
    }
}

/// Maps a terminal platform share event back to a helper outcome; `None` for every other
/// event. This is how the helper process translates its in-process delegate callbacks.
pub fn outcome_for_platform_event(event: &PlatformEvent) -> Option<ShareHelperOutcome> {
    match event {
        PlatformEvent::ShareCompleted { .. } => Some(ShareHelperOutcome::Completed),
        PlatformEvent::ShareCancelled { .. } => Some(ShareHelperOutcome::Cancelled),
        PlatformEvent::ShareFailed { reason, .. } => Some(ShareHelperOutcome::Failed {
            reason: reason.clone(),
        }),
        _ => None,
    }
}

/// How a helper child process ended, in the shape the pure mapping needs.
///
/// Built by the parent from `std::process::ExitStatus` (`status.code()`), so tests never
/// spawn a process to exercise the mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShareHelperExit {
    /// The child exited normally with this code.
    Exited(i32),
    /// The child was terminated by a signal (or had no exit code).
    Signalled,
}

impl ShareHelperExit {
    /// Builds from an `ExitStatus::code()`-shaped value.
    pub const fn from_exit_code(code: Option<i32>) -> Self {
        match code {
            Some(code) => Self::Exited(code),
            None => Self::Signalled,
        }
    }

    /// `true` only for a clean exit (`0`).
    pub const fn is_success(self) -> bool {
        matches!(self, Self::Exited(0))
    }

    const fn describe(self) -> &'static str {
        match self {
            Self::Exited(0) => "exit code 0",
            Self::Exited(_) => "non-zero exit code",
            Self::Signalled => "signal termination",
        }
    }
}

/// The single mapping from a finished child's captured stdout + exit shape to its outcome.
///
/// Only a successful exit with parseable output is trusted. A successful exit with no usable
/// output, and every non-success exit (even one whose output claims completion), is a
/// failure: a dying helper must never report a completed share.
pub fn outcome_for_child_output(output: &str, exit: ShareHelperExit) -> ShareHelperOutcome {
    if !exit.is_success() {
        return ShareHelperOutcome::Failed {
            reason: format!(
                "share helper ended without completing ({})",
                exit.describe()
            ),
        };
    }
    if let Ok(outcome) = ShareHelperOutcome::decode(output) {
        return outcome;
    }
    // Tolerate stray early log lines on the child's stdout: the outcome is the last
    // non-empty line the helper wrote.
    if let Some(last_line) = output.lines().rev().find(|line| !line.trim().is_empty())
        && let Ok(outcome) = ShareHelperOutcome::decode(last_line)
    {
        return outcome;
    }
    ShareHelperOutcome::Failed {
        reason: String::from("share helper produced no outcome"),
    }
}

/// Writes one request as a single newline-terminated JSON line and flushes.
pub fn write_request<W: Write>(
    writer: &mut W,
    request: &ShareHelperRequest,
) -> Result<(), ShareHelperProtocolError> {
    let encoded = request.encode()?;
    writer.write_all(encoded.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(())
}

/// Writes one outcome as a single newline-terminated JSON line and flushes.
pub fn write_outcome<W: Write>(
    writer: &mut W,
    outcome: &ShareHelperOutcome,
) -> Result<(), ShareHelperProtocolError> {
    let encoded = outcome.encode()?;
    writer.write_all(encoded.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(())
}

/// Reads one request document from `reader` (the helper's stdin, read to EOF).
pub fn read_request<R: Read>(
    mut reader: R,
) -> Result<ShareHelperRequest, ShareHelperProtocolError> {
    let mut input = String::new();
    reader.read_to_string(&mut input)?;
    ShareHelperRequest::decode(&input)
}

/// Protocol-level failures: malformed JSON, empty input, or a request that cannot validate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShareHelperProtocolError {
    /// The input was empty or whitespace only.
    EmptyInput,
    /// The input was not valid JSON for the expected shape.
    InvalidJson(String),
    /// The request carried no paths to share.
    EmptyPaths,
    /// `bookmark_b64s` was present but did not have one entry per path.
    MismatchedBookmarks { paths: usize, bookmarks: usize },
}

impl fmt::Display for ShareHelperProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyInput => write!(f, "empty share helper input"),
            Self::InvalidJson(message) => write!(f, "invalid share helper JSON: {message}"),
            Self::EmptyPaths => write!(f, "share helper request has no paths"),
            Self::MismatchedBookmarks { paths, bookmarks } => {
                write!(
                    f,
                    "share helper bookmarks ({bookmarks}) do not match paths ({paths})"
                )
            }
        }
    }
}

impl std::error::Error for ShareHelperProtocolError {}

impl From<io::Error> for ShareHelperProtocolError {
    fn from(error: io::Error) -> Self {
        Self::InvalidJson(error.to_string())
    }
}

/// Terminal result of releasing one guarded session: the event to dispatch and the staged
/// paths that are now unprotected.
#[derive(Clone, Debug, PartialEq)]
pub struct ShareHelperFinish {
    pub session_id: u64,
    pub outcome: ShareHelperOutcome,
    pub event: PlatformEvent,
    pub released_paths: Vec<PathBuf>,
}

/// Lifetime guard for one helper session's staged paths.
///
/// While the guard is alive its paths are protected: they must not be cleaned up. The first
/// terminal finish (completion, cancellation, failure, crash, or parent cancel) releases
/// them exactly once; later finishes and finishes for a stale session are no-ops.
#[derive(Clone, Debug)]
pub struct ShareHelperGuard {
    session_id: u64,
    protected_paths: Vec<PathBuf>,
    finished: bool,
}

impl ShareHelperGuard {
    /// Starts guarding `request`'s (deduplicated) paths.
    pub fn begin(request: &ShareHelperRequest) -> Self {
        let mut seen = HashSet::with_capacity(request.paths.len());
        let mut protected_paths = Vec::with_capacity(request.paths.len());
        for path in &request.paths {
            let normalized = normalize_path(path);
            if seen.insert(normalized.to_string_lossy().into_owned()) {
                protected_paths.push(normalized);
            }
        }
        Self {
            session_id: request.session_id,
            protected_paths,
            finished: false,
        }
    }

    /// The session this guard protects.
    pub const fn session_id(&self) -> u64 {
        self.session_id
    }

    /// `true` while the helper session is still running (paths protected).
    pub const fn is_alive(&self) -> bool {
        !self.finished
    }

    /// The paths currently protected (empty once finished).
    pub fn protected_paths(&self) -> &[PathBuf] {
        &self.protected_paths
    }

    /// `true` iff `path` is protected right now: the guard is alive and staged the path.
    pub fn protects(&self, path: &Path) -> bool {
        self.is_alive()
            && self
                .protected_paths
                .iter()
                .any(|protected| protected == path || *protected == normalize_path(path))
    }

    /// Finishes the guard with `outcome` if it is still alive; exactly-once.
    pub fn finish(&mut self, outcome: ShareHelperOutcome) -> Option<ShareHelperFinish> {
        if self.finished {
            return None;
        }
        self.finished = true;
        let released_paths = std::mem::take(&mut self.protected_paths);
        Some(ShareHelperFinish {
            session_id: self.session_id,
            outcome: outcome.clone(),
            event: outcome.to_platform_event(self.session_id),
            released_paths,
        })
    }

    /// Finishes the guard only when `session_id` matches the guarded session; a stale
    /// finish leaves the live share protected.
    pub fn finish_session(
        &mut self,
        session_id: u64,
        outcome: ShareHelperOutcome,
    ) -> Option<ShareHelperFinish> {
        if session_id != self.session_id {
            return None;
        }
        self.finish(outcome)
    }

    /// Finishes the guard from a finished child's captured output and exit shape.
    ///
    /// `cancelled` records a parent-requested cancel (the child was killed on purpose): it
    /// wins over the crash shape and maps to [`ShareHelperOutcome::Cancelled`].
    pub fn finish_child(
        &mut self,
        output: &str,
        exit: ShareHelperExit,
        cancelled: bool,
    ) -> Option<ShareHelperFinish> {
        let outcome = if cancelled {
            ShareHelperOutcome::Cancelled
        } else {
            outcome_for_child_output(output, exit)
        };
        self.finish(outcome)
    }
}
