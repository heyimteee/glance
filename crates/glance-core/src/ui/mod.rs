//! Pure, renderer-independent native UI kernel: views, Taffy layout, keyed reconciliation,
//! shape hit-testing, accessibility derivation and structural invariants.

pub mod a11y;
pub mod hit;
pub mod invariants;
pub mod layout;
pub mod live;
pub mod notch_view;
pub mod reconcile;
pub mod settings_completeness;
pub mod settings_diagnostics;
pub mod settings_view;
pub mod view;

pub use a11y::{A11yNode, A11yTree};
pub use invariants::{InvariantViolation, check_invariants};
pub use layout::{DefaultTestMeasurer, LaidOutNode, LayoutEngine, MeasureText, UiTree};
pub use live::{LiveBindingKey, LiveValue};
pub use notch_view::{
    NOTCH_LIVE_COMPACT_SYNTH, NOTCH_LIVE_COMPACT_TIME, NOTCH_LIVE_MEDIA_ELAPSED,
    NOTCH_LIVE_MEDIA_PROGRESS, NOTCH_LIVE_MEDIA_REMAINING, NotchViewInput, notch_action_to_event,
    notch_view,
};
pub use reconcile::{Patch, PatchList, Reconciler};
pub use settings_completeness::{
    check_settings_completeness, expected_control_keys, expected_row_keys, settings_tree_geometry,
};
pub use settings_diagnostics::{
    MAX_VIOLATION_CHARS, MAX_VIOLATION_FIELDS, SETTINGS_INVARIANTS_EVENT, SettingsCheckReason,
    SettingsDiagnostics,
};
pub use settings_view::{
    MEDIA_SYNTH_BINDING, MEDIA_SYNTH_KEY, MEDIA_TIME_BINDING, MEDIA_TIME_KEY,
    MEMORY_FOOTPRINT_BINDING, MEMORY_FOOTPRINT_KEY, MEMORY_GRAPHICS_BINDING, MEMORY_GRAPHICS_KEY,
    MEMORY_RSS_BINDING, MEMORY_RSS_KEY, all_settings_pages_registry_coverage, general_setting_ids,
    media_setting_ids, memory_setting_ids, page_setting_ids, settings_apply_action,
    settings_general_view, settings_media_calendar_view, settings_media_fixture_view,
    settings_memory_view, settings_window_view, settings_window_view_for_viewport,
};
pub use view::{
    A11yMeta, ActionId, ActionValue, Align, ControlKind, Dim, FlexDirection, Justify, LayoutStyle,
    NodeKey, Role, UiActionEvent, View, ViewKind, VisualStyle,
};
