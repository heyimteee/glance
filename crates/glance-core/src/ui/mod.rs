//! Pure, renderer-independent native UI kernel: views, Taffy layout, keyed reconciliation,
//! shape hit-testing, accessibility derivation and structural invariants.

pub mod a11y;
pub mod hit;
pub mod invariants;
pub mod layout;
pub mod live;
pub mod reconcile;
pub mod settings_view;
pub mod view;

pub use a11y::{A11yNode, A11yTree};
pub use invariants::{InvariantViolation, check_invariants};
pub use layout::{DefaultTestMeasurer, LaidOutNode, LayoutEngine, MeasureText, UiTree};
pub use live::{LiveBindingKey, LiveValue};
pub use reconcile::{Patch, PatchList, Reconciler};
pub use settings_view::{
    MEDIA_SYNTH_BINDING, MEDIA_SYNTH_KEY, MEDIA_TIME_BINDING, MEDIA_TIME_KEY, general_setting_ids,
    media_setting_ids, page_setting_ids, settings_general_view, settings_media_fixture_view,
};
pub use view::{
    A11yMeta, ActionId, Align, ControlKind, Dim, FlexDirection, Justify, LayoutStyle, NodeKey,
    Role, View, ViewKind, VisualStyle,
};
