//! The pure gauge atomics in `glance-core` notify a startup-installed sink (Ticket #129).

use std::sync::Mutex;

use glance_core::telemetry::{
    GAUGE_ARTWORK_RGBA, GAUGE_SHELF_THUMBNAILS, artwork_rgba_bytes, install_gauge_sink,
    set_artwork_rgba_bytes, set_shelf_thumbnail_bytes, shelf_thumbnail_bytes,
};

static CALLS: Mutex<Vec<(&'static str, usize)>> = Mutex::new(Vec::new());

fn record_gauge(name: &'static str, bytes: usize) {
    CALLS.lock().expect("gauge calls mutex").push((name, bytes));
}

#[test]
fn gauge_sink_receives_every_gauge_update_after_install() {
    install_gauge_sink(record_gauge);
    CALLS.lock().expect("gauge calls mutex").clear();

    set_artwork_rgba_bytes(123_904);
    set_shelf_thumbnail_bytes(294_912);
    assert_eq!(artwork_rgba_bytes(), 123_904);
    assert_eq!(shelf_thumbnail_bytes(), 294_912);

    set_artwork_rgba_bytes(0);
    set_shelf_thumbnail_bytes(0);
    assert_eq!(artwork_rgba_bytes(), 0);
    assert_eq!(shelf_thumbnail_bytes(), 0);

    let calls = CALLS.lock().expect("gauge calls mutex").clone();
    assert_eq!(
        calls,
        vec![
            (GAUGE_ARTWORK_RGBA, 123_904),
            (GAUGE_SHELF_THUMBNAILS, 294_912),
            (GAUGE_ARTWORK_RGBA, 0),
            (GAUGE_SHELF_THUMBNAILS, 0),
        ]
    );
    assert_eq!(GAUGE_ARTWORK_RGBA, "artwork_rgba");
    assert_eq!(GAUGE_SHELF_THUMBNAILS, "shelf_thumbnails");
}
