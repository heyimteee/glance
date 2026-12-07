//! Dev-only Gate runner. Stages are data, the planner is pure, and the runner talks to the
//! outside world only through the executor, clock, guard and journal seams. The shipped app
//! does not depend on this crate.

#![deny(unsafe_code)]

pub mod catalog;
pub mod clock;
pub mod digest;
pub mod environment;
pub mod executor;
pub mod guard;
pub mod journal;
pub mod mac;
pub mod nightly;
pub mod nightly_cli;
pub mod plan;
pub mod preflight;
pub mod process;
pub mod run;
pub mod scenario;
pub mod signal;
pub mod stage;
pub mod stored;
pub mod verdict;

pub use clock::{Clock, SystemClock};
pub use executor::{Executor, ExecutorError, ExitStatus, Poll, Priority, ProcessHandle, StopMode};
pub use guard::{DeviceUse, Guard, GuardError, GuardSnapshot, WatcherHealth};
pub use journal::{FileJournal, Journal, JournalError, JournalEvent, VecJournal};
pub use plan::{
    AwayApproval, Host, HostOs, Mode, Plan, PlanError, PlannedStage, Request, SCHEMA_VERSION,
    StageTable, plan,
};
pub use preflight::{PreflightCheck, PreflightFailure, PreflightResult, PreflightSpec};
pub use run::{Report, RunOptions, StageResult, StoredPolicy, run, run_with};
pub use stage::{
    Action, AppRole, CommandSpec, Exclusivity, Input, InputValue, Phase, ScenarioExpectation,
    Stage, StageGroup, Storable, Tier, Tool,
};
pub use stored::{
    IgnoredEntry, KeyError, Lookup, ResolvedInput, ResolvedValue, StageKey, StoreError, StoredPass,
    StoredProof, StoredVerdicts, VerdictStore, stage_key,
};
pub use verdict::{
    EXIT_ENVIRONMENT, EXIT_HARNESS, EXIT_PASS, EXIT_PLAN, EXIT_PRODUCT, FailureClass, Verdict,
};
