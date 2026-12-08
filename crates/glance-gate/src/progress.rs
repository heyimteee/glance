//! A live progress line per stage, written to stdout and to the away run's progress file.
//!
//! The writer is a journal decorator: it sees the runner's own `StageStarted`/`StageFinished`
//! events and forwards every event unchanged. Elapsed time is real wall time (the run is live),
//! and the remaining estimate starts at the plan's declared costs and is reduced as stages
//! finish. Nothing here changes a verdict.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

use crate::journal::{Journal, JournalError, JournalEvent};
use crate::plan::Plan;
use crate::verdict::StageOutcome;

pub struct ProgressWriter {
    file: Option<File>,
    stdout: bool,
    started: Instant,
    total_ms: u64,
    remaining_ms: u64,
    total_stages: usize,
    done_stages: usize,
    /// The declared cost of each stage, so a finished stage can be removed from the estimate.
    costs: BTreeMap<String, u64>,
    finished: Vec<String>,
}

impl ProgressWriter {
    pub fn create(path: &Path, plan: &Plan) -> std::io::Result<Self> {
        crate::journal::ensure_parent(path)?;
        let file = File::create(path)?;
        let costs: BTreeMap<String, u64> = plan
            .stages
            .iter()
            .map(|planned| (planned.stage.id.clone(), planned.stage.cost_ms))
            .collect();
        let total_ms = costs.values().sum();
        Ok(Self {
            file: Some(file),
            stdout: true,
            started: Instant::now(),
            total_ms,
            remaining_ms: total_ms,
            total_stages: plan.stages.len(),
            done_stages: 0,
            costs,
            finished: Vec::new(),
        })
    }

    /// A writer that only records lines, for tests.
    pub fn silent(path: &Path, plan: &Plan) -> std::io::Result<Self> {
        let mut writer = Self::create(path, plan)?;
        writer.stdout = false;
        Ok(writer)
    }

    fn write(&mut self, line: &str) {
        if self.stdout {
            println!("{line}");
        }
        if let Some(file) = &mut self.file {
            drop(writeln!(file, "{line}"));
            drop(file.flush());
        }
    }

    fn elapsed(&self) -> u64 {
        self.started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
    }

    pub fn header(&mut self, run_id: &str) {
        let total = self.total_ms;
        self.write(&format!(
            "run {run_id}: {} stages, estimate {}",
            self.total_stages,
            duration(total)
        ));
    }

    pub fn stage_started(&mut self, stage_id: &str) {
        let index = self.done_stages + 1;
        let elapsed = self.elapsed();
        let remaining = self.remaining_ms;
        self.write(&format!(
            "[{index}/{}] {stage_id} start  elapsed {}  remaining ~{}",
            self.total_stages,
            duration(elapsed),
            duration(remaining)
        ));
    }

    pub fn stage_finished(&mut self, stage_id: &str, outcome: &StageOutcome, ms: u64) {
        if let Some(cost) = self.costs.get(stage_id) {
            self.remaining_ms = self.remaining_ms.saturating_sub(*cost);
        }
        self.finished.push(stage_id.to_owned());
        self.done_stages += 1;
        let index = self.done_stages;
        let state = match outcome {
            StageOutcome::Pass => "PASS".to_owned(),
            StageOutcome::Warn { .. } => "WARN".to_owned(),
            StageOutcome::Fail { .. } => "FAIL".to_owned(),
            StageOutcome::Skipped { .. } => "skip".to_owned(),
            StageOutcome::NotFinished { .. } => "not finished".to_owned(),
            StageOutcome::Invalid { .. } => "invalid".to_owned(),
        };
        let elapsed = self.elapsed();
        let remaining = self.remaining_ms;
        self.write(&format!(
            "[{index}/{}] {stage_id} {state} {}  elapsed {}  remaining ~{}",
            self.total_stages,
            duration(ms),
            duration(elapsed),
            duration(remaining)
        ));
    }

    pub fn footer(&mut self, verdict: &str, exit: i32) {
        let elapsed = self.elapsed();
        self.write(&format!(
            "run finished: {verdict} (exit {exit}) in {}",
            duration(elapsed)
        ));
    }

    /// The stages this writer saw, in order. A test uses it to prove every stage was reported.
    pub fn reported(&self) -> &[String] {
        &self.finished
    }
}

/// Forward every journal event and write a line for the ones a reader follows live.
pub struct ProgressJournal<'a> {
    inner: &'a mut dyn Journal,
    writer: ProgressWriter,
}

impl<'a> ProgressJournal<'a> {
    pub fn new(inner: &'a mut dyn Journal, writer: ProgressWriter) -> Self {
        Self { inner, writer }
    }

    pub fn writer(&self) -> &ProgressWriter {
        &self.writer
    }
}

impl Journal for ProgressJournal<'_> {
    fn record(&mut self, event: JournalEvent) -> Result<(), JournalError> {
        match &event {
            JournalEvent::RunStarted { run_id, .. } => self.writer.header(run_id),
            JournalEvent::StageStarted { stage_id, .. } => self.writer.stage_started(stage_id),
            JournalEvent::StageFinished {
                stage_id,
                outcome,
                duration_ms,
                ..
            } => self.writer.stage_finished(stage_id, outcome, *duration_ms),
            JournalEvent::RunFinished {
                verdict, exit_code, ..
            } => self.writer.footer(verdict.class_name(), *exit_code),
            _ => {}
        }
        self.inner.record(event)
    }
}

pub fn duration(ms: u64) -> String {
    let seconds = ms / 1_000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}
