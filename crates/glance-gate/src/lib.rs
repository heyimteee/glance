//! Dev-only Gate runner. Stages are data, the planner is pure, and the runner talks to the
//! outside world only through the executor, clock, guard and journal seams. The shipped app
//! does not depend on this crate.

#![deny(unsafe_code)]

pub mod away;
pub mod catalog;
pub mod checks;
pub mod clock;
pub mod executor;
pub mod guard;
pub mod journal;
pub mod mac;
pub mod plan;
pub mod preflight;
pub mod process;
pub mod run;
pub mod scenario;
pub mod signal;
pub mod stage;
pub mod user_app;
pub mod verdict;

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
pub use run::{Report, StageResult, run};
pub use stage::{
    Action, AppRole, ArtifactCheck, CommandSpec, Exclusivity, Input, InputValue, Phase,
    ScenarioExpectation, Stage, StageGroup, Tier, Tool,
};
pub use user_app::{
    RunningUserGlance, SystemUserGlance, UserGlance, UserGlanceError, UserGlancePlan,
    UserGlanceState, plan_user_glance,
};
pub use verdict::{
    EXIT_ENVIRONMENT, EXIT_HARNESS, EXIT_PASS, EXIT_PLAN, EXIT_PRODUCT, FailureClass, Verdict,
};
