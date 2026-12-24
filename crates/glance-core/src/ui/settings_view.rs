//! Pure declarative Settings views driven directly by `crate::settings_registry`.

use std::collections::HashMap;

use glance_design::geometry::{Insets, Size};
use glance_design::motion::{MotionContext, MotionKind};
use glance_design::shape::{NotchShapeDims, Shape};
use glance_design::tokens::{ColorRole, TypeRole, radius_card, radius_control};

use crate::motion::MotionSpeed;
use crate::platform::SettingsTab;
use crate::settings::{
    CalendarCallToAction, SettingsModel, StatusTone, SubsystemTone, calendar_presentation,
    display_selection, media_helper_presentation, memory_presentation_for_model, tab_from_index,
    tab_header,
};
use crate::settings_geometry::{
    SINGLE_COLUMN_MAX_WIDTH, SettingsLayoutMode, settings_window_layout_mode,
};
use crate::settings_registry::{
    SETTING_REGISTRY, SettingControl, SettingDescriptor, SettingId, SettingPage, SettingUiMetadata,
    SettingValue, descriptor, page_settings,
};
use crate::telemetry::{BudgetHealth, format_mb};
use crate::ui::view::{
    ActionId, ActionValue, Align, Dim, Justify, LayoutStyle, UiActionEvent, View, VisualStyle,
};

/// Stable key of the live media-time leaf on the Media fixture page.
pub const MEDIA_TIME_KEY: &str = "media-time";
/// Stable live binding key for media elapsed time (1 Hz updates).
pub const MEDIA_TIME_BINDING: &str = "live.media.time";
/// Stable key of the live synth-bars leaf on the Media fixture page.
pub const MEDIA_SYNTH_KEY: &str = "media-synth";
/// Stable live binding key for compact synth bars (30 Hz updates).
pub const MEDIA_SYNTH_BINDING: &str = "live.media.synth";

/// Stable key of the live current-footprint leaf on the Memory page.
pub const MEMORY_FOOTPRINT_KEY: &str = "memory-footprint";
/// Stable live binding key for the current footprint readout.
pub const MEMORY_FOOTPRINT_BINDING: &str = "live.memory.footprint";
/// Stable key of the live GPU-driver-pool leaf on the Memory page.
pub const MEMORY_GRAPHICS_KEY: &str = "memory-graphics";
/// Stable live binding key for the GPU graphics pool readout.
pub const MEMORY_GRAPHICS_BINDING: &str = "live.memory.graphics";
/// Stable key of the live resident-memory (RSS) leaf on the Memory page.
pub const MEMORY_RSS_KEY: &str = "memory-rss";
/// Stable live binding key for the resident-memory readout.
pub const MEMORY_RSS_BINDING: &str = "live.memory.rss";

/// Ordered registry setting ids rendered on `page`.
pub fn page_setting_ids(page: SettingPage) -> Vec<SettingId> {
    page_settings(page)
        .into_iter()
        .map(|metadata| metadata.id)
        .collect()
}

/// Ordered registry setting ids rendered on the General page.
pub fn general_setting_ids() -> Vec<SettingId> {
    page_setting_ids(SettingPage::General)
}

/// Ordered registry setting ids rendered on the Media & Calendar page.
pub fn media_setting_ids() -> Vec<SettingId> {
    page_setting_ids(SettingPage::MediaAndCalendar)
}

/// Ordered registry setting ids rendered on the Memory & Performance page.
pub fn memory_setting_ids() -> Vec<SettingId> {
    page_setting_ids(SettingPage::MemoryAndPerformance)
}

fn single_column() -> SettingsLayoutMode {
    SettingsLayoutMode::SingleColumn {
        max_width: SINGLE_COLUMN_MAX_WIDTH,
    }
}

/// Pure General Settings page view covering every General registry row, card sections,
/// display popup, sliders, Deep Dormant popup, Motion Speed segmented control, toggles,
/// help text and the custom notch preview card with its Preview button.
pub fn settings_general_view(model: &SettingsModel, motion: &MotionContext) -> View {
    general_page(model, motion, single_column())
}

fn general_page(model: &SettingsModel, motion: &MotionContext, mode: SettingsLayoutMode) -> View {
    build_page(
        model,
        motion,
        SettingPage::General,
        "settings-general-root",
        "settings-general-scroll",
        "settings-general-document",
        "settings-general-content",
        "General Settings",
        vec![preview_card(motion)],
        mode,
    )
}

/// Pure Media & Calendar Settings page view covering every Media & Calendar registry row,
/// the calendar authorization status and CTA, the media helper status readout and the live
/// media time/synth fixture leaves.
pub fn settings_media_calendar_view(model: &SettingsModel, motion: &MotionContext) -> View {
    media_calendar_page(model, motion, single_column())
}

fn media_calendar_page(
    model: &SettingsModel,
    motion: &MotionContext,
    mode: SettingsLayoutMode,
) -> View {
    build_page(
        model,
        motion,
        SettingPage::MediaAndCalendar,
        "settings-media-root",
        "settings-media-scroll",
        "settings-media-document",
        "settings-media-content",
        "Media & Calendar Settings",
        vec![
            calendar_status_card(model, motion),
            media_helper_status_card(model, motion),
            media_fixture_card(motion),
        ],
        mode,
    )
}

/// Compatibility name for the Media & Calendar fixture page used by switch benchmarks.
pub fn settings_media_fixture_view(model: &SettingsModel, motion: &MotionContext) -> View {
    settings_media_calendar_view(model, motion)
}

/// Pure Memory & Performance Settings page view: footprint summary, budget bar, status chips,
/// subsystem breakdown bars, live footprint/graphics/RSS leaves and the budget ledger.
pub fn settings_memory_view(model: &SettingsModel, motion: &MotionContext) -> View {
    memory_page(model, motion, single_column())
}

fn memory_page(model: &SettingsModel, motion: &MotionContext, mode: SettingsLayoutMode) -> View {
    build_page(
        model,
        motion,
        SettingPage::MemoryAndPerformance,
        "settings-memory-root",
        "settings-memory-scroll",
        "settings-memory-document",
        "settings-memory-content",
        "Memory & Performance Settings",
        vec![
            memory_summary_card(model, motion),
            memory_subsystems_card(model, motion),
            memory_ledger_card(model, motion),
        ],
        mode,
    )
}

fn page_for_mode(
    active_tab: SettingsTab,
    model: &SettingsModel,
    motion: &MotionContext,
    mode: SettingsLayoutMode,
) -> View {
    match active_tab {
        SettingsTab::General => general_page(model, motion, mode),
        SettingsTab::MediaAndCalendar => media_calendar_page(model, motion, mode),
        SettingsTab::MemoryAndPerformance => memory_page(model, motion, mode),
    }
}

/// Whole Settings window: the sidebar tab selector plus the active declarative page.
///
/// This keeps the existing single-column page for callers that do not know the window width.
/// Use [`settings_window_view_for_viewport`] for the responsive native Settings panel.
pub fn settings_window_view(
    active_tab: SettingsTab,
    model: &SettingsModel,
    motion: &MotionContext,
) -> View {
    settings_window_view_for_layout(active_tab, model, motion, single_column())
}

/// Whole Settings window laid out for the live panel viewport. The page switches to two equal
/// columns at the approved wide-window breakpoint (about 1142 pt of window width).
pub fn settings_window_view_for_viewport(
    active_tab: SettingsTab,
    model: &SettingsModel,
    motion: &MotionContext,
    viewport: Size,
) -> View {
    let mode = settings_window_layout_mode(viewport.width);
    settings_window_view_for_layout(active_tab, model, motion, mode)
}

fn settings_window_view_for_layout(
    active_tab: SettingsTab,
    model: &SettingsModel,
    motion: &MotionContext,
    mode: SettingsLayoutMode,
) -> View {
    let (page_title, _) = tab_header(active_tab);
    let page = page_for_mode(active_tab, model, motion, mode);
    let sidebar = build_sidebar(active_tab, motion);
    let page_host = View::group("settings-window-page", page_title)
        .with_layout(
            LayoutStyle::column()
                .width(Dim::Fill)
                .height(Dim::Fill)
                .grow(1.0)
                .shrink(1.0)
                .min_width(Dim::Px(0.0))
                .clip(true),
        )
        .with_child(page);
    View::group("settings-window-root", "Settings")
        .with_layout(
            LayoutStyle::row()
                .width(Dim::Fill)
                .height(Dim::Fill)
                .clip(true),
        )
        .with_visual(
            VisualStyle::default()
                .bg(ColorRole::Background)
                .fg(ColorRole::Ink),
        )
        .with_child(sidebar)
        .with_child(page_host)
}

fn build_sidebar(active_tab: SettingsTab, motion: &MotionContext) -> View {
    let mut sidebar = View::group("settings-sidebar", "Settings Sections")
        .with_layout(
            LayoutStyle::column()
                .gap(6.0)
                .padding(Insets::uniform(12.0))
                .width(Dim::Px(crate::settings_geometry::SETTINGS_SIDEBAR_WIDTH))
                .height(Dim::Fill)
                .shrink(0.0)
                .clip(true),
        )
        .with_visual(
            VisualStyle::default()
                .bg(ColorRole::Surface)
                .fg(ColorRole::Ink)
                .border(ColorRole::Border),
        )
        .with_child(section_title("settings-sidebar-title", "Settings"));
    for tab in [
        SettingsTab::General,
        SettingsTab::MediaAndCalendar,
        SettingsTab::MemoryAndPerformance,
    ] {
        let (key, slug) = match tab {
            SettingsTab::General => ("tab-general", "general"),
            SettingsTab::MediaAndCalendar => ("tab-media", "media"),
            SettingsTab::MemoryAndPerformance => ("tab-memory", "memory"),
        };
        let active = tab == active_tab;
        let label = tab_header(tab).0;
        let button = View::button(key, label, ActionId::new(format!("settings.tab.{slug}")))
            .with_layout(
                LayoutStyle::default()
                    .width(Dim::Fill)
                    .height(Dim::Px(32.0)),
            )
            .with_visual(
                VisualStyle::default()
                    .bg(if active {
                        ColorRole::Accent
                    } else {
                        ColorRole::SurfaceRaised
                    })
                    .fg(if active {
                        ColorRole::AccentInk
                    } else {
                        ColorRole::Ink
                    })
                    .border(ColorRole::Border)
                    .shape(Shape::RoundedRect {
                        radius: radius_control(),
                    })
                    .type_role(TypeRole::Label),
            );
        sidebar = sidebar.with_child(attach_motion(button, MotionKind::Control, motion));
    }
    sidebar
}

/// Verifies every `SETTING_REGISTRY` entry is represented by exactly one declarative page node.
pub fn all_settings_pages_registry_coverage(model: &SettingsModel, motion: &MotionContext) -> bool {
    let mut counts: HashMap<SettingId, usize> = HashMap::new();
    for view in [
        settings_general_view(model, motion),
        settings_media_calendar_view(model, motion),
        settings_memory_view(model, motion),
    ] {
        collect_setting_counts(&view, &mut counts);
    }
    let rendered: Vec<SettingId> = SETTING_REGISTRY
        .iter()
        .filter(|row| row.page.is_some() && !row.control.is_internal())
        .map(|row| row.id)
        .collect();
    counts.len() == rendered.len() && rendered.iter().all(|id| counts.get(id) == Some(&1))
}

fn collect_setting_counts(view: &View, counts: &mut HashMap<SettingId, usize>) {
    if let Some(id) = view.setting {
        *counts.entry(id).or_insert(0) += 1;
    }
    for child in &view.children {
        collect_setting_counts(child, counts);
    }
}

/// Applies one typed Settings UI action back to the model.
///
/// Recognizes every registry setting control (toggles, segmented variants, preset popups,
/// sliders, display picker), the Preview button, the calendar CTA and the sidebar tab selector.
/// Returns false for unknown or non-settings events and malformed action values.
pub fn settings_apply_action(model: &mut SettingsModel, event: &UiActionEvent) -> bool {
    let action = event.action.as_str();
    if action == "preview-notch" || action == "settings.preview" {
        return true;
    }
    if action == "settings.tab" {
        if let ActionValue::Index(index) = &event.value
            && let Some(tab) = tab_from_index(*index)
        {
            let _ = model.select_tab(tab);
            return true;
        }
        return false;
    }
    if let Some(token) = action.strip_prefix("settings.tab.") {
        let tab = match token {
            "general" => Some(SettingsTab::General),
            "media" | "media_calendar" | "media-and-calendar" => {
                Some(SettingsTab::MediaAndCalendar)
            }
            "memory" | "memory_performance" | "memory-and-performance" => {
                Some(SettingsTab::MemoryAndPerformance)
            }
            _ => None,
        };
        if let Some(tab) = tab {
            let _ = model.select_tab(tab);
            return true;
        }
        return false;
    }
    if action == "settings.calendar.cta" || action == "settings.calendar.request_access" {
        let _ = model.request_calendar_access();
        return true;
    }
    let token = action
        .strip_prefix("setting.")
        .or_else(|| action.strip_prefix("settings.setting."));
    let Some(token) = token else {
        return false;
    };
    let Some(row) = SETTING_REGISTRY.iter().find(|row| {
        row.page.is_some() && (row.key() == token || (!row.ui_id.is_empty() && row.ui_id == token))
    }) else {
        return false;
    };
    let id = row.id;
    if matches!(row.control, SettingControl::DisplayPicker) {
        let ActionValue::Index(index) = &event.value else {
            return false;
        };
        let selection = display_selection(model);
        let Some(option) = selection.options.get(*index) else {
            return false;
        };
        let _ = model.select_display(option.uuid.clone());
        return true;
    }
    let Some(value) = action_value_to_setting(row, &event.value) else {
        return false;
    };
    match id {
        SettingId::UniversalMediaRemote => {
            if let SettingValue::Bool(enabled) = value {
                let _ = model.set_universal_media_remote(enabled);
                true
            } else {
                false
            }
        }
        SettingId::CalendarEnabled => {
            if let SettingValue::Bool(enabled) = value {
                let _ = model.set_calendar_enabled(enabled);
                true
            } else {
                false
            }
        }
        SettingId::PreferredDisplayUuid => false,
        _ => {
            let _ = model.update_setting(id, value);
            true
        }
    }
}

fn action_value_to_setting(row: &SettingDescriptor, value: &ActionValue) -> Option<SettingValue> {
    match row.control {
        SettingControl::Toggle => match value {
            ActionValue::Bool(checked) => Some(SettingValue::Bool(*checked)),
            _ => None,
        },
        SettingControl::Segmented(_) => match value {
            ActionValue::Index(index) => row.variant_value(*index).cloned(),
            _ => None,
        },
        SettingControl::Presets { .. } => match value {
            ActionValue::Index(index) => row.preset_value(*index).map(SettingValue::Unsigned),
            ActionValue::Int(raw) => u64::try_from(*raw).ok().map(SettingValue::Unsigned),
            ActionValue::Float(raw) if raw.is_finite() => {
                Some(SettingValue::Unsigned(float_to_unsigned(*raw)))
            }
            _ => None,
        },
        SettingControl::Slider { .. } => match (&row.default, value) {
            (SettingValue::Unsigned(_), ActionValue::Int(raw)) => {
                u64::try_from(*raw).ok().map(SettingValue::Unsigned)
            }
            (SettingValue::Unsigned(_), ActionValue::Float(raw)) if raw.is_finite() => {
                Some(SettingValue::Unsigned(float_to_unsigned(*raw)))
            }
            (SettingValue::Unsigned(_), ActionValue::Index(raw)) => Some(SettingValue::Unsigned(
                u64::try_from(*raw).unwrap_or(u64::MAX),
            )),
            (SettingValue::MotionSpeed(_), ActionValue::Float(raw)) if raw.is_finite() => {
                Some(SettingValue::MotionSpeed(MotionSpeed::new(*raw as f32)))
            }
            (SettingValue::MotionSpeed(_), ActionValue::Int(raw)) => {
                Some(SettingValue::MotionSpeed(MotionSpeed::new(*raw as f32)))
            }
            _ => None,
        },
        SettingControl::DisplayPicker | SettingControl::Internal => None,
    }
}

fn float_to_unsigned(value: f64) -> u64 {
    value.max(0.0).round() as u64
}

#[allow(clippy::too_many_arguments)]
fn build_page(
    model: &SettingsModel,
    motion: &MotionContext,
    page: SettingPage,
    root_key: &str,
    scroll_key: &str,
    document_key: &str,
    content_key: &str,
    aria_label: &str,
    extra_cards: Vec<View>,
    mode: SettingsLayoutMode,
) -> View {
    let rows = page_settings(page);
    let mut cards = Vec::new();
    for (section, section_rows) in group_sections(rows) {
        let mut card_rows = Vec::new();
        for row in &section_rows {
            if let Some(row_view) = build_row(row, model, motion) {
                card_rows.push(row_view);
            }
        }
        if !card_rows.is_empty() {
            cards.push(build_card(root_key, &section, card_rows));
        }
    }
    cards.extend(extra_cards);

    let (title, subtitle) = tab_header(page.tab());
    let header = View::group(format!("{root_key}-header"), title)
        .with_layout(
            LayoutStyle::column()
                .gap(2.0)
                .padding(Insets::xy(0.0, 0.0))
                .width(Dim::Fill),
        )
        .with_child(
            View::text(format!("{root_key}-title"), title).with_visual(
                VisualStyle::default()
                    .fg(ColorRole::Ink)
                    .type_role(TypeRole::Title),
            ),
        )
        .with_child(
            View::text(format!("{root_key}-subtitle"), subtitle).with_visual(
                VisualStyle::default()
                    .fg(ColorRole::InkMuted)
                    .type_role(TypeRole::Caption),
            ),
        );

    let body_id = format!("{root_key}-body");
    let mut content = View::group(content_key, aria_label).with_layout(
        LayoutStyle::column()
            .gap(4.0)
            .padding(Insets {
                top: 8.0,
                right: 16.0,
                bottom: 0.0,
                left: 16.0,
            })
            .width(Dim::Fill)
            .max_width(Dim::Px(mode.max_width()))
            .shrink(0.0),
    );
    if mode.is_two_column() {
        let mut left = View::group(format!("{body_id}-left"), "Left Column").with_layout(
            LayoutStyle::column()
                .gap(6.0)
                .width(Dim::Px(0.0))
                .grow(1.0)
                .shrink(1.0)
                .min_width(Dim::Px(0.0)),
        );
        let mut right = View::group(format!("{body_id}-right"), "Right Column").with_layout(
            LayoutStyle::column()
                .gap(6.0)
                .width(Dim::Px(0.0))
                .grow(1.0)
                .shrink(1.0)
                .min_width(Dim::Px(0.0)),
        );
        for (index, card) in cards.into_iter().enumerate() {
            if index % 2 == 0 {
                left = left.with_child(card);
            } else {
                right = right.with_child(card);
            }
        }
        let body = View::group(body_id, "Page Columns")
            .with_layout(
                LayoutStyle::row()
                    .gap(mode.column_gap())
                    .align(Align::Start)
                    .width(Dim::Fill),
            )
            .with_child(left)
            .with_child(right);
        content = content.with_child(header).with_child(body);
    } else {
        content = content.with_child(header).with_children(cards);
    }

    // The document is the scroll view's one Taffy-sized child: it grows with its content and
    // is never stretched to the clip height, so its height equals the laid-out content height.
    let document = View::group(document_key, aria_label)
        .with_layout(
            LayoutStyle::column()
                .width(Dim::Fill)
                .align(Align::Center)
                .shrink(0.0),
        )
        .with_child(content);

    let scroll = View::scroll(scroll_key, aria_label)
        .with_layout(
            LayoutStyle::column()
                .width(Dim::Fill)
                .height(Dim::Fill)
                .grow(1.0)
                .shrink(1.0)
                .min_height(Dim::Px(0.0))
                .clip(true),
        )
        .with_child(document);

    let root = View::group(root_key, aria_label)
        .with_layout(
            LayoutStyle::column()
                .width(Dim::Fill)
                .height(Dim::Fill)
                .clip(true),
        )
        .with_child(scroll)
        .with_visual(
            VisualStyle::default()
                .bg(ColorRole::Background)
                .fg(ColorRole::Ink),
        );
    attach_motion(root, MotionKind::SettingsTab, motion)
}

fn group_sections(
    rows: Vec<SettingUiMetadata<'static>>,
) -> Vec<(String, Vec<SettingUiMetadata<'static>>)> {
    let mut groups: Vec<(String, Vec<SettingUiMetadata<'static>>)> = Vec::new();
    for row in rows {
        if let Some((_, list)) = groups
            .iter_mut()
            .find(|(section, _)| section == row.section)
        {
            list.push(row);
        } else {
            groups.push((row.section.to_owned(), vec![row]));
        }
    }
    groups
}

fn build_card(prefix: &str, section: &str, rows: Vec<View>) -> View {
    let card_key = format!("{prefix}-card-{}", slug(section));
    let title = View::text(format!("{card_key}-title"), section).with_visual(
        VisualStyle::default()
            .fg(ColorRole::Ink)
            .type_role(TypeRole::Heading),
    );
    View::group(card_key.clone(), section)
        .with_layout(
            LayoutStyle::column()
                .gap(4.0)
                .padding(Insets::uniform(5.0))
                .width(Dim::Fill),
        )
        .with_visual(card_visual())
        .with_child(title)
        .with_children(rows)
}

fn card_visual() -> VisualStyle {
    VisualStyle::default()
        .bg(ColorRole::SurfaceRaised)
        .fg(ColorRole::Ink)
        .border(ColorRole::Border)
        .shape(Shape::RoundedRect {
            radius: radius_card(),
        })
}

fn section_title(key: &str, label: &str) -> View {
    View::text(key, label).with_visual(
        VisualStyle::default()
            .fg(ColorRole::Ink)
            .type_role(TypeRole::Heading),
    )
}

fn build_row(
    row: &SettingUiMetadata<'_>,
    model: &SettingsModel,
    motion: &MotionContext,
) -> Option<View> {
    let control = build_control(row, model, motion)?;
    let copy = View::group(format!("{}-copy", row.ui_id), row.label)
        .with_layout(
            LayoutStyle::column()
                .gap(0.0)
                .grow(1.0)
                .shrink(1.0)
                .min_width(Dim::Px(0.0)),
        )
        .with_child(
            View::text(format!("{}-title", row.ui_id), row.label)
                .with_layout(LayoutStyle::default().width(Dim::Fill))
                .with_visual(
                    VisualStyle::default()
                        .fg(ColorRole::Ink)
                        .type_role(TypeRole::Body),
                ),
        )
        .with_child(
            View::text(format!("{}-help", row.ui_id), row.detail)
                .with_layout(LayoutStyle::default().width(Dim::Fill))
                .with_visual(
                    VisualStyle::default()
                        .fg(ColorRole::InkMuted)
                        .type_role(TypeRole::Caption),
                ),
        );
    Some(
        View::group(format!("row-{}", row.ui_id), row.label)
            .with_layout(
                LayoutStyle::row()
                    .gap(12.0)
                    .align(Align::Center)
                    .width(Dim::Fill),
            )
            .with_child(copy)
            .with_child(control),
    )
}

fn build_control(
    row: &SettingUiMetadata<'_>,
    model: &SettingsModel,
    motion: &MotionContext,
) -> Option<View> {
    let id = row.id;
    let descriptor = descriptor(id);
    let value = model.config().setting_value(id);
    let action = ActionId::new(format!("setting.{}", row.key));
    let (view, motion_kind, width, height) = match row.control {
        SettingControl::Internal => return None,
        SettingControl::DisplayPicker => {
            let selection = display_selection(model);
            let options: Vec<String> = selection
                .options
                .into_iter()
                .map(|option| option.label)
                .collect();
            (
                View::popup(
                    row.ui_id,
                    row.label,
                    options,
                    selection.selected_index,
                    action,
                ),
                MotionKind::Control,
                220.0,
                28.0,
            )
        }
        SettingControl::Toggle => {
            let checked = match value {
                SettingValue::Bool(checked) => checked,
                _ => false,
            };
            (
                View::toggle(row.ui_id, row.label, checked, action),
                MotionKind::Toggle,
                48.0,
                24.0,
            )
        }
        SettingControl::Segmented(_) => {
            let options = descriptor.option_labels().unwrap_or_default();
            let selected = descriptor.index_of(&value).unwrap_or(0);
            (
                View::segmented(row.ui_id, row.label, options, selected, action),
                MotionKind::Control,
                220.0,
                28.0,
            )
        }
        SettingControl::Presets { .. } => {
            let options = descriptor.option_labels().unwrap_or_default();
            let selected = descriptor.index_of(&value).unwrap_or(0);
            (
                View::popup(row.ui_id, row.label, options, selected, action),
                MotionKind::Control,
                220.0,
                28.0,
            )
        }
        SettingControl::Slider { .. } => {
            let (min, max) = descriptor.unsigned_bounds().unwrap_or((0, 0));
            let current = match value {
                SettingValue::Unsigned(current) => current,
                _ => min,
            };
            let step = descriptor.slider_step().unwrap_or(1).max(1);
            let readout = slider_readout(id, current);
            (
                View::slider(
                    row.ui_id,
                    row.label,
                    min as f32,
                    max as f32,
                    step as f32,
                    current as f32,
                    readout,
                    action,
                ),
                MotionKind::Control,
                220.0,
                24.0,
            )
        }
    };
    let view = view
        .with_help(row.detail)
        .with_setting(id)
        .with_layout(
            LayoutStyle::default()
                .width(Dim::Px(width))
                .height(Dim::Px(height)),
        )
        .with_visual(
            VisualStyle::default()
                .bg(ColorRole::Surface)
                .fg(ColorRole::Ink)
                .border(ColorRole::Border)
                .shape(Shape::RoundedRect {
                    radius: radius_control(),
                })
                .type_role(TypeRole::Label),
        );
    Some(attach_motion(view, motion_kind, motion))
}

fn slider_readout(id: SettingId, value: u64) -> String {
    match id {
        SettingId::HoverDelayMs | SettingId::LeaveDelayMs => format!("{value} ms"),
        SettingId::DeepDormantSecs => format!("{value} s"),
        _ => format!("{value}"),
    }
}

fn preview_card(motion: &MotionContext) -> View {
    let dims = NotchShapeDims {
        core_width: 110.0,
        height: 64.0,
        top_corner_radius: 12.0,
        bottom_corner_radius: 18.0,
    };
    let preview = View::custom("notch-preview", "Notch Preview", "notch-silhouette")
        .with_layout(
            LayoutStyle::row()
                .width(Dim::Px(180.0))
                .height(Dim::Px(64.0))
                .align(Align::Center)
                .justify(Justify::Center)
                .shrink(0.0),
        )
        .with_visual(
            VisualStyle::default()
                .bg(ColorRole::Surface)
                .fg(ColorRole::Ink)
                .border(ColorRole::BorderStrong)
                .shape(Shape::NotchSilhouette(dims))
                .type_role(TypeRole::Caption),
        );
    let preview = attach_motion(preview, MotionKind::NotchEnter, motion);
    let button = View::button("preview-button", "Preview", ActionId::new("preview-notch"))
        .with_layout(
            LayoutStyle::default()
                .width(Dim::Px(120.0))
                .height(Dim::Px(28.0))
                .shrink(0.0),
        )
        .with_visual(
            VisualStyle::default()
                .bg(ColorRole::Accent)
                .fg(ColorRole::AccentInk)
                .border(ColorRole::Border)
                .shape(Shape::RoundedRect {
                    radius: radius_control(),
                })
                .type_role(TypeRole::Label),
        );
    let button = attach_motion(button, MotionKind::Control, motion);
    let copy = View::text("preview-help", "Preview the notch reveal animation")
        .with_layout(
            LayoutStyle::default()
                .grow(1.0)
                .shrink(1.0)
                .min_width(Dim::Px(0.0)),
        )
        .with_visual(
            VisualStyle::default()
                .fg(ColorRole::InkMuted)
                .type_role(TypeRole::Caption),
        );
    let row = View::group("row-preview", "Notch Preview")
        .with_layout(
            LayoutStyle::row()
                .gap(12.0)
                .align(Align::Center)
                .width(Dim::Fill),
        )
        .with_child(copy)
        .with_child(preview)
        .with_child(button);
    View::group("card-preview", "Notch Preview")
        .with_layout(
            LayoutStyle::column()
                .gap(8.0)
                .padding(Insets::uniform(12.0))
                .width(Dim::Fill),
        )
        .with_visual(card_visual())
        .with_child(
            View::text("card-preview-title", "Notch Preview").with_visual(
                VisualStyle::default()
                    .fg(ColorRole::Ink)
                    .type_role(TypeRole::Heading),
            ),
        )
        .with_child(row)
}

fn calendar_status_card(model: &SettingsModel, motion: &MotionContext) -> View {
    let presentation = calendar_presentation(model.calendar_auth());
    let mut card = View::group("card-calendar-status", "Calendar Access")
        .with_layout(
            LayoutStyle::column()
                .gap(8.0)
                .padding(Insets::uniform(12.0))
                .width(Dim::Fill),
        )
        .with_visual(card_visual())
        .with_child(section_title(
            "card-calendar-status-title",
            "Calendar Access",
        ))
        .with_child(
            View::group("calendar-status-row", "Calendar Authorization")
                .with_layout(
                    LayoutStyle::row()
                        .gap(12.0)
                        .align(Align::Center)
                        .width(Dim::Fill),
                )
                .with_child(
                    View::text("calendar-status-label", presentation.status_label)
                        .with_layout(
                            LayoutStyle::default()
                                .width(Dim::Px(180.0))
                                .height(Dim::Px(24.0)),
                        )
                        .with_visual(status_chip_visual(presentation.tone)),
                )
                .with_child(
                    View::text("calendar-status-note", presentation.note)
                        .with_layout(
                            LayoutStyle::row()
                                .grow(1.0)
                                .shrink(1.0)
                                .min_width(Dim::Px(0.0))
                                .height(Dim::Px(20.0)),
                        )
                        .with_visual(caption_visual()),
                ),
        );
    let cta_visible = !matches!(presentation.call_to_action, CalendarCallToAction::Hidden)
        && !presentation.call_to_action_label.is_empty();
    let cta_label = if cta_visible {
        presentation.call_to_action_label
    } else {
        "Calendar Access"
    };
    let button = View::button(
        "calendar-cta",
        cta_label,
        ActionId::new("settings.calendar.cta"),
    )
    .with_layout(
        LayoutStyle::default()
            .width(Dim::Px(220.0))
            .height(Dim::Px(28.0)),
    )
    .with_visual(primary_button_visual().visible(cta_visible));
    card = card.with_child(attach_motion(button, MotionKind::Control, motion));
    card
}

fn media_helper_status_card(model: &SettingsModel, _motion: &MotionContext) -> View {
    let presentation = media_helper_presentation(model.media_helper());
    let mut card = View::group("card-media-helper", "Media Helper")
        .with_layout(
            LayoutStyle::column()
                .gap(8.0)
                .padding(Insets::uniform(12.0))
                .width(Dim::Fill),
        )
        .with_visual(card_visual())
        .with_child(section_title(
            "card-media-helper-title",
            "Browser & System Media Helper",
        ))
        .with_child(
            View::group("media-helper-status-row", "Media Helper Status")
                .with_layout(
                    LayoutStyle::row()
                        .gap(12.0)
                        .align(Align::Center)
                        .width(Dim::Fill),
                )
                .with_child(
                    View::text("media-helper-status-label", presentation.status_label)
                        .with_layout(
                            LayoutStyle::default()
                                .width(Dim::Px(160.0))
                                .height(Dim::Px(24.0)),
                        )
                        .with_visual(status_chip_visual(presentation.tone)),
                )
                .with_child(
                    View::text("media-helper-status-note", presentation.note)
                        .with_layout(
                            LayoutStyle::row()
                                .grow(1.0)
                                .shrink(1.0)
                                .min_width(Dim::Px(0.0))
                                .height(Dim::Px(20.0)),
                        )
                        .with_visual(caption_visual()),
                ),
        );
    if let Some(detail) = presentation.detail {
        card = card.with_child(
            View::text("media-helper-status-detail", detail).with_visual(caption_visual()),
        );
    }
    card
}

fn memory_summary_card(model: &SettingsModel, _motion: &MotionContext) -> View {
    let presentation = memory_presentation_for_model(model);
    let telemetry = model.telemetry();
    let footprint_initial = format_mb(telemetry.footprint_bytes);
    let rss_initial = presentation.resident_rss_label.clone();
    let footprint = View::live_text(
        MEMORY_FOOTPRINT_KEY,
        MEMORY_FOOTPRINT_BINDING,
        "Current Footprint",
        footprint_initial,
    )
    .with_layout(
        LayoutStyle::default()
            .width(Dim::Px(240.0))
            .height(Dim::Px(36.0)),
    )
    .with_visual(
        VisualStyle::default()
            .fg(ColorRole::Ink)
            .type_role(TypeRole::Title),
    );
    let footprint_block = View::group("memory-footprint-block", "Current Footprint")
        .with_layout(
            LayoutStyle::column()
                .gap(2.0)
                .grow(1.0)
                .shrink(1.0)
                .min_width(Dim::Px(0.0)),
        )
        .with_child(footprint)
        .with_child(
            View::text("memory-settled-note", presentation.settled_note)
                .with_layout(LayoutStyle::default().width(Dim::Fill))
                .with_visual(caption_visual()),
        );
    let status_chips = View::group("memory-status-chips", "Memory Status")
        .with_layout(LayoutStyle::column().gap(4.0).width(Dim::Px(230.0)))
        .with_child(
            View::text("memory-health-chip", health_label(presentation.health))
                .with_layout(
                    LayoutStyle::default()
                        .width(Dim::Px(150.0))
                        .height(Dim::Px(24.0)),
                )
                .with_visual(status_chip_visual(health_tone(presentation.health))),
        )
        .with_child(
            View::text("memory-ceiling-chip", presentation.ceiling_label)
                .with_layout(
                    LayoutStyle::default()
                        .width(Dim::Px(170.0))
                        .height(Dim::Px(24.0)),
                )
                .with_visual(status_chip_visual(StatusTone::Neutral)),
        )
        .with_child(
            View::text("memory-phase-chip", presentation.phase_label)
                .with_layout(
                    LayoutStyle::default()
                        .width(Dim::Px(230.0))
                        .height(Dim::Px(24.0)),
                )
                .with_visual(status_chip_visual(StatusTone::Accent)),
        );
    let summary_row = View::group("memory-summary-row", "Memory Summary")
        .with_layout(
            LayoutStyle::row()
                .gap(12.0)
                .align(Align::Start)
                .width(Dim::Fill),
        )
        .with_child(footprint_block)
        .with_child(status_chips);
    let stats = View::group("memory-stats-row", "Memory Statistics")
        .with_layout(
            LayoutStyle::row()
                .gap(12.0)
                .align(Align::Start)
                .width(Dim::Fill),
        )
        .with_child(memory_stat_column(
            "memory-stat-peak",
            "Peak since open",
            View::text("memory-stat-peak-value", presentation.peak)
                .with_layout(
                    LayoutStyle::default()
                        .width(Dim::Fill)
                        .height(Dim::Px(20.0)),
                )
                .with_visual(value_visual()),
        ))
        .with_child(memory_stat_column(
            "memory-stat-rss",
            "Resident (RSS)",
            View::live_text(
                MEMORY_RSS_KEY,
                MEMORY_RSS_BINDING,
                "Resident (RSS)",
                rss_initial,
            )
            .with_layout(
                LayoutStyle::default()
                    .width(Dim::Fill)
                    .height(Dim::Px(20.0)),
            )
            .with_visual(value_visual()),
        ))
        .with_child(memory_stat_column(
            "memory-stat-cpu",
            "CPU",
            View::text("memory-stat-cpu-value", presentation.cpu)
                .with_layout(
                    LayoutStyle::default()
                        .width(Dim::Fill)
                        .height(Dim::Px(20.0)),
                )
                .with_visual(value_visual()),
        ))
        .with_child(memory_stat_column(
            "memory-stat-files",
            "Open files",
            View::text("memory-stat-files-value", presentation.open_files)
                .with_layout(
                    LayoutStyle::default()
                        .width(Dim::Fill)
                        .height(Dim::Px(20.0)),
                )
                .with_visual(value_visual()),
        ));
    View::group("card-memory-summary", "Current Footprint")
        .with_layout(
            LayoutStyle::column()
                .gap(10.0)
                .padding(Insets::uniform(12.0))
                .width(Dim::Fill),
        )
        .with_visual(card_visual())
        .with_child(section_title(
            "card-memory-summary-title",
            "Memory & Performance",
        ))
        .with_child(summary_row)
        .with_child(ratio_bar(
            "memory-budget-bar",
            "Budget Usage",
            presentation.ratio,
            health_bar_color(presentation.health),
        ))
        .with_child(stats)
        .with_child(
            View::text("memory-refresh-note", presentation.refresh_note)
                .with_layout(LayoutStyle::default().width(Dim::Fill))
                .with_visual(caption_visual()),
        )
}

fn memory_stat_column(key: &str, label: &str, value: View) -> View {
    View::group(key, label)
        .with_layout(
            LayoutStyle::column()
                .gap(2.0)
                .grow(1.0)
                .shrink(1.0)
                .min_width(Dim::Px(0.0)),
        )
        .with_child(
            View::text(format!("{key}-label"), label)
                .with_layout(LayoutStyle::default().width(Dim::Fill))
                .with_visual(caption_visual()),
        )
        .with_child(value)
}

fn memory_subsystems_card(model: &SettingsModel, _motion: &MotionContext) -> View {
    let presentation = memory_presentation_for_model(model);
    let mut rows = Vec::with_capacity(presentation.subsystems.len());
    for row in &presentation.subsystems {
        let row_slug = slug(row.label);
        let bar = ratio_bar(
            &format!("subsystem-bar-{row_slug}"),
            row.label,
            f64::from(row.fraction_milli) / 1000.0,
            subsystem_color(row.tone),
        );
        let value = if row.tone == SubsystemTone::Gpu {
            View::live_text(
                MEMORY_GRAPHICS_KEY,
                MEMORY_GRAPHICS_BINDING,
                "GPU Driver Pool",
                format_mb(model.telemetry().gpu_driver_bytes),
            )
            .with_layout(
                LayoutStyle::default()
                    .width(Dim::Px(96.0))
                    .height(Dim::Px(20.0)),
            )
            .with_visual(value_visual())
        } else {
            View::text(format!("subsystem-value-{row_slug}"), &row.value)
                .with_layout(
                    LayoutStyle::default()
                        .width(Dim::Px(96.0))
                        .height(Dim::Px(20.0)),
                )
                .with_visual(value_visual())
        };
        rows.push(
            View::group(format!("subsystem-row-{row_slug}"), row.label)
                .with_layout(
                    LayoutStyle::row()
                        .gap(8.0)
                        .align(Align::Center)
                        .width(Dim::Fill),
                )
                .with_child(
                    View::text(format!("subsystem-label-{row_slug}"), row.label)
                        .with_layout(
                            LayoutStyle::default()
                                .width(Dim::Px(140.0))
                                .height(Dim::Px(20.0)),
                        )
                        .with_visual(
                            VisualStyle::default()
                                .fg(ColorRole::Ink)
                                .type_role(TypeRole::Body),
                        ),
                )
                .with_child(bar)
                .with_child(value),
        );
    }
    View::group("card-memory-subsystems", "Subsystem Breakdown")
        .with_layout(
            LayoutStyle::column()
                .gap(8.0)
                .padding(Insets::uniform(12.0))
                .width(Dim::Fill),
        )
        .with_visual(card_visual())
        .with_child(section_title(
            "card-memory-subsystems-title",
            "Subsystem Breakdown",
        ))
        .with_children(rows)
}

fn memory_ledger_card(model: &SettingsModel, _motion: &MotionContext) -> View {
    let presentation = memory_presentation_for_model(model);
    let mut items = Vec::with_capacity(presentation.ledger.len());
    for (index, item) in presentation.ledger.iter().enumerate() {
        items.push(
            View::text(format!("memory-ledger-{index}"), item.label)
                .with_layout(
                    LayoutStyle::default()
                        .width(Dim::Px(140.0))
                        .height(Dim::Px(24.0)),
                )
                .with_visual(
                    VisualStyle::default()
                        .bg(if item.active {
                            ColorRole::Accent
                        } else {
                            ColorRole::Surface
                        })
                        .fg(if item.active {
                            ColorRole::AccentInk
                        } else {
                            ColorRole::InkMuted
                        })
                        .border(ColorRole::Border)
                        .shape(Shape::RoundedRect {
                            radius: radius_control(),
                        })
                        .type_role(TypeRole::Caption),
                )
                .with_value(if item.active { "Active" } else { "Inactive" }),
        );
    }
    let ledger_row = View::group("memory-ledger-row", "Budget Ledger")
        .with_layout(
            LayoutStyle::row()
                .gap(8.0)
                .align(Align::Center)
                .width(Dim::Fill),
        )
        .with_children(items);
    View::group("card-memory-ledger", "Budget Ledger")
        .with_layout(
            LayoutStyle::column()
                .gap(8.0)
                .padding(Insets::uniform(12.0))
                .width(Dim::Fill),
        )
        .with_visual(card_visual())
        .with_child(section_title("card-memory-ledger-title", "Budget Ledger"))
        .with_child(ledger_row)
        .with_child(
            View::text(
                "memory-delta",
                format!(
                    "Unaccounted Δ {:+} KB since open · growth is the leak signal.",
                    presentation.unaccounted_delta_kb
                ),
            )
            .with_layout(LayoutStyle::default().width(Dim::Fill))
            .with_visual(caption_visual()),
        )
}

fn ratio_bar(prefix: &str, label: &str, ratio: f64, color: ColorRole) -> View {
    const TRACK_WIDTH: f32 = 240.0;
    let fraction = if ratio.is_finite() {
        ratio.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let fill_width = if fraction <= 0.0 {
        0.0
    } else {
        (TRACK_WIDTH * fraction as f32).max(2.0)
    };
    let track = View::group(format!("{prefix}-track"), label)
        .with_layout(
            LayoutStyle::row()
                .width(Dim::Px(TRACK_WIDTH))
                .height(Dim::Px(8.0)),
        )
        .with_visual(
            VisualStyle::default()
                .bg(ColorRole::Surface)
                .fg(ColorRole::InkMuted)
                .border(ColorRole::Border)
                .shape(Shape::RoundedRect { radius: 4.0 }),
        );
    if fill_width <= 0.0 {
        track
    } else {
        track.with_child(
            View::group(format!("{prefix}-fill"), label)
                .with_layout(
                    LayoutStyle::default()
                        .width(Dim::Px(fill_width))
                        .height(Dim::Px(8.0)),
                )
                .with_visual(
                    VisualStyle::default()
                        .bg(color)
                        .fg(color)
                        .shape(Shape::RoundedRect { radius: 4.0 }),
                ),
        )
    }
}

fn health_label(health: BudgetHealth) -> &'static str {
    match health {
        BudgetHealth::Healthy => "Healthy",
        BudgetHealth::NearLimit => "Near Limit",
        BudgetHealth::OverBudget => "Over Budget",
    }
}

fn health_tone(health: BudgetHealth) -> StatusTone {
    match health {
        BudgetHealth::Healthy => StatusTone::Sage,
        BudgetHealth::NearLimit => StatusTone::Sand,
        BudgetHealth::OverBudget => StatusTone::Clay,
    }
}

fn health_bar_color(health: BudgetHealth) -> ColorRole {
    match health {
        BudgetHealth::Healthy => ColorRole::Accent,
        BudgetHealth::NearLimit => ColorRole::Warning,
        BudgetHealth::OverBudget => ColorRole::Danger,
    }
}

fn tone_color(tone: StatusTone) -> ColorRole {
    match tone {
        StatusTone::Neutral => ColorRole::InkMuted,
        StatusTone::Sage => ColorRole::Success,
        StatusTone::Sand => ColorRole::Warning,
        StatusTone::Clay => ColorRole::Danger,
        StatusTone::Accent => ColorRole::Accent,
    }
}

fn subsystem_color(tone: SubsystemTone) -> ColorRole {
    match tone {
        SubsystemTone::Heap => ColorRole::Accent,
        SubsystemTone::Artwork => ColorRole::Warning,
        SubsystemTone::Shelf => ColorRole::Success,
        SubsystemTone::Runtime => ColorRole::InkMuted,
        SubsystemTone::Gpu => ColorRole::Accent,
    }
}

fn status_chip_visual(tone: StatusTone) -> VisualStyle {
    VisualStyle::default()
        .bg(ColorRole::Surface)
        .fg(tone_color(tone))
        .border(ColorRole::Border)
        .shape(Shape::RoundedRect {
            radius: radius_control(),
        })
        .type_role(TypeRole::Label)
}

fn primary_button_visual() -> VisualStyle {
    VisualStyle::default()
        .bg(ColorRole::Accent)
        .fg(ColorRole::AccentInk)
        .border(ColorRole::Border)
        .shape(Shape::RoundedRect {
            radius: radius_control(),
        })
        .type_role(TypeRole::Label)
}

fn caption_visual() -> VisualStyle {
    VisualStyle::default()
        .fg(ColorRole::InkMuted)
        .type_role(TypeRole::Caption)
}

fn value_visual() -> VisualStyle {
    VisualStyle::default()
        .fg(ColorRole::Ink)
        .type_role(TypeRole::Body)
}

fn media_fixture_card(motion: &MotionContext) -> View {
    let time = View::live_text(MEDIA_TIME_KEY, MEDIA_TIME_BINDING, "Media Time", "0:00")
        .with_layout(
            LayoutStyle::default()
                .width(Dim::Px(220.0))
                .height(Dim::Px(20.0)),
        )
        .with_visual(
            VisualStyle::default()
                .fg(ColorRole::Ink)
                .type_role(TypeRole::Body),
        );
    let time = attach_motion(time, MotionKind::Control, motion);
    let synth = View::live_synth(
        MEDIA_SYNTH_KEY,
        MEDIA_SYNTH_BINDING,
        "Synth Bars",
        [0.25, 0.5, 0.75],
    )
    .with_layout(
        LayoutStyle::default()
            .width(Dim::Px(220.0))
            .height(Dim::Px(20.0)),
    )
    .with_visual(
        VisualStyle::default()
            .fg(ColorRole::Accent)
            .type_role(TypeRole::Body),
    );
    let synth = attach_motion(synth, MotionKind::Control, motion);

    let time_row = fixture_row("row-media-time", "Media Time", "1 Hz elapsed readout", time);
    let synth_row = fixture_row(
        "row-media-synth",
        "Synth Bars",
        "30 Hz spectrum bars",
        synth,
    );
    View::group("card-media-fixture", "Live Media Fixture")
        .with_layout(
            LayoutStyle::column()
                .gap(8.0)
                .padding(Insets::uniform(12.0))
                .width(Dim::Fill),
        )
        .with_visual(card_visual())
        .with_child(
            View::text("card-media-fixture-title", "Live Media Fixture").with_visual(
                VisualStyle::default()
                    .fg(ColorRole::Ink)
                    .type_role(TypeRole::Heading),
            ),
        )
        .with_child(time_row)
        .with_child(synth_row)
}

fn fixture_row(key: &str, label: &str, help: &str, leaf: View) -> View {
    let copy = View::group(format!("{key}-copy"), label)
        .with_layout(
            LayoutStyle::column()
                .gap(2.0)
                .grow(1.0)
                .shrink(1.0)
                .min_width(Dim::Px(0.0)),
        )
        .with_child(
            View::text(format!("{key}-title"), label).with_visual(
                VisualStyle::default()
                    .fg(ColorRole::Ink)
                    .type_role(TypeRole::Body),
            ),
        )
        .with_child(
            View::text(format!("{key}-help"), help).with_visual(
                VisualStyle::default()
                    .fg(ColorRole::InkMuted)
                    .type_role(TypeRole::Caption),
            ),
        );
    View::group(key, label)
        .with_layout(
            LayoutStyle::row()
                .gap(12.0)
                .align(Align::Center)
                .width(Dim::Fill),
        )
        .with_child(copy)
        .with_child(leaf)
}

fn attach_motion(mut view: View, kind: MotionKind, motion: &MotionContext) -> View {
    let spec = kind.spec(motion);
    if spec.duration.is_finite() && spec.duration > 0.0 && spec.travel_scale.is_finite() {
        view.visual.motion = Some(kind);
    }
    view
}

fn slug(text: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
            pending_dash = false;
        } else {
            pending_dash = true;
        }
    }
    if out.is_empty() {
        "section".to_owned()
    } else {
        out
    }
}
