//! AppKit control backend: one real `NSView`/`NSControl` handle per keyed `NodeKey`, with zero
//! Metal or `CAMetalLayer` usage. Text and live values update in place; page switches hide or
//! remove handles without recreating siblings.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSBezelStyle, NSButton, NSButtonType, NSColor, NSControlStateValueOff,
    NSControlStateValueOn, NSPopUpButton, NSScrollView, NSSegmentedControl, NSSlider, NSTextField,
    NSUserInterfaceItemIdentification, NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSString};

use glance_core::ui::{
    ActionId, ActionValue, ControlKind, InvariantViolation, LaidOutNode, LiveBindingKey, LiveValue,
    NodeKey, Patch, PatchList, UiActionEvent, UiTree, ViewKind, VisualStyle,
};
use glance_design::geometry::Rect;
use glance_design::tokens::{ColorRole, ThemeMode};

use crate::backend::{BackendError, UiBackend, handle_violations, token_color_components};
use crate::macos::{objc_guard, objc_guard_void};

enum Handle {
    View(Retained<NSView>),
    Scroll(Retained<NSScrollView>),
    Text(Retained<NSTextField>),
    Button(Retained<NSButton>),
    Segmented(Retained<NSSegmentedControl>),
    Popup(Retained<NSPopUpButton>),
    Slider(Retained<NSSlider>),
}

impl Handle {
    fn view(&self) -> &NSView {
        match self {
            Self::View(view) => view,
            Self::Scroll(view) => view,
            Self::Text(view) => view,
            Self::Button(view) => view,
            Self::Segmented(view) => view,
            Self::Popup(view) => view,
            Self::Slider(view) => view,
        }
    }
}

struct HandleEntry {
    handle: Handle,
    binding: Option<LiveBindingKey>,
    /// Retained for AppKit's weak target pointer until the handle is removed or torn down.
    _action_target: Option<Retained<ActionTarget>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActionControlKind {
    Button,
    Toggle,
    Segmented,
    Popup,
    Slider,
}

struct ActionTargetIvars {
    key: NodeKey,
    action: ActionId,
    kind: ActionControlKind,
    events: Arc<Mutex<Vec<UiActionEvent>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceUiActionTarget"]
    #[ivars = ActionTargetIvars]
    struct ActionTarget;

    unsafe impl NSObjectProtocol for ActionTarget {}

    impl ActionTarget {
        #[unsafe(method(glanceAction:))]
        fn glance_action(&self, sender: Option<&AnyObject>) {
            crate::macos::objc_guard_void("glance-ui-native.appkit.action", || {
                let ivars = self.ivars();
                let value = match ivars.kind {
                    ActionControlKind::Button => Some(ActionValue::Trigger),
                    ActionControlKind::Toggle => sender
                        .and_then(|sender| sender.downcast_ref::<NSButton>())
                        .map(|button| {
                            ActionValue::Bool(button.state() == NSControlStateValueOn)
                        }),
                    ActionControlKind::Segmented => sender
                        .and_then(|sender| sender.downcast_ref::<NSSegmentedControl>())
                        .map(|segmented| {
                            ActionValue::Index(
                                usize::try_from(segmented.selectedSegment()).unwrap_or(0),
                            )
                        }),
                    ActionControlKind::Popup => sender
                        .and_then(|sender| sender.downcast_ref::<NSPopUpButton>())
                        .map(|popup| {
                            ActionValue::Index(
                                usize::try_from(popup.indexOfSelectedItem()).unwrap_or(0),
                            )
                        }),
                    ActionControlKind::Slider => sender
                        .and_then(|sender| sender.downcast_ref::<NSSlider>())
                        .map(|slider| ActionValue::Float(slider.doubleValue())),
                };
                let Some(value) = value else {
                    return;
                };
                if let Ok(mut events) = ivars.events.lock() {
                    events.push(UiActionEvent {
                        key: ivars.key.clone(),
                        action: ivars.action.clone(),
                        value,
                    });
                }
            });
        }
    }
);

impl ActionTarget {
    fn new(
        mtm: MainThreadMarker,
        key: NodeKey,
        action: ActionId,
        kind: ActionControlKind,
        events: Arc<Mutex<Vec<UiActionEvent>>>,
    ) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(ActionTargetIvars {
            key,
            action,
            kind,
            events,
        });
        // SAFETY: `GlanceUiActionTarget` inherits `NSObject`; its ivars were initialized by
        // `set_ivars` on the main thread and `init` is the designated superclass initializer.
        unsafe { msg_send![super(this), init] }
    }
}

/// Real AppKit view/control table keyed by `NodeKey`.
pub struct AppKitBackend {
    mtm: MainThreadMarker,
    theme: ThemeMode,
    handles: HashMap<NodeKey, HandleEntry>,
    live_bindings: HashMap<LiveBindingKey, NodeKey>,
    action_events: Arc<Mutex<Vec<UiActionEvent>>>,
    root_key: Option<NodeKey>,
}

impl AppKitBackend {
    pub fn new(mtm: MainThreadMarker) -> Self {
        Self::with_theme(mtm, ThemeMode::Dark)
    }

    pub fn with_theme(mtm: MainThreadMarker, theme: ThemeMode) -> Self {
        Self {
            mtm,
            theme,
            handles: HashMap::new(),
            live_bindings: HashMap::new(),
            action_events: Arc::new(Mutex::new(Vec::new())),
            root_key: None,
        }
    }

    pub fn root_view(&self) -> Option<&NSView> {
        self.root_key
            .as_ref()
            .and_then(|key| self.handles.get(key))
            .map(|entry| entry.handle.view())
    }

    fn apply_inner(&mut self, patches: &PatchList) -> Result<(), BackendError> {
        for patch in patches {
            match patch {
                Patch::Create {
                    key, parent, node, ..
                } => {
                    let handle = create_handle(self.mtm, node, self.theme);
                    configure_common(handle.view(), node);
                    style_handle(&handle, self.theme, node.visual);
                    let action_target = self.attach_action_target(&handle, key, node);
                    let binding = match &node.kind {
                        ViewKind::LiveLeaf { binding, .. } => {
                            self.live_bindings.insert(binding.clone(), key.clone());
                            Some(binding.clone())
                        }
                        _ => None,
                    };
                    if let Some(parent_key) = parent {
                        let Some(parent_entry) = self.handles.get(parent_key) else {
                            return Err(BackendError::new(format!(
                                "create {key} with unknown parent {parent_key}"
                            )));
                        };
                        parent_entry.handle.view().addSubview(handle.view());
                    } else {
                        self.root_key = Some(key.clone());
                    }
                    self.handles.insert(
                        key.clone(),
                        HandleEntry {
                            handle,
                            binding,
                            _action_target: action_target,
                        },
                    );
                }
                Patch::UpdateFrame { key, rect } => {
                    let Some(entry) = self.handles.get(key) else {
                        return Err(BackendError::new(format!(
                            "frame update for unknown handle {key}"
                        )));
                    };
                    entry.handle.view().setFrame(rect_to_cgrect(*rect));
                }
                Patch::UpdateStyle { key, visual } => {
                    let Some(entry) = self.handles.get(key) else {
                        return Err(BackendError::new(format!(
                            "style update for unknown handle {key}"
                        )));
                    };
                    style_handle(&entry.handle, self.theme, *visual);
                }
                Patch::UpdateControl { key, control } => {
                    let Some(entry) = self.handles.get(key) else {
                        return Err(BackendError::new(format!(
                            "control update for unknown handle {key}"
                        )));
                    };
                    apply_control(&entry.handle, control);
                }
                Patch::UpdateText { key, text } => {
                    let Some(entry) = self.handles.get(key) else {
                        return Err(BackendError::new(format!(
                            "text update for unknown handle {key}"
                        )));
                    };
                    update_text(&entry.handle, text);
                }
                Patch::SetVisibility { key, visible } => {
                    let Some(entry) = self.handles.get(key) else {
                        return Err(BackendError::new(format!(
                            "visibility update for unknown handle {key}"
                        )));
                    };
                    entry.handle.view().setHidden(!visible);
                }
                Patch::AnimateSpring { key, .. } => {
                    if !self.handles.contains_key(key) {
                        return Err(BackendError::new(format!(
                            "animation for unknown handle {key}"
                        )));
                    }
                }
                Patch::Reorder { parent, keys } => {
                    if let Some(parent_key) = parent
                        && !self.handles.contains_key(parent_key)
                    {
                        return Err(BackendError::new(format!(
                            "reorder for unknown parent {parent_key}"
                        )));
                    }
                    for key in keys {
                        if !self.handles.contains_key(key) {
                            return Err(BackendError::new(format!(
                                "reorder for unknown handle {key}"
                            )));
                        }
                    }
                }
                Patch::Remove { key } => {
                    let Some(entry) = self.handles.remove(key) else {
                        return Err(BackendError::new(format!(
                            "remove for unknown handle {key}"
                        )));
                    };
                    if let Some(binding) = entry.binding {
                        self.live_bindings.remove(&binding);
                    }
                    detach_action_target(&entry.handle);
                    entry.handle.view().removeFromSuperview();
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
        let Some(key) = self.live_bindings.get(binding) else {
            return Ok(false);
        };
        let Some(entry) = self.handles.get(key) else {
            return Ok(false);
        };
        match &entry.handle {
            Handle::Text(field) => {
                let text = match value {
                    LiveValue::Text(text) => text.clone(),
                    LiveValue::Progress(progress) => format!("{:.0}%", progress * 100.0),
                    LiveValue::SynthBars(bars) => {
                        format!("{:.2} {:.2} {:.2}", bars[0], bars[1], bars[2])
                    }
                };
                field.setStringValue(&NSString::from_str(&text));
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn attach_action_target(
        &self,
        handle: &Handle,
        key: &NodeKey,
        node: &LaidOutNode,
    ) -> Option<Retained<ActionTarget>> {
        let ViewKind::Control(control) = &node.kind else {
            return None;
        };
        let kind = match control {
            ControlKind::Button { .. } => ActionControlKind::Button,
            ControlKind::Toggle { .. } => ActionControlKind::Toggle,
            ControlKind::Segmented { .. } => ActionControlKind::Segmented,
            ControlKind::Popup { .. } => ActionControlKind::Popup,
            ControlKind::Slider { .. } => ActionControlKind::Slider,
            ControlKind::Stepper { .. } | ControlKind::Custom { .. } => return None,
        };
        let action = control.action()?.clone();
        let target = ActionTarget::new(
            self.mtm,
            key.clone(),
            action,
            kind,
            Arc::clone(&self.action_events),
        );
        let selector = sel!(glanceAction:);
        match handle {
            Handle::Button(button) => {
                // SAFETY: `target` is a live main-thread `GlanceUiActionTarget` retained in the
                // handle entry, and `glanceAction:` is its declared Objective-C selector.
                unsafe {
                    button.setTarget(Some(&target));
                    button.setAction(Some(selector));
                }
            }
            Handle::Segmented(segmented) => {
                // SAFETY: `target` is retained by the handle entry and the selector is declared.
                unsafe {
                    segmented.setTarget(Some(&target));
                    segmented.setAction(Some(selector));
                }
            }
            Handle::Popup(popup) => {
                // SAFETY: `target` is retained by the handle entry and the selector is declared.
                unsafe {
                    popup.setTarget(Some(&target));
                    popup.setAction(Some(selector));
                }
            }
            Handle::Slider(slider) => {
                // SAFETY: `target` is retained by the handle entry and the selector is declared.
                unsafe {
                    slider.setTarget(Some(&target));
                    slider.setAction(Some(selector));
                }
            }
            Handle::View(_) | Handle::Scroll(_) | Handle::Text(_) => return None,
        }
        Some(target)
    }
}

fn detach_action_target(handle: &Handle) {
    match handle {
        Handle::Button(button) => {
            // SAFETY: clearing a weak target and selector on a live control is valid.
            unsafe {
                button.setTarget(None);
                button.setAction(None);
            }
        }
        Handle::Segmented(segmented) => {
            // SAFETY: clearing a weak target and selector on a live control is valid.
            unsafe {
                segmented.setTarget(None);
                segmented.setAction(None);
            }
        }
        Handle::Popup(popup) => {
            // SAFETY: clearing a weak target and selector on a live control is valid.
            unsafe {
                popup.setTarget(None);
                popup.setAction(None);
            }
        }
        Handle::Slider(slider) => {
            // SAFETY: clearing a weak target and selector on a live control is valid.
            unsafe {
                slider.setTarget(None);
                slider.setAction(None);
            }
        }
        Handle::View(_) | Handle::Scroll(_) | Handle::Text(_) => {}
    }
}

impl UiBackend for AppKitBackend {
    fn apply(&mut self, patches: &PatchList) -> Result<(), BackendError> {
        objc_guard(
            "glance-ui-native.appkit.apply",
            Err(BackendError::new(
                "contained panic while applying AppKit patches",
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
            "glance-ui-native.appkit.apply_live",
            Err(BackendError::new(
                "contained panic while applying an AppKit live update",
            )),
            || self.apply_live_inner(binding, value),
        )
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
        let actual_live: Vec<NodeKey> = self.live_bindings.values().cloned().collect();
        violations.extend(handle_violations(&expected_live, &actual_live));
        violations
    }

    fn drain_actions(&mut self) -> Vec<UiActionEvent> {
        self.action_events
            .lock()
            .map(|mut events| std::mem::take(&mut *events))
            .unwrap_or_default()
    }

    fn teardown(&mut self) {
        objc_guard_void("glance-ui-native.appkit.teardown", || {
            for entry in self.handles.values() {
                detach_action_target(&entry.handle);
                entry.handle.view().removeFromSuperview();
            }
            self.handles.clear();
            self.live_bindings.clear();
            self.root_key = None;
            if let Ok(mut events) = self.action_events.lock() {
                events.clear();
            }
        });
    }
}

fn create_handle(mtm: MainThreadMarker, node: &LaidOutNode, theme: ThemeMode) -> Handle {
    match &node.kind {
        ViewKind::Scroll => Handle::Scroll(NSScrollView::new(mtm)),
        ViewKind::Text => {
            let field = NSTextField::new(mtm);
            configure_label(&field, node.content.as_deref().unwrap_or(&node.a11y.label));
            Handle::Text(field)
        }
        ViewKind::Image | ViewKind::Spacer | ViewKind::Container => Handle::View(NSView::new(mtm)),
        ViewKind::LiveLeaf { initial, .. } => {
            let field = NSTextField::new(mtm);
            configure_label(&field, &initial.text());
            Handle::Text(field)
        }
        ViewKind::Control(control) => create_control(mtm, node, control, theme),
    }
}

fn create_control(
    mtm: MainThreadMarker,
    node: &LaidOutNode,
    control: &ControlKind,
    theme: ThemeMode,
) -> Handle {
    match control {
        ControlKind::Button { .. } => {
            let button = NSButton::new(mtm);
            button.setTitle(&NSString::from_str(&node.a11y.label));
            button.setBezelStyle(NSBezelStyle::Push);
            apply_button_tint(&button, theme, node.visual.fg);
            Handle::Button(button)
        }
        ControlKind::Toggle { checked, .. } => {
            let button = NSButton::new(mtm);
            button.setButtonType(NSButtonType::Switch);
            button.setTitle(&NSString::from_str(&node.a11y.label));
            button.setState(if *checked {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            Handle::Button(button)
        }
        ControlKind::Segmented {
            options, selected, ..
        } => {
            let segmented = NSSegmentedControl::new(mtm);
            segmented.setSegmentCount(options.len() as isize);
            for (index, option) in options.iter().enumerate() {
                segmented.setLabel_forSegment(&NSString::from_str(option), index as isize);
            }
            segmented.setSelectedSegment(*selected as isize);
            let color = ns_color(theme, ColorRole::Accent);
            let color_ref: &NSColor = &color;
            segmented.setSelectedSegmentBezelColor(Some(color_ref));
            Handle::Segmented(segmented)
        }
        ControlKind::Popup {
            options, selected, ..
        } => {
            let popup = NSPopUpButton::new(mtm);
            let titles: Vec<Retained<NSString>> = options
                .iter()
                .map(|option| NSString::from_str(option))
                .collect();
            popup.addItemsWithTitles(&NSArray::from_retained_slice(&titles));
            popup.selectItemAtIndex(*selected as isize);
            Handle::Popup(popup)
        }
        ControlKind::Slider {
            min, max, value, ..
        } => {
            let slider = NSSlider::new(mtm);
            slider.setMinValue(f64::from(*min));
            slider.setMaxValue(f64::from(*max));
            slider.setDoubleValue(f64::from(*value));
            Handle::Slider(slider)
        }
        ControlKind::Stepper { value, suffix, .. } => {
            let field = NSTextField::new(mtm);
            configure_label(&field, &format!("{value}{suffix}"));
            Handle::Text(field)
        }
        ControlKind::Custom { .. } => Handle::View(NSView::new(mtm)),
    }
}

fn configure_label(field: &NSTextField, text: &str) {
    field.setEditable(false);
    field.setSelectable(false);
    field.setBezeled(false);
    field.setDrawsBackground(false);
    field.setStringValue(&NSString::from_str(text));
}

fn configure_common(view: &NSView, node: &LaidOutNode) {
    view.setFrame(rect_to_cgrect(node.rect));
    view.setHidden(!node.visible);
    let label = NSString::from_str(&node.a11y.label);
    let label_ref: &NSString = &label;
    view.setAccessibilityLabel(Some(label_ref));
    let identifier = NSString::from_str(node.key.as_str());
    let identifier_ref: &NSString = &identifier;
    view.setAccessibilityIdentifier(Some(identifier_ref));
    view.setIdentifier(Some(identifier_ref));
    if let Some(help) = &node.a11y.help {
        let help_string = NSString::from_str(help);
        let help_ref: &NSString = &help_string;
        view.setAccessibilityHelp(Some(help_ref));
    }
}

fn update_text(handle: &Handle, text: &str) {
    let value = NSString::from_str(text);
    let value_ref: &NSString = &value;
    match handle {
        Handle::Text(field) => field.setStringValue(value_ref),
        Handle::Button(button) => button.setTitle(value_ref),
        _ => handle.view().setAccessibilityLabel(Some(value_ref)),
    }
}

fn apply_control(handle: &Handle, control: &ControlKind) {
    match (handle, control) {
        (Handle::Button(button), ControlKind::Toggle { checked, .. }) => {
            button.setState(if *checked {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            })
        }
        (Handle::Segmented(segmented), ControlKind::Segmented { selected, .. }) => {
            segmented.setSelectedSegment(*selected as isize)
        }
        (Handle::Popup(popup), ControlKind::Popup { selected, .. }) => {
            popup.selectItemAtIndex(*selected as isize)
        }
        (
            Handle::Slider(slider),
            ControlKind::Slider {
                min, max, value, ..
            },
        ) => {
            slider.setMinValue(f64::from(*min));
            slider.setMaxValue(f64::from(*max));
            slider.setDoubleValue(f64::from(*value));
        }
        (Handle::Text(field), ControlKind::Stepper { value, suffix, .. }) => {
            field.setStringValue(&NSString::from_str(&format!("{value}{suffix}")))
        }
        _ => {}
    }
}

fn style_handle(handle: &Handle, theme: ThemeMode, visual: VisualStyle) {
    match handle {
        Handle::Text(field) => {
            let color = ns_color(theme, visual.fg);
            let color_ref: &NSColor = &color;
            field.setTextColor(Some(color_ref));
        }
        Handle::Button(button) => apply_button_tint(button, theme, visual.fg),
        Handle::Segmented(segmented) => {
            let color = ns_color(theme, visual.bg);
            let color_ref: &NSColor = &color;
            segmented.setSelectedSegmentBezelColor(Some(color_ref));
        }
        Handle::View(_) | Handle::Scroll(_) | Handle::Popup(_) | Handle::Slider(_) => {}
    }
}

fn apply_button_tint(button: &NSButton, theme: ThemeMode, role: ColorRole) {
    let color = ns_color(theme, role);
    let color_ref: &NSColor = &color;
    button.setContentTintColor(Some(color_ref));
}

fn ns_color(theme: ThemeMode, role: ColorRole) -> Retained<NSColor> {
    let components = token_color_components(theme, role);
    NSColor::colorWithSRGBRed_green_blue_alpha(
        components[0],
        components[1],
        components[2],
        components[3],
    )
}

fn rect_to_cgrect(rect: Rect) -> CGRect {
    CGRect::new(
        CGPoint::new(f64::from(rect.x), f64::from(rect.y)),
        CGSize::new(f64::from(rect.width), f64::from(rect.height)),
    )
}
