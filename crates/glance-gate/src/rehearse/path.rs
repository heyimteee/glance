//! The one plan builder both the CLI commands and the rehearsal tests use. It turns the typed
//! approval, settings and resolved facts into the away plan, and for release wraps that in the
//! hidden → away → record → final → DMG path.

use crate::away::{AwayFacts, AwayPlan, AwayRequest, AwaySettings, plan_away};
use crate::plan::{AwayApproval, Host, Plan};

use super::{Scope, release_plan};

/// Everything a path needs. Times and run ids are inputs only in the sense that the builder
/// records them; the rehearsal token canonicalises them away.
pub struct PathRequest<'a> {
    pub scope: Scope,
    pub host: &'a Host,
    pub approval: &'a AwayApproval,
    pub settings: &'a AwaySettings,
    pub facts: &'a AwayFacts,
    pub run_id: String,
    pub require_facts: bool,
    pub now_ms: u64,
}

/// The away plan and, for release, the combined path.
pub struct BuiltPath {
    pub away: AwayPlan,
    pub plan: Plan,
}

pub fn build(request: &PathRequest<'_>) -> Result<BuiltPath, String> {
    let away = plan_away(
        request.host,
        &AwayRequest {
            approval: request.approval.clone(),
            settings: request.settings.clone(),
            facts: request.facts.clone(),
            run_id: request.run_id.clone(),
            require_facts: request.require_facts,
            now_ms: request.now_ms,
        },
    )
    .map_err(|error| error.to_string())?;
    let plan = match request.scope {
        Scope::Away => away.plan.clone(),
        Scope::Release => release_plan(request.host, &away, request.approval),
    };
    Ok(BuiltPath { away, plan })
}
