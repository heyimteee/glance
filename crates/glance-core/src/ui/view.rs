//! Pure virtual view description with mandatory accessibility metadata on every constructor.

use std::fmt;

use glance_design::geometry::Insets;
use glance_design::motion::MotionKind;
use glance_design::shape::Shape;
use glance_design::tokens::{ColorRole, TypeRole};

use crate::settings_registry::SettingId;
use crate::ui::live::{LiveBindingKey, LiveValue};

/// Stable identity of a node across revisions.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeKey(String);

impl NodeKey {
    /// Creates a non-empty node key.
    pub fn new(key: impl Into<String>) -> Self {
        let key = key.into();
        assert!(!key.is_empty(), "NodeKey must not be empty");
        Self(key)
    }

    /// The key text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for NodeKey {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for NodeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&str> for NodeKey {
    fn from(key: &str) -> Self {
        Self::new(key)
    }
}

impl From<String> for NodeKey {
    fn from(key: String) -> Self {
        Self::new(key)
    }
}

/// Accessibility and rendering role of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Group,
    ScrollArea,
    Text,
    Image,
    Button,
    Toggle,
    Segmented,
    Popup,
    Slider,
    Stepper,
    Custom,
}

impl Role {
    /// Whether this role is a user-operable control that takes focus.
    pub const fn is_interactive(self) -> bool {
        matches!(
            self,
            Self::Button
                | Self::Toggle
                | Self::Segmented
                | Self::Popup
                | Self::Slider
                | Self::Stepper
        )
    }

    /// Stable label used in violation reports and accessibility bridges.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Group => "group",
            Self::ScrollArea => "scroll-area",
            Self::Text => "text",
            Self::Image => "image",
            Self::Button => "button",
            Self::Toggle => "toggle",
            Self::Segmented => "segmented",
            Self::Popup => "popup",
            Self::Slider => "slider",
            Self::Stepper => "stepper",
            Self::Custom => "custom",
        }
    }
}

/// Mandatory accessibility metadata carried by every node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct A11yMeta {
    pub role: Role,
    pub label: String,
    pub help: Option<String>,
    pub value: Option<String>,
}

impl A11yMeta {
    /// Creates metadata with mandatory role and non-empty label.
    pub fn new(role: Role, label: impl Into<String>) -> Self {
        let label = label.into();
        assert!(
            !label.trim().is_empty(),
            "accessibility label must not be empty"
        );
        Self {
            role,
            label,
            help: None,
            value: None,
        }
    }

    /// Sets optional help text.
    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// Sets the value readout.
    pub fn with_value(mut self, value: impl Into<String>) -> Self {
        self.value = Some(value.into());
        self
    }
}

/// Typed user-interaction message dispatched to the host.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ActionId(String);

impl ActionId {
    /// Creates a non-empty action identifier.
    pub fn new(action: impl Into<String>) -> Self {
        let action = action.into();
        assert!(!action.is_empty(), "ActionId must not be empty");
        Self(action)
    }

    /// The action text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for ActionId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for ActionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&str> for ActionId {
    fn from(action: &str) -> Self {
        Self::new(action)
    }
}

impl From<String> for ActionId {
    fn from(action: String) -> Self {
        Self::new(action)
    }
}

/// Typed value carried by one dispatched UI action event.
#[derive(Clone, Debug, PartialEq)]
pub enum ActionValue {
    /// A plain button press with no additional value.
    Trigger,
    /// A toggle's new checked state.
    Bool(bool),
    /// A segmented control, popup or preset selection index.
    Index(usize),
    /// A slider's floating-point value.
    Float(f64),
    /// A stepper or integral control's value.
    Int(i64),
}

/// One typed user interaction drained from a native backend.
#[derive(Clone, Debug, PartialEq)]
pub struct UiActionEvent {
    pub key: NodeKey,
    pub action: ActionId,
    pub value: ActionValue,
}

impl UiActionEvent {
    /// Creates a typed action event for the keyed control.
    pub fn new(key: impl Into<NodeKey>, action: impl Into<ActionId>, value: ActionValue) -> Self {
        Self {
            key: key.into(),
            action: action.into(),
            value,
        }
    }
}

/// Control payload and current value for interactive nodes.
#[derive(Clone, Debug, PartialEq)]
pub enum ControlKind {
    Button {
        action: ActionId,
    },
    Toggle {
        checked: bool,
        action: ActionId,
    },
    Segmented {
        options: Vec<String>,
        selected: usize,
        action: ActionId,
    },
    Popup {
        options: Vec<String>,
        selected: usize,
        action: ActionId,
    },
    Slider {
        min: f32,
        max: f32,
        step: f32,
        value: f32,
        readout: String,
        action: ActionId,
    },
    Stepper {
        min: f32,
        max: f32,
        step: f32,
        value: f32,
        suffix: String,
        action: ActionId,
    },
    Custom {
        kind: String,
    },
}

impl ControlKind {
    /// The action emitted by this control, if it has one.
    pub fn action(&self) -> Option<&ActionId> {
        match self {
            Self::Button { action }
            | Self::Toggle { action, .. }
            | Self::Segmented { action, .. }
            | Self::Popup { action, .. }
            | Self::Slider { action, .. }
            | Self::Stepper { action, .. } => Some(action),
            Self::Custom { .. } => None,
        }
    }
}

/// Structural kind of a view node.
#[derive(Clone, Debug, PartialEq)]
pub enum ViewKind {
    Container,
    Scroll,
    Text,
    Image,
    Control(ControlKind),
    LiveLeaf {
        binding: LiveBindingKey,
        initial: LiveValue,
    },
    Spacer,
}

/// Main-axis direction for flex containers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlexDirection {
    Row,
    Column,
}

/// Cross-axis alignment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
    Stretch,
}

/// Main-axis justification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Justify {
    Start,
    Center,
    End,
    SpaceBetween,
}

/// Size constraint used by [`LayoutStyle`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dim {
    Auto,
    Px(f32),
    Fill,
}

/// Layout properties handed to Taffy.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutStyle {
    pub direction: FlexDirection,
    pub gap: f32,
    pub padding: Insets,
    pub align: Align,
    pub justify: Justify,
    pub width: Dim,
    pub height: Dim,
    pub min_width: Dim,
    pub min_height: Dim,
    pub max_width: Dim,
    pub max_height: Dim,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub clip: bool,
}

impl Default for LayoutStyle {
    fn default() -> Self {
        Self {
            direction: FlexDirection::Column,
            gap: 0.0,
            padding: Insets::default(),
            align: Align::Stretch,
            justify: Justify::Start,
            width: Dim::Auto,
            height: Dim::Auto,
            min_width: Dim::Auto,
            min_height: Dim::Auto,
            max_width: Dim::Auto,
            max_height: Dim::Auto,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            clip: false,
        }
    }
}

impl LayoutStyle {
    pub fn row() -> Self {
        Self {
            direction: FlexDirection::Row,
            ..Self::default()
        }
    }

    pub fn column() -> Self {
        Self::default()
    }

    pub fn gap(mut self, gap: f32) -> Self {
        self.gap = gap;
        self
    }

    pub fn padding(mut self, padding: Insets) -> Self {
        self.padding = padding;
        self
    }

    pub fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    pub fn justify(mut self, justify: Justify) -> Self {
        self.justify = justify;
        self
    }

    pub fn width(mut self, width: Dim) -> Self {
        self.width = width;
        self
    }

    pub fn height(mut self, height: Dim) -> Self {
        self.height = height;
        self
    }

    pub fn min_width(mut self, width: Dim) -> Self {
        self.min_width = width;
        self
    }

    pub fn min_height(mut self, height: Dim) -> Self {
        self.min_height = height;
        self
    }

    pub fn max_width(mut self, width: Dim) -> Self {
        self.max_width = width;
        self
    }

    pub fn max_height(mut self, height: Dim) -> Self {
        self.max_height = height;
        self
    }

    pub fn grow(mut self, grow: f32) -> Self {
        self.flex_grow = grow;
        self
    }

    pub fn shrink(mut self, shrink: f32) -> Self {
        self.flex_shrink = shrink;
        self
    }

    pub fn flex_grow(mut self, grow: f32) -> Self {
        self.flex_grow = grow;
        self
    }

    pub fn flex_shrink(mut self, shrink: f32) -> Self {
        self.flex_shrink = shrink;
        self
    }

    pub fn clip(mut self, clip: bool) -> Self {
        self.clip = clip;
        self
    }
}

/// Token-only visual properties. Raw RGB is unrepresentable outside the token table.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VisualStyle {
    pub bg: ColorRole,
    pub fg: ColorRole,
    pub border: ColorRole,
    pub shape: Shape,
    pub motion: Option<MotionKind>,
    pub type_role: Option<TypeRole>,
    pub visible: bool,
}

impl Default for VisualStyle {
    fn default() -> Self {
        Self {
            bg: ColorRole::Background,
            fg: ColorRole::Ink,
            border: ColorRole::Border,
            shape: Shape::Rect,
            motion: None,
            type_role: None,
            visible: true,
        }
    }
}

impl VisualStyle {
    pub fn bg(mut self, bg: ColorRole) -> Self {
        self.bg = bg;
        self
    }

    pub fn fg(mut self, fg: ColorRole) -> Self {
        self.fg = fg;
        self
    }

    pub fn border(mut self, border: ColorRole) -> Self {
        self.border = border;
        self
    }

    pub fn shape(mut self, shape: Shape) -> Self {
        self.shape = shape;
        self
    }

    pub fn motion(mut self, motion: MotionKind) -> Self {
        self.motion = Some(motion);
        self
    }

    pub fn type_role(mut self, type_role: TypeRole) -> Self {
        self.type_role = Some(type_role);
        self
    }

    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }
}

/// Pure declarative node. Every constructor requires a key and non-empty accessibility label;
/// there is no public unlabeled constructor.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub key: NodeKey,
    pub kind: ViewKind,
    pub a11y: A11yMeta,
    pub layout: LayoutStyle,
    pub visual: VisualStyle,
    /// Text content for text leaves or icon/source token for image leaves.
    pub content: Option<String>,
    /// Persisted setting described by this node, when it renders a registry row.
    pub setting: Option<SettingId>,
    pub children: Vec<View>,
}

impl View {
    fn new(
        key: impl Into<NodeKey>,
        kind: ViewKind,
        a11y: A11yMeta,
        content: Option<String>,
    ) -> Self {
        Self {
            key: key.into(),
            kind,
            a11y,
            layout: LayoutStyle::default(),
            visual: VisualStyle::default(),
            content,
            setting: None,
            children: Vec::new(),
        }
    }

    pub fn group(key: impl Into<NodeKey>, label: impl Into<String>) -> Self {
        Self::new(
            key,
            ViewKind::Container,
            A11yMeta::new(Role::Group, label),
            None,
        )
    }

    pub fn scroll(key: impl Into<NodeKey>, label: impl Into<String>) -> Self {
        let mut view = Self::new(
            key,
            ViewKind::Scroll,
            A11yMeta::new(Role::ScrollArea, label),
            None,
        );
        view.layout = LayoutStyle::column().clip(true);
        view
    }

    pub fn text(key: impl Into<NodeKey>, text: impl Into<String>) -> Self {
        let text = text.into();
        Self::new(
            key,
            ViewKind::Text,
            A11yMeta::new(Role::Text, text.clone()),
            Some(text),
        )
    }

    pub fn image(
        key: impl Into<NodeKey>,
        alt_label: impl Into<String>,
        icon_or_id: impl Into<String>,
    ) -> Self {
        let icon_or_id = icon_or_id.into();
        assert!(
            !icon_or_id.is_empty(),
            "image icon or identifier must not be empty"
        );
        Self::new(
            key,
            ViewKind::Image,
            A11yMeta::new(Role::Image, alt_label),
            Some(icon_or_id),
        )
    }

    pub fn button(
        key: impl Into<NodeKey>,
        label: impl Into<String>,
        action: impl Into<ActionId>,
    ) -> Self {
        Self::new(
            key,
            ViewKind::Control(ControlKind::Button {
                action: action.into(),
            }),
            A11yMeta::new(Role::Button, label),
            None,
        )
    }

    pub fn toggle(
        key: impl Into<NodeKey>,
        label: impl Into<String>,
        checked: bool,
        action: impl Into<ActionId>,
    ) -> Self {
        let meta =
            A11yMeta::new(Role::Toggle, label).with_value(if checked { "On" } else { "Off" });
        Self::new(
            key,
            ViewKind::Control(ControlKind::Toggle {
                checked,
                action: action.into(),
            }),
            meta,
            None,
        )
    }

    pub fn segmented(
        key: impl Into<NodeKey>,
        label: impl Into<String>,
        options: impl IntoIterator<Item = impl Into<String>>,
        selected: usize,
        action: impl Into<ActionId>,
    ) -> Self {
        let options: Vec<String> = options.into_iter().map(Into::into).collect();
        assert!(!options.is_empty(), "segmented control needs options");
        assert!(
            selected < options.len(),
            "segmented selection must index an option"
        );
        let value = options[selected].clone();
        let meta = A11yMeta::new(Role::Segmented, label).with_value(value);
        Self::new(
            key,
            ViewKind::Control(ControlKind::Segmented {
                options,
                selected,
                action: action.into(),
            }),
            meta,
            None,
        )
    }

    pub fn popup(
        key: impl Into<NodeKey>,
        label: impl Into<String>,
        options: impl IntoIterator<Item = impl Into<String>>,
        selected: usize,
        action: impl Into<ActionId>,
    ) -> Self {
        let options: Vec<String> = options.into_iter().map(Into::into).collect();
        assert!(!options.is_empty(), "popup needs options");
        assert!(
            selected < options.len(),
            "popup selection must index an option"
        );
        let value = options[selected].clone();
        let meta = A11yMeta::new(Role::Popup, label).with_value(value);
        Self::new(
            key,
            ViewKind::Control(ControlKind::Popup {
                options,
                selected,
                action: action.into(),
            }),
            meta,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn slider(
        key: impl Into<NodeKey>,
        label: impl Into<String>,
        min: f32,
        max: f32,
        step: f32,
        value: f32,
        readout: impl Into<String>,
        action: impl Into<ActionId>,
    ) -> Self {
        let readout = readout.into();
        let meta = A11yMeta::new(Role::Slider, label).with_value(readout.clone());
        Self::new(
            key,
            ViewKind::Control(ControlKind::Slider {
                min,
                max,
                step,
                value,
                readout,
                action: action.into(),
            }),
            meta,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stepper(
        key: impl Into<NodeKey>,
        label: impl Into<String>,
        min: f32,
        max: f32,
        step: f32,
        value: f32,
        suffix: impl Into<String>,
        action: impl Into<ActionId>,
    ) -> Self {
        let suffix = suffix.into();
        let meta = A11yMeta::new(Role::Stepper, label).with_value(format!("{value}{suffix}"));
        Self::new(
            key,
            ViewKind::Control(ControlKind::Stepper {
                min,
                max,
                step,
                value,
                suffix,
                action: action.into(),
            }),
            meta,
            None,
        )
    }

    pub fn live_text(
        key: impl Into<NodeKey>,
        binding: impl Into<LiveBindingKey>,
        label: impl Into<String>,
        initial: impl Into<String>,
    ) -> Self {
        let initial = initial.into();
        let meta = A11yMeta::new(Role::Text, label).with_value(initial.clone());
        Self::new(
            key,
            ViewKind::LiveLeaf {
                binding: binding.into(),
                initial: LiveValue::Text(initial),
            },
            meta,
            None,
        )
    }

    pub fn live_synth(
        key: impl Into<NodeKey>,
        binding: impl Into<LiveBindingKey>,
        label: impl Into<String>,
        bars: [f32; 3],
    ) -> Self {
        Self::new(
            key,
            ViewKind::LiveLeaf {
                binding: binding.into(),
                initial: LiveValue::SynthBars(bars),
            },
            A11yMeta::new(Role::Text, label),
            None,
        )
    }

    pub fn live_progress(
        key: impl Into<NodeKey>,
        binding: impl Into<LiveBindingKey>,
        label: impl Into<String>,
        initial: f32,
    ) -> Self {
        let meta = A11yMeta::new(Role::Text, label).with_value(format!("{:.0}%", initial * 100.0));
        Self::new(
            key,
            ViewKind::LiveLeaf {
                binding: binding.into(),
                initial: LiveValue::Progress(initial),
            },
            meta,
            None,
        )
    }

    pub fn custom(
        key: impl Into<NodeKey>,
        label: impl Into<String>,
        kind: impl Into<String>,
    ) -> Self {
        let kind = kind.into();
        assert!(!kind.is_empty(), "custom control kind must not be empty");
        Self::new(
            key,
            ViewKind::Control(ControlKind::Custom { kind }),
            A11yMeta::new(Role::Custom, label),
            None,
        )
    }

    pub fn spacer(key: impl Into<NodeKey>) -> Self {
        Self::new(
            key,
            ViewKind::Spacer,
            A11yMeta::new(Role::Group, "Spacer"),
            None,
        )
    }

    pub fn with_layout(mut self, layout: LayoutStyle) -> Self {
        self.layout = layout;
        self
    }

    pub fn with_visual(mut self, visual: VisualStyle) -> Self {
        self.visual = visual;
        self
    }

    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        let help = help.into();
        if !help.trim().is_empty() {
            self.a11y.help = Some(help);
        }
        self
    }

    pub fn with_value(mut self, value: impl Into<String>) -> Self {
        self.a11y.value = Some(value.into());
        self
    }

    pub fn with_setting(mut self, setting: SettingId) -> Self {
        self.setting = Some(setting);
        self
    }

    pub fn with_child(mut self, child: View) -> Self {
        self.children.push(child);
        self
    }

    pub fn with_children(mut self, children: impl IntoIterator<Item = View>) -> Self {
        self.children.extend(children);
        self
    }

    pub fn with_motion(mut self, motion: MotionKind) -> Self {
        self.visual.motion = Some(motion);
        self
    }

    /// Whether this view is an interactive control.
    pub fn is_interactive(&self) -> bool {
        self.a11y.role.is_interactive()
    }
}
