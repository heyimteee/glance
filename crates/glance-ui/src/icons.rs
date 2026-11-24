//! Compile-time static SVG vector paths rendered by Rune's built-in monochrome
//! atlas rasterizer (zero `resvg` dependency, single instanced Metal draw call).

use rune::Icon;

/// Left concave top shoulder fillet joining the screen top edge (`y = 0`) down
/// tangentially into the left vertical edge of the notch core.
///
/// In a `24×24` viewBox, the filled region sits in the upper-right between `(0, 0)`,
/// `(24, 0)`, and `(24, 24)` bounded by the quadratic Bézier `Q 24 0 24 24`, matching
/// macOS hardware notch curvature.
pub static NOTCH_SHOULDER_LEFT: Icon = Icon {
    name: "glance.notch.shoulder.left",
    view: 24.0,
    body: r#"<path d="M0 0L24 0L24 24Q24 0 0 0Z"/>"#,
};

/// Right concave top shoulder fillet joining the right vertical edge of the notch
/// core smoothly out to the screen top edge (`y = 0`).
pub static NOTCH_SHOULDER_RIGHT: Icon = Icon {
    name: "glance.notch.shoulder.right",
    view: 24.0,
    body: r#"<path d="M0 0L24 0Q0 0 0 24Z"/>"#,
};

/// Minimal calendar glyph for Calendar & Reminders empty/opt-in states.
pub static CALENDAR_ICON: Icon = Icon {
    name: "glance.calendar",
    view: 16.0,
    body: r#"<rect x="2" y="3.2" width="12" height="10.8" rx="2.2" fill="none" stroke="currentColor" stroke-width="1.35"/><line x1="2.5" y1="6.8" x2="13.5" y2="6.8" stroke="currentColor" stroke-width="1.2"/><line x1="5.2" y1="1.8" x2="5.2" y2="4.4" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><line x1="10.8" y1="1.8" x2="10.8" y2="4.4" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

/// Crisp checkmark glyph rendered inside completed reminder checkboxes.
pub static CHECK_ICON: Icon = Icon {
    name: "glance.check",
    view: 12.0,
    body: r#"<polyline points="2.3,6.3 4.9,8.9 9.7,3.3" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Minimal privacy lock glyph shown when macOS EventKit access is denied.
pub static LOCK_ICON: Icon = Icon {
    name: "glance.lock",
    view: 16.0,
    body: r#"<rect x="3.2" y="7.2" width="9.6" height="6.8" rx="1.8" fill="none" stroke="currentColor" stroke-width="1.35"/><path d="M5.4 7.2V5.3a2.6 2.6 0 0 1 5.2 0v1.9" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

/// Minimal music note glyph shown when no album artwork or active track is available.
pub static MUSIC_NOTE_ICON: Icon = Icon {
    name: "glance.music.note",
    view: 16.0,
    body: r#"<path d="M6.4 11.6V4.1l6.2-1.4v7.3" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/><circle cx="4.8" cy="11.8" r="1.7" fill="currentColor"/><circle cx="11.0" cy="10.2" r="1.7" fill="currentColor"/>"#,
};

/// Crisp play triangle glyph for expanded music transport controls.
pub static PLAY_ICON: Icon = Icon {
    name: "glance.music.play",
    view: 16.0,
    body: r#"<path d="M4.6 3.1c0-.7.76-1.14 1.37-.79l7.75 4.46c.61.35.61 1.23 0 1.58l-7.75 4.46c-.61.35-1.37-.09-1.37-.79V3.1Z" fill="currentColor"/>"#,
};

/// Crisp dual-bar pause glyph for expanded music transport controls.
pub static PAUSE_ICON: Icon = Icon {
    name: "glance.music.pause",
    view: 16.0,
    body: r#"<rect x="4.0" y="2.8" width="2.8" height="10.4" rx="1.1" fill="currentColor"/><rect x="9.2" y="2.8" width="2.8" height="10.4" rx="1.1" fill="currentColor"/>"#,
};

/// Previous-track skip glyph.
pub static PREV_TRACK_ICON: Icon = Icon {
    name: "glance.music.prev",
    view: 16.0,
    body: r#"<rect x="2.8" y="3.3" width="1.8" height="9.4" rx="0.9" fill="currentColor"/><path d="M12.6 3.6c0-.66-.72-1.07-1.29-.73L5.6 6.27c-.56.33-.56 1.13 0 1.46l5.71 3.4c.57.34 1.29-.07 1.29-.73V3.6Z" fill="currentColor"/>"#,
};

/// Next-track skip glyph.
pub static NEXT_TRACK_ICON: Icon = Icon {
    name: "glance.music.next",
    view: 16.0,
    body: r#"<path d="M3.4 3.6c0-.66.72-1.07 1.29-.73l5.71 3.4c.56.33.56 1.13 0 1.46l-5.71 3.4c-.57.34-1.29-.07-1.29-.73V3.6Z" fill="currentColor"/><rect x="11.4" y="3.3" width="1.8" height="9.4" rx="0.9" fill="currentColor"/>"#,
};

/// Shuffle glyph for music playback controls.
pub static SHUFFLE_ICON: Icon = Icon {
    name: "glance.music.shuffle",
    view: 16.0,
    body: r#"<path d="M2.4 4.8h2.2c1.1 0 1.9.6 2.7 1.7l1.8 2.6c.8 1.1 1.6 1.7 2.7 1.7h1.6" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><path d="M2.4 10.8h2.2c1.1 0 1.9-.6 2.7-1.7l1.8-2.6c.8-1.1 1.6-1.7 2.7-1.7h1.6" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><polyline points="11.4,3.1 13.4,4.8 11.4,6.5" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/><polyline points="11.4,9.1 13.4,10.8 11.4,12.5" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Repeat-all / repeat-off loop glyph.
pub static REPEAT_ICON: Icon = Icon {
    name: "glance.music.repeat",
    view: 16.0,
    body: r#"<path d="M12.6 4.8H5.3a2.7 2.7 0 0 0-2.7 2.7v.3" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><polyline points="10.8,3.1 12.8,4.8 10.8,6.5" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/><path d="M3.4 11.2h7.3a2.7 2.7 0 0 0 2.7-2.7v-.3" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><polyline points="5.2,9.5 3.2,11.2 5.2,12.9" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Repeat-one loop glyph with a crisp center indicator dot.
pub static REPEAT_ONE_ICON: Icon = Icon {
    name: "glance.music.repeat.one",
    view: 16.0,
    body: r#"<path d="M12.6 4.8H5.3a2.7 2.7 0 0 0-2.7 2.7v.3" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><polyline points="10.8,3.1 12.8,4.8 10.8,6.5" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/><path d="M3.4 11.2h7.3a2.7 2.7 0 0 0 2.7-2.7v-.3" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><polyline points="5.2,9.5 3.2,11.2 5.2,12.9" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/><circle cx="8.0" cy="8.0" r="1.45" fill="currentColor"/>"#,
};

/// Crisp charging lightning bolt glyph for battery indicators (SF Symbols proportions).
pub static BOLT_ICON: Icon = Icon {
    name: "glance.battery.bolt",
    view: 16.0,
    body: r#"<path d="M9.4 1.5L3.6 9.1H8.0L6.6 14.5L12.4 6.9H8.0L9.4 1.5Z"/>"#,
};

/// Minimal AC power plug glyph shown when connected to AC power without actively charging
/// (e.g., 100% charged or macOS Optimized Battery Charging on hold).
pub static PLUG_ICON: Icon = Icon {
    name: "glance.battery.plug",
    view: 16.0,
    body: r#"<line x1="5.6" y1="1.8" x2="5.6" y2="5.4" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/><line x1="10.4" y1="1.8" x2="10.4" y2="5.4" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/><path d="M3.6 5.2H12.4V8.1Q12.4 12.1 8.0 12.1Q3.6 12.1 3.6 8.1Z"/><line x1="8.0" y1="11.8" x2="8.0" y2="14.4" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/>"#,
};

/// Concentric AirDrop broadcast arcs (extension seam icon for Ticket #8).
pub static AIRDROP_ICON: Icon = Icon {
    name: "glance.airdrop",
    view: 20.0,
    body: r#"<circle cx="10" cy="11.2" r="1.45"/><path d="M7.1 13.7A3.9 3.9 0 1 1 12.9 13.7" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round"/><path d="M4.6 15.6A6.8 6.8 0 1 1 15.4 15.6" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round"/>"#,
};

/// Drop-into-tray arrow icon for empty and active drop-hover File Shelf states.
pub static SHELF_DROP_ICON: Icon = Icon {
    name: "glance.shelf.drop",
    view: 20.0,
    body: r#"<path d="M3.2 12.2v2.4a2 2 0 0 0 2 2h9.6a2 2 0 0 0 2-2v-2.4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/><line x1="10" y1="3.4" x2="10" y2="12.2" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><polyline points="6.8,9.1 10,12.4 13.2,9.1" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Classic folded-corner generic file glyph.
pub static FILE_GENERIC_ICON: Icon = Icon {
    name: "glance.file.generic",
    view: 20.0,
    body: r#"<path d="M5.2 2.8h6.2l3.4 3.4v10a1.4 1.4 0 0 1-1.4 1.4H5.2a1.4 1.4 0 0 1-1.4-1.4V4.2a1.4 1.4 0 0 1 1.4-1.4Z" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/><polyline points="11.4,2.8 11.4,6.2 14.8,6.2" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>"#,
};

/// Clean macOS folder outline glyph.
pub static FILE_FOLDER_ICON: Icon = Icon {
    name: "glance.file.folder",
    view: 20.0,
    body: r#"<path d="M2.8 5.2a1.4 1.4 0 0 1 1.4-1.4h3.7l1.5 1.7h6.4a1.4 1.4 0 0 1 1.4 1.4v7.9a1.4 1.4 0 0 1-1.4 1.4H4.2a1.4 1.4 0 0 1-1.4-1.4V5.2Z" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/>"#,
};

/// Framed image / photograph glyph.
pub static FILE_IMAGE_ICON: Icon = Icon {
    name: "glance.file.image",
    view: 20.0,
    body: r#"<rect x="2.8" y="3.8" width="14.4" height="12.4" rx="2.1" fill="none" stroke="currentColor" stroke-width="1.4"/><circle cx="7.1" cy="7.9" r="1.25"/><path d="M4.2 14.6l3.7-3.6 2.5 2.4 2.2-2.1 3.2 3.3" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Document with horizontal text lines glyph.
pub static FILE_DOC_ICON: Icon = Icon {
    name: "glance.file.doc",
    view: 20.0,
    body: r#"<path d="M5.2 2.8h6.2l3.4 3.4v10a1.4 1.4 0 0 1-1.4 1.4H5.2a1.4 1.4 0 0 1-1.4-1.4V4.2a1.4 1.4 0 0 1 1.4-1.4Z" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/><line x1="6.8" y1="9.2" x2="12.4" y2="9.2" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/><line x1="6.8" y1="12.0" x2="12.4" y2="12.0" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/><line x1="6.8" y1="14.6" x2="10.2" y2="14.6" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#,
};

/// Source code angle-brackets glyph.
pub static FILE_CODE_ICON: Icon = Icon {
    name: "glance.file.code",
    view: 20.0,
    body: r#"<polyline points="6.8,6.6 3.2,10 6.8,13.4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/><polyline points="13.2,6.6 16.8,10 13.2,13.4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/><line x1="11.2" y1="5.2" x2="8.8" y2="14.8" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};

/// Audio file eighth-note glyph.
pub static FILE_AUDIO_ICON: Icon = Icon {
    name: "glance.file.audio",
    view: 20.0,
    body: r#"<path d="M8.4 14.2V5.4l7.2-1.4v8.6" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/><circle cx="6.6" cy="14.4" r="1.9" fill="none" stroke="currentColor" stroke-width="1.4"/><circle cx="13.8" cy="12.8" r="1.9" fill="none" stroke="currentColor" stroke-width="1.4"/>"#,
};

/// Video file play-frame glyph.
pub static FILE_VIDEO_ICON: Icon = Icon {
    name: "glance.file.video",
    view: 20.0,
    body: r#"<rect x="2.8" y="4.2" width="14.4" height="11.6" rx="2.1" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M8.6 7.5L13.1 10L8.6 12.5Z"/>"#,
};

/// Archive / compressed bundle box glyph.
pub static FILE_ARCHIVE_ICON: Icon = Icon {
    name: "glance.file.archive",
    view: 20.0,
    body: r#"<rect x="3.2" y="3.8" width="13.6" height="3.2" rx="1.1" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M4.6 7.0v7.8a1.4 1.4 0 0 0 1.4 1.4h8a1.4 1.4 0 0 0 1.4-1.4V7.0" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/><line x1="8.2" y1="10.4" x2="11.8" y2="10.4" stroke="currentColor" stroke-width="1.45" stroke-linecap="round"/>"#,
};

/// Subtle left chevron for Shelf pagination.
pub static CHEVRON_LEFT_ICON: Icon = Icon {
    name: "glance.chevron.left",
    view: 12.0,
    body: r#"<polyline points="7.6,2.6 4.2,6.0 7.6,9.4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Subtle right chevron for Shelf pagination.
pub static CHEVRON_RIGHT_ICON: Icon = Icon {
    name: "glance.chevron.right",
    view: 12.0,
    body: r#"<polyline points="4.4,2.6 7.8,6.0 4.4,9.4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Minimal macOS share box-and-up-arrow glyph for Quick Share triggers.
pub static SHARE_ICON: Icon = Icon {
    name: "glance.share",
    view: 16.0,
    body: r#"<path d="M4.2 7.4v5.0a1.4 1.4 0 0 0 1.4 1.4h4.8a1.4 1.4 0 0 0 1.4-1.4v-5.0" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/><line x1="8.0" y1="9.6" x2="8.0" y2="2.4" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><polyline points="5.4,4.8 8.0,2.2 10.6,4.8" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
