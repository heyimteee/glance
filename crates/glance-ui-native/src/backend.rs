//! Backend seam for the native UI runtime.

use std::fmt;

use glance_core::ui::{
    InvariantViolation, LiveBindingKey, LiveValue, NodeKey, PatchList, UiActionEvent, UiTree,
};
use glance_design::geometry::{Point, Rect};
use glance_design::motion::CaSpringParams;
use glance_design::shape::NotchShapeDims;
use glance_design::tokens::{ColorRole, Rgba, ThemeMode, TokenTable};

/// Error returned by a native backend while applying patches or live updates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendError {
    message: String,
}

impl BackendError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BackendError {}

/// Native renderer handle table contract.
pub trait UiBackend {
    fn apply(&mut self, patches: &PatchList) -> Result<(), BackendError>;
    fn apply_live(
        &mut self,
        binding: &LiveBindingKey,
        value: &LiveValue,
    ) -> Result<bool, BackendError>;
    fn handle_count(&self) -> usize;
    fn live_handle_count(&self) -> usize;
    fn verify_handles(&self, tree: &UiTree) -> Vec<InvariantViolation>;
    /// Drains typed user-action events emitted by native controls since the last call.
    fn drain_actions(&mut self) -> Vec<UiActionEvent> {
        Vec::new()
    }
    fn teardown(&mut self);
}

/// Pure boundary points for a notch silhouette in layer-local coordinates.
///
/// The sampled outline follows the exact analytic formula used by
/// [`glance_design::shape::Shape::NotchSilhouette`]: a centred core at the top, concave quarter
/// ellipse shoulders flaring to the full width, straight sides and rounded bottom corners.
pub fn notch_cgpath_points(bounds: Rect, dims: NotchShapeDims) -> Vec<Point> {
    if !bounds.is_finite_non_negative()
        || !dims.core_width.is_finite()
        || !dims.height.is_finite()
        || !dims.top_corner_radius.is_finite()
        || !dims.bottom_corner_radius.is_finite()
    {
        return Vec::new();
    }
    const ARC_STEPS: usize = 16;
    let width = bounds.width;
    let height = bounds.height;
    let top_radius = dims.top_corner_radius.max(0.0).min(height);
    let bottom_radius = dims
        .bottom_corner_radius
        .max(0.0)
        .min(width * 0.5)
        .min(height);
    let core_half = dims.core_width.clamp(0.0, width) * 0.5;
    let outer_half = width * 0.5;
    let shoulder_span = (outer_half - core_half).max(0.0);

    let mut points = Vec::with_capacity(2 + ARC_STEPS * 4 + 4);
    // Top edge of the centred core.
    points.push(Point::new(bounds.x + core_half, bounds.y));
    points.push(Point::new(bounds.x + width - core_half, bounds.y));

    // Right concave shoulder: (x, y) = (right - span * sqrt(1 - t^2), top + t * top_radius).
    for step in 1..=ARC_STEPS {
        let t = step as f32 / ARC_STEPS as f32;
        let curve = (1.0 - t * t).max(0.0).sqrt();
        points.push(Point::new(
            bounds.x + width - shoulder_span * curve,
            bounds.y + t * top_radius,
        ));
    }

    // Right side down to the bottom rounded corner.
    let bottom_center_y = bounds.y + height - bottom_radius;
    if bottom_radius > 0.0 {
        let right_center_x = bounds.x + width - bottom_radius;
        points.push(Point::new(right_center_x + bottom_radius, bottom_center_y));
        for step in 1..=ARC_STEPS {
            let theta = (step as f32 / ARC_STEPS as f32) * std::f32::consts::FRAC_PI_2;
            points.push(Point::new(
                right_center_x + bottom_radius * theta.cos(),
                bottom_center_y + bottom_radius * theta.sin(),
            ));
        }
        let left_center_x = bounds.x + bottom_radius;
        for step in 0..=ARC_STEPS {
            let theta = std::f32::consts::FRAC_PI_2
                + (step as f32 / ARC_STEPS as f32) * std::f32::consts::FRAC_PI_2;
            points.push(Point::new(
                left_center_x + bottom_radius * theta.cos(),
                bottom_center_y + bottom_radius * theta.sin(),
            ));
        }
    } else {
        points.push(Point::new(bounds.x + width, bounds.y + height));
        points.push(Point::new(bounds.x, bounds.y + height));
    }

    // Left concave shoulder back up to the core's top-left corner.
    for step in 0..ARC_STEPS {
        let t = 1.0 - step as f32 / ARC_STEPS as f32;
        let curve = (1.0 - t * t).max(0.0).sqrt();
        points.push(Point::new(
            bounds.x + shoulder_span * curve,
            bounds.y + t * top_radius,
        ));
    }
    points
}

/// Pure sanitised Core Animation spring values `[mass, stiffness, damping, initial_velocity]`.
pub fn ca_spring_values(ca: &CaSpringParams) -> [f64; 4] {
    let mass = if ca.mass.is_finite() && ca.mass > 0.0 {
        ca.mass
    } else {
        1.0
    };
    let stiffness = if ca.stiffness.is_finite() && ca.stiffness > 0.0 {
        ca.stiffness
    } else {
        1.0
    };
    let damping = if ca.damping.is_finite() && ca.damping >= 0.0 {
        ca.damping
    } else {
        0.0
    };
    let initial_velocity = if ca.initial_velocity.is_finite() {
        ca.initial_velocity
    } else {
        0.0
    };
    [mass, stiffness, damping, initial_velocity]
}

/// Pure sRGB conversion for a token color, clamped to valid component ranges.
pub fn color_components(rgba: Rgba) -> [f64; 4] {
    let alpha = if rgba.a.is_finite() {
        f64::from(rgba.a).clamp(0.0, 1.0)
    } else {
        0.0
    };
    [
        f64::from(rgba.r) / 255.0,
        f64::from(rgba.g) / 255.0,
        f64::from(rgba.b) / 255.0,
        alpha,
    ]
}

/// Pure token-role color conversion.
pub fn token_color_components(mode: ThemeMode, role: ColorRole) -> [f64; 4] {
    color_components(TokenTable::for_mode(mode).rgba(role))
}

/// Resolves an AppKit effective-appearance name (for example `NSAppearanceNameDarkAqua`) to the
/// matching token mode. System dark appearances include `Dark`; everything else uses light.
pub fn theme_from_appearance_name(name: &str) -> ThemeMode {
    if name.contains("Dark") {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    }
}

/// Shared handle-table verification: a backend must hold exactly the tree's keyed handles.
pub(crate) fn handle_violations(
    expected: &[NodeKey],
    actual: &[NodeKey],
) -> Vec<InvariantViolation> {
    let mut expected_sorted = expected.to_vec();
    expected_sorted.sort();
    let mut actual_sorted = actual.to_vec();
    actual_sorted.sort();
    if expected_sorted == actual_sorted {
        Vec::new()
    } else {
        vec![InvariantViolation::FocusOrderMismatch {
            expected: expected_sorted,
            actual: actual_sorted,
        }]
    }
}
