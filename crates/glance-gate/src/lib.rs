//! Dev-only Gate runner. Stages are data, the planner is pure, and the runner talks to the
//! outside world only through the executor, clock, guard and journal seams. The shipped app
//! does not depend on this crate.

#![deny(unsafe_code)]

pub mod affected;
pub mod away;
pub mod bounded;
pub mod catalog;
pub mod checks;
pub mod cli;
pub mod clock;
pub mod data_scenario;
pub mod digest;
pub mod environment;
pub mod executor;
pub mod guard;
pub mod journal;
pub mod mac;
pub mod paired_measure;
pub mod plan;
pub mod preflight;
pub mod prepare;
pub mod process;
pub mod progress;
pub mod proved;
pub mod quick;
pub mod rehearse;
pub mod release;
pub mod resume;
pub mod run;
pub mod scenario;
pub mod schedule;
pub mod shadow;
pub mod signal;
pub mod stage;
pub mod stored;
pub mod user_app;
pub mod verdict;
pub mod visible_parallel;
pub mod watch;
pub mod work_budget;

pub use checks::CheckFinding;
pub use clock::{Clock, SystemClock};
pub use executor::{Executor, ExecutorError, ExitStatus, Poll, Priority, ProcessHandle, StopMode};
pub use guard::{DeviceUse, Guard, GuardError, GuardSnapshot, WatcherHealth};
pub use journal::{FileJournal, Journal, JournalError, JournalEvent, VecJournal};
pub use plan::{
    AwayApproval, DeferredStage, Host, HostOs, Mode, Plan, PlanError, PlannedStage, Request,
    SCHEMA_VERSION, StageTable, plan,
};
pub use preflight::{PreflightCheck, PreflightFailure, PreflightResult, PreflightSpec};
pub use run::{
    PreparedRun, Report, RunOptions, StageResult, StoredPolicy, finish_prepared, prepare, run,
    run_prepared, run_with,
};
pub use schedule::{
    Held, Holdings, Limiter, Needs, Resource, Schedule, ScheduleError, ScheduleOptions,
    ScheduledStage, Scheduler, needs, schedule,
};
pub use stage::{
    Action, AppRole, ArtifactCheck, CommandSpec, Exclusivity, Input, InputValue, Phase, Resources,
    ScenarioExpectation, Stage, StageGroup, Storable, Tier, Tool,
};
pub use stored::{
    IgnoredEntry, KeyError, Lookup, ResolvedInput, ResolvedValue, StageKey, StoreError, StoredPass,
    StoredProof, StoredVerdicts, VerdictStore, stage_key,
};
pub use user_app::{
    RestoreOutcome, RunningUserGlance, SystemUserGlance, UserGlance, UserGlanceError,
    UserGlanceGuard, UserGlancePlan, UserGlanceState, plan_user_glance,
};
pub use verdict::{
    EXIT_ENVIRONMENT, EXIT_HARNESS, EXIT_PASS, EXIT_PLAN, EXIT_PRODUCT, FailureClass, Verdict,
};
