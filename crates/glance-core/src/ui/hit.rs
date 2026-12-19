//! Render-tree hit testing: paint order back-to-front using exact shape containment.

use glance_design::geometry::Point;

use crate::ui::layout::{LaidOutNode, UiTree};
use crate::ui::view::ViewKind;

fn ancestors_allow(tree: &UiTree, node: &LaidOutNode, point: Point) -> bool {
    let mut parent_key = node.parent.as_ref();
    let mut guard = 0usize;
    while let Some(key) = parent_key {
        let Some(parent) = tree.node(key) else {
            return false;
        };
        if !parent.visible {
            return false;
        }
        if (parent.layout.clip || matches!(parent.kind, ViewKind::Scroll))
            && !parent.rect.contains(point)
        {
            return false;
        }
        if !parent.visual.shape.contains(parent.rect, point) {
            return false;
        }
        parent_key = parent.parent.as_ref();
        guard += 1;
        if guard > tree.nodes.len() {
            return false;
        }
    }
    true
}

impl UiTree {
    /// Returns the deepest visible node whose exact shape contains `point`.
    ///
    /// Nodes are walked in reverse paint order (front-to-back). A node is only reachable when
    /// its own shape contains the point and every ancestor is visible, contains the point in
    /// its shape and clips it in when needed. Concave notch shoulders therefore click through.
    pub fn hit_test(&self, point: Point) -> Option<&crate::ui::view::NodeKey> {
        for node in self.nodes.iter().rev() {
            if !node.visible {
                continue;
            }
            if !node.visual.shape.contains(node.rect, point) {
                continue;
            }
            if !ancestors_allow(self, node, point) {
                continue;
            }
            return Some(&node.key);
        }
        None
    }

    /// Whether `point` is hidden from hit testing by an ancestor's visibility or clip rect.
    pub(crate) fn point_clipped_out(&self, node: &LaidOutNode, point: Point) -> bool {
        let mut parent_key = node.parent.as_ref();
        while let Some(key) = parent_key {
            let Some(parent) = self.node(key) else {
                return true;
            };
            if !parent.visible {
                return true;
            }
            if (parent.layout.clip || matches!(parent.kind, ViewKind::Scroll))
                && !parent.rect.contains(point)
            {
                return true;
            }
            parent_key = parent.parent.as_ref();
        }
        false
    }

    /// Whether `candidate` is `ancestor` itself or one of its descendants.
    pub fn is_self_or_descendant(
        &self,
        ancestor: &crate::ui::view::NodeKey,
        candidate: &crate::ui::view::NodeKey,
    ) -> bool {
        let Some(mut node) = self.node(candidate) else {
            return false;
        };
        loop {
            if &node.key == ancestor {
                return true;
            }
            let Some(parent) = &node.parent else {
                return false;
            };
            let Some(next) = self.node(parent) else {
                return false;
            };
            node = next;
        }
    }
}
