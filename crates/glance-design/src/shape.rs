//! Exact pure geometric shapes including the concave notch silhouette.

use crate::geometry::{Point, Rect};

/// Dimensions of the notch silhouette: narrow core flaring to full width with
/// concave top shoulders and rounded bottom corners.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NotchShapeDims {
    pub core_width: f32,
    pub height: f32,
    pub top_corner_radius: f32,
    pub bottom_corner_radius: f32,
}

/// Shape kinds drawable by either native backend.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Rect,
    RoundedRect { radius: f32 },
    NotchSilhouette(NotchShapeDims),
}

impl Shape {
    /// Exact containment test in the shape's local rectangle.
    pub fn contains(&self, bounds: Rect, point: Point) -> bool {
        if !bounds.is_finite_non_negative() || !point.x.is_finite() || !point.y.is_finite() {
            return false;
        }
        if !bounds.contains(point) {
            return false;
        }
        match *self {
            Shape::Rect => true,
            Shape::RoundedRect { radius } => {
                let r = radius
                    .max(0.0)
                    .min(bounds.width * 0.5)
                    .min(bounds.height * 0.5);
                rounded_rect_contains(bounds, r, point)
            }
            Shape::NotchSilhouette(dims) => notch_contains(bounds, dims, point),
        }
    }
}

fn rounded_rect_contains(bounds: Rect, radius: f32, point: Point) -> bool {
    let px = point.x - bounds.x;
    let py = point.y - bounds.y;
    let w = bounds.width;
    let h = bounds.height;
    if radius <= 0.0 {
        return true;
    }
    let in_left = px < radius;
    let in_right = px > w - radius;
    let in_top = py < radius;
    let in_bottom = py > h - radius;
    let center = match (in_left || in_right, in_top || in_bottom) {
        (true, true) => {
            let cx = if in_left { radius } else { w - radius };
            let cy = if in_top { radius } else { h - radius };
            Some((cx, cy))
        }
        _ => None,
    };
    match center {
        Some((cx, cy)) => {
            let dx = px - cx;
            let dy = py - cy;
            dx * dx + dy * dy <= radius * radius
        }
        None => true,
    }
}

fn notch_contains(bounds: Rect, dims: NotchShapeDims, point: Point) -> bool {
    let px = point.x - bounds.x;
    let py = point.y - bounds.y;
    let w = bounds.width;
    let h = bounds.height;

    // Top concave shoulders: near the top edge only the centered core is hit, widening
    // smoothly to the outer width over the shoulder radius.
    let top_r = dims.top_corner_radius.max(0.0).min(h);
    if py < top_r && top_r > 0.0 {
        let core_half = dims.core_width.clamp(0.0, w) * 0.5;
        let outer_half = w * 0.5;
        let t = (py / top_r).clamp(0.0, 1.0);
        let curve = 1.0 - (1.0 - t * t).max(0.0).sqrt();
        let allowed_half = core_half + (outer_half - core_half) * curve;
        if (px - outer_half).abs() > allowed_half {
            return false;
        }
    }

    // Rounded bottom corners.
    let bottom_r = dims.bottom_corner_radius.max(0.0).min(w * 0.5).min(h);
    if bottom_r > 0.0 && py > h - bottom_r {
        let left = px < bottom_r;
        let right = px > w - bottom_r;
        if left || right {
            let cx = if left { bottom_r } else { w - bottom_r };
            let cy = h - bottom_r;
            let dx = px - cx;
            let dy = py - cy;
            if dx * dx + dy * dy > bottom_r * bottom_r {
                return false;
            }
        }
    }
    true
}
