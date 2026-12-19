//! Headless recording backend for deterministic Linux/macOS runtime tests.

use std::collections::{BTreeMap, BTreeSet};

use glance_core::ui::{
    InvariantViolation, LiveBindingKey, LiveValue, NodeKey, Patch, PatchList, UiActionEvent,
    UiTree, ViewKind,
};
use glance_design::motion::{CaSpringParams, MotionKind};

use crate::backend::{BackendError, UiBackend, handle_violations};

#[derive(Clone, Debug)]
struct RecordingHandle {
    binding: Option<LiveBindingKey>,
}

/// Records handle lifecycle, live updates, commits and animations without a display server.
#[derive(Clone, Debug, Default)]
pub struct RecordingBackend {
    handles: BTreeMap<NodeKey, RecordingHandle>,
    live_bindings: BTreeMap<LiveBindingKey, LiveValue>,
    created: Vec<NodeKey>,
    updated: Vec<NodeKey>,
    removed: Vec<NodeKey>,
    live_updates: Vec<(LiveBindingKey, LiveValue)>,
    animations: Vec<(NodeKey, MotionKind, CaSpringParams)>,
    actions: Vec<UiActionEvent>,
    commits: usize,
}

impl RecordingBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn created_handles(&self) -> &[NodeKey] {
        &self.created
    }

    pub fn updated_handles(&self) -> &[NodeKey] {
        &self.updated
    }

    pub fn removed_handles(&self) -> &[NodeKey] {
        &self.removed
    }

    pub fn live_updates(&self) -> &[(LiveBindingKey, LiveValue)] {
        &self.live_updates
    }

    pub fn total_commits(&self) -> usize {
        self.commits
    }

    pub fn animations(&self) -> &[(NodeKey, MotionKind, CaSpringParams)] {
        &self.animations
    }

    pub fn has_handle(&self, key: &str) -> bool {
        self.handles.keys().any(|handle| handle.as_str() == key)
    }

    pub fn orphan_keys(&self, tree: &UiTree) -> Vec<NodeKey> {
        let tree_keys: BTreeSet<&str> = tree.nodes.iter().map(|node| node.key.as_str()).collect();
        self.handles
            .keys()
            .filter(|key| !tree_keys.contains(key.as_str()))
            .cloned()
            .collect()
    }

    pub fn missing_handle_keys(&self, tree: &UiTree) -> Vec<NodeKey> {
        tree.nodes
            .iter()
            .filter(|node| !self.handles.contains_key(&node.key))
            .map(|node| node.key.clone())
            .collect()
    }

    /// Enqueues one simulated native action for deterministic Linux round-trip tests.
    pub fn simulate_action(&mut self, event: UiActionEvent) {
        self.actions.push(event);
    }
}

impl UiBackend for RecordingBackend {
    fn apply(&mut self, patches: &PatchList) -> Result<(), BackendError> {
        if patches.is_empty() {
            return Ok(());
        }
        for patch in patches {
            match patch {
                Patch::Create { key, node, .. } => {
                    let binding = match &node.kind {
                        ViewKind::LiveLeaf { binding, initial } => {
                            self.live_bindings.insert(binding.clone(), initial.clone());
                            Some(binding.clone())
                        }
                        _ => None,
                    };
                    if self
                        .handles
                        .insert(key.clone(), RecordingHandle { binding })
                        .is_some()
                    {
                        return Err(BackendError::new(format!("duplicate handle for {key}")));
                    }
                    self.created.push(key.clone());
                }
                Patch::UpdateFrame { key, .. }
                | Patch::UpdateStyle { key, .. }
                | Patch::UpdateControl { key, .. }
                | Patch::UpdateText { key, .. }
                | Patch::SetVisibility { key, .. } => {
                    if !self.handles.contains_key(key) {
                        return Err(BackendError::new(format!(
                            "update for unknown handle {key}"
                        )));
                    }
                    self.updated.push(key.clone());
                }
                Patch::Reorder { parent, keys } => {
                    if let Some(parent) = parent
                        && !self.handles.contains_key(parent)
                    {
                        return Err(BackendError::new(format!(
                            "reorder for unknown parent {parent}"
                        )));
                    }
                    for key in keys {
                        if !self.handles.contains_key(key) {
                            return Err(BackendError::new(format!(
                                "reorder for unknown handle {key}"
                            )));
                        }
                        self.updated.push(key.clone());
                    }
                }
                Patch::AnimateSpring {
                    key, motion, ca, ..
                } => {
                    if !self.handles.contains_key(key) {
                        return Err(BackendError::new(format!(
                            "animation for unknown handle {key}"
                        )));
                    }
                    self.animations.push((key.clone(), *motion, *ca));
                }
                Patch::Remove { key } => {
                    let Some(handle) = self.handles.remove(key) else {
                        return Err(BackendError::new(format!(
                            "remove for unknown handle {key}"
                        )));
                    };
                    if let Some(binding) = handle.binding {
                        self.live_bindings.remove(&binding);
                    }
                    self.removed.push(key.clone());
                }
            }
        }
        self.commits += 1;
        Ok(())
    }

    fn apply_live(
        &mut self,
        binding: &LiveBindingKey,
        value: &LiveValue,
    ) -> Result<bool, BackendError> {
        if !value.is_finite() {
            return Err(BackendError::new(format!(
                "non-finite live value for {binding}"
            )));
        }
        let Some(slot) = self.live_bindings.get_mut(binding) else {
            return Ok(false);
        };
        *slot = value.clone();
        self.live_updates.push((binding.clone(), value.clone()));
        Ok(true)
    }

    fn handle_count(&self) -> usize {
        self.handles.len()
    }

    fn live_handle_count(&self) -> usize {
        self.live_bindings.len()
    }

    fn verify_handles(&self, tree: &UiTree) -> Vec<InvariantViolation> {
        let expected: Vec<NodeKey> = tree.nodes.iter().map(|node| node.key.clone()).collect();
        let actual: Vec<NodeKey> = self.handles.keys().cloned().collect();
        let mut violations = handle_violations(&expected, &actual);

        let expected_live: Vec<NodeKey> = tree
            .nodes
            .iter()
            .filter(|node| matches!(node.kind, ViewKind::LiveLeaf { .. }))
            .map(|node| node.key.clone())
            .collect();
        let actual_live: Vec<NodeKey> = self
            .handles
            .iter()
            .filter(|(_, handle)| handle.binding.is_some())
            .map(|(key, _)| key.clone())
            .collect();
        violations.extend(handle_violations(&expected_live, &actual_live));
        violations
    }

    fn drain_actions(&mut self) -> Vec<UiActionEvent> {
        std::mem::take(&mut self.actions)
    }

    fn teardown(&mut self) {
        self.removed.extend(self.handles.keys().cloned());
        self.handles.clear();
        self.live_bindings.clear();
        self.actions.clear();
    }
}
