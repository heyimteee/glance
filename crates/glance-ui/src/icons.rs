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
