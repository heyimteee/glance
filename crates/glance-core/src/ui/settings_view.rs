//! Pure declarative Settings views driven directly by `crate::settings_registry`.

use glance_design::geometry::Insets;
use glance_design::motion::{MotionContext, MotionKind};
use glance_design::shape::{NotchShapeDims, Shape};
use glance_design::tokens::{ColorRole, TypeRole, radius_card, radius_control};

use crate::settings::{SettingsModel, display_selection, tab_header};
use crate::settings_registry::{
    SettingControl, SettingId, SettingPage, SettingUiMetadata, SettingValue, descriptor,
    page_settings,
};
use crate::ui::view::{ActionId, Align, Dim, Justify, LayoutStyle, View, VisualStyle};

/// Stable key of the live media-time leaf on the Media fixture page.
pub const MEDIA_TIME_KEY: &str = "media-time";
/// Stable live binding key for media elapsed time (1 Hz updates).
pub const MEDIA_TIME_BINDING: &str = "live.media.time";
/// Stable key of the live synth-bars leaf on the Media fixture page.
pub const MEDIA_SYNTH_KEY: &str = "media-synth";
/// Stable live binding key for compact synth bars (30 Hz updates).
pub const MEDIA_SYNTH_BINDING: &str = "live.media.synth";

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

/// Pure General Settings page view covering every General registry row, card sections,
/// display popup, sliders, Deep Dormant popup, Motion Speed segmented control, toggles,
/// help text and the custom notch preview card with its Preview button.
pub fn settings_general_view(model: &SettingsModel, motion: &MotionContext) -> View {
    build_page(
        model,
        motion,
        SettingPage::General,
        "settings-general-root",
        "settings-general-scroll",
        "settings-general-content",
        "General Settings",
        vec![preview_card(motion)],
    )
}

/// Pure Media & Calendar fixture page for switch benchmarking, driven by the same registry
/// plus a live media time / synth-bars fixture card.
pub fn settings_media_fixture_view(model: &SettingsModel, motion: &MotionContext) -> View {
    build_page(
        model,
        motion,
        SettingPage::MediaAndCalendar,
        "settings-media-root",
        "settings-media-scroll",
        "settings-media-content",
        "Media & Calendar Settings",
        vec![media_fixture_card(motion)],
    )
}

#[allow(clippy::too_many_arguments)]
fn build_page(
    model: &SettingsModel,
    motion: &MotionContext,
    page: SettingPage,
    root_key: &str,
    scroll_key: &str,
    content_key: &str,
    aria_label: &str,
    extra_cards: Vec<View>,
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
                .padding(Insets::xy(16.0, 12.0))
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

    let content = View::group(content_key, aria_label)
        .with_layout(LayoutStyle::column().gap(12.0).width(Dim::Fill))
        .with_children(cards);

    let scroll = View::scroll(scroll_key, aria_label)
        .with_layout(
            LayoutStyle::column()
                .padding(Insets::uniform(16.0))
                .width(Dim::Fill)
                .grow(1.0)
                .shrink(1.0)
                .min_height(Dim::Px(0.0))
                .clip(true),
        )
        .with_child(content);

    let root = View::group(root_key, aria_label)
        .with_layout(
            LayoutStyle::column()
                .width(Dim::Fill)
                .height(Dim::Fill)
                .clip(true),
        )
        .with_child(header)
        .with_child(scroll);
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
                .gap(8.0)
                .padding(Insets::uniform(12.0))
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

fn build_row(
    row: &SettingUiMetadata<'_>,
    model: &SettingsModel,
    motion: &MotionContext,
) -> Option<View> {
    let control = build_control(row, model, motion)?;
    let copy = View::group(format!("{}-copy", row.ui_id), row.label)
        .with_layout(
            LayoutStyle::column()
                .gap(2.0)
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
        core_width: 140.0,
        height: 64.0,
        top_corner_radius: 12.0,
        bottom_corner_radius: 18.0,
    };
    let preview = View::custom("notch-preview", "Notch Preview", "notch-silhouette")
        .with_layout(
            LayoutStyle::row()
                .width(Dim::Px(220.0))
                .height(Dim::Px(64.0))
                .align(Align::Center)
                .justify(Justify::Center),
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
                .height(Dim::Px(28.0)),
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
        .with_layout(LayoutStyle::default().grow(1.0).shrink(1.0))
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
