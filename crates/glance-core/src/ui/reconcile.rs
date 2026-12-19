//! Keyed reconciliation of laid-out trees into minimal typed patches.

use std::collections::{HashMap, HashSet};

use glance_design::geometry::Rect;
use glance_design::motion::{CaSpringParams, MotionContext, MotionKind, MotionSpec};

use crate::ui::layout::{LaidOutNode, UiTree};
use crate::ui::view::{ControlKind, NodeKey, ViewKind, VisualStyle};

/// One typed mutation for a native backend handle table.
#[derive(Clone, Debug, PartialEq)]
pub enum Patch {
    /// Create the handle for a newly inserted keyed node.
    Create {
        key: NodeKey,
        parent: Option<NodeKey>,
        index: usize,
        node: Box<LaidOutNode>,
    },
    /// Move/resize an existing keyed handle.
    UpdateFrame { key: NodeKey, rect: Rect },
    /// Update token/shape style.
    UpdateStyle { key: NodeKey, visual: VisualStyle },
    /// Update control state/value readout (toggle, segmented, popup, slider, stepper).
    UpdateControl { key: NodeKey, control: ControlKind },
    /// Update text content or accessible label.
    UpdateText { key: NodeKey, text: String },
    /// Show or hide a keyed handle without recreating it.
    SetVisibility { key: NodeKey, visible: bool },
    /// Retarget a Core Animation spring on a stable keyed handle.
    AnimateSpring {
        key: NodeKey,
        motion: MotionKind,
        spec: MotionSpec,
        ca: CaSpringParams,
    },
    /// Reorder existing children under one parent.
    Reorder {
        parent: Option<NodeKey>,
        keys: Vec<NodeKey>,
    },
    /// Remove a keyed handle (children are removed before parents).
    Remove { key: NodeKey },
}

impl Patch {
    /// The key affected by this patch.
    pub fn key(&self) -> &NodeKey {
        match self {
            Self::Create { key, .. }
            | Self::UpdateFrame { key, .. }
            | Self::UpdateStyle { key, .. }
            | Self::UpdateControl { key, .. }
            | Self::UpdateText { key, .. }
            | Self::SetVisibility { key, .. }
            | Self::AnimateSpring { key, .. }
            | Self::Remove { key } => key,
            Self::Reorder { parent, keys } => parent
                .as_ref()
                .or_else(|| keys.first())
                .expect("reorder patch always names a parent or child"),
        }
    }
}

/// Ordered list of patches produced by one reconciliation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PatchList {
    pub patches: Vec<Patch>,
}

impl PatchList {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            patches: Vec::with_capacity(capacity),
        }
    }

    pub fn push(&mut self, patch: Patch) {
        self.patches.push(patch);
    }

    pub fn is_empty(&self) -> bool {
        self.patches.is_empty()
    }

    pub fn len(&self) -> usize {
        self.patches.len()
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Patch> {
        self.patches.iter()
    }

    pub fn as_slice(&self) -> &[Patch] {
        &self.patches
    }

    pub fn into_vec(self) -> Vec<Patch> {
        self.patches
    }
}

impl IntoIterator for PatchList {
    type Item = Patch;
    type IntoIter = std::vec::IntoIter<Patch>;

    fn into_iter(self) -> Self::IntoIter {
        self.patches.into_iter()
    }
}

impl<'a> IntoIterator for &'a PatchList {
    type Item = &'a Patch;
    type IntoIter = std::slice::Iter<'a, Patch>;

    fn into_iter(self) -> Self::IntoIter {
        self.patches.iter()
    }
}

/// Keyed tree reconciler. Live-binding values are not part of the tree and never pass here.
#[derive(Clone, Copy, Debug, Default)]
pub struct Reconciler;

impl Reconciler {
    /// Diffs `prev` against `next`. Identical trees (even across a revision bump) yield an empty
    /// patch list; existing keys are never recreated for value-only changes.
    pub fn diff(prev: Option<&UiTree>, next: &UiTree, motion: &MotionContext) -> PatchList {
        let mut patches = PatchList::new();
        if prev == Some(next) {
            return patches;
        }
        let prev_tree = prev;
        let prev_by_key: HashMap<&str, &LaidOutNode> = prev_tree
            .map(|tree| {
                tree.nodes
                    .iter()
                    .map(|node| (node.key.as_str(), node))
                    .collect()
            })
            .unwrap_or_default();
        let next_keys: HashSet<&str> = next.nodes.iter().map(|node| node.key.as_str()).collect();

        for node in &next.nodes {
            if let Some(old) = prev_by_key.get(node.key.as_str()) {
                if node.rect != old.rect {
                    patches.push(Patch::UpdateFrame {
                        key: node.key.clone(),
                        rect: node.rect,
                    });
                }
                if visual_style_changed(&old.visual, &node.visual) {
                    patches.push(Patch::UpdateStyle {
                        key: node.key.clone(),
                        visual: node.visual,
                    });
                }
                if node.visible != old.visible {
                    patches.push(Patch::SetVisibility {
                        key: node.key.clone(),
                        visible: node.visible,
                    });
                }

                let control_changed = match (&old.kind, &node.kind) {
                    (ViewKind::Control(a), ViewKind::Control(b)) => a != b,
                    _ => false,
                };
                if control_changed {
                    if let ViewKind::Control(control) = &node.kind {
                        patches.push(Patch::UpdateControl {
                            key: node.key.clone(),
                            control: control.clone(),
                        });
                    }
                } else if node.content != old.content
                    || node.a11y.label != old.a11y.label
                    || node.a11y.help != old.a11y.help
                {
                    let text = node
                        .content
                        .clone()
                        .unwrap_or_else(|| node.a11y.label.clone());
                    patches.push(Patch::UpdateText {
                        key: node.key.clone(),
                        text,
                    });
                }

                if node.visual.motion != old.visual.motion
                    && let Some(kind) = node.visual.motion
                {
                    let spec = kind.spec(motion);
                    let ca = spec.ca();
                    patches.push(Patch::AnimateSpring {
                        key: node.key.clone(),
                        motion: kind,
                        spec,
                        ca,
                    });
                }
            } else {
                let index = node
                    .parent
                    .as_ref()
                    .and_then(|parent| next.node(parent))
                    .and_then(|parent| parent.children.iter().position(|child| child == &node.key))
                    .unwrap_or(0);
                patches.push(Patch::Create {
                    key: node.key.clone(),
                    parent: node.parent.clone(),
                    index,
                    node: Box::new(node.clone()),
                });
            }
        }

        if let Some(old_tree) = prev_tree {
            for node in old_tree.nodes.iter().rev() {
                if !next_keys.contains(node.key.as_str()) {
                    patches.push(Patch::Remove {
                        key: node.key.clone(),
                    });
                }
            }

            for parent in &next.nodes {
                let Some(old_parent) = old_tree.node(&parent.key) else {
                    continue;
                };
                if parent.children.is_empty() && old_parent.children.is_empty() {
                    continue;
                }
                let old_common: Vec<&str> = old_parent
                    .children
                    .iter()
                    .filter(|key| next_keys.contains(key.as_str()))
                    .map(NodeKey::as_str)
                    .collect();
                let new_common: Vec<&str> = parent
                    .children
                    .iter()
                    .filter(|key| prev_by_key.contains_key(key.as_str()))
                    .map(NodeKey::as_str)
                    .collect();
                if old_common != new_common {
                    patches.push(Patch::Reorder {
                        parent: Some(parent.key.clone()),
                        keys: parent.children.clone(),
                    });
                }
            }
        }

        patches
    }
}

fn visual_style_changed(old: &VisualStyle, new: &VisualStyle) -> bool {
    old.bg != new.bg
        || old.fg != new.fg
        || old.border != new.border
        || old.shape != new.shape
        || old.type_role != new.type_role
}
