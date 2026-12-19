//! The three Settings panes, built once at open and updated in place from the session.

use std::cell::Cell;

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSButton, NSLayoutAttribute, NSPopUpButton, NSSegmentedControl, NSSlider, NSView,
};
use objc2_foundation::{NSEdgeInsets, NSPoint, NSRect, NSSize, NSString};

use glance_core::config::CompactPillLayout;
use glance_core::motion::MotionSpeed;
use glance_core::settings::{
    BUDGET_LEDGER_LABELS, MotionPresentation, calendar_presentation, display_selection,
    media_helper_presentation, memory_presentation, motion_presentation, tab_header,
};
use glance_core::settings_registry::{self, SettingId, SettingValue};
use glance_core::telemetry::V1MemoryCeilings;

use glance_core::settings::StatusTone;
use glance_core::telemetry::BudgetHealth;

use super::theme::RgbColor;
use super::{SettingsSession, SettingsWindowController, theme, views};

fn setting_text(id: SettingId) -> (&'static str, &'static str) {
    let descriptor = settings_registry::descriptor(id);
    (descriptor.label, descriptor.detail)
}

fn option_labels(id: SettingId) -> Vec<&'static str> {
    settings_registry::descriptor(id)
        .option_labels()
        .unwrap_or_default()
}

fn option_index(id: SettingId, value: &SettingValue) -> isize {
    let descriptor = settings_registry::descriptor(id);
    descriptor
        .index_of(value)
        .or_else(|| descriptor.index_of(&descriptor.default))
        .unwrap_or_default() as isize
}

pub struct GeneralPane {
    pub display_popup: Retained<NSPopUpButton>,
    pub auto_switch: Retained<views::ToggleView>,
    pub fullscreen: Retained<NSSegmentedControl>,
    pub hover_slider: Retained<NSSlider>,
    pub hover_value: Retained<views::ThemedLabel>,
    pub dormant_popup: Retained<NSPopUpButton>,
    pub motion_control: Retained<NSSegmentedControl>,
    pub motion_value: Retained<views::ThemedLabel>,
    pub preview: Retained<NSButton>,
    pub motion_preview: Retained<views::NotchPreview>,
    pub motion_caption: Retained<views::ThemedLabel>,
    pub capture: Retained<views::ToggleView>,
    pub menubar: Retained<views::ToggleView>,
    pub stack: Retained<objc2_app_kit::NSStackView>,
    pub layout: views::PageLayout,
    pub focus_chain: Vec<Retained<NSView>>,
}

pub struct MediaPane {
    pub helper_chip: views::Chip,
    pub media_switch: Retained<views::ToggleView>,
    pub compact_layout: Retained<NSSegmentedControl>,
    pub calendar_switch: Retained<views::ToggleView>,
    pub auth_chip: views::Chip,
    pub calendar_cta: Retained<NSButton>,
    pub calendar_note: Retained<views::ThemedLabel>,
    pub stack: Retained<objc2_app_kit::NSStackView>,
    pub layout: views::PageLayout,
    pub focus_chain: Vec<Retained<NSView>>,
}

pub struct MemoryPane {
    pub footprint: Retained<views::ThemedLabel>,
    pub settled_note: Retained<views::ThemedLabel>,
    pub phase_chip: views::Chip,
    pub ceiling: Retained<views::ThemedLabel>,
    pub bar: Retained<views::Bar>,
    pub peak_label: Retained<views::ThemedLabel>,
    pub peak: Retained<views::ThemedLabel>,
    pub settled: Retained<views::ThemedLabel>,
    pub cpu: Retained<views::ThemedLabel>,
    pub open_files: Retained<views::ThemedLabel>,
    pub sub_values: Vec<Retained<views::ThemedLabel>>,
    pub sub_bars: Vec<Retained<views::Bar>>,
    pub updated: Retained<views::ThemedLabel>,
    pub refresh: Retained<NSButton>,
    pub park_caption: Retained<views::ThemedLabel>,
    pub park_caption_detail: Retained<views::ThemedLabel>,
    pub delta: Retained<views::ThemedLabel>,
    pub park_button: Retained<NSButton>,
    pub ledger_dots: Vec<Retained<objc2_app_kit::NSBox>>,
    pub ledger_labels: Vec<Retained<views::ThemedLabel>>,
    pub ledger_active: Cell<usize>,
    pub ledger_dark: Cell<bool>,
    pub stack: Retained<objc2_app_kit::NSStackView>,
    pub layout: views::PageLayout,
    pub focus_chain: Vec<Retained<NSView>>,
}

const PAGE_HEADER: &str = "page-header";
const SECTION_DISPLAY: &str = "section-display";
const CARD_DISPLAY: &str = "card-display";
const SECTION_TIMING: &str = "section-timing";
const CARD_TIMING: &str = "card-timing";
const SECTION_PRIVACY: &str = "section-privacy";
const CARD_PRIVACY: &str = "card-privacy";
const SECTION_MEDIA: &str = "section-media";
const CARD_MEDIA: &str = "card-media";
const NOTE_MEDIA: &str = "note-media";
const SECTION_CALENDAR: &str = "section-calendar";
const CARD_CALENDAR: &str = "card-calendar";
const NOTE_CALENDAR: &str = "note-calendar";
const CARD_COCKPIT: &str = "card-cockpit";
const HEADER_BREAKDOWN: &str = "header-breakdown";
const CARD_BREAKDOWN: &str = "card-breakdown";
const CARD_LEDGER: &str = "card-ledger";
const CARD_FOOTER: &str = "footer";

/// Every top-level row the page must render, in build order. The geometry check compares the
/// live stack against this roster, so a row that never arrives or is left hidden is named in
/// the diagnostic log. A new row belongs here in the same change that adds it; the build sets
/// the same constant as the view identifier, so the two cannot drift apart.
pub const GENERAL_ROWS: &[&str] = &[
    PAGE_HEADER,
    SECTION_DISPLAY,
    CARD_DISPLAY,
    SECTION_TIMING,
    CARD_TIMING,
    SECTION_PRIVACY,
    CARD_PRIVACY,
];

pub const MEDIA_ROWS: &[&str] = &[
    PAGE_HEADER,
    SECTION_MEDIA,
    CARD_MEDIA,
    NOTE_MEDIA,
    SECTION_CALENDAR,
    CARD_CALENDAR,
    NOTE_CALENDAR,
];

pub const MEMORY_ROWS: &[&str] = &[
    PAGE_HEADER,
    CARD_COCKPIT,
    HEADER_BREAKDOWN,
    CARD_BREAKDOWN,
    CARD_LEDGER,
    CARD_FOOTER,
];

/// Every interactive control the page must render, by view identifier. The geometry check
/// compares the live controls against this roster, so a control that never arrives (or is left
/// outside the document) fails with its id instead of being skipped by a view-tree walk.
pub const GENERAL_CONTROLS: &[&str] = &[
    "display",
    "auto-switch",
    "fullscreen",
    "hover-dec",
    "hover-slider",
    "hover-inc",
    "dormant-timeout",
    "motion-speed",
    "motion-preview",
    "exclude-capture",
    "menu-bar-icon",
];

pub const MEDIA_CONTROLS: &[&str] = &[
    "media-remote",
    "compact-pill-layout",
    "calendar-enabled",
    "calendar-cta",
];

pub const MEMORY_CONTROLS: &[&str] = &["refresh-memory", "trim-park"];

pub fn expected_rows(tab: glance_core::platform::SettingsTab) -> &'static [&'static str] {
    match tab {
        glance_core::platform::SettingsTab::General => GENERAL_ROWS,
        glance_core::platform::SettingsTab::MediaAndCalendar => MEDIA_ROWS,
        glance_core::platform::SettingsTab::MemoryAndPerformance => MEMORY_ROWS,
    }
}

pub fn expected_controls(tab: glance_core::platform::SettingsTab) -> &'static [&'static str] {
    match tab {
        glance_core::platform::SettingsTab::General => GENERAL_CONTROLS,
        glance_core::platform::SettingsTab::MediaAndCalendar => MEDIA_CONTROLS,
        glance_core::platform::SettingsTab::MemoryAndPerformance => MEMORY_CONTROLS,
    }
}

pub struct GeneralDraft {
    pub page: views::PageScaffold,
    pub focus_chain: Vec<Retained<NSView>>,
    pub display_popup: Retained<NSPopUpButton>,
    pub auto_switch: Retained<views::ToggleView>,
    pub fullscreen: Retained<NSSegmentedControl>,
}

pub fn start_general(
    mtm: MainThreadMarker,
    controller: &SettingsWindowController,
    session: &SettingsSession,
) -> GeneralDraft {
    let cfg = session.model().config();
    let display = display_selection(session.model());
    super::gate::trace_mark("gen_begin");
    let page = views::PageScaffold::new(mtm, controller.page_layout_mode(), 5.0);
    let mut focus_chain: Vec<Retained<NSView>> = Vec::new();

    let (title, subtitle) = tab_header(glance_core::platform::SettingsTab::General);
    let header = views::page_header(mtm, title, subtitle);
    views::set_identifier(&header, PAGE_HEADER);
    // Lay the wrapping header out once at the pane's real width before attaching it. Left to
    // the layout queue, its first layout absorbed the whole page-document layout (9-11 ms).
    header.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(450.0, 96.0)));
    header.layoutSubtreeIfNeeded();
    page.page.addArrangedSubview(&header);
    page.page.setCustomSpacing_afterView(8.0, &header);
    super::gate::trace_mark("gen_header");

    // Display & visibility ----------------------------------------------------------------------
    let section = views::section_header(mtm, "Display & Visibility");
    views::set_identifier(&section, SECTION_DISPLAY);
    page.left.addArrangedSubview(&section);
    page.left.setCustomSpacing_afterView(6.0, &section);

    let (display_card, display_stack) = views::card(mtm);
    views::set_identifier(&display_card, CARD_DISPLAY);
    let display_labels: Vec<String> = display
        .options
        .iter()
        .map(|option| option.label.clone())
        .collect();
    let display_refs: Vec<&str> = display_labels.iter().map(String::as_str).collect();
    let display_popup = views::popup(
        mtm,
        &display_refs,
        display.selected_index as isize,
        controller,
        objc2::sel!(displayChanged:),
    );
    views::set_identifier(&display_popup, "display");
    display_popup
        .widthAnchor()
        .constraintGreaterThanOrEqualToConstant(210.0)
        .setActive(true);
    let (display_label, display_detail) = setting_text(SettingId::PreferredDisplayUuid);
    display_stack.addArrangedSubview(&views::setting_row(
        mtm,
        display_label,
        display_detail,
        &display_popup,
    ));
    focus_chain.push(Retained::into_super(Retained::into_super(
        Retained::into_super(display_popup.clone()),
    )));
    display_stack.addArrangedSubview(&views::rule(mtm, 16.0));

    let (auto_switch_label, auto_switch_detail) = setting_text(SettingId::AutoSwitchDisplay);
    let auto_switch = views::switch_control(
        mtm,
        cfg.auto_switch_display,
        auto_switch_label,
        auto_switch_detail,
        controller,
        objc2::sel!(autoSwitchChanged:),
    );
    views::set_identifier(&auto_switch, "auto-switch");
    display_stack.addArrangedSubview(&views::setting_row(
        mtm,
        auto_switch_label,
        auto_switch_detail,
        &auto_switch,
    ));
    focus_chain.push(Retained::into_super(Retained::into_super(
        Retained::into_super(auto_switch.clone()),
    )));
    display_stack.addArrangedSubview(&views::rule(mtm, 16.0));

    let fullscreen_index = option_index(
        SettingId::FullscreenAutoHide,
        &SettingValue::FullscreenAutoHide(cfg.fullscreen_auto_hide),
    );
    let fullscreen_labels = option_labels(SettingId::FullscreenAutoHide);
    let (fullscreen_label, fullscreen_detail) = setting_text(SettingId::FullscreenAutoHide);
    let fullscreen = views::segmented(
        mtm,
        &fullscreen_labels,
        fullscreen_index,
        controller,
        objc2::sel!(fullscreenChanged:),
    );
    views::set_identifier(&fullscreen, "fullscreen");
    display_stack.addArrangedSubview(&views::setting_row(
        mtm,
        fullscreen_label,
        fullscreen_detail,
        &fullscreen,
    ));
    focus_chain.push(Retained::into_super(Retained::into_super(
        fullscreen.clone(),
    )));
    views::add_full(&page.left, &display_card);
    page.left.setCustomSpacing_afterView(5.0, &display_card);
    super::gate::trace_mark("gen_display");
    GeneralDraft {
        page,
        focus_chain,
        display_popup,
        auto_switch,
        fullscreen,
    }
}

pub fn finish_general(
    draft: GeneralDraft,
    mtm: MainThreadMarker,
    controller: &SettingsWindowController,
    session: &SettingsSession,
) -> (Retained<NSView>, GeneralPane) {
    let GeneralDraft {
        page,
        mut focus_chain,
        display_popup,
        auto_switch,
        fullscreen,
    } = draft;
    let cfg = session.model().config();
    let motion = motion_presentation(session.model(), controller.reduced_motion());
    super::gate::trace_mark("gen_finish_begin");

    // Timing & dormancy -------------------------------------------------------------------------
    let section = views::section_header(mtm, "Timing & Dormancy");
    views::set_identifier(&section, SECTION_TIMING);
    page.right.addArrangedSubview(&section);
    page.right.setCustomSpacing_afterView(6.0, &section);

    let (timing_card, timing_stack) = views::card(mtm);
    views::set_identifier(&timing_card, CARD_TIMING);
    let hover_control = views::hstack(mtm, 6.0);
    let hover_dec = views::step_button(
        mtm,
        "−",
        "Decrease hover delay",
        controller,
        objc2::sel!(hoverDec:),
    );
    views::set_identifier(&hover_dec, "hover-dec");
    hover_control.addArrangedSubview(&hover_dec);
    let hover_descriptor = settings_registry::descriptor(SettingId::HoverDelayMs);
    let (hover_min, hover_max) = hover_descriptor
        .unsigned_bounds()
        .expect("hover delay descriptor declares unsigned bounds");
    let slider = NSSlider::new(mtm);
    slider.setMinValue(hover_min as f64);
    slider.setMaxValue(hover_max as f64);
    slider.setDoubleValue(cfg.hover_delay_ms as f64);
    slider.setContinuous(true);
    slider.setControlSize(objc2_app_kit::NSControlSize::Small);
    slider.setTrackFillColor(Some(&theme::palette().accent_ink.color()));
    views::set_identifier(&slider, "hover-slider");
    slider
        .heightAnchor()
        .constraintEqualToConstant(20.0)
        .setActive(true);
    views::register_control(views::ControlRef::Slider(slider.clone()));
    focus_chain.push(Retained::into_super(Retained::into_super(slider.clone())));
    // SAFETY: The target is the live controller and the selector is an `@objc` method.
    unsafe {
        slider.setTarget(Some(controller));
        slider.setAction(Some(objc2::sel!(hoverChanged:)));
    }
    slider
        .widthAnchor()
        .constraintGreaterThanOrEqualToConstant(130.0)
        .setActive(true);
    let hover_value = views::monospaced(
        mtm,
        &format!("{} ms", cfg.hover_delay_ms),
        11.0,
        theme::medium(),
        theme::Ink::Primary,
    );
    hover_value.setAlignment(objc2_app_kit::NSTextAlignment::Right);
    let hover_value_host = NSView::new(mtm);
    hover_value_host
        .widthAnchor()
        .constraintEqualToConstant(48.0)
        .setActive(true);
    hover_value_host.addSubview(&hover_value);
    hover_value.setTranslatesAutoresizingMaskIntoConstraints(false);
    hover_value
        .widthAnchor()
        .constraintEqualToConstant(48.0)
        .setActive(true);
    hover_value
        .centerYAnchor()
        .constraintEqualToAnchor(&hover_value_host.centerYAnchor())
        .setActive(true);
    hover_value_host
        .trailingAnchor()
        .constraintEqualToAnchor(&hover_value.trailingAnchor())
        .setActive(true);
    hover_value_host
        .heightAnchor()
        .constraintGreaterThanOrEqualToConstant(14.0)
        .setActive(true);
    hover_control.addArrangedSubview(&slider);
    let hover_inc = views::step_button(
        mtm,
        "+",
        "Increase hover delay",
        controller,
        objc2::sel!(hoverInc:),
    );
    views::set_identifier(&hover_inc, "hover-inc");
    hover_control.addArrangedSubview(&hover_inc);
    hover_control.addArrangedSubview(&hover_value_host);
    let (hover_label, hover_detail) = setting_text(SettingId::HoverDelayMs);
    timing_stack.addArrangedSubview(&views::setting_row(
        mtm,
        hover_label,
        hover_detail,
        &hover_control,
    ));
    timing_stack.addArrangedSubview(&views::rule(mtm, 16.0));

    let dormant_index = option_index(
        SettingId::DeepDormantSecs,
        &SettingValue::Unsigned(cfg.deep_dormant_secs),
    );
    let dormant_labels = option_labels(SettingId::DeepDormantSecs);
    let (dormant_label, dormant_detail) = setting_text(SettingId::DeepDormantSecs);
    let dormant = views::popup(
        mtm,
        &dormant_labels,
        dormant_index,
        controller,
        objc2::sel!(dormantChanged:),
    );
    views::set_identifier(&dormant, "dormant-timeout");
    timing_stack.addArrangedSubview(&views::setting_row(
        mtm,
        dormant_label,
        dormant_detail,
        &dormant,
    ));
    focus_chain.push(Retained::into_super(Retained::into_super(
        Retained::into_super(dormant.clone()),
    )));
    timing_stack.addArrangedSubview(&views::rule(mtm, 16.0));

    let motion_index = option_index(
        SettingId::MotionSpeed,
        &SettingValue::MotionSpeed(MotionSpeed::from(motion.tier)),
    );
    let motion_labels = option_labels(SettingId::MotionSpeed);
    let motion_control = views::segmented(
        mtm,
        &motion_labels,
        motion_index,
        controller,
        objc2::sel!(motionChanged:),
    );
    views::set_identifier(&motion_control, "motion-speed");
    let preview = views::preview_button(mtm, controller, objc2::sel!(previewChanged:));
    views::set_identifier(&preview, "motion-preview");
    focus_chain.push(Retained::into_super(Retained::into_super(
        motion_control.clone(),
    )));
    focus_chain.push(Retained::into_super(Retained::into_super(preview.clone())));
    let motion_value = views::text(
        mtm,
        &motion.speed_label,
        10.5,
        theme::semibold(),
        theme::Ink::Primary,
    );
    motion_value.setAlignment(objc2_app_kit::NSTextAlignment::Right);
    let motion_value_host = NSView::new(mtm);
    motion_value_host
        .widthAnchor()
        .constraintEqualToConstant(34.0)
        .setActive(true);
    motion_value_host.addSubview(&motion_value);
    motion_value.setTranslatesAutoresizingMaskIntoConstraints(false);
    motion_value
        .widthAnchor()
        .constraintEqualToConstant(34.0)
        .setActive(true);
    motion_value
        .centerYAnchor()
        .constraintEqualToAnchor(&motion_value_host.centerYAnchor())
        .setActive(true);
    motion_value_host
        .trailingAnchor()
        .constraintEqualToAnchor(&motion_value.trailingAnchor())
        .setActive(true);
    motion_value_host
        .heightAnchor()
        .constraintGreaterThanOrEqualToConstant(14.0)
        .setActive(true);
    let motion_row = views::hstack(mtm, 6.0);
    motion_row.addArrangedSubview(&motion_control);
    motion_row.addArrangedSubview(&motion_value_host);
    let motion_preview = views::NotchPreview::new(mtm);
    let preview_row = views::hstack(mtm, 8.0);
    preview_row.addArrangedSubview(&motion_preview);
    preview_row.addArrangedSubview(&views::spacer(mtm));
    preview_row.addArrangedSubview(&preview);
    let motion_cluster = views::vstack(mtm, 4.0);
    motion_cluster.setAlignment(NSLayoutAttribute::Trailing);
    motion_cluster.addArrangedSubview(&motion_row);
    motion_cluster.addArrangedSubview(&preview_row);
    let motion_caption = views::text(
        mtm,
        motion.caption,
        11.5,
        theme::regular(),
        theme::Ink::Secondary,
    );
    let (motion_label, _) = setting_text(SettingId::MotionSpeed);
    timing_stack.addArrangedSubview(&views::setting_row_custom(
        mtm,
        motion_label,
        &motion_caption,
        &motion_cluster,
    ));
    views::add_full(&page.right, &timing_card);
    page.right.setCustomSpacing_afterView(5.0, &timing_card);
    super::gate::trace_mark("gen_timing");

    // Privacy -----------------------------------------------------------------------------------
    let section = views::section_header(mtm, "Privacy & System");
    views::set_identifier(&section, SECTION_PRIVACY);
    page.right.addArrangedSubview(&section);
    page.right.setCustomSpacing_afterView(6.0, &section);

    let (privacy_card, privacy_stack) = views::card(mtm);
    views::set_identifier(&privacy_card, CARD_PRIVACY);
    let (capture_label, capture_detail) = setting_text(SettingId::ExcludeFromCapture);
    let capture = views::switch_control(
        mtm,
        cfg.exclude_from_capture,
        capture_label,
        capture_detail,
        controller,
        objc2::sel!(captureChanged:),
    );
    views::set_identifier(&capture, "exclude-capture");
    privacy_stack.addArrangedSubview(&views::setting_row(
        mtm,
        capture_label,
        capture_detail,
        &capture,
    ));
    focus_chain.push(Retained::into_super(Retained::into_super(
        Retained::into_super(capture.clone()),
    )));
    privacy_stack.addArrangedSubview(&views::rule(mtm, 16.0));
    let (menubar_label, menubar_detail) = setting_text(SettingId::ShowMenuBarIcon);
    let menubar = views::switch_control(
        mtm,
        cfg.show_menu_bar_icon,
        menubar_label,
        menubar_detail,
        controller,
        objc2::sel!(menubarChanged:),
    );
    views::set_identifier(&menubar, "menu-bar-icon");
    privacy_stack.addArrangedSubview(&views::setting_row(
        mtm,
        menubar_label,
        menubar_detail,
        &menubar,
    ));
    focus_chain.push(Retained::into_super(Retained::into_super(
        Retained::into_super(menubar.clone()),
    )));
    views::add_full(&page.right, &privacy_card);
    super::gate::trace_mark("gen_privacy");

    let stack = page.page.clone();
    let (view, layout) = page.document(mtm);
    (
        view,
        GeneralPane {
            display_popup,
            auto_switch,
            fullscreen,
            hover_slider: slider,
            hover_value,
            dormant_popup: dormant,
            motion_control,
            motion_value,
            preview,
            motion_preview,
            motion_caption,
            capture,
            menubar,
            stack,
            layout,
            focus_chain,
        },
    )
}

pub fn build_media(
    mtm: MainThreadMarker,
    controller: &SettingsWindowController,
    session: &SettingsSession,
) -> (Retained<NSView>, MediaPane) {
    let cfg = session.model().config();
    let helper = media_helper_presentation(session.model().media_helper());
    let calendar = calendar_presentation(session.model().calendar_auth());
    let page = views::PageScaffold::new(mtm, controller.page_layout_mode(), 8.0);

    let (title, subtitle) = tab_header(glance_core::platform::SettingsTab::MediaAndCalendar);
    let header = views::page_header(mtm, title, subtitle);
    views::set_identifier(&header, PAGE_HEADER);
    page.page.addArrangedSubview(&header);
    page.page.setCustomSpacing_afterView(8.0, &header);

    let section = views::section_header(mtm, "Media Sources");
    views::set_identifier(&section, SECTION_MEDIA);
    page.left.addArrangedSubview(&section);
    page.left.setCustomSpacing_afterView(6.0, &section);

    let (media_card, media_stack) = views::card(mtm);
    views::set_identifier(&media_card, CARD_MEDIA);
    let hero = views::hstack(mtm, 11.0);
    let media_tile = views::icon_tile(mtm, "music.note", 32.0, 17.0);
    let media_text = views::vstack(mtm, 2.0);
    let media_title = views::text(
        mtm,
        "Apple Music & Spotify",
        13.0,
        theme::semibold(),
        theme::Ink::Primary,
    );
    let media_caption = views::text(
        mtm,
        "Now Playing · 126 KB artwork cap",
        11.0,
        theme::regular(),
        theme::Ink::Secondary,
    );
    media_text.addArrangedSubview(&media_title);
    media_text.addArrangedSubview(&media_caption);
    let ink = tone_ink(helper.tone);
    let helper_chip = views::chip(mtm, &helper.status_label, ink);
    hero.addArrangedSubview(&media_tile);
    hero.addArrangedSubview(&media_text);
    hero.addArrangedSubview(&views::spacer(mtm));
    hero.addArrangedSubview(&helper_chip.panel);

    let hero_host = NSView::new(mtm);
    hero_host.addSubview(&hero);
    views::pin(&hero, &hero_host, 14.0, 16.0, 14.0, 16.0);
    media_stack.addArrangedSubview(&hero_host);
    media_stack.addArrangedSubview(&views::rule(mtm, 16.0));

    let (media_label, media_detail) = setting_text(SettingId::UniversalMediaRemote);
    let media_switch = views::switch_control(
        mtm,
        cfg.universal_media_remote,
        media_label,
        media_detail,
        controller,
        objc2::sel!(mediaRemoteChanged:),
    );
    views::set_identifier(&media_switch, "media-remote");
    media_stack.addArrangedSubview(&views::setting_row(
        mtm,
        media_label,
        media_detail,
        &media_switch,
    ));
    media_stack.addArrangedSubview(&views::rule(mtm, 16.0));
    let compact_layout_labels = option_labels(SettingId::CompactPillLayout);
    let (compact_layout_label, compact_layout_detail) = setting_text(SettingId::CompactPillLayout);
    let compact_layout = views::segmented(
        mtm,
        &compact_layout_labels,
        compact_layout_index(cfg.compact_pill_layout),
        controller,
        objc2::sel!(compactPillLayoutChanged:),
    );
    views::set_identifier(&compact_layout, "compact-pill-layout");
    media_stack.addArrangedSubview(&views::setting_row(
        mtm,
        compact_layout_label,
        compact_layout_detail,
        &compact_layout,
    ));
    views::add_full(&page.left, &media_card);
    page.left.setCustomSpacing_afterView(8.0, &media_card);

    let helper_note = views::text(
        mtm,
        "Uses the system Now Playing API; starts only while audio plays.",
        10.5,
        theme::regular(),
        theme::Ink::Tertiary,
    );
    views::set_identifier(&helper_note, NOTE_MEDIA);
    page.left.addArrangedSubview(&helper_note);
    page.left.setCustomSpacing_afterView(8.0, &helper_note);

    let section = views::section_header(mtm, "Calendar & Reminders");
    views::set_identifier(&section, SECTION_CALENDAR);
    page.right.addArrangedSubview(&section);
    page.right.setCustomSpacing_afterView(6.0, &section);

    let (calendar_card, calendar_stack) = views::card(mtm);
    views::set_identifier(&calendar_card, CARD_CALENDAR);
    let (calendar_label, calendar_detail) = setting_text(SettingId::CalendarEnabled);
    let calendar_switch = views::switch_control(
        mtm,
        cfg.calendar_enabled,
        calendar_label,
        calendar_detail,
        controller,
        objc2::sel!(calendarChanged:),
    );
    views::set_identifier(&calendar_switch, "calendar-enabled");
    calendar_stack.addArrangedSubview(&views::setting_row(
        mtm,
        calendar_label,
        calendar_detail,
        &calendar_switch,
    ));
    calendar_stack.addArrangedSubview(&views::rule(mtm, 16.0));
    let auth_row = views::hstack(mtm, 8.0);
    let auth_label = views::text(
        mtm,
        "Calendar Access",
        13.0,
        theme::regular(),
        theme::Ink::Primary,
    );
    let auth_chip = views::chip(mtm, calendar.status_label, tone_ink(calendar.tone));
    let manage = views::push_button(
        mtm,
        calendar.call_to_action_label,
        controller,
        objc2::sel!(calendarCta:),
    );
    views::set_identifier(&manage, "calendar-cta");
    if matches!(
        calendar.call_to_action,
        glance_core::settings::CalendarCallToAction::Hidden
    ) {
        manage.setHidden(true);
    }
    auth_row.addArrangedSubview(&auth_label);
    auth_row.addArrangedSubview(&views::spacer(mtm));
    auth_row.addArrangedSubview(&auth_chip.panel);
    auth_row.addArrangedSubview(&manage);
    let auth_host = NSView::new(mtm);
    auth_host.addSubview(&auth_row);
    views::pin(&auth_row, &auth_host, 12.0, 16.0, 12.0, 16.0);
    auth_host
        .heightAnchor()
        .constraintGreaterThanOrEqualToConstant(52.0)
        .setActive(true);
    calendar_stack.addArrangedSubview(&auth_host);
    views::add_full(&page.right, &calendar_card);
    page.right.setCustomSpacing_afterView(8.0, &calendar_card);

    let calendar_note = views::text(
        mtm,
        calendar.note,
        11.5,
        theme::regular(),
        theme::Ink::Secondary,
    );
    views::set_identifier(&calendar_note, NOTE_CALENDAR);
    page.right.addArrangedSubview(&calendar_note);

    let mut focus_chain = vec![
        Retained::into_super(Retained::into_super(Retained::into_super(
            media_switch.clone(),
        ))),
        Retained::into_super(Retained::into_super(compact_layout.clone())),
        Retained::into_super(Retained::into_super(Retained::into_super(
            calendar_switch.clone(),
        ))),
    ];
    if !matches!(
        calendar.call_to_action,
        glance_core::settings::CalendarCallToAction::Hidden
    ) {
        focus_chain.push(Retained::into_super(Retained::into_super(manage.clone())));
    }
    let stack = page.page.clone();
    let (view, layout) = page.document(mtm);
    (
        view,
        MediaPane {
            helper_chip,
            media_switch: media_switch.clone(),
            compact_layout: compact_layout.clone(),
            calendar_switch: calendar_switch.clone(),
            auth_chip,
            calendar_cta: manage,
            calendar_note,
            stack,
            layout,
            focus_chain,
        },
    )
}

fn compact_layout_index(layout: CompactPillLayout) -> isize {
    option_index(
        SettingId::CompactPillLayout,
        &SettingValue::CompactPillLayout(layout),
    )
}

fn tone_ink(tone: StatusTone) -> theme::Ink {
    match tone {
        StatusTone::Neutral => theme::Ink::Secondary,
        StatusTone::Sage => theme::Ink::Sage,
        StatusTone::Sand => theme::Ink::Sand,
        StatusTone::Clay => theme::Ink::Clay,
        StatusTone::Accent => theme::Ink::Primary,
    }
}

pub fn build_memory(
    mtm: MainThreadMarker,
    controller: &SettingsWindowController,
    session: &SettingsSession,
) -> (Retained<NSView>, MemoryPane) {
    let memory = memory_presentation(session);
    let motion = motion_presentation(session.model(), controller.reduced_motion());
    let _ = motion;
    let page = views::PageScaffold::new(mtm, controller.page_layout_mode(), 16.0);

    let (title, subtitle) = tab_header(glance_core::platform::SettingsTab::MemoryAndPerformance);
    let header = views::page_header(mtm, title, subtitle);
    views::set_identifier(&header, PAGE_HEADER);
    page.page.addArrangedSubview(&header);
    page.page.setCustomSpacing_afterView(8.0, &header);

    // Cockpit -----------------------------------------------------------------------------------
    let (cockpit, cockpit_stack) = views::card(mtm);
    views::set_identifier(&cockpit, CARD_COCKPIT);
    let upper = views::hstack(mtm, 16.0);
    let left = views::vstack(mtm, 3.0);
    let kicker = views::section_header(mtm, "Physical Footprint");
    let footprint = views::monospaced(
        mtm,
        &memory.footprint_label,
        32.0,
        theme::semibold(),
        theme::Ink::Primary,
    );
    left.addArrangedSubview(&kicker);
    left.addArrangedSubview(&footprint);
    let settled_note = views::text(
        mtm,
        memory.settled_note,
        9.5,
        theme::regular(),
        theme::Ink::Secondary,
    );
    left.addArrangedSubview(&settled_note);

    let right = views::vstack(mtm, 5.0);
    let phase_row = views::hstack(mtm, 6.0);
    let phase_chip = views::chip(mtm, &memory.phase_label, theme::Ink::Accent);
    phase_row.addArrangedSubview(&phase_chip.panel);
    let ceiling = views::text(
        mtm,
        &memory.ceiling_label,
        10.0,
        theme::regular(),
        theme::Ink::Tertiary,
    );
    right.setAlignment(NSLayoutAttribute::Trailing);
    right.addArrangedSubview(&phase_row);
    right.addArrangedSubview(&ceiling);

    upper.addArrangedSubview(&left);
    upper.addArrangedSubview(&views::spacer(mtm));
    upper.addArrangedSubview(&right);
    let upper_host = NSView::new(mtm);
    upper_host.addSubview(&upper);
    views::pin(&upper, &upper_host, 10.0, 16.0, 8.0, 16.0);
    cockpit_stack.addArrangedSubview(&upper_host);

    let bar_host = NSView::new(mtm);
    let bar = views::Bar::new(mtm, memory.ratio, 0);
    bar_host.addSubview(&bar);
    views::pin(&bar, &bar_host, 0.0, 16.0, 8.0, 16.0);
    cockpit_stack.addArrangedSubview(&bar_host);
    cockpit_stack.addArrangedSubview(&views::rule(mtm, 0.0));

    let stats = views::hstack(mtm, 0.0);
    stats.setDistribution(objc2_app_kit::NSStackViewDistribution::FillEqually);
    let stat_defs: [(&str, &str); 4] = [
        ("Peak since open", &memory.peak),
        ("Settled", &memory.settled),
        ("CPU", &memory.cpu),
        ("Open files", &memory.open_files),
    ];
    let mut stat_values = Vec::new();
    let mut stat_labels = Vec::new();
    for (index, (label, value)) in stat_defs.iter().enumerate() {
        let column = views::vstack(mtm, 2.0);
        column.setEdgeInsets(NSEdgeInsets {
            top: 0.0,
            left: if index > 0 { 15.0 } else { 0.0 },
            bottom: 0.0,
            right: 0.0,
        });
        if index > 0 {
            let divider = views::Panel::new(mtm, views::PanelStyle::Hairline);
            column.addSubview(&divider);
            divider.setTranslatesAutoresizingMaskIntoConstraints(false);
            divider
                .leadingAnchor()
                .constraintEqualToAnchor(&column.leadingAnchor())
                .setActive(true);
            divider
                .centerYAnchor()
                .constraintEqualToAnchor(&column.centerYAnchor())
                .setActive(true);
            divider
                .widthAnchor()
                .constraintEqualToConstant(1.0)
                .setActive(true);
            divider
                .heightAnchor()
                .constraintEqualToConstant(30.0)
                .setActive(true);
        }
        let label = views::text(mtm, label, 9.5, theme::medium(), theme::Ink::Tertiary);
        let value = views::monospaced(mtm, value, 13.0, theme::semibold(), theme::Ink::Primary);
        column.addArrangedSubview(&label);
        column.addArrangedSubview(&value);
        stats.addArrangedSubview(&column);
        stat_labels.push(label);
        stat_values.push(value);
    }
    let stats_host = NSView::new(mtm);
    stats_host.addSubview(&stats);
    views::pin(&stats, &stats_host, 6.0, 18.0, 6.0, 18.0);
    views::add_full(&cockpit_stack, &stats_host);
    views::add_full(&page.left, &cockpit);

    // Subsystem breakdown -----------------------------------------------------------------------
    let header_row = views::hstack(mtm, 10.0);
    let breakdown_header = views::section_header(mtm, "Subsystem Breakdown");
    let updated = views::text(
        mtm,
        memory.refresh_note,
        10.0,
        theme::regular(),
        theme::Ink::Tertiary,
    );
    let refresh = views::push_button(mtm, "Refresh", controller, objc2::sel!(refreshMemory:));
    views::set_identifier(&refresh, "refresh-memory");
    header_row.addArrangedSubview(&breakdown_header);
    header_row.addArrangedSubview(&views::spacer(mtm));
    header_row.addArrangedSubview(&updated);
    header_row.addArrangedSubview(&refresh);
    views::set_identifier(&header_row, HEADER_BREAKDOWN);
    page.right.addArrangedSubview(&header_row);
    page.right.setCustomSpacing_afterView(6.0, &header_row);

    let (breakdown, breakdown_stack) = views::card(mtm);
    views::set_identifier(&breakdown, CARD_BREAKDOWN);
    let mut sub_bars = Vec::new();
    let mut sub_values = Vec::new();
    for (index, row) in memory.subsystems.iter().enumerate() {
        if index > 0 {
            breakdown_stack.addArrangedSubview(&views::rule(mtm, 16.0));
        }
        let row_host = views::hstack(mtm, 12.0);
        let name_label = views::text(mtm, row.label, 12.0, theme::regular(), theme::Ink::Primary);
        name_label
            .widthAnchor()
            .constraintEqualToConstant(128.0)
            .setActive(true);
        let role = match row.tone {
            glance_core::settings::SubsystemTone::Heap => 1,
            glance_core::settings::SubsystemTone::Artwork => 2,
            glance_core::settings::SubsystemTone::Shelf => 3,
            glance_core::settings::SubsystemTone::Runtime => 4,
            glance_core::settings::SubsystemTone::Gpu => 5,
        };
        let bar = views::Bar::new(mtm, f64::from(row.fraction_milli) / 1000.0, role);
        let value_ink = if row.primary_value {
            theme::Ink::Primary
        } else {
            theme::Ink::Secondary
        };
        let value_label = views::monospaced(mtm, &row.value, 11.0, theme::medium(), value_ink);
        value_label
            .widthAnchor()
            .constraintEqualToConstant(64.0)
            .setActive(true);
        value_label.setAlignment(objc2_app_kit::NSTextAlignment::Right);
        row_host.addArrangedSubview(&name_label);
        row_host.addArrangedSubview(&bar);
        row_host.addArrangedSubview(&value_label);
        let host = NSView::new(mtm);
        host.addSubview(&row_host);
        views::pin(&row_host, &host, 4.0, 14.0, 4.0, 14.0);
        host.heightAnchor()
            .constraintGreaterThanOrEqualToConstant(24.0)
            .setActive(true);
        breakdown_stack.addArrangedSubview(&host);
        sub_bars.push(bar);
        sub_values.push(value_label);
    }
    views::add_full(&page.right, &breakdown);
    page.right.setCustomSpacing_afterView(12.0, &breakdown);

    // Footer ------------------------------------------------------------------------------------
    let ledger = views::budget_ledger(mtm);
    views::set_identifier(&ledger.view, CARD_LEDGER);
    views::add_full(&page.right, &ledger.view);
    page.right.setCustomSpacing_afterView(8.0, &ledger.view);

    let footer = views::hstack(mtm, 14.0);
    let footer_left = views::vstack(mtm, 2.0);
    let park_caption = views::text(
        mtm,
        "Frees cached memory and parks the driver.",
        9.5,
        theme::regular(),
        theme::Ink::Secondary,
    );
    let park_caption_detail = views::text(
        mtm,
        "Glance reopens instantly.",
        9.5,
        theme::regular(),
        theme::Ink::Secondary,
    );
    let delta = views::text(
        mtm,
        &format!(
            "Unaccounted Δ {:+} KB since open · growth is the leak signal.",
            memory.unaccounted_delta_kb
        ),
        9.0,
        theme::regular(),
        theme::Ink::Tertiary,
    );
    footer_left.addArrangedSubview(&park_caption);
    footer_left.addArrangedSubview(&park_caption_detail);
    footer_left.addArrangedSubview(&delta);
    let (park, park_button) = views::primary_button(
        mtm,
        "Trim & Park Now",
        Some("parkingsign"),
        controller,
        objc2::sel!(trimAndPark:),
        "Frees cached memory and parks the driver. Glance reopens instantly.",
    );
    views::set_identifier(&park_button, "trim-park");
    footer.addArrangedSubview(&footer_left);
    footer.addArrangedSubview(&views::spacer(mtm));
    footer.addArrangedSubview(&park);
    views::set_identifier(&footer, CARD_FOOTER);
    views::add_full(&page.right, &footer);

    let active_ledger = memory
        .ledger
        .iter()
        .position(|item| item.active)
        .unwrap_or(1);
    views::set_ledger_active(&ledger.dots, &ledger.labels, active_ledger);

    let focus_chain: Vec<Retained<NSView>> = vec![
        Retained::into_super(Retained::into_super(refresh.clone())),
        Retained::into_super(Retained::into_super(park_button.clone())),
    ];
    let stack = page.page.clone();
    let (view, layout) = page.document(mtm);
    (
        view,
        MemoryPane {
            footprint,
            settled_note,
            phase_chip,
            ceiling,
            bar,
            peak_label: stat_labels[0].clone(),
            peak: stat_values[0].clone(),
            settled: stat_values[1].clone(),
            cpu: stat_values[2].clone(),
            open_files: stat_values[3].clone(),
            sub_values,
            sub_bars,
            updated,
            refresh,
            park_caption,
            park_caption_detail,
            delta,
            park_button,
            ledger_dots: ledger.dots,
            ledger_labels: ledger.labels,
            ledger_active: Cell::new(active_ledger),
            ledger_dark: Cell::new(theme::is_dark()),
            stack,
            layout,
            focus_chain,
        },
    )
}

/// Rebuilds a popup's titles only when the display list actually changed.
pub fn sync_popup_items(popup: &NSPopUpButton, labels: &[String], selected: usize) {
    let current: Vec<String> = (0..popup.numberOfItems())
        .map(|index| popup.itemTitleAtIndex(index).to_string())
        .collect();
    if current != labels {
        popup.removeAllItems();
        for label in labels {
            popup.addItemWithTitle(&NSString::from_str(label));
        }
    }
    let selected = selected.min(labels.len().saturating_sub(1));
    popup.selectItemAtIndex(selected as isize);
}

/// Applies the full live snapshot to the General pane.
pub fn update_general(
    pane: &GeneralPane,
    session: &SettingsSession,
    reduced: bool,
    motion: MotionPresentation,
    display_labels: &[String],
    selected_display: usize,
) {
    let cfg = session.model().config();
    sync_popup_items(&pane.display_popup, display_labels, selected_display);
    pane.auto_switch.set_state_value(cfg.auto_switch_display);
    let fullscreen_index = option_index(
        SettingId::FullscreenAutoHide,
        &SettingValue::FullscreenAutoHide(cfg.fullscreen_auto_hide),
    );
    pane.fullscreen.setSelectedSegment(fullscreen_index);
    pane.hover_slider.setDoubleValue(cfg.hover_delay_ms as f64);
    pane.hover_value
        .set_text(&format!("{} ms", cfg.hover_delay_ms));
    let dormant_index = option_index(
        SettingId::DeepDormantSecs,
        &SettingValue::Unsigned(cfg.deep_dormant_secs),
    );
    pane.dormant_popup.selectItemAtIndex(dormant_index);
    let motion_index = option_index(
        SettingId::MotionSpeed,
        &SettingValue::MotionSpeed(MotionSpeed::from(motion.tier)),
    );
    pane.motion_control.setSelectedSegment(motion_index);
    pane.motion_control.setEnabled(!reduced);
    pane.motion_value.set_text(&motion.speed_label);
    pane.motion_value.set_ink(if reduced {
        theme::Ink::Tertiary
    } else {
        theme::Ink::Primary
    });
    pane.preview.setEnabled(!reduced);
    pane.motion_caption.set_text(motion.caption);
    pane.capture.set_state_value(cfg.exclude_from_capture);
    pane.menubar.set_state_value(cfg.show_menu_bar_icon);
}

/// Applies the live Media & Calendar snapshot.
pub fn update_media(pane: &MediaPane, session: &SettingsSession) {
    let cfg = session.model().config();
    let helper = media_helper_presentation(session.model().media_helper());
    let calendar = calendar_presentation(session.model().calendar_auth());
    pane.media_switch
        .set_state_value(cfg.universal_media_remote);
    pane.compact_layout
        .setSelectedSegment(compact_layout_index(cfg.compact_pill_layout));
    views::set_chip(&pane.helper_chip, &helper.status_label, helper.tone);
    pane.calendar_switch.set_state_value(cfg.calendar_enabled);
    views::set_chip(&pane.auth_chip, calendar.status_label, calendar.tone);
    pane.calendar_cta
        .setTitle(&NSString::from_str(calendar.call_to_action_label));
    pane.calendar_cta.setHidden(matches!(
        calendar.call_to_action,
        glance_core::settings::CalendarCallToAction::Hidden
    ));
    pane.calendar_note.set_text(calendar.note);
}

/// Applies the live Memory snapshot. Every setter it calls is a no-op when the formatted value
/// did not change, so the 15 s heartbeat only touches labels that really moved.
pub fn update_memory(pane: &MemoryPane, session: &SettingsSession, narrow: bool) {
    let memory = memory_presentation(session);
    let over_budget = memory.health == BudgetHealth::OverBudget;
    pane.footprint.set_text(&memory.footprint_label);
    pane.footprint.set_ink(if memory.measuring {
        theme::Ink::Secondary
    } else {
        theme::Ink::Primary
    });
    pane.settled_note.set_text(memory.settled_note);
    pane.ceiling.set_text(if over_budget {
        glance_core::settings::OVER_BUDGET_LABEL
    } else {
        &memory.ceiling_label
    });
    pane.ceiling.set_ink(if over_budget {
        theme::Ink::Clay
    } else {
        theme::Ink::Tertiary
    });
    pane.peak.set_text(&memory.peak);
    pane.settled.set_text(&memory.settled);
    views::set_label_tooltip(&pane.peak_label, &memory.peak_tooltip);
    views::set_label_tooltip(&pane.peak, &memory.peak_tooltip);
    pane.cpu.set_text(&memory.cpu);
    pane.open_files.set_text(&memory.open_files);
    super::gate::trace_mark("memory_text_done");
    for (index, row) in memory.subsystems.iter().enumerate() {
        if let Some(value) = pane.sub_values.get(index) {
            value.set_text(&row.value);
        }
        if let Some(bar) = pane.sub_bars.get(index) {
            bar.set_fraction(f64::from(row.fraction_milli) / 1000.0);
        }
    }
    super::gate::trace_mark("memory_subsystems_done");
    pane.updated.set_text(memory.refresh_note);
    pane.bar.set_role(if over_budget { 6 } else { 0 });
    pane.bar.set_fraction(memory.ratio);
    views::set_chip(
        &pane.phase_chip,
        &memory.phase_label,
        if over_budget {
            StatusTone::Clay
        } else {
            StatusTone::Accent
        },
    );
    super::gate::trace_mark("memory_chip_done");
    let active = memory
        .ledger
        .iter()
        .position(|item| item.active)
        .unwrap_or(1);
    let dark = theme::is_dark();
    if pane.ledger_active.replace(active) != active || pane.ledger_dark.replace(dark) != dark {
        views::set_ledger_active(&pane.ledger_dots, &pane.ledger_labels, active);
    }
    pane.delta
        .set_text(&glance_core::settings::unaccounted_delta_text(
            memory.unaccounted_delta_kb,
            narrow,
        ));
    super::gate::trace_mark("memory_ledger_done");
    let _ = BUDGET_LEDGER_LABELS;
    let _ = V1MemoryCeilings::DEEP_DORMANT_MB;
    let _ = pane.refresh;
    let _ = pane.park_button;
    let _ = pane.park_caption;
    let _ = pane.park_caption_detail;
}
