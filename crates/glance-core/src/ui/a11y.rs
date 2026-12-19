//! Accessibility tree derived from the same laid-out tree as layout and hit testing.

use glance_design::geometry::Rect;

use crate::ui::layout::UiTree;
use crate::ui::live::LiveValue;
use crate::ui::view::{ActionId, ControlKind, NodeKey, Role, ViewKind};

/// One accessible element derived from a laid-out node.
#[derive(Clone, Debug, PartialEq)]
pub struct A11yNode {
    pub key: NodeKey,
    pub role: Role,
    pub label: String,
    pub help: Option<String>,
    pub value: Option<String>,
    pub enabled: bool,
    pub frame: Rect,
    pub action: Option<ActionId>,
}

/// Accessibility view of a laid-out tree: every node in paint order plus focus order derived
/// from declaration order.
#[derive(Clone, Debug, PartialEq)]
pub struct A11yTree {
    pub nodes: Vec<A11yNode>,
    pub focus_order: Vec<NodeKey>,
}

impl A11yTree {
    /// Looks up an accessible node by key.
    pub fn node(&self, key: &NodeKey) -> Option<&A11yNode> {
        self.nodes.iter().find(|node| &node.key == key)
    }
}

impl UiTree {
    /// Derives the accessibility tree from the laid-out tree.
    pub fn a11y(&self) -> A11yTree {
        let mut nodes = Vec::with_capacity(self.nodes.len());
        let mut focus_order = Vec::new();
        for node in &self.nodes {
            let action = node.action().cloned();
            let value = accessible_value(node);
            nodes.push(A11yNode {
                key: node.key.clone(),
                role: node.a11y.role,
                label: node.a11y.label.clone(),
                help: node.a11y.help.clone(),
                value,
                enabled: node.visible,
                frame: node.rect,
                action,
            });
            if node.is_focusable() && node.visible {
                focus_order.push(node.key.clone());
            }
        }
        A11yTree { nodes, focus_order }
    }
}

fn accessible_value(node: &crate::ui::layout::LaidOutNode) -> Option<String> {
    match &node.kind {
        ViewKind::Control(control) => match control {
            ControlKind::Button { .. } => node.a11y.value.clone(),
            ControlKind::Toggle { checked, .. } => {
                Some(if *checked { "On" } else { "Off" }.to_owned())
            }
            ControlKind::Segmented {
                options, selected, ..
            }
            | ControlKind::Popup {
                options, selected, ..
            } => options.get(*selected).cloned(),
            ControlKind::Slider { readout, .. } => Some(readout.clone()),
            ControlKind::Stepper { value, suffix, .. } => Some(format!("{value}{suffix}")),
            ControlKind::Custom { .. } => node.a11y.value.clone(),
        },
        ViewKind::LiveLeaf { initial, .. } => match initial {
            LiveValue::Text(text) => Some(text.clone()),
            LiveValue::Progress(_) | LiveValue::SynthBars(_) => Some(initial.text()),
        },
        _ => node.a11y.value.clone(),
    }
}
