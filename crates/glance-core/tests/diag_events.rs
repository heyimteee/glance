//! Product events reach the diagnostic log through the domain seam: drive the real machine with
//! the process log started, then read the file a user would hand over. One test: the log is
//! process-wide state, so this binary owns it.

use std::fs;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use glance_core::calendar::{CalendarAuthStatus, CalendarWeekRequest};
use glance_core::calendar_worker::{
    CalendarBackend, CalendarService, EventSink, TrustedCalendarGrants,
};
use glance_core::diag::{self, Config};
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchSession};
use glance_core::media::{MediaProvider, MediaTrack, PlaybackState, RepeatMode};
use glance_core::platform::{FakePlatform, PlatformEvent};

fn macbook_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MACBOOK-UUID".into(),
        display_id: 42,
        name: Some("Built-in Retina Display".into()),
        frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 657.0,
        aux_top_right_width: 657.0,
        is_primary: true,
    }
}

fn playing_track(title: &str) -> MediaTrack {
    let provider = MediaProvider::Spotify;
    MediaTrack {
        provider,
        source_bundle_id: provider.bundle_id().map(str::to_string),
        source_label: provider.display_name().to_string(),
        track_id: "track-1".into(),
        title: title.into(),
        artist: "Artist".into(),
        album: "Album".into(),
        duration_secs: 243.0,
        position_secs: 45.0,
        position_timestamp_secs: 1_000.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: None,
    }
}

struct DiagCalendarBackend {
    status: Arc<Mutex<CalendarAuthStatus>>,
}

impl CalendarBackend for DiagCalendarBackend {
    type Store = ();

    fn authorization_status(&self) -> CalendarAuthStatus {
        *self
            .status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn create_store(&mut self) {}

    fn request_events_access(&mut self, _store: &()) {}

    fn request_reminders_access(&mut self, _store: &()) {}

    fn fetch_week(
        &mut self,
        _store: &(),
        _week: CalendarWeekRequest,
        _trusted: TrustedCalendarGrants,
    ) {
    }

    fn set_reminder_completed(&mut self, _store: &(), _id: &str, _completed: bool) -> bool {
        true
    }
}

// REG-T98-1: see docs/regressions.md
#[test]
fn settings_and_media_transitions_are_logged_with_codes_and_no_song_titles() {
    let dir = std::env::temp_dir().join(format!("glance-core-diag-events-{}", std::process::id()));
    fs::remove_dir_all(&dir).ok();
    let path = dir.join("Glance.log");
    assert!(diag::start(Config::new(&path)));

    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(playing_track(
        "A Very Private Song",
    )));
    session.dispatch(PlatformEvent::SettingsOpened);
    session.dispatch(PlatformEvent::SettingsClosed);
    assert!(diag::flush(Duration::from_secs(2)));

    let log = fs::read_to_string(&path).expect("read log");
    assert!(
        !log.contains("A Very Private Song"),
        "song title leaked:\n{log}"
    );
    let selection = log
        .lines()
        .find(|line| line.contains(" code=media.selection ") && line.contains("state=Playing"))
        .unwrap_or_else(|| panic!("no media selection line:\n{log}"));
    assert!(selection.contains(" title=h:"), "{selection}");
    assert!(
        selection.contains(" source=Spotify"),
        "the public source label is a plain token: {selection}"
    );
    let open = log
        .find(" code=settings.open ")
        .expect("settings.open logged");
    let close = log
        .find(" code=settings.close ")
        .expect("settings.close logged");
    assert!(open < close, "open is logged before close");

    // Calendar events at the domain seam. The worker runs on its own thread, so wait for its
    // fetch evidence before flushing.
    let sink: EventSink = Arc::new(|_event: PlatformEvent| {});
    let calendar_status = Arc::new(Mutex::new(CalendarAuthStatus::Authorized));
    let backend_status = Arc::clone(&calendar_status);
    let mut calendar = CalendarService::new(
        sink,
        Arc::new(|| CalendarAuthStatus::Authorized),
        true,
        move |_tx| DiagCalendarBackend {
            status: backend_status,
        },
    );
    calendar.init();
    calendar.refresh(CalendarWeekRequest::Today);
    calendar.set_reminder_completed("reminder-private-id".to_owned(), true);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let log = fs::read_to_string(&path).unwrap_or_default();
        if log.contains(" code=calendar.fetch ") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "calendar.fetch never logged:\n{log}"
        );
        thread::sleep(Duration::from_millis(5));
    }
    // The user revokes access; the next passive refresh must log the Denied transition.
    *calendar_status
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = CalendarAuthStatus::Denied;
    calendar.refresh(CalendarWeekRequest::Today);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let log = fs::read_to_string(&path).unwrap_or_default();
        if log.lines().any(|line| {
            line.contains(" code=calendar.auth_published ") && line.contains(" status=Denied")
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the Denied transition was never logged:\n{log}"
        );
        thread::sleep(Duration::from_millis(5));
    }
    calendar.shutdown();
    assert!(diag::flush(Duration::from_secs(2)));

    let log = fs::read_to_string(&path).expect("read log");
    assert!(
        log.lines()
            .any(|line| line.contains(" code=calendar.auth_published ")),
        "calendar.auth_published has its code:\n{log}"
    );
    assert!(
        log.lines()
            .any(|line| line.contains(" code=calendar.auth_published ")
                && line.contains(" status=Denied")),
        "the revocation logs its Authorized -> Denied transition:\n{log}"
    );
    assert!(
        log.lines()
            .any(|line| line.contains(" code=calendar.fetch ") && line.contains(" week=Today")),
        "calendar.fetch has its code and fields:\n{log}"
    );
    assert!(
        log.lines().any(|line| line.contains(" code=calendar.send ")
            && line.contains(" message=set_reminder_completed ")
            && line.contains(" id=h:")),
        "the reminder id is hashed in calendar.send:\n{log}"
    );
    assert!(
        !log.contains("reminder-private-id"),
        "the reminder id never appears in clear:\n{log}"
    );

    fs::remove_dir_all(&dir).ok();
}
