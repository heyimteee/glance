//! Verdict classes. Environment is a distinct result and never a pass (ADR 0006, spec #157).

use serde::{Deserialize, Serialize};

/// Why a product or harness check failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    Product,
    Harness,
    /// The environment was unsuitable (a real touch, Discord, a call). It is never a pass.
    Environment,
}

impl FailureClass {}

/// The outcome of one stage or one run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "verdict")]
pub enum Verdict {
    Pass,
    Fail { class: FailureClass, reason: String },
    Environment { reason: String },
}

impl Verdict {
    pub fn pass() -> Self {
        Self::Pass
    }

    pub fn product(reason: impl Into<String>) -> Self {
        Self::Fail {
            class: FailureClass::Product,
            reason: reason.into(),
        }
    }

    pub fn harness(reason: impl Into<String>) -> Self {
        Self::Fail {
            class: FailureClass::Harness,
            reason: reason.into(),
        }
    }

    pub fn environment(reason: impl Into<String>) -> Self {
        Self::Environment {
            reason: reason.into(),
        }
    }

    pub fn is_pass(&self) -> bool {
        matches!(self, Self::Pass)
    }

    pub fn is_environment(&self) -> bool {
        matches!(self, Self::Environment { .. })
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Pass => EXIT_PASS,
            Self::Fail {
                class: FailureClass::Product,
                ..
            } => EXIT_PRODUCT,
            Self::Fail {
                class: FailureClass::Harness,
                ..
            } => EXIT_HARNESS,
            Self::Fail {
                class: FailureClass::Environment,
                ..
            } => EXIT_ENVIRONMENT,
            Self::Environment { .. } => EXIT_ENVIRONMENT,
        }
    }

    pub fn class_name(&self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail {
                class: FailureClass::Product,
                ..
            } => "product",
            Self::Fail {
                class: FailureClass::Harness,
                ..
            } => "harness",
            Self::Fail {
                class: FailureClass::Environment,
                ..
            } => "environment",
            Self::Environment { .. } => "environment",
        }
    }
}

/// A pass.
pub const EXIT_PASS: i32 = 0;
/// The product is wrong.
pub const EXIT_PRODUCT: i32 = 1;
/// The Gate or one of its tools is wrong.
pub const EXIT_HARNESS: i32 = 2;
/// The environment is unsuitable (busy, locked, Discord, a call); rerun after it clears.
pub const EXIT_ENVIRONMENT: i32 = 75;
/// The request or plan is invalid; no stage started.
pub const EXIT_PLAN: i32 = 64;

/// The outcome of one Stage attempt. `Skipped` is its own value, never a harness failure.
/// `Warn` means the stage ran, its finding is reported, and today's script would have continued.
/// `NotFinished` means another stage or the environment ended the run while this stage was
/// running; it is neither a pass nor a failure and is never stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "outcome")]
pub enum StageOutcome {
    Pass,
    Warn {
        verdict: Verdict,
    },
    Fail {
        verdict: Verdict,
    },
    Skipped {
        reason: String,
    },
    NotFinished {
        reason: String,
    },
    /// The attempt is invalid, not a pass and not a failure: only the user's real input moved
    /// the cursor or changed the front app inside the stage window. The runner repeats it.
    Invalid {
        reason: String,
    },
}
