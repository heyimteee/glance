//! The typed harness protocol, tested at its public seam on Linux.
//!
//! These tests drive the same [`Snapshot`] the product will serve and the same invariant check
//! the hidden tier runs after every step.
#![cfg(feature = "harness")]

use glance_core::display::Rect;
use glance_core::harness::{
    Action, FocusRole, PROTOCOL_VERSION, Predicate, Request, RequestKind, Response, SettingsFocus,
    SettingsSnapshot, Snapshot, ViolationCode, check, parse_request,
};
use glance_core::platform::SettingsTab;
use glance_core::settings_geometry::{
    SettingsControlGeometry, SettingsGeometry, SettingsPageGeometry, SettingsRowGeometry,
};

/// The General page at the default window size, shaped like a healthy open.
fn general_page() -> SettingsPageGeometry {
    let rows = [
        ("page-header", 0.0, 96.0),
        ("section-display", 104.0, 18.0),
        ("card-display", 128.0, 148.0),
        ("section-timing", 281.0, 18.0),
        ("card-timing", 305.0, 126.0),
        ("section-privacy", 436.0, 18.0),
        ("card-privacy", 460.0, 99.0),
    ];
    let controls = [
        ("display", 140.0),
        ("auto-switch", 180.0),
        ("fullscreen", 210.0),
        ("hover-dec", 330.0),
        ("hover-slider", 350.0),
        ("hover-inc", 370.0),
        ("dormant-timeout", 390.0),
        ("motion-speed", 330.0),
        ("motion-preview", 360.0),
        ("exclude-capture", 480.0),
        ("menu-bar-icon", 510.0),
    ];
    SettingsPageGeometry {
        tab: SettingsTab::General,
        laid_out: true,
        scroll: Rect::new(24.0, 16.0, 450.0, 444.0),
        document: Rect::new(0.0, 0.0, 450.0, 559.0),
        content_height: 559.0,
        clip_height: 444.0,
        rows: rows
            .iter()
            .map(|(id, y, height)| SettingsRowGeometry {
                id: (*id).to_owned(),
                frame: Rect::new(0.0, *y, 450.0, *height),
                hidden: false,
                alpha: 1.0,
            })
            .collect(),
        expected_rows: rows.iter().map(|(id, _, _)| (*id).to_owned()).collect(),
        controls: controls
            .iter()
            .map(|(id, y)| SettingsControlGeometry {
                id: (*id).to_owned(),
                frame: Rect::new(0.0, *y, 160.0, 20.0),
                hidden: false,
                alpha: 1.0,
                enabled: true,
            })
            .collect(),
        expected_controls: controls.iter().map(|(id, _)| (*id).to_owned()).collect(),
    }
}

fn geometry() -> SettingsGeometry {
    SettingsGeometry {
        active: SettingsTab::General,
        dark: false,
        window: Rect::new(0.0, 0.0, 720.0, 500.0),
        content: Rect::new(0.0, 0.0, 720.0, 500.0),
        detail: Rect::new(222.0, 0.0, 498.0, 500.0),
        scroll: Rect::new(24.0, 16.0, 450.0, 444.0),
        expected_scroll: Rect::new(24.0, 16.0, 450.0, 444.0),
        pages: vec![general_page()],
    }
}

fn focus() -> SettingsFocus {
    SettingsFocus {
        app_active: true,
        key: true,
        main: false,
        first_responder: Some("motion-switch".to_owned()),
        role: FocusRole::PageControl,
        in_settings: true,
        in_page: true,
        in_viewport: true,
        hidden: false,
        alpha: 1.0,
        frame: Some(Rect::new(0.0, 104.0, 450.0, 24.0)),
    }
}

fn open_snapshot() -> SettingsSnapshot {
    SettingsSnapshot {
        open: true,
        ready: true,
        visible: true,
        active_tab: Some(SettingsTab::General),
        geometry: Some(geometry()),
        focus: focus(),
    }
}

#[test]
fn a_complete_settings_snapshot_has_no_violations() {
    let snapshot = Snapshot::capture(open_snapshot());
    assert!(
        snapshot.is_ok(),
        "expected no violations, got {}",
        snapshot.summary()
    );
    assert_eq!(snapshot.version, PROTOCOL_VERSION);
}

// REG-T103-1: see docs/regressions.md
#[test]
fn a_missing_row_fails_the_snapshot_and_names_the_row() {
    let mut settings = open_snapshot();
    settings
        .geometry
        .as_mut()
        .expect("snapshot is open")
        .pages
        .first_mut()
        .expect("one page")
        .rows
        .retain(|row| row.id != "card-timing");
    let snapshot = Snapshot::capture(settings);
    assert!(!snapshot.is_ok());
    assert_eq!(snapshot.summary(), "card-timing:missing");
    let violation = &snapshot.violations[0];
    assert_eq!(violation.code, ViolationCode::Missing);
    assert_eq!(violation.page, Some(SettingsTab::General));
    assert_eq!(violation.row.as_deref(), Some("card-timing"));
}

// REG-T104-2: see docs/regressions.md
#[test]
fn a_row_pushed_past_the_document_fails_and_names_it() {
    let mut settings = open_snapshot();
    let page = settings
        .geometry
        .as_mut()
        .expect("snapshot is open")
        .pages
        .first_mut()
        .expect("one page");
    let document_height = page.document.height;
    page.rows
        .iter_mut()
        .find(|row| row.id == "card-timing")
        .expect("card-timing is in the fixture")
        .frame
        .y = document_height + 40.0;
    let snapshot = Snapshot::capture(settings);
    assert!(!snapshot.is_ok());
    assert_eq!(snapshot.summary(), "card-timing:outside-document");
    let violation = &snapshot.violations[0];
    assert_eq!(violation.code, ViolationCode::OutsideDocument);
    assert_eq!(violation.page, Some(SettingsTab::General));
    assert_eq!(violation.row.as_deref(), Some("card-timing"));
}

// REG-T104-2: see docs/regressions.md
#[test]
fn a_missing_control_fails_the_snapshot_and_names_it() {
    let mut settings = open_snapshot();
    settings
        .geometry
        .as_mut()
        .expect("snapshot is open")
        .pages
        .first_mut()
        .expect("one page")
        .controls
        .retain(|control| control.id != "motion-speed");
    let snapshot = Snapshot::capture(settings);
    assert_eq!(snapshot.summary(), "motion-speed:missing");
    assert_eq!(snapshot.violations[0].code, ViolationCode::Missing);
    assert_eq!(snapshot.violations[0].page, Some(SettingsTab::General));
    assert_eq!(snapshot.violations[0].row.as_deref(), Some("motion-speed"));
}

// REG-T104-2: see docs/regressions.md
#[test]
fn a_control_pushed_past_the_document_fails_and_names_it() {
    let mut settings = open_snapshot();
    let page = settings
        .geometry
        .as_mut()
        .expect("snapshot is open")
        .pages
        .first_mut()
        .expect("one page");
    let document_height = page.document.height;
    page.controls
        .iter_mut()
        .find(|control| control.id == "motion-speed")
        .expect("motion-speed is in the fixture")
        .frame
        .y = document_height + 40.0;
    let snapshot = Snapshot::capture(settings);
    assert_eq!(snapshot.summary(), "motion-speed:outside-document");
    assert_eq!(snapshot.violations[0].code, ViolationCode::OutsideDocument);
    assert_eq!(snapshot.violations[0].page, Some(SettingsTab::General));
    assert_eq!(snapshot.violations[0].row.as_deref(), Some("motion-speed"));
}

// REG-T103-1: see docs/regressions.md
#[test]
fn a_hidden_focused_control_fails_visibility_and_names_it() {
    let mut settings = open_snapshot();
    settings.focus.hidden = true;
    settings.focus.alpha = 0.0;
    let snapshot = Snapshot::capture(settings);
    assert_eq!(snapshot.summary(), "motion-switch:focus-hidden");
    assert_eq!(snapshot.violations[0].code, ViolationCode::FocusHidden);
    assert_eq!(snapshot.violations[0].row.as_deref(), Some("motion-switch"));
}

// REG-T103-1: see docs/regressions.md
#[test]
fn a_focused_control_scrolled_out_of_view_fails_and_names_it() {
    let mut settings = open_snapshot();
    settings.focus.in_viewport = false;
    let snapshot = Snapshot::capture(settings);
    assert_eq!(snapshot.summary(), "motion-switch:focus-offscreen");
    assert_eq!(snapshot.violations[0].code, ViolationCode::FocusOffscreen);
}

#[test]
fn closed_settings_must_not_retain_settings_focus() {
    let mut settings = open_snapshot();
    settings.open = false;
    settings.ready = false;
    settings.visible = false;
    settings.geometry = None;
    let snapshot = Snapshot::capture(settings);
    assert_eq!(snapshot.summary(), "motion-switch:focus-stale");
    assert_eq!(snapshot.violations[0].code, ViolationCode::FocusStale);
}

#[test]
fn a_key_settings_window_must_not_leave_focus_in_another_window() {
    let mut settings = open_snapshot();
    settings.focus.in_settings = false;
    settings.focus.role = FocusRole::Foreign;
    let snapshot = Snapshot::capture(settings);
    assert_eq!(snapshot.summary(), "motion-switch:focus-foreign");
    assert_eq!(snapshot.violations[0].code, ViolationCode::FocusForeign);
}

#[test]
fn open_settings_require_geometry() {
    let mut settings = open_snapshot();
    settings.geometry = None;
    let snapshot = Snapshot::capture(settings);
    assert_eq!(snapshot.summary(), "geometry-missing");
    assert_eq!(snapshot.violations[0].code, ViolationCode::GeometryMissing);
}

#[test]
fn requests_round_trip_as_line_delimited_json() {
    let request = Request {
        version: PROTOCOL_VERSION,
        kind: RequestKind::Act {
            action: Action::ShowPage {
                tab: SettingsTab::MediaAndCalendar,
            },
        },
    };
    let line = serde_json::to_string(&request).expect("request encodes");
    assert!(line.contains("\"op\":\"act\""), "wire line: {line}");
    assert!(line.contains("\"act\":\"show_page\""), "wire line: {line}");
    assert_eq!(parse_request(&line).expect("request parses"), request);

    let wait = Request {
        version: PROTOCOL_VERSION,
        kind: RequestKind::Wait {
            predicate: Predicate::Page {
                tab: SettingsTab::MemoryAndPerformance,
            },
            timeout_ms: 2_000,
        },
    };
    let parsed =
        parse_request(&serde_json::to_string(&wait).expect("wait encodes")).expect("wait parses");
    assert_eq!(parsed, wait);

    let wake_default = format!(
        "{{\"version\":{},\"op\":\"act\",\"action\":{{\"act\":\"simulate_wake\"}}}}",
        PROTOCOL_VERSION
    );
    assert_eq!(
        parse_request(&wake_default).expect("simulate_wake parses with default sleep_ms"),
        Request {
            version: PROTOCOL_VERSION,
            kind: RequestKind::Act {
                action: Action::SimulateWake { sleep_ms: 0 },
            },
        }
    );
    let wake_timed = Request {
        version: PROTOCOL_VERSION,
        kind: RequestKind::Act {
            action: Action::SimulateWake { sleep_ms: 65_000 },
        },
    };
    let line = serde_json::to_string(&wake_timed).expect("simulate_wake encodes");
    assert!(
        line.contains("\"act\":\"simulate_wake\""),
        "wire line: {line}"
    );
    assert_eq!(
        parse_request(&line).expect("simulate_wake parses"),
        wake_timed
    );
}

#[test]
fn a_different_protocol_version_is_refused() {
    let line = format!(
        "{{\"version\":{},\"op\":\"snapshot\"}}",
        PROTOCOL_VERSION + 1
    );
    let error = parse_request(&line).expect_err("version is refused");
    assert!(error.contains("protocol version"), "error: {error}");
}

#[test]
fn snapshots_and_responses_round_trip() {
    let snapshot = Snapshot::capture(open_snapshot());
    let response = Response::snapshot(snapshot.clone());
    let line = serde_json::to_string(&response).expect("response encodes");
    let parsed: Response = serde_json::from_str(&line).expect("response parses");
    assert!(parsed.ok);
    assert_eq!(parsed.version, PROTOCOL_VERSION);
    assert_eq!(parsed.snapshot, Some(snapshot));
    assert_eq!(parsed.error, None);
}

#[test]
fn subsystems_are_optional_on_the_wire_and_round_trip_when_present() {
    use glance_core::health::{SubsystemHealthEntry, SubsystemKind, SubsystemStatus};

    // A snapshot from an older build has no `subsystems` field; it reads as empty.
    let mut snapshot = Snapshot::capture(open_snapshot());
    let mut older = serde_json::to_value(&snapshot).expect("snapshot encodes");
    older
        .as_object_mut()
        .expect("snapshot is an object")
        .remove("subsystems");
    let parsed: Snapshot =
        serde_json::from_value(older).expect("snapshot without subsystems parses");
    assert!(parsed.subsystems.is_empty());

    // Populated by the serving host (#119): present on the wire and round-trips.
    snapshot.subsystems = vec![
        SubsystemHealthEntry::new(SubsystemKind::Tray, SubsystemStatus::Healthy),
        SubsystemHealthEntry::new(
            SubsystemKind::EdgeMonitor,
            SubsystemStatus::Failed {
                reason: "install_returned_none".to_owned(),
            },
        ),
    ];
    let line =
        serde_json::to_string(&Response::snapshot(snapshot.clone())).expect("response encodes");
    assert!(line.contains("\"subsystems\""), "wire line: {line}");
    let parsed: Response = serde_json::from_str(&line).expect("response parses");
    assert_eq!(parsed.snapshot, Some(snapshot));
}

#[test]
fn the_check_runs_on_the_snapshot_not_on_private_state() {
    let mut settings = open_snapshot();
    settings.geometry.as_mut().expect("snapshot is open").scroll =
        Rect::new(24.0, 175.0, 450.0, 285.0);
    let violations = check(&settings);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].code, ViolationCode::ScrollFrame);
    assert_eq!(violations[0].summary(), "scroll-frame");
}
