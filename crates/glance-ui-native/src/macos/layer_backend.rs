//! Core Animation layer backend: `CALayer` / `CATextLayer` / `CAShapeLayer` handles keyed by
//! `NodeKey`, with zero Metal, zero `CAMetalLayer` and no `NSView` per element. Live bindings
//! update `CATextLayer` strings or synth-bar layers directly.

use std::collections::{BTreeSet, HashMap};
use std::ptr;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGMutablePath, CGPath};
use objc2_foundation::{NSNumber, NSString};
use objc2_quartz_core::{
    CALayer, CAMediaTiming, CAShapeLayer, CASpringAnimation, CATextLayer, CATransaction,
};

use glance_core::ui::{
    ControlKind, InvariantViolation, LaidOutNode, LiveBindingKey, LiveValue, NodeKey, Patch,
    PatchList, UiActionEvent, UiTree, ViewKind, VisualStyle,
};
use glance_design::geometry::Rect;
use glance_design::motion::{CaSpringParams, MotionKind, MotionSpec};
use glance_design::shape::{NotchShapeDims, Shape};
use glance_design::tokens::{ColorRole, ThemeMode, type_spec};

use crate::backend::{
    BackendError, UiBackend, ca_spring_values, handle_violations, notch_cgpath_points,
    token_color_components,
};
use crate::macos::{objc_guard, objc_guard_void};

enum LayerHandle {
    Layer(Retained<CALayer>),
    Text(Retained<CATextLayer>),
    Shape(Retained<CAShapeLayer>),
}

impl LayerHandle {
    fn layer(&self) -> &CALayer {
        match self {
            Self::Layer(layer) => layer,
            Self::Text(layer) => layer,
            Self::Shape(layer) => layer,
        }
    }
}

enum LiveTarget {
    Text {
        layer: Retained<CATextLayer>,
    },
    Progress {
        track: Retained<CALayer>,
        fill: Retained<CALayer>,
    },
    Synth {
        container: Retained<CALayer>,
        bars: [Retained<CALayer>; 3],
    },
}

struct LiveEntry {
    node_key: NodeKey,
    target: LiveTarget,
}

/// Core Animation layer table keyed by `NodeKey`.
pub struct LayerBackend {
    theme: ThemeMode,
    handles: HashMap<NodeKey, LayerHandle>,
    live_entries: HashMap<LiveBindingKey, LiveEntry>,
    root_key: Option<NodeKey>,
}

impl LayerBackend {
    pub fn new() -> Self {
        Self::with_theme(ThemeMode::Dark)
    }

    pub fn with_theme(theme: ThemeMode) -> Self {
        Self {
            theme,
            handles: HashMap::new(),
            live_entries: HashMap::new(),
            root_key: None,
        }
    }

    pub fn root_layer(&self) -> Option<&CALayer> {
        self.root_key
            .as_ref()
            .and_then(|key| self.handles.get(key))
            .map(|handle| handle.layer())
    }

    /// Handle keys retained by the backend that are absent from `tree`.
    pub fn orphan_keys(&self, tree: &UiTree) -> Vec<NodeKey> {
        let tree_keys: BTreeSet<&str> = tree.nodes.iter().map(|node| node.key.as_str()).collect();
        self.handles
            .keys()
            .filter(|key| !tree_keys.contains(key.as_str()))
            .cloned()
            .collect()
    }

    /// Tree keys that have no mounted backend handle.
    pub fn missing_handle_keys(&self, tree: &UiTree) -> Vec<NodeKey> {
        tree.nodes
            .iter()
            .filter(|node| !self.handles.contains_key(&node.key))
            .map(|node| node.key.clone())
            .collect()
    }

    fn apply_inner(&mut self, patches: &PatchList) -> Result<(), BackendError> {
        for patch in patches {
            match patch {
                Patch::Create {
                    key, parent, node, ..
                } => {
                    let (handle, live_target) = create_layer(node, self.theme);
                    let layer = handle.layer();
                    let bounds = node.rect;
                    layer.setFrame(rect_to_cgrect(bounds));
                    layer.setHidden(!node.visible);
                    layer.setName(Some(&NSString::from_str(key.as_str())));
                    if let Some(parent_key) = parent {
                        let Some(parent_handle) = self.handles.get(parent_key) else {
                            return Err(BackendError::new(format!(
                                "create {key} with unknown parent {parent_key}"
                            )));
                        };
                        parent_handle.layer().addSublayer(layer);
                    } else {
                        self.root_key = Some(key.clone());
                    }
                    apply_layer_style(&handle, node.visual, self.theme);
                    if let Some((binding, target)) = live_target {
                        self.live_entries.insert(
                            binding,
                            LiveEntry {
                                node_key: key.clone(),
                                target,
                            },
                        );
                    }
                    self.handles.insert(key.clone(), handle);
                }
                Patch::UpdateFrame { key, rect } => {
                    let Some(handle) = self.handles.get(key) else {
                        return Err(BackendError::new(format!(
                            "frame update for unknown handle {key}"
                        )));
                    };
                    handle.layer().setFrame(rect_to_cgrect(*rect));
                }
                Patch::UpdateStyle { key, visual } => {
                    let Some(handle) = self.handles.get(key) else {
                        return Err(BackendError::new(format!(
                            "style update for unknown handle {key}"
                        )));
                    };
                    apply_layer_style(handle, *visual, self.theme);
                }
                Patch::UpdateControl { key, control } => {
                    let Some(handle) = self.handles.get(key) else {
                        return Err(BackendError::new(format!(
                            "control update for unknown handle {key}"
                        )));
                    };
                    update_control_layer(handle, control);
                }
                Patch::UpdateText { key, text } => {
                    let Some(handle) = self.handles.get(key) else {
                        return Err(BackendError::new(format!(
                            "text update for unknown handle {key}"
                        )));
                    };
                    if let LayerHandle::Text(layer) = handle {
                        set_text_layer(layer, text);
                    }
                }
                Patch::SetVisibility { key, visible } => {
                    let Some(handle) = self.handles.get(key) else {
                        return Err(BackendError::new(format!(
                            "visibility update for unknown handle {key}"
                        )));
                    };
                    handle.layer().setHidden(!visible);
                }
                Patch::AnimateSpring {
                    key,
                    motion,
                    spec,
                    ca,
                } => {
                    let Some(handle) = self.handles.get(key) else {
                        return Err(BackendError::new(format!(
                            "animation for unknown handle {key}"
                        )));
                    };
                    apply_spring_animation(handle.layer(), *motion, *spec, ca);
                }
                Patch::Reorder { parent, keys } => {
                    if let Some(parent_key) = parent {
                        let Some(parent_handle) = self.handles.get(parent_key) else {
                            return Err(BackendError::new(format!(
                                "reorder for unknown parent {parent_key}"
                            )));
                        };
                        for (index, key) in keys.iter().enumerate() {
                            let Some(child) = self.handles.get(key) else {
                                return Err(BackendError::new(format!(
                                    "reorder for unknown handle {key}"
                                )));
                            };
                            child.layer().removeFromSuperlayer();
                            parent_handle
                                .layer()
                                .insertSublayer_atIndex(child.layer(), index as u32);
                        }
                    } else {
                        for key in keys {
                            if !self.handles.contains_key(key) {
                                return Err(BackendError::new(format!(
                                    "reorder for unknown handle {key}"
                                )));
                            }
                        }
                    }
                }
                Patch::Remove { key } => {
                    let Some(handle) = self.handles.remove(key) else {
                        return Err(BackendError::new(format!(
                            "remove for unknown handle {key}"
                        )));
                    };
                    self.live_entries.retain(|_, entry| entry.node_key != *key);
                    handle.layer().removeFromSuperlayer();
                    if self.root_key.as_ref() == Some(key) {
                        self.root_key = None;
                    }
                }
            }
        }
        Ok(())
    }

    fn apply_live_inner(
        &self,
        binding: &LiveBindingKey,
        value: &LiveValue,
    ) -> Result<bool, BackendError> {
        let Some(entry) = self.live_entries.get(binding) else {
            return Ok(false);
        };
        match &entry.target {
            LiveTarget::Text { layer } => {
                let text = match value {
                    LiveValue::Text(text) => text.clone(),
                    LiveValue::Progress(progress) => format!("{:.0}%", progress * 100.0),
                    LiveValue::SynthBars(bars) => {
                        format!("{:.2} {:.2} {:.2}", bars[0], bars[1], bars[2])
                    }
                };
                set_text_layer(layer, &text);
                Ok(true)
            }
            LiveTarget::Progress { track, fill } => {
                let LiveValue::Progress(progress) = value else {
                    return Ok(false);
                };
                let bounds = track.bounds();
                let fraction = f64::from(progress.clamp(0.0, 1.0));
                fill.setFrame(CGRect::new(
                    CGPoint::new(0.0, 0.0),
                    CGSize::new(bounds.size.width * fraction, bounds.size.height),
                ));
                fill.setHidden(fraction <= 0.0);
                Ok(true)
            }
            LiveTarget::Synth { container, bars } => {
                let LiveValue::SynthBars(values) = value else {
                    return Ok(false);
                };
                let bounds = container.bounds();
                let gap = 2.0_f64;
                let bar_width = ((bounds.size.width - gap * 2.0) / 3.0).max(0.0);
                for (index, bar) in bars.iter().enumerate() {
                    let magnitude = f64::from(values[index].clamp(0.0, 1.0));
                    let height = bounds.size.height * magnitude;
                    let x = index as f64 * (bar_width + gap);
                    bar.setFrame(CGRect::new(
                        CGPoint::new(x, 0.0),
                        CGSize::new(bar_width, height),
                    ));
                    bar.setHidden(magnitude <= 0.0);
                }
                Ok(true)
            }
        }
    }
}

impl Default for LayerBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl UiBackend for LayerBackend {
    fn apply(&mut self, patches: &PatchList) -> Result<(), BackendError> {
        objc_guard(
            "glance-ui-native.layer.apply",
            Err(BackendError::new(
                "contained panic while applying Core Animation patches",
            )),
            || self.apply_inner(patches),
        )
    }

    fn apply_live(
        &mut self,
        binding: &LiveBindingKey,
        value: &LiveValue,
    ) -> Result<bool, BackendError> {
        objc_guard(
            "glance-ui-native.layer.apply_live",
            Err(BackendError::new(
                "contained panic while applying a Core Animation live update",
            )),
            || self.apply_live_inner(binding, value),
        )
    }

    fn handle_count(&self) -> usize {
        self.handles.len()
    }

    fn live_handle_count(&self) -> usize {
        self.live_entries.len()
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
            .live_entries
            .values()
            .map(|entry| entry.node_key.clone())
            .collect();
        violations.extend(handle_violations(&expected_live, &actual_live));
        violations
    }

    fn drain_actions(&mut self) -> Vec<UiActionEvent> {
        Vec::new()
    }

    fn teardown(&mut self) {
        objc_guard_void("glance-ui-native.layer.teardown", || {
            for handle in self.handles.values() {
                handle.layer().removeFromSuperlayer();
            }
            self.handles.clear();
            self.live_entries.clear();
            self.root_key = None;
        });
    }
}

fn create_layer(
    node: &LaidOutNode,
    theme: ThemeMode,
) -> (LayerHandle, Option<(LiveBindingKey, LiveTarget)>) {
    if let Shape::NotchSilhouette(dims) = node.visual.shape {
        let shape = CAShapeLayer::new();
        let local_bounds = Rect::new(0.0, 0.0, node.rect.width, node.rect.height);
        let path = build_notch_path(local_bounds, dims);
        if let Some(path) = path {
            let path_ref: &CGPath = &path;
            shape.setPath(Some(path_ref));
        }
        return (LayerHandle::Shape(shape), None);
    }
    match &node.kind {
        ViewKind::LiveLeaf { binding, initial } => match initial {
            LiveValue::Progress(progress) => {
                let track = CALayer::new();
                let fill = CALayer::new();
                let bounds = node.rect;
                let fraction = f64::from(progress.clamp(0.0, 1.0));
                let fill_color = cg_color(theme, node.visual.fg);
                fill.setBackgroundColor(Some(&fill_color));
                fill.setFrame(CGRect::new(
                    CGPoint::new(0.0, 0.0),
                    CGSize::new(f64::from(bounds.width) * fraction, f64::from(bounds.height)),
                ));
                track.addSublayer(&fill);
                (
                    LayerHandle::Layer(track.clone()),
                    Some((binding.clone(), LiveTarget::Progress { track, fill })),
                )
            }
            LiveValue::SynthBars(bars) => {
                let container = CALayer::new();
                let bar_color = cg_color(theme, node.visual.fg);
                let bounds = node.rect;
                let gap = 2.0_f64;
                let bar_width = ((f64::from(bounds.width) - gap * 2.0) / 3.0).max(0.0);
                let mut layers = [CALayer::new(), CALayer::new(), CALayer::new()];
                for (index, layer) in layers.iter_mut().enumerate() {
                    let magnitude = f64::from(bars[index].clamp(0.0, 1.0));
                    layer.setBackgroundColor(Some(&bar_color));
                    layer.setFrame(CGRect::new(
                        CGPoint::new(index as f64 * (bar_width + gap), 0.0),
                        CGSize::new(bar_width, f64::from(bounds.height) * magnitude),
                    ));
                    container.addSublayer(layer);
                }
                (
                    LayerHandle::Layer(container.clone()),
                    Some((
                        binding.clone(),
                        LiveTarget::Synth {
                            container,
                            bars: layers,
                        },
                    )),
                )
            }
            LiveValue::Text(text) => {
                let layer = CATextLayer::new();
                configure_text_layer(&layer, text, node.visual, theme);
                (
                    LayerHandle::Text(layer.clone()),
                    Some((binding.clone(), LiveTarget::Text { layer })),
                )
            }
        },
        ViewKind::Text => {
            let layer = CATextLayer::new();
            let text = node.content.as_deref().unwrap_or(&node.a11y.label);
            configure_text_layer(&layer, text, node.visual, theme);
            (LayerHandle::Text(layer), None)
        }
        ViewKind::Control(control) => {
            let layer = CATextLayer::new();
            let text = control_text(&node.a11y.label, control);
            configure_text_layer(&layer, &text, node.visual, theme);
            (LayerHandle::Text(layer), None)
        }
        ViewKind::Image | ViewKind::Container | ViewKind::Scroll | ViewKind::Spacer => {
            (LayerHandle::Layer(CALayer::new()), None)
        }
    }
}

fn configure_text_layer(layer: &CATextLayer, text: &str, visual: VisualStyle, theme: ThemeMode) {
    set_text_layer(layer, text);
    let color = cg_color(theme, visual.fg);
    layer.setForegroundColor(Some(&color));
    let size = visual
        .type_role
        .map(|role| type_spec(role).size_pt)
        .unwrap_or(13.0);
    layer.setFontSize(f64::from(size));
    layer.setWrapped(true);
    layer.setContentsScale(2.0);
}

fn set_text_layer(layer: &CATextLayer, text: &str) {
    let string = NSString::from_str(text);
    // SAFETY: `CATextLayer.setString:` expects an Objective-C string object; `string` is a live
    // `NSString` for the duration of the call and the layer copies the value.
    unsafe {
        layer.setString(Some(&*(&*string as *const NSString as *const AnyObject)));
    }
}

fn update_control_layer(handle: &LayerHandle, control: &ControlKind) {
    let LayerHandle::Text(layer) = handle else {
        return;
    };
    let text = control_text("", control);
    if !text.is_empty() {
        set_text_layer(layer, &text);
    }
}

fn control_text(label: &str, control: &ControlKind) -> String {
    if !label.is_empty() {
        return match control {
            ControlKind::Button { .. } => label.to_owned(),
            ControlKind::Toggle { checked, .. } => {
                format!("{label}: {}", if *checked { "On" } else { "Off" })
            }
            ControlKind::Segmented {
                options, selected, ..
            }
            | ControlKind::Popup {
                options, selected, ..
            } => options
                .get(*selected)
                .map_or_else(|| label.to_owned(), |value| format!("{label}: {value}")),
            ControlKind::Slider { readout, .. } => format!("{label}: {readout}"),
            ControlKind::Stepper { value, suffix, .. } => {
                format!("{label}: {value}{suffix}")
            }
            ControlKind::Custom { .. } => label.to_owned(),
        };
    }
    match control {
        ControlKind::Button { .. } => String::new(),
        ControlKind::Toggle { checked, .. } => if *checked { "On" } else { "Off" }.to_owned(),
        ControlKind::Segmented {
            options, selected, ..
        }
        | ControlKind::Popup {
            options, selected, ..
        } => options.get(*selected).cloned().unwrap_or_default(),
        ControlKind::Slider { readout, .. } => readout.clone(),
        ControlKind::Stepper { value, suffix, .. } => format!("{value}{suffix}"),
        ControlKind::Custom { .. } => String::new(),
    }
}

fn apply_layer_style(handle: &LayerHandle, visual: VisualStyle, theme: ThemeMode) {
    let layer = handle.layer();
    let background = cg_color(theme, visual.bg);
    let border = cg_color(theme, visual.border);
    layer.setBackgroundColor(Some(&background));
    layer.setBorderColor(Some(&border));
    layer.setBorderWidth(match visual.shape {
        Shape::Rect => 0.0,
        Shape::RoundedRect { .. } | Shape::NotchSilhouette(_) => 1.0,
    });
    match visual.shape {
        Shape::RoundedRect { radius } => {
            layer.setCornerRadius(f64::from(radius.max(0.0)));
        }
        Shape::Rect => layer.setCornerRadius(0.0),
        Shape::NotchSilhouette(dims) => {
            if let LayerHandle::Shape(shape) = handle {
                let frame = shape.frame();
                let bounds = Rect::new(0.0, 0.0, frame.size.width as f32, frame.size.height as f32);
                if let Some(path) = build_notch_path(bounds, dims) {
                    let path_ref: &CGPath = &path;
                    shape.setPath(Some(path_ref));
                }
                let fill = cg_color(theme, visual.bg);
                let stroke = cg_color(theme, visual.border);
                shape.setFillColor(Some(&fill));
                shape.setStrokeColor(Some(&stroke));
            }
        }
    }
    if let LayerHandle::Text(text_layer) = handle {
        let foreground = cg_color(theme, visual.fg);
        text_layer.setForegroundColor(Some(&foreground));
        let size = visual
            .type_role
            .map(|role| type_spec(role).size_pt)
            .unwrap_or(13.0);
        text_layer.setFontSize(f64::from(size));
    }
}

fn build_notch_path(bounds: Rect, dims: NotchShapeDims) -> Option<CFRetained<CGMutablePath>> {
    let points = notch_cgpath_points(bounds, dims);
    let first = points.first()?;
    let path = CGMutablePath::new();
    // SAFETY: `path` is a live mutable Core Graphics path and the transform pointer is null
    // (identity). The points are finite and derived from the silhouette bounds.
    unsafe {
        CGMutablePath::move_to_point(
            Some(&path),
            ptr::null(),
            f64::from(first.x),
            f64::from(first.y),
        );
        for point in points.iter().skip(1) {
            CGMutablePath::add_line_to_point(
                Some(&path),
                ptr::null(),
                f64::from(point.x),
                f64::from(point.y),
            );
        }
    }
    CGMutablePath::close_subpath(Some(&path));
    Some(path)
}

fn apply_spring_animation(
    layer: &CALayer,
    motion: MotionKind,
    spec: MotionSpec,
    ca: &CaSpringParams,
) {
    let animation =
        CASpringAnimation::animationWithKeyPath(Some(&NSString::from_str("transform.scale")));
    let values = ca_spring_values(ca);
    animation.setMass(values[0]);
    animation.setStiffness(values[1]);
    animation.setDamping(values[2]);
    animation.setInitialVelocity(values[3]);
    animation.setDuration(spec.duration);
    animation.setRemovedOnCompletion(true);
    let from = NSNumber::new_f64(0.92);
    let to = NSNumber::new_f64(1.0);
    // SAFETY: `NSNumber` is an Objective-C object accepted by CAAnimation's from/to value
    // setters; both numbers outlive this call and the animation copies them.
    unsafe {
        animation.setFromValue(Some(&from));
        animation.setToValue(Some(&to));
    }
    let animation_key = format!("glance.spring.{motion:?}");
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    layer.addAnimation_forKey(&animation, Some(&NSString::from_str(&animation_key)));
    CATransaction::commit();
}

fn cg_color(theme: ThemeMode, role: ColorRole) -> CFRetained<CGColor> {
    let components = token_color_components(theme, role);
    CGColor::new_srgb(components[0], components[1], components[2], components[3])
}

fn rect_to_cgrect(rect: Rect) -> CGRect {
    CGRect::new(
        CGPoint::new(f64::from(rect.x), f64::from(rect.y)),
        CGSize::new(f64::from(rect.width), f64::from(rect.height)),
    )
}
