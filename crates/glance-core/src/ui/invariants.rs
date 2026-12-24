//! Pure structural invariants checked after every build, revision, switch and resize.

use std::collections::HashSet;
use std::fmt;

use glance_design::geometry::{Point, Rect};
use glance_design::motion::{MotionContext, MotionKind, REDUCED_MOTION_FEEDBACK_SECS};
use glance_design::shape::Shape;
use glance_design::tokens::{ColorRole, ThemeMode, TokenTable};

use crate::platform::SettingsTab;
use crate::settings_geometry::GeometryViolationKind;
use crate::settings_registry::{SettingId, try_descriptor};
use crate::ui::layout::{LaidOutNode, UiTree};
use crate::ui::settings_completeness::{SETTINGS_WINDOW_ROOT_KEY, check_settings_completeness};
use crate::ui::view::{NodeKey, Role, ViewKind};

/// One structural invariant failure with enough context to identify the node and rule.
#[derive(Clone, Debug, PartialEq)]
pub enum InvariantViolation {
    /// Node key is empty.
    EmptyKey(NodeKey),
    /// Two nodes share the same key.
    DuplicateKey(NodeKey),
    /// An interactive/text/image node lost its accessibility label.
    EmptyAccessibilityLabel(NodeKey),
    /// Focus order diverged from declaration order or contains duplicates.
    FocusOrderMismatch {
        expected: Vec<NodeKey>,
        actual: Vec<NodeKey>,
    },
    /// A rect component is NaN or infinite.
    NonFiniteRect { key: NodeKey, rect: Rect },
    /// A rect has negative width or height.
    NegativeRect { key: NodeKey, rect: Rect },
    /// A visible non-spacer node has zero or negative height.
    ZeroHeight { key: NodeKey, rect: Rect },
    /// A non-scroll node escapes its parent's bounds.
    RectOutsideParent { key: NodeKey, parent: NodeKey },
    /// An interactive node's centre fails to hit itself or a descendant.
    InteractiveCenterMiss { key: NodeKey, point: Point },
    /// A concave notch shoulder point hit the shell subtree instead of clicking through.
    ConcaveShoulderHit { key: NodeKey, point: Point },
    /// A LiveBinding key is empty.
    EmptyLiveBinding(NodeKey),
    /// A LiveBinding node has children (only value-bearing leaves may be live).
    LiveLeafWithChildren { key: NodeKey, children: usize },
    /// A live value contains NaN or infinity.
    InvalidLiveValue(NodeKey),
    /// A motion kind resolved to invalid spring parameters or ignored Reduce Motion.
    InvalidAnimation { key: NodeKey, motion: MotionKind },
    /// The token table's required contrast pairs failed.
    InvalidTokenContrast { mode: ThemeMode, detail: String },
    /// A style referenced an invalid token role.
    InvalidColorRole { key: NodeKey, role: ColorRole },
    /// A Settings registry setting expected on the page is absent.
    MissingSetting(SettingId),
    /// A Settings registry setting appears more than once.
    DuplicateSetting { id: SettingId, count: usize },
    /// A setting node's key does not match its registry descriptor id.
    SettingKeyMismatch {
        id: SettingId,
        expected: String,
        actual: String,
    },
    /// A setting node's label does not match its registry descriptor label.
    SettingLabelMismatch {
        id: SettingId,
        expected: String,
        actual: String,
    },
    /// The Settings Page Completeness rule failed for the mounted Settings window tree.
    SettingsCompleteness {
        tab: SettingsTab,
        row: Option<String>,
        kind: GeometryViolationKind,
        detail: String,
    },
}

impl InvariantViolation {
    /// Stable short rule name for logs.
    pub const fn rule(&self) -> &'static str {
        match self {
            Self::EmptyKey(_) | Self::DuplicateKey(_) => "key-uniqueness",
            Self::EmptyAccessibilityLabel(_) | Self::FocusOrderMismatch { .. } => "accessibility",
            Self::NonFiniteRect { .. }
            | Self::NegativeRect { .. }
            | Self::ZeroHeight { .. }
            | Self::RectOutsideParent { .. } => "layout-sanity",
            Self::InteractiveCenterMiss { .. } | Self::ConcaveShoulderHit { .. } => "hit-shape",
            Self::EmptyLiveBinding(_)
            | Self::LiveLeafWithChildren { .. }
            | Self::InvalidLiveValue(_) => "live-binding",
            Self::InvalidAnimation { .. } => "animation",
            Self::InvalidTokenContrast { .. } | Self::InvalidColorRole { .. } => "tokens",
            Self::MissingSetting(_)
            | Self::DuplicateSetting { .. }
            | Self::SettingKeyMismatch { .. }
            | Self::SettingLabelMismatch { .. } => "settings-coverage",
            Self::SettingsCompleteness { .. } => "settings-completeness",
        }
    }
}

impl fmt::Display for InvariantViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyKey(key) => write!(f, "empty key: {key:?}"),
            Self::DuplicateKey(key) => write!(f, "duplicate key: {key}"),
            Self::EmptyAccessibilityLabel(key) => {
                write!(f, "empty accessibility label: {key}")
            }
            Self::FocusOrderMismatch { expected, actual } => write!(
                f,
                "focus order mismatch: expected {:?}, actual {:?}",
                expected, actual
            ),
            Self::NonFiniteRect { key, rect } => {
                write!(f, "non-finite rect on {key}: {rect:?}")
            }
            Self::NegativeRect { key, rect } => {
                write!(f, "negative rect on {key}: {rect:?}")
            }
            Self::ZeroHeight { key, rect } => {
                write!(f, "zero-height visible node {key}: {rect:?}")
            }
            Self::RectOutsideParent { key, parent } => {
                write!(f, "rect of {key} escapes parent {parent}")
            }
            Self::InteractiveCenterMiss { key, point } => {
                write!(f, "interactive centre of {key} misses at {point:?}")
            }
            Self::ConcaveShoulderHit { key, point } => {
                write!(f, "concave shoulder of {key} hit at {point:?}")
            }
            Self::EmptyLiveBinding(key) => write!(f, "empty live binding on {key}"),
            Self::LiveLeafWithChildren { key, children } => {
                write!(f, "live leaf {key} has {children} children")
            }
            Self::InvalidLiveValue(key) => write!(f, "non-finite live value on {key}"),
            Self::InvalidAnimation { key, motion } => {
                write!(f, "invalid animation {motion:?} on {key}")
            }
            Self::InvalidTokenContrast { mode, detail } => {
                write!(f, "invalid token contrast for {mode:?}: {detail}")
            }
            Self::InvalidColorRole { key, role } => {
                write!(f, "invalid color role {role:?} on {key}")
            }
            Self::MissingSetting(id) => write!(f, "missing setting {}", id.key()),
            Self::DuplicateSetting { id, count } => {
                write!(f, "setting {} appears {count} times", id.key())
            }
            Self::SettingKeyMismatch {
                id,
                expected,
                actual,
            } => write!(
                f,
                "setting {} key mismatch: expected {expected}, got {actual}",
                id.key()
            ),
            Self::SettingLabelMismatch {
                id,
                expected,
                actual,
            } => write!(
                f,
                "setting {} label mismatch: expected {expected}, got {actual}",
                id.key()
            ),
            Self::SettingsCompleteness {
                tab,
                row,
                kind,
                detail,
            } => write!(
                f,
                "settings completeness {} ({}): {}",
                crate::settings_geometry::tab_label(*tab),
                row.as_deref().unwrap_or("page"),
                kind.label()
            )
            .and_then(|_| match detail.is_empty() {
                true => Ok(()),
                false => write!(f, " {detail}"),
            }),
        }
    }
}

const RECT_TOLERANCE: f32 = 0.75;
const SHOULDER_INSET: f32 = 1.0;

/// Checks all pure structural invariants over a laid-out tree.
///
/// When `expected_settings` is provided, every listed [`SettingId`] must appear exactly once
/// with a key equal to its registry `ui_id` and label equal to its registry label.
pub fn check_invariants(
    tree: &UiTree,
    motion: &MotionContext,
    expected_settings: Option<&[SettingId]>,
) -> Vec<InvariantViolation> {
    let mut violations = Vec::new();

    // 1. Key uniqueness.
    let mut seen_keys: HashSet<&str> = HashSet::with_capacity(tree.nodes.len());
    for node in &tree.nodes {
        if node.key.as_str().is_empty() {
            violations.push(InvariantViolation::EmptyKey(node.key.clone()));
        }
        if !seen_keys.insert(node.key.as_str()) {
            violations.push(InvariantViolation::DuplicateKey(node.key.clone()));
        }
    }

    // 2. Mandatory accessibility and declaration-order focus.
    for node in &tree.nodes {
        if node.a11y.label.trim().is_empty() {
            violations.push(InvariantViolation::EmptyAccessibilityLabel(
                node.key.clone(),
            ));
        }
        if node.role == Role::Image && node.content.as_deref().is_none_or(str::is_empty) {
            violations.push(InvariantViolation::EmptyAccessibilityLabel(
                node.key.clone(),
            ));
        }
    }
    let a11y = tree.a11y();
    let expected_focus: Vec<NodeKey> = tree
        .nodes
        .iter()
        .filter(|node| node.is_focusable() && node.visible)
        .map(|node| node.key.clone())
        .collect();
    let focus_unique: HashSet<&NodeKey> = a11y.focus_order.iter().collect();
    if a11y.focus_order != expected_focus || focus_unique.len() != a11y.focus_order.len() {
        violations.push(InvariantViolation::FocusOrderMismatch {
            expected: expected_focus,
            actual: a11y.focus_order.clone(),
        });
    }

    // 3. Layout sanity (finite, non-negative, parent bounds unless scroll content, non-zero rows).
    for node in &tree.nodes {
        let rect = node.rect;
        let finite = rect.x.is_finite()
            && rect.y.is_finite()
            && rect.width.is_finite()
            && rect.height.is_finite();
        if !finite {
            violations.push(InvariantViolation::NonFiniteRect {
                key: node.key.clone(),
                rect,
            });
        } else if rect.width < 0.0 || rect.height < 0.0 {
            violations.push(InvariantViolation::NegativeRect {
                key: node.key.clone(),
                rect,
            });
        } else if node.visible && !matches!(node.kind, ViewKind::Spacer) && rect.height <= 0.0 {
            violations.push(InvariantViolation::ZeroHeight {
                key: node.key.clone(),
                rect,
            });
        }
        if let Some(parent_key) = &node.parent
            && let Some(parent) = tree.node(parent_key)
            && node.rect.is_finite_non_negative()
            && parent.rect.is_finite_non_negative()
            && !node.scroll_content
            && !rect_inside(node.rect, parent.rect, RECT_TOLERANCE)
        {
            violations.push(InvariantViolation::RectOutsideParent {
                key: node.key.clone(),
                parent: parent_key.clone(),
            });
        }
    }

    // 4. Hit/shape consistency: interactive centres hit self/descendant; shoulders click through.
    for node in &tree.nodes {
        if node.visible && node.is_interactive() && node.rect.is_finite_non_negative() {
            let center = node.rect.center();
            if !tree.point_clipped_out(node, center) {
                let hit = tree.hit_test(center);
                let ok = hit.is_some_and(|key| {
                    key == &node.key || tree.is_self_or_descendant(&node.key, key)
                });
                if !ok {
                    violations.push(InvariantViolation::InteractiveCenterMiss {
                        key: node.key.clone(),
                        point: center,
                    });
                }
            }
        }
        if node.visible
            && node.rect.is_finite_non_negative()
            && matches!(node.visual.shape, Shape::NotchSilhouette(_))
        {
            let left = Point::new(node.rect.x + SHOULDER_INSET, node.rect.y + SHOULDER_INSET);
            let right = Point::new(
                node.rect.x + node.rect.width - SHOULDER_INSET,
                node.rect.y + SHOULDER_INSET,
            );
            for point in [left, right] {
                if let Some(hit) = tree.hit_test(point)
                    && (hit == &node.key || tree.is_self_or_descendant(&node.key, hit))
                {
                    violations.push(InvariantViolation::ConcaveShoulderHit {
                        key: node.key.clone(),
                        point,
                    });
                }
            }
        }
    }

    // 5. LiveBinding discipline: value-bearing leaves only, non-empty key, no children.
    for node in &tree.nodes {
        if let ViewKind::LiveLeaf { binding, initial } = &node.kind {
            if binding.as_str().trim().is_empty() {
                violations.push(InvariantViolation::EmptyLiveBinding(node.key.clone()));
            }
            if !node.children.is_empty() {
                violations.push(InvariantViolation::LiveLeafWithChildren {
                    key: node.key.clone(),
                    children: node.children.len(),
                });
            }
            if !initial.is_finite() {
                violations.push(InvariantViolation::InvalidLiveValue(node.key.clone()));
            }
        }
    }

    // 6. Animation discipline: every motion resolves through MotionContext to valid spring params.
    for node in &tree.nodes {
        if let Some(kind) = node.visual.motion {
            let spec = kind.spec(motion);
            let ca = spec.ca();
            let spring_valid = ca.mass.is_finite()
                && ca.mass > 0.0
                && ca.stiffness.is_finite()
                && ca.stiffness > 0.0
                && ca.damping.is_finite()
                && ca.damping >= 0.0
                && ca.initial_velocity.is_finite()
                && spec.spring.duration.is_finite()
                && spec.spring.duration > 0.0
                && spec.spring.bounce.is_finite()
                && spec.duration.is_finite()
                && spec.duration > 0.0
                && spec.travel_scale.is_finite();
            let reduced_ok = if motion.reduce_motion() {
                spec.reduced_motion
                    && (spec.duration - REDUCED_MOTION_FEEDBACK_SECS).abs() < 1e-9
                    && spec.travel_scale == 0.0
            } else {
                !spec.reduced_motion && (0.0..=1.0).contains(&spec.travel_scale)
            };
            if !spring_valid || !reduced_ok {
                violations.push(InvariantViolation::InvalidAnimation {
                    key: node.key.clone(),
                    motion: kind,
                });
            }
        }
    }

    // 7. Token discipline: token tables valid and style roles from the token vocabulary.
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let table = TokenTable::for_mode(mode);
        if let Err(detail) = table.validate() {
            violations.push(InvariantViolation::InvalidTokenContrast { mode, detail });
        }
    }
    for node in &tree.nodes {
        for role in [node.visual.bg, node.visual.fg, node.visual.border] {
            if !ColorRole::ALL.contains(&role) {
                violations.push(InvariantViolation::InvalidColorRole {
                    key: node.key.clone(),
                    role,
                });
            }
        }
    }

    // 8. Settings registry coverage.
    if let Some(expected) = expected_settings {
        for &id in expected {
            let mut matches: Vec<&LaidOutNode> = tree
                .nodes
                .iter()
                .filter(|node| node.setting == Some(id))
                .collect();
            match matches.len() {
                0 => violations.push(InvariantViolation::MissingSetting(id)),
                1 => {
                    let node = matches.remove(0);
                    if let Some(descriptor) = try_descriptor(id) {
                        if node.key.as_str() != descriptor.ui_id {
                            violations.push(InvariantViolation::SettingKeyMismatch {
                                id,
                                expected: descriptor.ui_id.to_owned(),
                                actual: node.key.as_str().to_owned(),
                            });
                        }
                        if node.a11y.label != descriptor.label {
                            violations.push(InvariantViolation::SettingLabelMismatch {
                                id,
                                expected: descriptor.label.to_owned(),
                                actual: node.a11y.label.clone(),
                            });
                        }
                    }
                }
                count => violations.push(InvariantViolation::DuplicateSetting { id, count }),
            }
        }
    }

    // 9. Settings Page Completeness carried over the whole Settings window tree.
    if tree
        .root()
        .is_some_and(|root| root.key.as_str() == SETTINGS_WINDOW_ROOT_KEY)
    {
        for violation in check_settings_completeness(tree) {
            violations.push(InvariantViolation::SettingsCompleteness {
                tab: violation.tab,
                row: violation.row,
                kind: violation.kind,
                detail: violation.detail,
            });
        }
    }

    violations
}

fn rect_inside(inner: Rect, outer: Rect, tolerance: f32) -> bool {
    inner.x >= outer.x - tolerance
        && inner.y >= outer.y - tolerance
        && inner.right() <= outer.right() + tolerance
        && inner.bottom() <= outer.bottom() + tolerance
}
