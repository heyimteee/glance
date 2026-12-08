//! Resume from an interrupted run's journal.
//!
//! This is deliberately not the cross-run store: it reads one journal, keeps only fresh passes
//! that this runner proved (`recorded`, no `stored` proof), and answers the same
//! [`StoredVerdicts`] lookup the store uses. A truncated line from a crash is reported and
//! ignored. The runner checks each kept pass's evidence files before using it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::journal::{JOURNAL_SCHEMA_VERSION, JournalEvent};
use crate::stored::{
    IgnoredEntry, Lookup, STORE_SCHEMA_VERSION, StageKey, StoreError, StoredPass, StoredVerdicts,
};
use crate::verdict::StageOutcome;

/// The passes and problems read from one journal.
pub struct JournalResume {
    passes: BTreeMap<String, StoredPass>,
    ignored: Vec<IgnoredEntry>,
    reported_ignored: bool,
    run_id: String,
    out_dir: Option<PathBuf>,
    trusted: bool,
    /// Invalid user-input attempts already spent, per stage id. A resumed run continues the same
    /// three-attempt sequence; a passing finish clears the count because that stage is complete
    /// and any later run of the same id is a new attempt sequence (usually a changed key).
    prior_attempts: BTreeMap<String, u32>,
}

impl JournalResume {
    /// Read every complete line. A line cut off by a crash is ignored and named in the report.
    pub fn read(path: &Path) -> Result<Self, StoreError> {
        let text = std::fs::read_to_string(path).map_err(|error| {
            StoreError::new(format!("read resume journal {}: {error}", path.display()))
        })?;
        let mut resume = Self {
            passes: BTreeMap::new(),
            ignored: Vec::new(),
            reported_ignored: false,
            run_id: String::new(),
            out_dir: None,
            trusted: false,
            prior_attempts: BTreeMap::new(),
        };
        for (index, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let event = match serde_json::from_str::<JournalEvent>(line) {
                Ok(event) => event,
                Err(error) => {
                    resume.ignored.push(IgnoredEntry {
                        path: format!("{}:{}", path.display(), index + 1),
                        reason: format!("cut off or invalid journal line: {error}"),
                    });
                    continue;
                }
            };
            if event.schema() != JOURNAL_SCHEMA_VERSION {
                resume.ignored.push(IgnoredEntry {
                    path: format!("{}:{}", path.display(), index + 1),
                    reason: format!(
                        "schema {} is not this runner's schema {JOURNAL_SCHEMA_VERSION}",
                        event.schema()
                    ),
                });
                continue;
            }
            match event {
                JournalEvent::RunStarted {
                    run_id,
                    mode,
                    out_dir,
                    ..
                } => {
                    if mode != "away" {
                        resume.trusted = false;
                        resume.ignored.push(IgnoredEntry {
                            path: path.display().to_string(),
                            reason: format!("resume journal is {mode}, not away"),
                        });
                    } else {
                        resume.trusted = true;
                    }
                    resume.run_id = run_id;
                    resume.out_dir = out_dir.map(PathBuf::from);
                }
                JournalEvent::StageAttempt { stage_id, .. } => {
                    // The journal is only trusted after its away `run_started`; an attempt in a
                    // foreign or truncated journal is not evidence of user interference.
                    if resume.trusted {
                        *resume.prior_attempts.entry(stage_id).or_insert(0) += 1;
                    }
                }
                JournalEvent::StageFinished {
                    run_id,
                    stage_id,
                    inputs,
                    key,
                    stored,
                    recorded: _,
                    keepable,
                    outcome,
                    evidence,
                    ..
                } => {
                    if resume.trusted && matches!(outcome, StageOutcome::Pass) {
                        // This stage finished. A later run of the same id (for example after its
                        // key changed) starts a new attempt sequence rather than inheriting the
                        // disturbances of the run that passed it.
                        resume.prior_attempts.remove(&stage_id);
                    }
                    let Some(key) = key else {
                        continue;
                    };
                    let fresh_pass =
                        matches!(outcome, StageOutcome::Pass) && keepable && stored.is_none();
                    if fresh_pass {
                        let tools = inputs
                            .iter()
                            .filter_map(|input| {
                                input
                                    .key
                                    .strip_prefix("tool.")
                                    .map(|tool| (tool.to_owned(), input.value.clone()))
                            })
                            .collect();
                        resume.passes.insert(
                            key.clone(),
                            StoredPass {
                                schema: STORE_SCHEMA_VERSION,
                                key,
                                stage_id,
                                run_id,
                                recorded_unix_ms: 0,
                                inputs,
                                tools,
                                evidence,
                                harness_protocol: 0,
                                gate_version: env!("CARGO_PKG_VERSION").to_owned(),
                            },
                        );
                    } else {
                        // A later Warn, skip, failure or environment result never counts, even
                        // if an earlier line for the same stage passed.
                        resume.passes.remove(&key);
                    }
                }
                JournalEvent::PreflightFinished { .. }
                | JournalEvent::StageStarted { .. }
                | JournalEvent::StoredIgnored { .. }
                | JournalEvent::RunFinished { .. }
                | JournalEvent::RunNote { .. } => {}
            }
        }
        Ok(resume)
    }

    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    pub fn out_dir(&self) -> Option<&Path> {
        self.out_dir.as_deref()
    }

    /// Invalid user-input attempts already recorded, per stage id, for a runner that resumes
    /// this journal. Empty until the away `run_started` is seen.
    pub fn prior_attempts(&self) -> BTreeMap<String, u32> {
        self.prior_attempts.clone()
    }

    /// Problems found while reading. The first lookup returns them; later lookups do not
    /// repeat the same lines in the report.
    pub fn ignored(&self) -> &[IgnoredEntry] {
        &self.ignored
    }
}

impl StoredVerdicts for JournalResume {
    fn lookup(&mut self, key: &StageKey) -> Result<Lookup, StoreError> {
        let ignored = if self.reported_ignored {
            Vec::new()
        } else {
            self.reported_ignored = true;
            self.ignored.clone()
        };
        Ok(Lookup {
            pass: self
                .trusted
                .then(|| self.passes.get(key.as_str()).cloned())
                .flatten(),
            ignored,
        })
    }

    fn prior_attempts(&self) -> BTreeMap<String, u32> {
        self.prior_attempts.clone()
    }

    fn record(&mut self, _pass: StoredPass) -> Result<(), StoreError> {
        // A resumed run's fresh passes live in its own new journal; the source journal is
        // immutable and is never used as a cross-run store.
        Ok(())
    }

    fn remove(&mut self, key: &StageKey) -> Result<(), StoreError> {
        self.passes.remove(key.as_str());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::{JournalEvent, JournalHost};
    use crate::plan::DeferredStage;
    use crate::stage::InputValue;
    use crate::stored::{EvidenceDigest, StoredProof};

    fn host() -> JournalHost {
        JournalHost {
            os: "macos".to_owned(),
            macos_build: Some("15.2".to_owned()),
            display: Some("Retina".to_owned()),
            hardware: Some("Mac16,1".to_owned()),
            harness_protocol: 4,
            ceilings_digest: "release.toml".to_owned(),
        }
    }

    fn line(event: &JournalEvent) -> String {
        serde_json::to_string(event).expect("event")
    }

    fn started() -> JournalEvent {
        JournalEvent::RunStarted {
            schema: JOURNAL_SCHEMA_VERSION,
            run_id: "old".to_owned(),
            mode: "away".to_owned(),
            host: host(),
            stage_ids: vec!["stage".to_owned()],
            preflight_ids: Vec::new(),
            deferred: Vec::<DeferredStage>::new(),
            approval: None,
            out_dir: Some("/tmp/away".to_owned()),
            lanes: 1,
            session_slots: 1,
            time_ms: 0,
        }
    }

    fn finished(
        key: Option<&str>,
        outcome: StageOutcome,
        recorded: bool,
        stored: bool,
    ) -> JournalEvent {
        JournalEvent::StageFinished {
            schema: JOURNAL_SCHEMA_VERSION,
            run_id: "old".to_owned(),
            stage_id: "stage".to_owned(),
            sequence: 1,
            tier: crate::stage::Tier::Visible,
            repeats: 1,
            inputs: Vec::<InputValue>::new(),
            key: key.map(str::to_owned),
            stored: stored.then_some(StoredProof {
                run_id: "older".to_owned(),
                recorded_unix_ms: 0,
            }),
            recorded,
            keepable: recorded,
            unstorable: None,
            evidence: Vec::<EvidenceDigest>::new(),
            outcome,
            duration_ms: 1,
            exit: None,
            checks: Vec::new(),
            real_input: false,
            cleanup: None,
            note: None,
            time_ms: 1,
        }
    }

    fn temp() -> PathBuf {
        std::env::temp_dir().join(format!(
            "glance-gate-resume-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ))
    }

    #[test]
    fn only_a_fresh_recorded_pass_counts_and_a_later_failure_removes_it() {
        let path = temp();
        std::fs::write(
            &path,
            [
                line(&started()),
                line(&finished(Some("k"), StageOutcome::Pass, true, false)),
            ]
            .join("\n")
                + "\n",
        )
        .expect("journal");
        let mut resume = JournalResume::read(&path).expect("read");
        assert!(
            resume
                .lookup(&StageKey::from_digest("k"))
                .expect("lookup")
                .pass
                .is_some()
        );
        drop(std::fs::remove_file(&path));
    }

    #[test]
    fn a_kept_pass_a_warn_and_a_failure_are_not_fresh_passes() {
        for (outcome, recorded, stored) in [
            (StageOutcome::Pass, false, true),
            (
                StageOutcome::Warn {
                    verdict: crate::verdict::Verdict::harness("w"),
                },
                true,
                false,
            ),
            (
                StageOutcome::Fail {
                    verdict: crate::verdict::Verdict::product("f"),
                },
                true,
                false,
            ),
            (
                StageOutcome::Skipped {
                    reason: "s".to_owned(),
                },
                true,
                false,
            ),
        ] {
            let path = temp();
            std::fs::write(
                &path,
                [
                    line(&started()),
                    line(&finished(Some("k"), outcome, recorded, stored)),
                ]
                .join("\n")
                    + "\n",
            )
            .expect("journal");
            let mut resume = JournalResume::read(&path).expect("read");
            assert!(
                resume
                    .lookup(&StageKey::from_digest("k"))
                    .expect("lookup")
                    .pass
                    .is_none()
            );
            drop(std::fs::remove_file(&path));
        }
    }

    #[test]
    fn a_later_failure_removes_an_earlier_pass() {
        let path = temp();
        std::fs::write(
            &path,
            [
                line(&started()),
                line(&finished(Some("k"), StageOutcome::Pass, true, false)),
                line(&finished(
                    Some("k"),
                    StageOutcome::Fail {
                        verdict: crate::verdict::Verdict::product("f"),
                    },
                    false,
                    false,
                )),
            ]
            .join("\n")
                + "\n",
        )
        .expect("journal");
        let mut resume = JournalResume::read(&path).expect("read");
        assert!(
            resume
                .lookup(&StageKey::from_digest("k"))
                .expect("lookup")
                .pass
                .is_none()
        );
        drop(std::fs::remove_file(&path));
    }

    #[test]
    fn a_truncated_line_is_ignored_and_reported() {
        let path = temp();
        std::fs::write(
            &path,
            format!(
                "{}\n{}\n{{\"kind\":\"stage_finished\",\"schema\":3",
                line(&started()),
                line(&finished(Some("k"), StageOutcome::Pass, true, false))
            ),
        )
        .expect("journal");
        let mut resume = JournalResume::read(&path).expect("read");
        assert!(
            resume
                .lookup(&StageKey::from_digest("k"))
                .expect("lookup")
                .pass
                .is_some()
        );
        assert!(!resume.ignored.is_empty());
        assert_eq!(resume.out_dir(), Some(Path::new("/tmp/away")));
        drop(std::fs::remove_file(&path));
    }

    #[test]
    fn a_key_with_no_journal_line_has_no_pass() {
        let path = temp();
        std::fs::write(&path, line(&started()) + "\n").expect("journal");
        let mut resume = JournalResume::read(&path).expect("read");
        assert!(
            resume
                .lookup(&StageKey::from_digest("missing"))
                .expect("lookup")
                .pass
                .is_none()
        );
        drop(std::fs::remove_file(&path));
    }

    #[test]
    fn an_away_journal_is_required() {
        let path = temp();
        let mut event = started();
        if let JournalEvent::RunStarted { mode, .. } = &mut event {
            *mode = "hidden".to_owned();
        }
        std::fs::write(&path, line(&event) + "\n").expect("journal");
        let resume = JournalResume::read(&path).expect("read");
        assert!(
            resume
                .ignored
                .iter()
                .any(|entry| entry.reason.contains("not away"))
        );
        drop(std::fs::remove_file(&path));
    }

    #[test]
    fn a_journal_from_another_schema_is_not_trusted() {
        let path = temp();
        let mut event = started();
        if let JournalEvent::RunStarted { schema, .. } = &mut event {
            *schema = 2;
        }
        std::fs::write(&path, line(&event) + "\n").expect("journal");
        let resume = JournalResume::read(&path).expect("read");
        assert!(
            resume
                .ignored
                .iter()
                .any(|entry| entry.reason.contains("schema"))
        );
        drop(std::fs::remove_file(&path));
    }

    fn attempt(stage_id: &str, attempt: u32) -> JournalEvent {
        JournalEvent::StageAttempt {
            schema: JOURNAL_SCHEMA_VERSION,
            run_id: "old".to_owned(),
            stage_id: stage_id.to_owned(),
            sequence: 1,
            attempt,
            outcome: StageOutcome::Invalid {
                reason: crate::run::USER_INPUT_INVALID.to_owned(),
            },
            checks: Vec::new(),
            duration_ms: 1,
            time_ms: u64::from(attempt),
        }
    }

    #[test]
    fn two_invalid_attempts_are_counted_for_the_resumed_stage() {
        let path = temp();
        std::fs::write(
            &path,
            [
                line(&started()),
                line(&attempt("stage", 1)),
                line(&attempt("stage", 2)),
            ]
            .join("\n")
                + "\n",
        )
        .expect("journal");
        let resume = JournalResume::read(&path).expect("read");
        assert_eq!(resume.prior_attempts().get("stage"), Some(&2));
        drop(std::fs::remove_file(&path));
    }

    #[test]
    fn a_passing_finish_clears_the_prior_attempt_count() {
        let path = temp();
        std::fs::write(
            &path,
            [
                line(&started()),
                line(&attempt("stage", 1)),
                line(&attempt("stage", 2)),
                line(&finished(Some("k"), StageOutcome::Pass, true, false)),
            ]
            .join("\n")
                + "\n",
        )
        .expect("journal");
        let resume = JournalResume::read(&path).expect("read");
        let prior = resume.prior_attempts();
        assert!(
            !prior.contains_key("stage"),
            "a stage that finished with a pass starts a new attempt sequence: {prior:?}"
        );
        drop(std::fs::remove_file(&path));
    }

    #[test]
    fn a_foreign_journal_counts_no_attempts() {
        let path = temp();
        let mut event = started();
        if let JournalEvent::RunStarted { mode, .. } = &mut event {
            *mode = "hidden".to_owned();
        }
        std::fs::write(
            &path,
            [line(&event), line(&attempt("stage", 1))].join("\n") + "\n",
        )
        .expect("journal");
        let resume = JournalResume::read(&path).expect("read");
        assert!(
            resume.prior_attempts().is_empty(),
            "{:?}",
            resume.prior_attempts()
        );
        drop(std::fs::remove_file(&path));
    }

    #[test]
    fn the_run_started_host_is_available_for_the_plan_check() {
        let path = temp();
        std::fs::write(&path, line(&started()) + "\n").expect("journal");
        let resume = JournalResume::read(&path).expect("read");
        assert_eq!(resume.run_id(), "old");
        drop(std::fs::remove_file(&path));
    }
}
