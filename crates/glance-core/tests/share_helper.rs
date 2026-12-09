//! Ephemeral share helper protocol (#184): JSON round-trip over stdin/stdout, exact child-exit
//! outcome mapping, and staged-file lifetime protection while the helper process is alive.

use std::ffi::OsString;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use glance_core::display::Rect;
use glance_core::platform::PlatformEvent;
use glance_core::share::{ShareAnchor, ShareFileSpec, ShareTarget};
use glance_core::share_helper::{
    ShareHelperExit, ShareHelperGuard, ShareHelperOutcome, ShareHelperRequest, ShareHelperTarget,
    args_contain_share_helper, outcome_for_child_output, outcome_for_platform_event, read_request,
    write_outcome, write_request,
};

fn sample_request() -> ShareHelperRequest {
    ShareHelperRequest::from_share_items(
        42,
        ShareTarget::AirDrop,
        &[
            ShareFileSpec {
                path: PathBuf::from("/tmp/café ☃️ 日本語/naïve \"quoted\" \\back\\slash.txt"),
                bookmark_b64: Some(String::from("Ym9va21hcms=")),
            },
            ShareFileSpec {
                path: PathBuf::from("/tmp/with space/and\ttab\nnewline.png"),
                bookmark_b64: None,
            },
        ],
        Some(ShareAnchor { x: 10.5, y: 20.25 }),
    )
}

// REG-T184-1: see docs/regressions.md
#[test]
fn json_round_trip_preserves_unicode_paths_bookmarks_anchor_and_session() {
    let request = sample_request();
    let encoded = request.encode().expect("request must encode");
    assert!(
        !encoded.contains('\n'),
        "request JSON must be one line: {encoded:?}"
    );

    let decoded = ShareHelperRequest::decode(&encoded).expect("request must decode");
    assert_eq!(decoded, request);
    assert_eq!(decoded.session_id, 42);
    assert_eq!(decoded.target, ShareHelperTarget::AirDrop);
    assert_eq!(decoded.target.to_share_target(), ShareTarget::AirDrop);
    assert_eq!(decoded.anchor_rect, Some(Rect::new(10.5, 20.25, 1.0, 1.0)));
    assert_eq!(decoded.share_file_specs(), request.share_file_specs());
    assert_eq!(
        decoded.share_file_specs()[0].bookmark_b64.as_deref(),
        Some("Ym9va21hcms=")
    );
    assert_eq!(decoded.share_file_specs()[1].bookmark_b64, None);
    decoded.validate().expect("sample request must validate");
}

#[test]
fn outcome_wire_format_is_stable() {
    assert_eq!(
        ShareHelperOutcome::Completed.encode().expect("encode"),
        "\"completed\""
    );
    assert_eq!(
        ShareHelperOutcome::Cancelled.encode().expect("encode"),
        "\"cancelled\""
    );
    assert_eq!(
        ShareHelperOutcome::Failed {
            reason: String::from("boom")
        }
        .encode()
        .expect("encode"),
        "{\"failed\":{\"reason\":\"boom\"}}"
    );
    for outcome in [
        ShareHelperOutcome::Completed,
        ShareHelperOutcome::Cancelled,
        ShareHelperOutcome::Failed {
            reason: String::from("héllo ☃️"),
        },
    ] {
        let encoded = outcome.encode().expect("encode");
        assert_eq!(
            ShareHelperOutcome::decode(&encoded).expect("decode"),
            outcome
        );
    }
}

#[test]
fn from_share_items_normalizes_dedups_and_maps_system_share() {
    let request = ShareHelperRequest::from_share_items(
        u64::MAX,
        ShareTarget::SystemShare,
        &[
            ShareFileSpec {
                path: PathBuf::from("/tmp/a/../b.txt"),
                bookmark_b64: None,
            },
            ShareFileSpec {
                path: PathBuf::from("/tmp/b.txt"),
                bookmark_b64: Some(String::from("dup")),
            },
            ShareFileSpec {
                path: PathBuf::new(),
                bookmark_b64: None,
            },
        ],
        None,
    );
    assert_eq!(request.target, ShareHelperTarget::SystemPicker);
    assert_eq!(request.target.to_share_target(), ShareTarget::SystemShare);
    assert_eq!(request.paths, vec![PathBuf::from("/tmp/b.txt")]);
    // The first occurrence wins, exactly like `share::deduplicate_share_items`.
    assert_eq!(request.bookmark_b64s, vec![None]);
    assert_eq!(request.anchor_rect, None);
    assert_eq!(request.session_id, u64::MAX);
}

#[test]
fn request_validation_rejects_empty_paths_and_mismatched_bookmarks() {
    let empty = ShareHelperRequest {
        session_id: 1,
        target: ShareHelperTarget::AirDrop,
        paths: Vec::new(),
        bookmark_b64s: Vec::new(),
        anchor_rect: None,
    };
    assert!(empty.validate().is_err(), "empty paths must not validate");

    let mut mismatched = sample_request();
    mismatched.bookmark_b64s.pop();
    assert!(
        mismatched.validate().is_err(),
        "bookmark count must match path count"
    );
}

#[test]
fn decode_rejects_empty_and_garbage_input() {
    assert!(ShareHelperRequest::decode("").is_err());
    assert!(ShareHelperRequest::decode("  \n").is_err());
    assert!(ShareHelperRequest::decode("not json").is_err());
    assert!(ShareHelperRequest::decode("{\"session_id\":1}").is_err());
    assert!(ShareHelperOutcome::decode("").is_err());
    assert!(ShareHelperOutcome::decode("{\"nope\":true}").is_err());
}

#[test]
fn stdin_stdout_helpers_round_trip_request_and_outcome() {
    let request = sample_request();
    let mut wire = Vec::new();
    write_request(&mut wire, &request).expect("write request");
    assert!(wire.ends_with(b"\n"), "request must be one terminated line");

    let decoded = read_request(Cursor::new(wire)).expect("read request");
    assert_eq!(decoded, request);

    let mut out = Vec::new();
    write_outcome(&mut out, &ShareHelperOutcome::Completed).expect("write outcome");
    assert_eq!(out, b"\"completed\"\n");
}

#[test]
fn helper_flag_detection_is_exact_match_only() {
    let flag = |s: &str| OsString::from(s);
    assert!(args_contain_share_helper([
        flag("/Applications/Glance.app/Contents/MacOS/Glance"),
        flag("--glance-share-helper"),
    ]));
    assert!(args_contain_share_helper([flag("--glance-share-helper")]));
    assert!(!args_contain_share_helper([
        flag("Glance"),
        flag("--glance-share-helper-extra"),
    ]));
    assert!(!args_contain_share_helper([flag("Glance")]));
    assert!(!args_contain_share_helper(Vec::<OsString>::new()));
}

#[test]
fn successful_child_completed_output_maps_to_share_completed() {
    let outcome = outcome_for_child_output("\"completed\"\n", ShareHelperExit::Exited(0));
    assert_eq!(outcome, ShareHelperOutcome::Completed);
    assert_eq!(
        outcome.to_platform_event(7),
        PlatformEvent::ShareCompleted { session_id: 7 }
    );
}

#[test]
fn successful_child_cancelled_and_failed_outputs_map_to_events() {
    let cancelled =
        outcome_for_child_output("\"cancelled\"", ShareHelperExit::from_exit_code(Some(0)));
    assert_eq!(cancelled, ShareHelperOutcome::Cancelled);
    assert_eq!(
        cancelled.to_platform_event(9),
        PlatformEvent::ShareCancelled { session_id: 9 }
    );

    let failed_json = r#"{"failed":{"reason":"AirDrop is unavailable"}}"#;
    let failed = outcome_for_child_output(failed_json, ShareHelperExit::Exited(0));
    assert_eq!(
        failed,
        ShareHelperOutcome::Failed {
            reason: String::from("AirDrop is unavailable")
        }
    );
    assert_eq!(
        failed.to_platform_event(3),
        PlatformEvent::ShareFailed {
            session_id: 3,
            reason: String::from("AirDrop is unavailable")
        }
    );
}

// REG-T184-1: see docs/regressions.md
#[test]
fn crashed_or_nonzero_child_maps_to_failed_even_when_output_claims_completed() {
    for exit in [
        ShareHelperExit::Exited(1),
        ShareHelperExit::Exited(101),
        ShareHelperExit::Signalled,
        ShareHelperExit::from_exit_code(None),
    ] {
        let outcome = outcome_for_child_output("\"completed\"", exit);
        assert!(
            matches!(outcome, ShareHelperOutcome::Failed { .. }),
            "non-success exit must never report completion, got {outcome:?}"
        );
        assert!(matches!(
            outcome.to_platform_event(5),
            PlatformEvent::ShareFailed { session_id: 5, .. }
        ));
    }
}

#[test]
fn empty_or_garbage_child_output_on_success_maps_to_failed() {
    for output in ["", "  \n", "panic: something broke", "{\"unexpected\":1}"] {
        let outcome = outcome_for_child_output(output, ShareHelperExit::Exited(0));
        assert!(
            matches!(outcome, ShareHelperOutcome::Failed { .. }),
            "output {output:?} must map to Failed, got {outcome:?}"
        );
    }
}

#[test]
fn outcome_parsing_tolerates_a_junk_line_before_the_json() {
    let outcome = outcome_for_child_output(
        "AppKit: some early log\n\"completed\"\n",
        ShareHelperExit::Exited(0),
    );
    assert_eq!(outcome, ShareHelperOutcome::Completed);
}

// REG-T184-1: see docs/regressions.md
#[test]
fn guard_protects_staged_paths_until_exactly_once_terminal_finish() {
    let request = sample_request();
    let mut guard = ShareHelperGuard::begin(&request);
    assert!(guard.is_alive());
    assert_eq!(guard.session_id(), 42);
    for path in &request.paths {
        assert!(
            guard.protects(path),
            "{path:?} must be protected while alive"
        );
    }
    assert!(!guard.protects(Path::new("/tmp/not-staged.txt")));
    assert_eq!(guard.protected_paths(), request.paths.as_slice());

    // A stale session can never finish (or unprotect) the live share.
    assert!(
        guard
            .finish_session(41, ShareHelperOutcome::Completed)
            .is_none()
    );
    assert!(guard.is_alive());
    assert!(guard.protects(&request.paths[0]));

    let finish = guard
        .finish_session(42, ShareHelperOutcome::Completed)
        .expect("matching session must finish");
    assert_eq!(finish.session_id, 42);
    assert_eq!(finish.outcome, ShareHelperOutcome::Completed);
    assert_eq!(
        finish.event,
        PlatformEvent::ShareCompleted { session_id: 42 }
    );
    assert_eq!(finish.released_paths, request.paths);
    assert!(!guard.is_alive());
    assert!(guard.protected_paths().is_empty());
    assert!(!guard.protects(&request.paths[0]));

    // Terminal handling is exactly-once: a second finish is a no-op.
    assert!(guard.finish(ShareHelperOutcome::Completed).is_none());
    assert!(
        guard
            .finish_session(
                42,
                ShareHelperOutcome::Failed {
                    reason: String::from("late"),
                }
            )
            .is_none()
    );
}

// REG-T184-1: see docs/regressions.md
#[test]
fn guard_releases_on_crash_and_on_parent_cancelled_child() {
    let request = sample_request();

    // Crash: nonzero exit, no usable output -> Failed event, paths released once.
    let mut crash_guard = ShareHelperGuard::begin(&request);
    let crash = crash_guard
        .finish_child("", ShareHelperExit::Signalled, false)
        .expect("crash must finish the guard");
    assert!(matches!(crash.outcome, ShareHelperOutcome::Failed { .. }));
    assert!(matches!(
        crash.event,
        PlatformEvent::ShareFailed { session_id: 42, .. }
    ));
    assert_eq!(crash.released_paths, request.paths);
    assert!(!crash_guard.is_alive());

    // Parent-cancelled child (killed after CancelShare): Cancelled wins over the crash shape.
    let mut cancel_guard = ShareHelperGuard::begin(&request);
    let cancelled = cancel_guard
        .finish_child("", ShareHelperExit::Signalled, true)
        .expect("cancel must finish the guard");
    assert_eq!(cancelled.outcome, ShareHelperOutcome::Cancelled);
    assert_eq!(
        cancelled.event,
        PlatformEvent::ShareCancelled { session_id: 42 }
    );
    assert_eq!(cancelled.released_paths, request.paths);
}

#[test]
fn outcome_for_platform_event_accepts_only_terminal_share_events() {
    assert_eq!(
        outcome_for_platform_event(&PlatformEvent::ShareCompleted { session_id: 1 }),
        Some(ShareHelperOutcome::Completed)
    );
    assert_eq!(
        outcome_for_platform_event(&PlatformEvent::ShareCancelled { session_id: 2 }),
        Some(ShareHelperOutcome::Cancelled)
    );
    assert_eq!(
        outcome_for_platform_event(&PlatformEvent::ShareFailed {
            session_id: 3,
            reason: String::from("nope"),
        }),
        Some(ShareHelperOutcome::Failed {
            reason: String::from("nope")
        })
    );
    assert_eq!(
        outcome_for_platform_event(&PlatformEvent::NotchClicked),
        None
    );
    assert_eq!(
        outcome_for_platform_event(&PlatformEvent::ShareCompleted { session_id: 0 }),
        Some(ShareHelperOutcome::Completed)
    );
}
