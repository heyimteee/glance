//! The typed approval: freshness and whether it may quit the user's Glance. These are the two
//! facts that can stop a run before any stage starts.

use super::*;
use crate::plan::check_approval_time;

pub(super) fn check_approval(request: &Request<'_>, findings: &mut Vec<Finding>) {
    match check_approval_time(request.approval, request.now_ms) {
        Ok(()) => {}
        Err(error) => findings.push(
            Finding::new(
                "approval.time",
                error.to_string(),
                "ask the user again and pass their new words and time".to_owned(),
            )
            .incident("2026-12-07: a stale approval stops an away run before it starts"),
        ),
    }
}

pub(super) fn check_user_glance(
    request: &Request<'_>,
    processes: &[crate::rehearse::facts::ProcessFact],
    findings: &mut Vec<Finding>,
    notes: &mut Vec<Note>,
) {
    // SystemFacts::processes() spans all UIDs for lock.gate-running, but on a Stage Host
    // (uid 502) the console user's /Applications/Glance.app (uid 501) is another GUI session's
    // app and is never this Stage run's to quit or block on. SystemUserGlance::inspect()
    // already enforces same-UID `ps -x -U <uid>` at away start.
    if request.plan.host.profile == crate::plan::HostProfile::Stage {
        return;
    }
    // The user's Glance is any direct child of the configured bundle's Contents/MacOS
    // (Glance, GlanceProduction, ...): the command's first token must be that executable, so
    // a dev build, a subdirectory, or a mere argument mention never matches.
    let app = crate::user_app::configured_app_path();
    let Some(process) = processes
        .iter()
        .find(|process| crate::user_app::command_runs_bundle_executable(&process.command, &app))
    else {
        return;
    };
    if request.approval.allows_quitting_user_glance() {
        notes.push(Note::new(
            "approval.quit",
            format!(
                "the user's Glance (pid {}) is running; the run will ask it to quit and reopen it",
                process.pid
            ),
        ));
    } else {
        findings.push(
            Finding::new(
                "approval.scope",
                format!(
                    "the user's Glance is running (pid {}); the approval does not allow quitting it",
                    process.pid
                ),
                "ask the user to quit Glance, or record their permission to quit and reopen it"
                    .to_owned(),
            )
            .incident("2026-12-07 08:55: the user's Glance owned the notch; the away run aborted (STATE.md)"),
        );
    }
}
