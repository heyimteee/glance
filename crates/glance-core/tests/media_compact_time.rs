//! Compact pill time-row geometry: one right-aligned run, not two independent boxes.
//!
//! These are pure tests. They pin the reading the expanded card shows (`33:34 / 1:00:09`):
//! elapsed, a slash and the duration adjacent on one baseline, the whole run ending 12 pt
//! before the centred camera housing. The old layout right-aligned each value in its own
//! full-width box, which put the slash against the elapsed value and left the duration
//! floating at the far right (#154).

use glance_core::media_time::{
    COMPACT_TIME_MIN_FONT_SIZE, COMPACT_TIME_ROW_GAP, COMPACT_TIME_SLASH_WIDTH,
    UNKNOWN_MEDIA_TIME_TEXT, compact_time_line_height, compact_time_row_layout,
    media_time_text_width,
};

/// Reference 14-inch left wing: 88 pt of content, an 11.5 pt spectrum column and the 1 pt
/// minimum spacer before the time cluster.
const AVAILABLE: f32 = 75.5;
const RIGHT: f32 = 240.0;
const TOP: f32 = 13.0;
const HEIGHT: f32 = 12.0;

fn assert_box_fits(text: &str, font_size: f32, width: f32) {
    assert!(
        media_time_text_width(text, font_size) <= width + 0.01,
        "{text:?} at {font_size} pt needs {} pt but its box is {width} pt",
        media_time_text_width(text, font_size)
    );
}

// REG-T154-1: see docs/regressions.md
#[test]
fn compact_time_row_reads_elapsed_slash_duration_as_one_adjacent_run() {
    let row = compact_time_row_layout(RIGHT, TOP, HEIGHT, "0:28", Some("4:09"), 249.0, AVAILABLE);
    let elapsed = row.elapsed;
    let slash = row.slash.expect("a known duration has a slash");
    let duration = row.duration.expect("a known duration has a duration box");

    // The run ends at the wing's inset; the duration is the last piece, not a padded box.
    assert!((duration.x + duration.width - RIGHT).abs() <= 0.01);
    assert!((row.cluster.x + row.cluster.width - RIGHT).abs() <= 0.01);
    assert!((duration.width - media_time_text_width("4:09", row.font_size)).abs() <= 0.01);

    // Elapsed's right edge, the slash and the duration are adjacent at the shared 2 pt gap.
    assert!((elapsed.x + elapsed.width + COMPACT_TIME_ROW_GAP - slash.x).abs() <= 0.01);
    assert!((slash.width - COMPACT_TIME_SLASH_WIDTH).abs() <= 0.01);
    assert!((slash.x + slash.width + COMPACT_TIME_ROW_GAP - duration.x).abs() <= 0.01);
    assert!(
        elapsed.x + elapsed.width < slash.x && slash.x + slash.width < duration.x,
        "the slash must sit between the two values: elapsed {elapsed:?}, slash {slash:?}, \
         duration {duration:?}"
    );

    // One baseline: all three pieces share the render line height, centred in the box Rune
    // reported (the box only locates a centre; it never sets the line height, #154-2).
    let line_height = compact_time_line_height(row.font_size);
    let expected_top = TOP + (HEIGHT - line_height) * 0.5;
    assert_eq!(
        [elapsed.y, slash.y, duration.y],
        [expected_top; 3],
        "elapsed, slash and duration share one baseline"
    );
    assert_eq!(
        [elapsed.height, slash.height, duration.height],
        [line_height; 3]
    );
    assert_eq!(
        [row.cluster.y, row.cluster.height],
        [expected_top, line_height]
    );

    // A short track keeps the 9 pt clock and its reserved label box.
    assert_eq!(row.font_size, 9.0);
    assert_box_fits("0:28", row.font_size, elapsed.width);
    assert_box_fits("4:09", row.font_size, duration.width);
}

// REG-T154-1: see docs/regressions.md
#[test]
fn compact_time_row_keeps_h_mm_ss_adjacent_and_inside_the_wing() {
    let row = compact_time_row_layout(
        RIGHT,
        TOP,
        HEIGHT,
        "33:34",
        Some("1:00:09"),
        3_609.0,
        AVAILABLE,
    );
    let duration = row.duration.expect("duration box");
    let slash = row.slash.expect("slash box");

    assert!(
        (COMPACT_TIME_MIN_FONT_SIZE..9.0).contains(&row.font_size),
        "an hour-long track shrinks below 9 pt, got {}",
        row.font_size
    );
    assert!(
        row.cluster.width <= AVAILABLE + 0.01,
        "the adjacent run must fit the reference wing: {} > {AVAILABLE}",
        row.cluster.width
    );
    assert_box_fits("33:34", row.font_size, row.elapsed.width);
    assert_box_fits("1:00:09", row.font_size, duration.width);
    assert!((duration.x + duration.width - RIGHT).abs() <= 0.01);
    assert!((row.elapsed.x + row.elapsed.width + COMPACT_TIME_ROW_GAP - slash.x).abs() <= 0.01);
    assert!((slash.x + slash.width + COMPACT_TIME_ROW_GAP - duration.x).abs() <= 0.01);

    // A ten-hour format still fits without clipping at the 7 pt floor.
    let wide = compact_time_row_layout(
        RIGHT,
        TOP,
        HEIGHT,
        "10:00:00",
        Some("10:00:00"),
        36_000.0,
        AVAILABLE,
    );
    assert!(
        wide.font_size >= COMPACT_TIME_MIN_FONT_SIZE,
        "the floor is 7 pt, got {}",
        wide.font_size
    );
    assert_box_fits(
        "10:00:00",
        wide.font_size,
        wide.duration.expect("duration box").width,
    );
    assert_box_fits("10:00:00", wide.font_size, wide.elapsed.width);
}

// REG-T154-1: see docs/regressions.md
#[test]
fn compact_time_row_omits_the_slash_when_the_duration_is_unknown() {
    let row = compact_time_row_layout(
        RIGHT,
        TOP,
        HEIGHT,
        UNKNOWN_MEDIA_TIME_TEXT,
        None,
        0.0,
        AVAILABLE,
    );
    assert!(row.slash.is_none(), "no duration means no slash");
    assert!(row.duration.is_none(), "no duration means no duration box");
    assert_eq!(row.font_size, 9.0);
    assert!((row.elapsed.x + row.elapsed.width - RIGHT).abs() <= 0.01);
    assert!((row.cluster.x + row.cluster.width - RIGHT).abs() <= 0.01);
    assert_box_fits(UNKNOWN_MEDIA_TIME_TEXT, row.font_size, row.elapsed.width);

    // An unknown elapsed value beside a known duration keeps the slash and the run intact.
    let unknown_elapsed = compact_time_row_layout(
        RIGHT,
        TOP,
        HEIGHT,
        UNKNOWN_MEDIA_TIME_TEXT,
        Some("4:09"),
        249.0,
        AVAILABLE,
    );
    assert!(unknown_elapsed.slash.is_some());
    assert_box_fits(
        UNKNOWN_MEDIA_TIME_TEXT,
        unknown_elapsed.font_size,
        unknown_elapsed.elapsed.width,
    );
    assert!(
        unknown_elapsed.slash.expect("slash").x
            > unknown_elapsed.elapsed.x + unknown_elapsed.elapsed.width
    );
}

// REG-T154-2: see docs/regressions.md
#[test]
fn compact_time_row_uses_one_render_line_height_for_elapsed_slash_and_duration() {
    // The native glyph images are rendered at 1.4x the font size (12.6 pt at 9 pt). When the
    // row keeps Rune's transient 12 pt box instead, `CALayer.contentsGravity = resize` squashes
    // the elapsed glyphs and lifts them above the live slash/duration layers (#154-2).
    let cases: [(&str, Option<&str>, f64); 4] = [
        ("0:09", Some("3:42"), 222.0),
        ("00:01", Some("24:31"), 1_471.0),
        ("1:02:03", Some("2:34:56"), 9_296.0),
        (UNKNOWN_MEDIA_TIME_TEXT, None, 0.0),
    ];
    for (elapsed_text, duration_text, duration_secs) in cases {
        let row = compact_time_row_layout(
            RIGHT,
            TOP,
            HEIGHT,
            elapsed_text,
            duration_text,
            duration_secs,
            AVAILABLE,
        );
        let line_height = compact_time_line_height(row.font_size);
        assert_eq!(
            row.elapsed.height, line_height,
            "{elapsed_text:?}/{duration_text:?} must use the 1.4x render line height"
        );
        if let Some(slash) = row.slash {
            assert_eq!(slash.height, line_height, "slash line height");
            assert_eq!(slash.y, row.elapsed.y, "slash baseline");
        }
        if let Some(duration) = row.duration {
            assert_eq!(duration.height, line_height, "duration line height");
            assert_eq!(duration.y, row.elapsed.y, "duration baseline");
        }
        assert_eq!(row.cluster.height, line_height, "cluster line height");
    }
}

// REG-T154-2: see docs/regressions.md
#[test]
fn compact_time_row_centres_on_the_requested_box_not_its_transient_height() {
    // Rune reports the time cluster box while the track changes. Its `y`/`height` are not
    // authoritative: the row must sit on the box's vertical centre at the render line height.
    for (top, height) in [(13.06_f32, 11.88_f32), (400.0, 2.0), (-20.0, 40.0)] {
        let row =
            compact_time_row_layout(RIGHT, top, height, "0:09", Some("3:42"), 222.0, AVAILABLE);
        let line_height = compact_time_line_height(row.font_size);
        let centre = top + height * 0.5;
        assert!(
            (row.elapsed.y + row.elapsed.height * 0.5 - centre).abs() <= 0.01,
            "row centre {} must equal box centre {centre}",
            row.elapsed.y + row.elapsed.height * 0.5
        );
        assert_eq!(row.elapsed.height, line_height);
    }
}

// REG-T154-3: see docs/regressions.md
#[test]
fn compact_time_row_stays_on_one_baseline_across_every_track_change() {
    // A track change moves the duration format, the font size and the elapsed box width. The
    // three pieces must still share a baseline and a line height so no glyph layer freezes at
    // the previous track's frame (#154-3).
    let cases: [(&str, Option<&str>, f64); 5] = [
        ("0:05", Some("3:57"), 237.0),
        ("0:00", Some("0:09"), 9.0),
        ("0:01", Some("24:31"), 1_471.0),
        ("1:02:03", Some("2:34:56"), 9_296.0),
        (UNKNOWN_MEDIA_TIME_TEXT, Some("1:00:09"), 3_609.0),
    ];
    for (elapsed_text, duration_text, duration_secs) in cases {
        let row = compact_time_row_layout(
            RIGHT,
            TOP,
            HEIGHT,
            elapsed_text,
            duration_text,
            duration_secs,
            AVAILABLE,
        );
        let line = row.elapsed.y + row.elapsed.height * 0.5;
        let slash = row.slash.expect("a known duration has a slash");
        let duration = row.duration.expect("a known duration has a duration box");
        assert!((slash.y + slash.height * 0.5 - line).abs() <= 0.01);
        assert!((duration.y + duration.height * 0.5 - line).abs() <= 0.01);
        assert_eq!(slash.height, row.elapsed.height);
        assert_eq!(duration.height, row.elapsed.height);
    }
}

// REG-T154-1: see docs/regressions.md
#[test]
fn compact_time_row_hits_the_seven_point_floor_before_it_would_clip() {
    // A narrower wing than the reference still never goes below the floor; the boxes keep
    // the full text width so a glyph is never cut, even if the run must give up the spacer.
    let row = compact_time_row_layout(
        RIGHT,
        TOP,
        HEIGHT,
        "10:00:00",
        Some("10:00:00"),
        36_000.0,
        68.0,
    );
    assert_eq!(row.font_size, COMPACT_TIME_MIN_FONT_SIZE);
    assert_box_fits(
        "10:00:00",
        row.font_size,
        row.duration.expect("duration box").width,
    );
    assert_box_fits("10:00:00", row.font_size, row.elapsed.width);
    assert!(
        row.slash.expect("slash box").width >= 1.0,
        "the separator keeps a real box"
    );
}
