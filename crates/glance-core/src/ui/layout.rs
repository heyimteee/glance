//! One layout owner: maps pure [`View`] trees through Taffy into immutable laid-out trees.

use std::collections::HashMap;

use glance_design::geometry::{Rect, Size};
use glance_design::tokens::TypeRole;
use taffy::{
    AlignContent, AlignItems, AvailableSpace, Dimension, FlexDirection as TaffyFlexDirection,
    LengthPercentage, LengthPercentageAuto, NodeId, Overflow, Style as TaffyStyle, TaffyTree,
};

use crate::settings_registry::SettingId;
use crate::ui::live::LiveValue;
use crate::ui::view::{
    A11yMeta, Align, ControlKind, Dim, FlexDirection, Justify, LayoutStyle, NodeKey, Role, View,
    ViewKind, VisualStyle,
};

/// Injectable text/leaf measurement used by the layout engine.
pub trait MeasureText {
    /// Returns the intrinsic logical size of a leaf view given available space.
    fn measure(&self, view: &View, available: Size) -> Size;
}

/// Deterministic headless text/control measurement for Linux tests and fixtures.
#[derive(Clone, Copy, Debug, Default)]
pub struct DefaultTestMeasurer;

impl MeasureText for DefaultTestMeasurer {
    fn measure(&self, view: &View, available: Size) -> Size {
        let available_width = if available.width.is_finite() && available.width > 0.0 {
            available.width
        } else {
            f32::INFINITY
        };
        match &view.kind {
            ViewKind::Text => {
                let role = view.visual.type_role.unwrap_or(TypeRole::Body);
                let text = view.content.as_deref().unwrap_or(" ");
                measure_text(text, role, available_width)
            }
            ViewKind::Image => Size::new(24.0, 24.0),
            ViewKind::LiveLeaf { initial, .. } => match initial {
                LiveValue::Text(text) => {
                    let role = view.visual.type_role.unwrap_or(TypeRole::Body);
                    measure_text(text, role, available_width)
                }
                LiveValue::Progress(_) => Size::new(120.0, 8.0),
                LiveValue::SynthBars(_) => Size::new(48.0, 18.0),
            },
            ViewKind::Control(control) => match control {
                ControlKind::Button { .. } => {
                    Size::new(text_width(&view.a11y.label, TypeRole::Label) + 24.0, 28.0)
                }
                ControlKind::Toggle { .. } => Size::new(46.0, 24.0),
                ControlKind::Segmented { options, .. } => {
                    let labels: f32 = options
                        .iter()
                        .map(|option| text_width(option, TypeRole::Label) + 16.0)
                        .sum();
                    Size::new(labels.max(72.0), 28.0)
                }
                ControlKind::Popup { options, .. } => {
                    let widest = options
                        .iter()
                        .map(|option| text_width(option, TypeRole::Label))
                        .fold(0.0f32, f32::max);
                    Size::new(widest + 32.0, 28.0)
                }
                ControlKind::Slider { .. } => Size::new(180.0, 24.0),
                ControlKind::Stepper { .. } => Size::new(120.0, 28.0),
                ControlKind::Custom { .. } => Size::new(160.0, 96.0),
            },
            ViewKind::Container | ViewKind::Scroll | ViewKind::Spacer => Size::new(0.0, 0.0),
        }
    }
}

fn text_width(text: &str, role: TypeRole) -> f32 {
    let spec = glance_design::tokens::type_spec(role);
    let chars = text.chars().count().max(1) as f32;
    chars * spec.size_pt * 0.56
}

fn measure_text(text: &str, role: TypeRole, available_width: f32) -> Size {
    let spec = glance_design::tokens::type_spec(role);
    let char_width = (spec.size_pt * 0.56).max(1.0);
    let lines: Vec<&str> = text.split('\n').collect();
    let longest = lines
        .iter()
        .map(|line| line.chars().count().max(1))
        .max()
        .unwrap_or(1) as f32;
    let mut width = (longest * char_width).max(1.0);
    let mut height = (lines.len().max(1) as f32 * spec.line_height_pt).max(spec.line_height_pt);
    if available_width.is_finite() && available_width > 0.0 && width > available_width {
        let wrapped = (width / available_width).ceil().max(1.0);
        width = available_width;
        height = wrapped * spec.line_height_pt;
    }
    Size::new(width, height)
}

/// One laid-out node in paint order, carrying enough metadata for layout, hit-testing,
/// accessibility, reconciliation and invariant checks.
#[derive(Clone, Debug, PartialEq)]
pub struct LaidOutNode {
    pub key: NodeKey,
    pub role: Role,
    pub kind: ViewKind,
    pub a11y: A11yMeta,
    pub layout: LayoutStyle,
    pub visual: VisualStyle,
    pub content: Option<String>,
    pub setting: Option<SettingId>,
    pub rect: Rect,
    pub parent: Option<NodeKey>,
    pub children: Vec<NodeKey>,
    pub depth: usize,
    /// True for any node inside a scroll viewport's document (exempt from parent clip bounds).
    pub scroll_content: bool,
    /// Effective visibility (own visibility AND all ancestors).
    pub visible: bool,
}

impl LaidOutNode {
    /// Whether this node is a user-operable focusable control.
    pub fn is_interactive(&self) -> bool {
        self.role.is_interactive()
    }

    /// Whether this node takes focus (same as interactive for now).
    pub fn is_focusable(&self) -> bool {
        self.is_interactive()
    }

    /// The control payload, if this is a control node.
    pub fn control(&self) -> Option<&ControlKind> {
        match &self.kind {
            ViewKind::Control(control) => Some(control),
            _ => None,
        }
    }

    /// The action emitted by this node, if any.
    pub fn action(&self) -> Option<&crate::ui::view::ActionId> {
        self.control().and_then(ControlKind::action)
    }
}

/// Immutable result of laying out one pure [`View`] tree.
#[derive(Clone, Debug, PartialEq)]
pub struct UiTree {
    pub revision: u64,
    pub root_size: Size,
    pub nodes: Vec<LaidOutNode>,
}

impl UiTree {
    /// Looks up a node by key.
    pub fn node(&self, key: &NodeKey) -> Option<&LaidOutNode> {
        self.nodes.iter().find(|node| &node.key == key)
    }

    /// Looks up a node by its string key.
    pub fn node_by_key(&self, key: &str) -> Option<&LaidOutNode> {
        self.nodes.iter().find(|node| node.key.as_str() == key)
    }

    /// Looks up a node's logical rect by key.
    pub fn rect(&self, key: &NodeKey) -> Option<Rect> {
        self.node(key).map(|node| node.rect)
    }

    /// The root node (paint order is parent-before-child, so the root is first).
    pub fn root(&self) -> Option<&LaidOutNode> {
        self.nodes.first()
    }

    /// Every live-binding leaf in paint order.
    pub fn live_nodes(&self) -> Vec<&LaidOutNode> {
        self.nodes
            .iter()
            .filter(|node| matches!(node.kind, ViewKind::LiveLeaf { .. }))
            .collect()
    }
}

struct BuildNode {
    key: NodeKey,
    role: Role,
    kind: ViewKind,
    a11y: A11yMeta,
    layout: LayoutStyle,
    visual: VisualStyle,
    content: Option<String>,
    setting: Option<SettingId>,
    parent: Option<usize>,
    children: Vec<usize>,
    depth: usize,
    scroll_content: bool,
    visible: bool,
}

/// Taffy-backed layout engine with injectable text measurement.
pub struct LayoutEngine {
    taffy: TaffyTree<()>,
    measurer: Box<dyn MeasureText>,
}

impl Default for LayoutEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl LayoutEngine {
    /// Creates an engine with the deterministic headless text measurer.
    pub fn new() -> Self {
        Self::with_measurer(Box::new(DefaultTestMeasurer))
    }

    /// Creates an engine with an injected text measurer.
    pub fn with_measurer(measurer: Box<dyn MeasureText>) -> Self {
        Self {
            taffy: TaffyTree::new(),
            measurer,
        }
    }

    /// Replaces the text measurer for subsequent layouts.
    pub fn set_measurer(&mut self, measurer: Box<dyn MeasureText>) {
        self.measurer = measurer;
    }

    /// Lays `view` out inside `viewport`, stamping the resulting tree with `revision`.
    pub fn layout(&mut self, view: &View, viewport: Size, revision: u64) -> UiTree {
        match self.layout_result(view, viewport, revision) {
            Ok(tree) => tree,
            Err(_) => UiTree {
                revision,
                root_size: Size::default(),
                nodes: Vec::new(),
            },
        }
    }

    /// Convenience alias that lays out without an explicit revision (revision `0`).
    pub fn measure(&mut self, view: &View, viewport: Size) -> UiTree {
        self.layout(view, viewport, 0)
    }

    fn layout_result(
        &mut self,
        view: &View,
        viewport: Size,
        revision: u64,
    ) -> Result<UiTree, taffy::TaffyError> {
        let LayoutEngine { taffy, measurer } = self;
        taffy.clear();

        let mut nodes: Vec<BuildNode> = Vec::new();
        let mut taffy_ids: Vec<NodeId> = Vec::new();
        let mut leaf_views: HashMap<NodeId, View> = HashMap::new();

        insert_node(
            view,
            None,
            0,
            true,
            false,
            taffy,
            &mut nodes,
            &mut taffy_ids,
            &mut leaf_views,
        )?;

        let root_id = taffy_ids[0];
        let measurer_ref: &dyn MeasureText = &**measurer;
        taffy.compute_layout_with_measure(
            root_id,
            taffy::Size {
                width: AvailableSpace::Definite(viewport.width),
                height: AvailableSpace::Definite(viewport.height),
            },
            |inputs, node_id, _context, style| {
                let available_width = dimension_available(
                    inputs.known_dimensions.width,
                    inputs.available_space.width,
                );
                let available_height = dimension_available(
                    inputs.known_dimensions.height,
                    inputs.available_space.height,
                );
                let intrinsic = leaf_views
                    .get(&node_id)
                    .map(|leaf| {
                        measurer_ref.measure(leaf, Size::new(available_width, available_height))
                    })
                    .unwrap_or(Size::new(0.0, 0.0));
                taffy::compute_leaf_layout(
                    inputs,
                    style,
                    |_, _| 0.0,
                    |_, _| taffy::Size {
                        width: intrinsic.width,
                        height: intrinsic.height,
                    },
                )
            },
        )?;

        let mut rects = vec![Rect::default(); nodes.len()];
        for (index, build) in nodes.iter().enumerate() {
            let layout = *taffy.layout(taffy_ids[index])?;
            let local = Rect::new(
                layout.location.x,
                layout.location.y,
                layout.size.width,
                layout.size.height,
            );
            rects[index] = match build.parent {
                None => local,
                Some(parent_index) => {
                    let parent_rect = rects[parent_index];
                    Rect::new(
                        parent_rect.x + local.x,
                        parent_rect.y + local.y,
                        local.width,
                        local.height,
                    )
                }
            };
        }
        let root_size = Size::new(rects[0].width, rects[0].height);

        let laid_out = nodes
            .iter()
            .enumerate()
            .map(|(index, build)| LaidOutNode {
                key: build.key.clone(),
                role: build.role,
                kind: build.kind.clone(),
                a11y: build.a11y.clone(),
                layout: build.layout,
                visual: build.visual,
                content: build.content.clone(),
                setting: build.setting,
                rect: rects[index],
                parent: build.parent.map(|parent| nodes[parent].key.clone()),
                children: build
                    .children
                    .iter()
                    .map(|&child| nodes[child].key.clone())
                    .collect(),
                depth: build.depth,
                scroll_content: build.scroll_content,
                visible: build.visible,
            })
            .collect();

        Ok(UiTree {
            revision,
            root_size,
            nodes: laid_out,
        })
    }
}

fn dimension_available(known: Option<f32>, available: AvailableSpace) -> f32 {
    match known {
        Some(value) => value,
        None => match available {
            AvailableSpace::Definite(value) => value,
            AvailableSpace::MinContent | AvailableSpace::MaxContent => f32::INFINITY,
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn insert_node(
    view: &View,
    parent: Option<usize>,
    depth: usize,
    parent_visible: bool,
    inside_scroll: bool,
    taffy: &mut TaffyTree<()>,
    nodes: &mut Vec<BuildNode>,
    taffy_ids: &mut Vec<NodeId>,
    leaf_views: &mut HashMap<NodeId, View>,
) -> Result<usize, taffy::TaffyError> {
    let index = nodes.len();
    let visible = parent_visible && view.visual.visible;
    nodes.push(BuildNode {
        key: view.key.clone(),
        role: view.a11y.role,
        kind: view.kind.clone(),
        a11y: view.a11y.clone(),
        layout: view.layout,
        visual: view.visual,
        content: view.content.clone(),
        setting: view.setting,
        parent,
        children: Vec::new(),
        depth,
        scroll_content: inside_scroll,
        visible,
    });
    taffy_ids.push(NodeId::new(0));

    let child_inside_scroll = inside_scroll || matches!(view.kind, ViewKind::Scroll);
    let mut child_indices = Vec::with_capacity(view.children.len());
    for child in &view.children {
        let child_index = insert_node(
            child,
            Some(index),
            depth + 1,
            visible,
            child_inside_scroll,
            taffy,
            nodes,
            taffy_ids,
            leaf_views,
        )?;
        child_indices.push(child_index);
    }
    let child_taffy_ids: Vec<NodeId> = child_indices
        .iter()
        .map(|&child_index| taffy_ids[child_index])
        .collect();
    let style = to_taffy_style(&view.layout, &view.kind);
    let taffy_id = if child_taffy_ids.is_empty() {
        let id = taffy.new_leaf(style)?;
        leaf_views.insert(id, view.clone());
        id
    } else {
        taffy.new_with_children(style, &child_taffy_ids)?
    };
    taffy_ids[index] = taffy_id;
    nodes[index].children = child_indices;
    Ok(index)
}

fn to_taffy_style(layout: &LayoutStyle, kind: &ViewKind) -> TaffyStyle {
    let clip = layout.clip || matches!(kind, ViewKind::Scroll);
    let overflow = if clip {
        taffy::Point {
            x: Overflow::Clip,
            y: Overflow::Clip,
        }
    } else {
        taffy::Point {
            x: Overflow::Visible,
            y: Overflow::Visible,
        }
    };
    TaffyStyle {
        display: taffy::Display::Flex,
        flex_direction: match layout.direction {
            FlexDirection::Row => TaffyFlexDirection::Row,
            FlexDirection::Column => TaffyFlexDirection::Column,
        },
        gap: taffy::Size {
            width: LengthPercentage::length(layout.gap),
            height: LengthPercentage::length(layout.gap),
        },
        padding: taffy::Rect {
            left: LengthPercentage::length(layout.padding.left),
            right: LengthPercentage::length(layout.padding.right),
            top: LengthPercentage::length(layout.padding.top),
            bottom: LengthPercentage::length(layout.padding.bottom),
        },
        align_items: match layout.align {
            Align::Start => AlignItems::FLEX_START,
            Align::Center => AlignItems::CENTER,
            Align::End => AlignItems::FLEX_END,
            Align::Stretch => AlignItems::STRETCH,
        },
        justify_content: match layout.justify {
            Justify::Start => AlignContent::FLEX_START,
            Justify::Center => AlignContent::CENTER,
            Justify::End => AlignContent::FLEX_END,
            Justify::SpaceBetween => AlignContent::SPACE_BETWEEN,
        },
        size: taffy::Size {
            width: to_dimension(layout.width),
            height: to_dimension(layout.height),
        },
        min_size: taffy::Size {
            width: to_length_percentage_auto(layout.min_width),
            height: to_length_percentage_auto(layout.min_height),
        },
        max_size: taffy::Size {
            width: to_length_percentage_auto(layout.max_width),
            height: to_length_percentage_auto(layout.max_height),
        },
        flex_grow: layout.flex_grow,
        flex_shrink: layout.flex_shrink,
        overflow,
        ..TaffyStyle::default()
    }
}
fn to_dimension(dim: Dim) -> Dimension {
    match dim {
        Dim::Auto => Dimension::auto(),
        Dim::Px(value) => Dimension::length(value),
        Dim::Fill => Dimension::percent(1.0),
    }
}

fn to_length_percentage_auto(dim: Dim) -> LengthPercentageAuto {
    match dim {
        Dim::Auto => LengthPercentageAuto::auto(),
        Dim::Px(value) => LengthPercentageAuto::length(value),
        Dim::Fill => LengthPercentageAuto::percent(1.0),
    }
}
