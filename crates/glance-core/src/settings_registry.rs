//! Single declarative registry for every persisted [`crate::config::AppConfig`] preference.
//!
//! [`SETTING_REGISTRY`] is the source of truth for:
//! - the options and defaults used by [`crate::config::AppConfig::default`],
//! - the config schema version and every validation/clamp repair in
//!   [`crate::config::AppConfig::validate_in_place`] and the raw-document validation pass,
//! - change detection in [`crate::config::AppConfig::diff`],
//! - the metadata the Settings window renders (page, section, order, label, detail, control,
//!   range, default and UI identifier).
//!
//! Adding a persisted preference means adding its field to `AppConfig` and one row to
//! [`SETTING_REGISTRY`]; defaults, bounds, repairs, diffing and UI metadata are derived from
//! that row.

use std::fmt;

use crate::config::{CompactPillLayout, FullscreenAutoHide};
use crate::motion::{MOTION_SPEED_MAX, MOTION_SPEED_MIN, MotionSpeed, MotionSpeedTier};
use crate::platform::SettingsTab;
use crate::store::{RawDocument, StoreRepair};

/// Current persisted schema version for `config.toml`.
///
/// Legacy v1.3.x files without `schema_version` load cleanly and upgrade to this version on save.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// Minimum supported hover-to-expand delay in milliseconds.
pub const HOVER_DELAY_MS_MIN: u64 = 0;
/// Maximum supported hover-to-expand delay in milliseconds.
pub const HOVER_DELAY_MS_MAX: u64 = 600;
/// Stepped hover-to-expand increments (`50 ms`).
pub const HOVER_DELAY_STEP_MS: u64 = 50;

/// Minimum supported leave-to-collapse grace period in milliseconds.
pub const LEAVE_DELAY_MS_MIN: u64 = 0;
/// Maximum supported leave-to-collapse grace period in milliseconds.
pub const LEAVE_DELAY_MS_MAX: u64 = 2_000;

/// Minimum supported Deep Dormant quiet window in seconds.
pub const DEEP_DORMANT_SECS_MIN: u64 = 15;
/// Maximum supported Deep Dormant quiet window in seconds.
pub const DEEP_DORMANT_SECS_MAX: u64 = 300;
/// Preset Deep Dormant quiet-window stops exposed in Settings.
pub const DEEP_DORMANT_PRESETS_SECS: &[u64] =
    &[DEEP_DORMANT_SECS_MIN, 30, 60, 120, DEEP_DORMANT_SECS_MAX];

/// Stable typed identifier for one persisted preference or config metadata field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SettingId {
    SchemaVersion,
    HoverDelayMs,
    LeaveDelayMs,
    DeepDormantSecs,
    ShowMenuBarIcon,
    ExcludeFromCapture,
    PreferredDisplayUuid,
    AutoSwitchDisplay,
    FullscreenAutoHide,
    CalendarEnabled,
    UniversalMediaRemote,
    MotionSpeed,
    CompactPillLayout,
    /// Test-only id used to prove a setting is fully described by one registry row.
    #[cfg(test)]
    TestOnly,
}

impl SettingId {
    /// Every persisted config field, in schema/declaration order.
    pub const ALL: &'static [Self] = &[
        Self::SchemaVersion,
        Self::HoverDelayMs,
        Self::LeaveDelayMs,
        Self::DeepDormantSecs,
        Self::ShowMenuBarIcon,
        Self::ExcludeFromCapture,
        Self::PreferredDisplayUuid,
        Self::AutoSwitchDisplay,
        Self::FullscreenAutoHide,
        Self::CalendarEnabled,
        Self::UniversalMediaRemote,
        Self::MotionSpeed,
        Self::CompactPillLayout,
    ];

    /// The persisted TOML key for this setting.
    pub const fn key(self) -> &'static str {
        match self {
            Self::SchemaVersion => "schema_version",
            Self::HoverDelayMs => "hover_delay_ms",
            Self::LeaveDelayMs => "leave_delay_ms",
            Self::DeepDormantSecs => "deep_dormant_secs",
            Self::ShowMenuBarIcon => "show_menu_bar_icon",
            Self::ExcludeFromCapture => "exclude_from_capture",
            Self::PreferredDisplayUuid => "preferred_display_uuid",
            Self::AutoSwitchDisplay => "auto_switch_display",
            Self::FullscreenAutoHide => "fullscreen_auto_hide",
            Self::CalendarEnabled => "calendar_enabled",
            Self::UniversalMediaRemote => "universal_media_remote",
            Self::MotionSpeed => "motion_speed",
            Self::CompactPillLayout => "compact_pill_layout",
            #[cfg(test)]
            Self::TestOnly => "test_only",
        }
    }

    /// Parses a persisted TOML key back to its typed id.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|id| id.key() == key)
    }
}

/// Settings tab/page where a persisted preference is rendered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingPage {
    General,
    MediaAndCalendar,
    MemoryAndPerformance,
}

impl SettingPage {
    /// The sidebar tab that selects this page.
    pub const fn tab(self) -> SettingsTab {
        match self {
            Self::General => SettingsTab::General,
            Self::MediaAndCalendar => SettingsTab::MediaAndCalendar,
            Self::MemoryAndPerformance => SettingsTab::MemoryAndPerformance,
        }
    }
}

/// Strongly typed value of one setting.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SettingValue {
    SchemaVersion(u32),
    Unsigned(u64),
    Bool(bool),
    OptionalText(Option<String>),
    FullscreenAutoHide(FullscreenAutoHide),
    MotionSpeed(MotionSpeed),
    CompactPillLayout(CompactPillLayout),
}

impl fmt::Display for SettingValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SchemaVersion(value) => write!(f, "{value}"),
            Self::Unsigned(value) => write!(f, "{value}"),
            Self::Bool(value) => write!(f, "{value}"),
            Self::OptionalText(None) => f.write_str("none"),
            // Repairs never log personal text; a non-empty optional value is only "some".
            Self::OptionalText(Some(_)) => f.write_str("some"),
            Self::FullscreenAutoHide(value) => f.write_str(match value {
                FullscreenAutoHide::Never => "never",
                FullscreenAutoHide::NowPlayingOnly => "now_playing_only",
                FullscreenAutoHide::AnyApp => "any_app",
            }),
            Self::MotionSpeed(value) => write!(f, "{}", value.get()),
            Self::CompactPillLayout(value) => f.write_str(match value {
                CompactPillLayout::Full => "full",
                CompactPillLayout::Minimal => "minimal",
                CompactPillLayout::None => "none",
            }),
        }
    }
}

/// Inclusive clamp bounds for a setting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SettingRange {
    Unbounded,
    Unsigned { min: u64, max: u64 },
    Float { min: f32, max: f32 },
}

/// Validation/repair rule applied at the persistence boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingRule {
    /// No repair.
    None,
    /// Reset zero or future schema versions to [`CONFIG_SCHEMA_VERSION`].
    SchemaVersion,
    /// Clamp into the descriptor's [`SettingRange`].
    Clamp,
    /// Normalise a whitespace-only optional text value to `None`.
    TrimEmptyToNone,
}

/// One labeled option of a segmented control, bound to its typed value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingVariant {
    pub label: &'static str,
    pub value: SettingValue,
}

/// UI control kind rendered for a setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingControl {
    /// Persisted metadata only; not rendered as a Settings row.
    Internal,
    Toggle,
    /// A bounded numeric value adjusted in increments of `step`.
    Slider {
        step: u64,
    },
    /// Discrete numeric stops and their labels, in order.
    Presets {
        presets: &'static [u64],
        labels: &'static [&'static str],
    },
    /// A segmented control over labeled typed variants, in order.
    Segmented(&'static [SettingVariant]),
    /// The connected-display picker.
    DisplayPicker,
}

impl SettingControl {
    /// Whether this control is persisted metadata rather than a rendered row.
    pub const fn is_internal(self) -> bool {
        matches!(self, Self::Internal)
    }
}

/// One row of [`SETTING_REGISTRY`].
///
/// The row is the single source for the default, bounds, repair rule, diff and UI metadata of
/// one persisted preference.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingDescriptor {
    pub id: SettingId,
    pub default: SettingValue,
    pub range: SettingRange,
    pub rule: SettingRule,
    pub page: Option<SettingPage>,
    pub section: &'static str,
    pub order: u16,
    pub label: &'static str,
    pub detail: &'static str,
    pub ui_id: &'static str,
    pub control: SettingControl,
}

impl SettingDescriptor {
    /// The persisted TOML key for this row.
    pub const fn key(&self) -> &'static str {
        self.id.key()
    }

    /// Inclusive clamp bounds when this row is a bounded unsigned integer.
    pub const fn unsigned_bounds(&self) -> Option<(u64, u64)> {
        match self.range {
            SettingRange::Unsigned { min, max } => Some((min, max)),
            SettingRange::Unbounded | SettingRange::Float { .. } => None,
        }
    }

    /// Slider increment for a slider control.
    pub const fn slider_step(&self) -> Option<u64> {
        match self.control {
            SettingControl::Slider { step } => Some(step),
            _ => None,
        }
    }

    /// Preset stops for a preset control.
    pub const fn presets(&self) -> Option<&'static [u64]> {
        match self.control {
            SettingControl::Presets { presets, .. } => Some(presets),
            _ => None,
        }
    }

    /// Ordered display labels for the options of a segmented or preset control.
    pub fn option_labels(&self) -> Option<Vec<&'static str>> {
        match self.control {
            SettingControl::Segmented(variants) => {
                Some(variants.iter().map(|variant| variant.label).collect())
            }
            SettingControl::Presets { labels, .. } => Some(labels.to_vec()),
            _ => None,
        }
    }

    /// The typed value bound to `index` of a segmented control.
    pub fn variant_value(&self, index: usize) -> Option<&'static SettingValue> {
        match self.control {
            SettingControl::Segmented(variants) => {
                variants.get(index).map(|variant| &variant.value)
            }
            _ => None,
        }
    }

    /// The numeric value bound to `index` of a preset control.
    pub fn preset_value(&self, index: usize) -> Option<u64> {
        match self.control {
            SettingControl::Presets { presets, .. } => presets.get(index).copied(),
            _ => None,
        }
    }

    /// Index of `value` among a segmented or preset control's options.
    pub fn index_of(&self, value: &SettingValue) -> Option<usize> {
        match self.control {
            SettingControl::Segmented(variants) => {
                variants.iter().position(|variant| &variant.value == value)
            }
            SettingControl::Presets { presets, .. } => match value {
                SettingValue::Unsigned(value) => presets.iter().position(|preset| preset == value),
                _ => None,
            },
            _ => None,
        }
    }

    /// Applies this row's validation/repair rule, returning the repaired value and the repair
    /// record when anything changed.
    pub fn validate_value(&self, value: SettingValue) -> (SettingValue, Option<StoreRepair>) {
        match self.rule {
            SettingRule::None => (value, None),
            SettingRule::SchemaVersion => {
                let SettingValue::SchemaVersion(current) = value else {
                    return (value, None);
                };
                if current == 0 || current > CONFIG_SCHEMA_VERSION {
                    let repair = StoreRepair::new(self.key(), current, CONFIG_SCHEMA_VERSION);
                    (
                        SettingValue::SchemaVersion(CONFIG_SCHEMA_VERSION),
                        Some(repair),
                    )
                } else {
                    (SettingValue::SchemaVersion(current), None)
                }
            }
            SettingRule::Clamp => match (value, self.range) {
                (SettingValue::Unsigned(current), SettingRange::Unsigned { min, max }) => {
                    let clamped = current.clamp(min, max);
                    if clamped == current {
                        (SettingValue::Unsigned(current), None)
                    } else {
                        let repair = StoreRepair::new(self.key(), current, clamped);
                        (SettingValue::Unsigned(clamped), Some(repair))
                    }
                }
                (SettingValue::MotionSpeed(current), SettingRange::Float { min, max }) => {
                    let clamped = MotionSpeed::new(current.get().clamp(min, max));
                    if clamped == current {
                        (SettingValue::MotionSpeed(current), None)
                    } else {
                        let repair = StoreRepair::new(self.key(), current.get(), clamped.get());
                        (SettingValue::MotionSpeed(clamped), Some(repair))
                    }
                }
                (value, _) => (value, None),
            },
            SettingRule::TrimEmptyToNone => match value {
                SettingValue::OptionalText(Some(ref text)) if text.trim().is_empty() => {
                    let repair = StoreRepair::new(self.key(), "empty", "none");
                    (SettingValue::OptionalText(None), Some(repair))
                }
                other => (other, None),
            },
        }
    }

    /// Applies validation without reporting the repair.
    pub fn coerce(&self, value: SettingValue) -> SettingValue {
        self.validate_value(value).0
    }

    /// Raw-document validation for a numeric float preference.
    ///
    /// Typed deserialization clamps the stored value; this reports the original raw token so a
    /// repair is logged for an out-of-range or non-finite TOML value too.
    pub fn validate_raw(&self, raw: &RawDocument, validated: &SettingValue) -> Option<StoreRepair> {
        if !matches!(self.rule, SettingRule::Clamp) {
            return None;
        }
        let SettingRange::Float { min, max } = self.range else {
            return None;
        };
        let raw_value = raw.get_f64(self.key())?;
        let min = f64::from(min);
        let max = f64::from(max);
        if raw_value.is_finite() && raw_value >= min && raw_value <= max {
            return None;
        }
        let from = if raw_value.is_finite() {
            format!("{raw_value}")
        } else {
            String::from("non_finite")
        };
        Some(StoreRepair::new(self.key(), from, validated.to_string()))
    }

    /// Compares two values for this setting, returning a diff only when they differ.
    pub fn diff(&self, old: &SettingValue, new: &SettingValue) -> Option<SettingDiff> {
        if old == new {
            None
        } else {
            Some(SettingDiff {
                id: self.id,
                old: old.clone(),
                new: new.clone(),
            })
        }
    }

    /// The UI metadata view derived from this row; `None` for internal/non-rendered settings.
    pub fn ui_metadata(&self) -> Option<SettingUiMetadata<'_>> {
        let page = self.page?;
        if self.control.is_internal() {
            return None;
        }
        Some(SettingUiMetadata {
            id: self.id,
            key: self.key(),
            ui_id: self.ui_id,
            page,
            section: self.section,
            order: self.order,
            label: self.label,
            detail: self.detail,
            control: self.control,
            range: self.range,
            default: &self.default,
        })
    }
}

/// One changed setting reported by [`AppConfig::diff`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SettingDiff {
    pub id: SettingId,
    pub old: SettingValue,
    pub new: SettingValue,
}

impl SettingDiff {
    /// The persisted TOML key for this changed setting.
    pub const fn key(&self) -> &'static str {
        self.id.key()
    }

    /// The registry row describing this changed setting.
    pub fn descriptor(&self) -> &'static SettingDescriptor {
        descriptor(self.id)
    }
}

/// UI-facing metadata for one rendered Settings row, derived from its registry descriptor.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingUiMetadata<'a> {
    pub id: SettingId,
    pub key: &'static str,
    pub ui_id: &'static str,
    pub page: SettingPage,
    pub section: &'static str,
    pub order: u16,
    pub label: &'static str,
    pub detail: &'static str,
    pub control: SettingControl,
    pub range: SettingRange,
    pub default: &'a SettingValue,
}

const FULLSCREEN_VARIANTS: &[SettingVariant] = &[
    SettingVariant {
        label: "Never",
        value: SettingValue::FullscreenAutoHide(FullscreenAutoHide::Never),
    },
    SettingVariant {
        label: "Now Playing",
        value: SettingValue::FullscreenAutoHide(FullscreenAutoHide::NowPlayingOnly),
    },
    SettingVariant {
        label: "Any App",
        value: SettingValue::FullscreenAutoHide(FullscreenAutoHide::AnyApp),
    },
];

const MOTION_SPEED_VARIANTS: &[SettingVariant] = &[
    SettingVariant {
        label: MotionSpeedTier::Calm.label(),
        value: SettingValue::MotionSpeed(MotionSpeed::new(MotionSpeedTier::Calm.speed())),
    },
    SettingVariant {
        label: MotionSpeedTier::Balanced.label(),
        value: SettingValue::MotionSpeed(MotionSpeed::new(MotionSpeedTier::Balanced.speed())),
    },
    SettingVariant {
        label: MotionSpeedTier::Snappy.label(),
        value: SettingValue::MotionSpeed(MotionSpeed::new(MotionSpeedTier::Snappy.speed())),
    },
];

const COMPACT_PILL_VARIANTS: &[SettingVariant] = &[
    SettingVariant {
        label: "Full",
        value: SettingValue::CompactPillLayout(CompactPillLayout::Full),
    },
    SettingVariant {
        label: "Minimal",
        value: SettingValue::CompactPillLayout(CompactPillLayout::Minimal),
    },
    SettingVariant {
        label: "None",
        value: SettingValue::CompactPillLayout(CompactPillLayout::None),
    },
];

const DEEP_DORMANT_LABELS: &[&str] = &[
    "15 Seconds",
    "30 Seconds",
    "1 Minute",
    "2 Minutes",
    "5 Minutes",
];

/// The one declarative table of every persisted [`AppConfig`] preference plus the persisted
/// schema-version row.
pub const SETTING_REGISTRY: &[SettingDescriptor] = &[
    SettingDescriptor {
        id: SettingId::SchemaVersion,
        default: SettingValue::SchemaVersion(CONFIG_SCHEMA_VERSION),
        range: SettingRange::Unbounded,
        rule: SettingRule::SchemaVersion,
        page: None,
        section: "Metadata",
        order: 0,
        label: "Config Schema",
        detail: "Persisted configuration schema version",
        ui_id: "schema-version",
        control: SettingControl::Internal,
    },
    SettingDescriptor {
        id: SettingId::PreferredDisplayUuid,
        default: SettingValue::OptionalText(None),
        range: SettingRange::Unbounded,
        rule: SettingRule::TrimEmptyToNone,
        page: Some(SettingPage::General),
        section: "Display & Visibility",
        order: 10,
        label: "Preferred Display",
        detail: "Where Glance appears",
        ui_id: "display",
        control: SettingControl::DisplayPicker,
    },
    SettingDescriptor {
        id: SettingId::AutoSwitchDisplay,
        default: SettingValue::Bool(true),
        range: SettingRange::Unbounded,
        rule: SettingRule::None,
        page: Some(SettingPage::General),
        section: "Display & Visibility",
        order: 20,
        label: "Auto-Switch Display",
        detail: "Follow the active display on disconnect",
        ui_id: "auto-switch",
        control: SettingControl::Toggle,
    },
    SettingDescriptor {
        id: SettingId::FullscreenAutoHide,
        default: SettingValue::FullscreenAutoHide(FullscreenAutoHide::AnyApp),
        range: SettingRange::Unbounded,
        rule: SettingRule::None,
        page: Some(SettingPage::General),
        section: "Display & Visibility",
        order: 30,
        label: "Full-Screen Auto-Hide",
        detail: "Hide in full-screen apps",
        ui_id: "fullscreen",
        control: SettingControl::Segmented(FULLSCREEN_VARIANTS),
    },
    SettingDescriptor {
        id: SettingId::HoverDelayMs,
        default: SettingValue::Unsigned(100),
        range: SettingRange::Unsigned {
            min: HOVER_DELAY_MS_MIN,
            max: HOVER_DELAY_MS_MAX,
        },
        rule: SettingRule::Clamp,
        page: Some(SettingPage::General),
        section: "Timing & Dormancy",
        order: 40,
        label: "Hover Reveal Delay",
        detail: "Delay before reveal",
        ui_id: "hover-slider",
        control: SettingControl::Slider {
            step: HOVER_DELAY_STEP_MS,
        },
    },
    SettingDescriptor {
        id: SettingId::LeaveDelayMs,
        default: SettingValue::Unsigned(300),
        range: SettingRange::Unsigned {
            min: LEAVE_DELAY_MS_MIN,
            max: LEAVE_DELAY_MS_MAX,
        },
        rule: SettingRule::Clamp,
        page: Some(SettingPage::General),
        section: "Timing & Dormancy",
        order: 50,
        label: "Leave Grace Period",
        detail: "Delay before collapsing after pointer leaves",
        ui_id: "leave-delay",
        control: SettingControl::Slider {
            step: HOVER_DELAY_STEP_MS,
        },
    },
    SettingDescriptor {
        id: SettingId::DeepDormantSecs,
        default: SettingValue::Unsigned(60),
        range: SettingRange::Unsigned {
            min: DEEP_DORMANT_SECS_MIN,
            max: DEEP_DORMANT_SECS_MAX,
        },
        rule: SettingRule::Clamp,
        page: Some(SettingPage::General),
        section: "Timing & Dormancy",
        order: 60,
        label: "Deep Dormant Timeout",
        detail: "Free graphics memory when idle",
        ui_id: "dormant-timeout",
        control: SettingControl::Presets {
            presets: DEEP_DORMANT_PRESETS_SECS,
            labels: DEEP_DORMANT_LABELS,
        },
    },
    SettingDescriptor {
        id: SettingId::MotionSpeed,
        default: SettingValue::MotionSpeed(MotionSpeed::DEFAULT),
        range: SettingRange::Float {
            min: MOTION_SPEED_MIN,
            max: MOTION_SPEED_MAX,
        },
        rule: SettingRule::Clamp,
        page: Some(SettingPage::General),
        section: "Timing & Dormancy",
        order: 70,
        label: "Animation Speed",
        detail: "Overlay animation speed",
        ui_id: "motion-speed",
        control: SettingControl::Segmented(MOTION_SPEED_VARIANTS),
    },
    SettingDescriptor {
        id: SettingId::ExcludeFromCapture,
        default: SettingValue::Bool(false),
        range: SettingRange::Unbounded,
        rule: SettingRule::None,
        page: Some(SettingPage::General),
        section: "Privacy & System",
        order: 80,
        label: "Exclude from Screen Capture",
        detail: "Omit Glance from screenshots and recordings",
        ui_id: "exclude-capture",
        control: SettingControl::Toggle,
    },
    SettingDescriptor {
        id: SettingId::ShowMenuBarIcon,
        default: SettingValue::Bool(true),
        range: SettingRange::Unbounded,
        rule: SettingRule::None,
        page: Some(SettingPage::General),
        section: "Privacy & System",
        order: 90,
        label: "Show Menu Bar Icon",
        detail: "Keep the template icon in the menu bar",
        ui_id: "menu-bar-icon",
        control: SettingControl::Toggle,
    },
    SettingDescriptor {
        id: SettingId::UniversalMediaRemote,
        default: SettingValue::Bool(true),
        range: SettingRange::Unbounded,
        rule: SettingRule::None,
        page: Some(SettingPage::MediaAndCalendar),
        section: "Media Sources",
        order: 10,
        label: "Browser & System Media",
        detail: "Show Now Playing from browsers and other players",
        ui_id: "media-remote",
        control: SettingControl::Toggle,
    },
    SettingDescriptor {
        id: SettingId::CompactPillLayout,
        default: SettingValue::CompactPillLayout(CompactPillLayout::Full),
        range: SettingRange::Unbounded,
        rule: SettingRule::None,
        page: Some(SettingPage::MediaAndCalendar),
        section: "Media Sources",
        order: 20,
        label: "Compact Pill",
        detail: "Layout shown while audio plays",
        ui_id: "compact-pill-layout",
        control: SettingControl::Segmented(COMPACT_PILL_VARIANTS),
    },
    SettingDescriptor {
        id: SettingId::CalendarEnabled,
        default: SettingValue::Bool(false),
        range: SettingRange::Unbounded,
        rule: SettingRule::None,
        page: Some(SettingPage::MediaAndCalendar),
        section: "Calendar & Reminders",
        order: 30,
        label: "Today’s Schedule & Reminders",
        detail: "Show events in the notch",
        ui_id: "calendar-enabled",
        control: SettingControl::Toggle,
    },
];

/// Looks up the registry descriptor for `id`.
pub fn try_descriptor(id: SettingId) -> Option<&'static SettingDescriptor> {
    SETTING_REGISTRY
        .iter()
        .find(|descriptor| descriptor.id == id)
}

/// Looks up the registry descriptor for `id`, panicking only if the registry is incomplete.
pub fn descriptor(id: SettingId) -> &'static SettingDescriptor {
    match try_descriptor(id) {
        Some(descriptor) => descriptor,
        None => panic!("setting registry is missing {}", id.key()),
    }
}

/// Builds the ordered UI metadata view for `page` from any registry slice.
pub fn ui_metadata_for_page<'a>(
    registry: &'a [SettingDescriptor],
    page: SettingPage,
) -> Vec<SettingUiMetadata<'a>> {
    let mut rows: Vec<SettingUiMetadata<'a>> = registry
        .iter()
        .filter_map(SettingDescriptor::ui_metadata)
        .filter(|row| row.page == page)
        .collect();
    rows.sort_by_key(|row| row.order);
    rows
}

/// The ordered UI metadata rows for one Settings page.
pub fn page_settings(page: SettingPage) -> Vec<SettingUiMetadata<'static>> {
    ui_metadata_for_page(SETTING_REGISTRY, page)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_SETTING_REGISTRY: &[SettingDescriptor] = &[SettingDescriptor {
        id: SettingId::TestOnly,
        default: SettingValue::Unsigned(25),
        range: SettingRange::Unsigned { min: 10, max: 40 },
        rule: SettingRule::Clamp,
        page: Some(SettingPage::General),
        section: "Test",
        order: 999,
        label: "Test Setting",
        detail: "A test-only setting described by one registry row",
        ui_id: "test-only",
        control: SettingControl::Slider { step: 5 },
    }];

    #[test]
    fn adding_a_setting_is_one_registry_entry() {
        let descriptor = &TEST_SETTING_REGISTRY[0];

        // Identity and default come from the row.
        assert_eq!(descriptor.key(), "test_only");
        assert_eq!(descriptor.default, SettingValue::Unsigned(25));

        // Validation/clamps come from the row's range and rule.
        let (clamped_high, repair_high) = descriptor.validate_value(SettingValue::Unsigned(41));
        assert_eq!(clamped_high, SettingValue::Unsigned(40));
        assert_eq!(
            repair_high,
            Some(StoreRepair::new("test_only", 41u64, 40u64))
        );
        let (clamped_low, repair_low) = descriptor.validate_value(SettingValue::Unsigned(9));
        assert_eq!(clamped_low, SettingValue::Unsigned(10));
        assert_eq!(repair_low, Some(StoreRepair::new("test_only", 9u64, 10u64)));
        let (in_range, no_repair) = descriptor.validate_value(SettingValue::Unsigned(25));
        assert_eq!(in_range, SettingValue::Unsigned(25));
        assert_eq!(no_repair, None);

        // Diffing comes from the row's id.
        let diff = descriptor
            .diff(&SettingValue::Unsigned(10), &SettingValue::Unsigned(20))
            .expect("changed value diffs");
        assert_eq!(diff.id, SettingId::TestOnly);
        assert_eq!(diff.key(), "test_only");
        assert_eq!(diff.old, SettingValue::Unsigned(10));
        assert_eq!(diff.new, SettingValue::Unsigned(20));
        assert!(
            descriptor
                .diff(&SettingValue::Unsigned(10), &SettingValue::Unsigned(10))
                .is_none()
        );

        // The UI metadata view is derived from the same row, with no extra table.
        let page = ui_metadata_for_page(TEST_SETTING_REGISTRY, SettingPage::General);
        assert_eq!(page.len(), 1);
        let row = &page[0];
        assert_eq!(row.key, "test_only");
        assert_eq!(row.page, SettingPage::General);
        assert_eq!(row.section, "Test");
        assert_eq!(row.order, 999);
        assert_eq!(row.label, "Test Setting");
        assert_eq!(
            row.detail,
            "A test-only setting described by one registry row"
        );
        assert_eq!(row.ui_id, "test-only");
        assert_eq!(row.control, SettingControl::Slider { step: 5 });
        assert_eq!(row.range, SettingRange::Unsigned { min: 10, max: 40 });
        assert_eq!(row.default, &SettingValue::Unsigned(25));
        assert!(
            ui_metadata_for_page(TEST_SETTING_REGISTRY, SettingPage::MediaAndCalendar).is_empty()
        );
    }
}
