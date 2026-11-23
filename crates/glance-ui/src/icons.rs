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
