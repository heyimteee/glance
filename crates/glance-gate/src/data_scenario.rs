//! Declarative scenarios as data on the harness protocol (#167 Settings, #168 Notch).
//!
//! A [`ScenarioSpec`] is the typed form of the JSON files under
//! `tools/vsession/scenarios/settings/` and `tools/vsession/scenarios/notch/`. The Rust schema here and the Swift
//! interpreter in `tools/vsession/scenario/Sources/DataScenario.swift` decode the
//! identical files: every field is named explicitly (`kind` discriminators are
//! kebab-case, `deny_unknown_fields` rejects anything else), and a Rust test
//! asserts the Swift source names every kind.
//!
//! The validator is deliberately strict and never weakens a check to make a
//! scenario pass:
//!
//! - a user-path Settings scenario must not use the QA open path
//!   (`settings_qa == true` is only a launch contract's shape, see below);
//! - `activation_debug: "immediate"` is only valid together with a launch
//!   contract (name `activation` or `compact-time`, `settings_qa == true`;
//!   `scroll` is the third contract shape: `settings_qa == true` with no
//!   activation debug, mirroring Swift's QA-session scroll scenario),
//!   mirroring `main.swift`'s `--no-settings-qa cannot be combined with
//!   --activation-debug` guard;
//! - there are no arbitrary sleeps: the only timed step is `TimedWait`, which
//!   requires `tests_time_itself == true` and a non-empty reason naming why time
//!   itself is under test;
//! - every timeout is in `(0, 30_000]` ms, check ids are non-empty and unique,
//!   and every declared `required_paths` entry is a known harness path actually
//!   exercised by the steps;
//! - the optional launch contract (`app_args`/`env`, only `compact-time`
//!   declares one) must survive `startSession`'s own env filter: non-empty
//!   argv entries, and only non-reserved `GLANCE_*` keys with non-empty
//!   values — anything the launch would drop is rejected here instead.
//!
//! [`execute_mock`] is a pure, deterministic protocol executor over a simulated
//! healthy state machine. It exists so Linux can prove the data files and their
//! canary faults without a Mac: each [`MockFault`] fails on exactly the named
//! check(s) for the behaviour it breaks (the 914edea non-key open, the Pre076
//! swallowed toggle click, the REG-195 close activation request, a Canary027
//! sidebar hover that never arrives, a scroll that is swallowed, and a resize
//! that is not persisted). It is not a product model and must never be read as
//! evidence that the real app passes; only the Swift runner on a Mac can show that.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

/// The largest permitted step timeout, in milliseconds. Waits poll a predicate;
/// nothing in a data scenario may sleep longer than this in one step.
pub const MAX_TIMEOUT_MS: u32 = 30_000;

/// Harness paths a scenario may declare in `required_paths`. These are the raw
/// values of `ScenarioPath` in `Scenarios.swift`.
const KNOWN_PATHS: [&str; 9] = [
    "notch-hover",
    "status-item-press",
    "routed-menu-item-click",
    "routed-settings-click",
    "keyboard",
    "notch-gear-click",
    "activation-request",
    "settings-scroll",
    "shelf-paste-hotkey",
];

/// Key-flag names the JSON may use. The Swift interpreter maps them to
/// `CGEventFlags`; anything else is rejected here and must fail loudly there.
const KNOWN_KEY_FLAGS: [&str; 4] = ["command", "shift", "alternate", "control"];

/// One declarative Settings scenario, decoded from a JSON data file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioSpec {
    /// Short scenario name (`open`, `menu`, ...; `activation` is special, see
    /// the module docs).
    pub name: String,
    /// One-line statement of the behaviour under test.
    pub description: String,
    /// Whether the QA settings-open path is requested. Must be `false` for every
    /// user-path Settings scenario.
    pub settings_qa: bool,
    /// `Some("immediate")` only for the activation contract scenario.
    pub activation_debug: Option<String>,
    /// `true` only when a `TimedWait` step tests time itself.
    pub tests_time_itself: bool,
    /// Harness paths (`ScenarioPath` raw values) the steps must actually exercise.
    pub required_paths: Vec<String>,
    /// Ordered actions, predicate waits and assertions.
    pub steps: Vec<Step>,
    /// App launch arguments passed to the test app verbatim at session
    /// start (`startSession`'s `appArgs`). Empty for every scenario that
    /// does not launch the app under a harness mode; only
    /// `compact-time` declares one (`--glance-harness=compact-time`, the
    /// gate `crates/glance-app` checks before spawning its probe).
    #[serde(default)]
    pub app_args: Vec<String>,
    /// Extra launch environment for the test app, applied at session start
    /// through the same filter `startSession` enforces on the Swift side
    /// (only `GLANCE_*` / `RUNE_OVERLAY_TRACE_INPUT`, never a
    /// harness-owned safety key; see [`validate_spec`]). The token
    /// `{tmp}` in a value expands to a fresh per-run temp directory the
    /// runner creates (and, for a declared media-adapter dir, populates
    /// with the synthetic stub) before launch.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Session `config.toml` entries for the isolated test data root,
    /// written verbatim by `startSession` as `key = value` lines before
    /// launch (string values carry their TOML quotes). Only
    /// `compact-time` declares one (`fullscreen_auto_hide = "never"`:
    /// with a fullscreen app on the active display the product
    /// correctly suppresses the automatic compact pill, which would
    /// make the probe's compact captures impossible for environment
    /// reasons unrelated to the time row under test).
    #[serde(default)]
    pub config: BTreeMap<String, String>,
}

/// One step of a data scenario. Serialized with a `kind` discriminator; the
/// Swift interpreter switches on the same strings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Step {
    /// Resign the test app so the next open is a user open.
    Resign,
    /// Activate the test app (hidden-route setup); exercises `activation-request`.
    Activate,
    /// Move to the notch once; a following wait judges expansion.
    HoverNotch,
    /// Park the virtual pointer away from the notch (`900,600`, the move every
    /// shipped scenario uses to reset the notch); this collapses it and, via
    /// pointer-leave, releases the shelf hotkey.
    ParkPointer,
    /// Move the virtual pointer to an explicit edge point (`x`, `y` in points);
    /// a following wait judges expansion.
    HoverEdge {
        /// Edge x coordinate in points.
        x: u32,
        /// Edge y coordinate in points.
        y: u32,
    },
    /// Stage `text` on the private pasteboard (never the user's).
    PrivatePaste {
        /// Text to stage privately; must be non-empty.
        text: String,
    },
    /// Post the shelf paste hotkey (Cmd+V); exercises `shelf-paste-hotkey`.
    HotkeyPaste,
    /// Capture the settled notch under `capture-data/<scenario>/<label>`; a
    /// following `NotchCaptureHasContent` assert judges the capture.
    CaptureNotch {
        /// Single path component naming the capture; no `/`, `\`, whitespace,
        /// `.` or `..`.
        label: String,
    },
    /// Record a check that the shelf hotkey is (in)active as `expected`.
    CheckHotkeyActive {
        /// Whether the hotkey must be active.
        expected: bool,
        /// Unique id of the recorded check.
        check_id: String,
    },
    /// Click the expanded notch's gear.
    ClickGear,
    /// Press the status item and click its Settings item (the real menu path).
    OpenStatusMenu,
    /// Routed click on the auto-switch toggle.
    ClickToggle,
    /// Routed click on a sidebar row (`row` is the zero-based row index).
    ClickSidebarRow {
        /// Zero-based sidebar row.
        row: u32,
    },
    /// Routed click on harmless Settings page chrome to hand over key focus.
    ClickSettingsBody,
    /// Move the virtual pointer over a sidebar row.
    HoverSidebarRow,
    /// Post a virtual key. `flags` entries are validated against
    /// [`KNOWN_KEY_FLAGS`]: `command`, `shift`, `alternate`, `control`.
    Key {
        /// Virtual key code (53 = Esc, 48 = Tab), at most `u16::MAX`.
        code: u32,
        /// Modifier flag names.
        flags: Vec<String>,
    },
    /// Routed wheel scroll over the Settings page shell. `dy` must be non-zero.
    ScrollSettings {
        /// Wheel delta; negative scrolls the page down.
        dy: i32,
    },
    /// Resize the live Settings window via the dylib's native resize path.
    ResizeSettings {
        /// New width in points, greater than zero.
        width: u32,
        /// New height in points, greater than zero.
        height: u32,
    },
    /// Close Settings the way a user does (Esc); records the activation baseline
    /// that `NoActivationRequests` is judged against.
    CloseSettings,
    /// Capture the Settings window.
    CaptureSettings,
    /// Assert the hidden windows are unroutable, under `check_id`.
    CheckUnroutable {
        /// Unique id of the recorded check.
        check_id: String,
    },
    /// Assert every own window sits below wallpaper, under `check_id`.
    CheckBelowWallpaper {
        /// Unique id of the recorded check.
        check_id: String,
    },
    /// Poll `predicate` until it holds or `timeout_ms` elapses; record `check_id`.
    WaitFor {
        /// The predicate to poll.
        predicate: Predicate,
        /// Poll timeout in `(0, 30_000]`.
        timeout_ms: u32,
        /// Unique id of the recorded check.
        check_id: String,
    },
    /// The only permitted fixed sleep. Requires `tests_time_itself` on the spec
    /// and a non-empty `reason` explaining why time itself is under test.
    TimedWait {
        /// Sleep length in `(0, 30_000]`.
        ms: u32,
        /// Why time itself is being tested.
        reason: String,
    },
    /// Evaluate `predicate` once and record `check_id`.
    Assert {
        /// Unique id of the recorded check.
        check_id: String,
        /// The predicate to evaluate.
        predicate: Predicate,
    },
}

/// A predicate over harness/app state, shared by `WaitFor` and `Assert`.
/// Serialized with a `kind` discriminator identical in Rust and Swift.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Predicate {
    /// The test app is inactive (another app owns the front).
    AppInactive,
    /// The test app is active.
    AppActive,
    /// The notch panel is expanded.
    NotchExpanded,
    /// The notch panel is collapsed.
    NotchCollapsed,
    /// The expanded Rune regions have been published.
    ExpandedRegionsReady,
    /// Settings is open; with `require_key`, it must also be key.
    SettingsOpen {
        /// Whether key ownership is required.
        require_key: bool,
    },
    /// Settings is not open.
    SettingsClosed,
    /// Settings is open but not key.
    SettingsNonKey,
    /// Settings is open and key.
    SettingsKey,
    /// The toggle value changed since the click that preceded the check.
    ToggleChanged,
    /// The sidebar hover state changed since the hover that preceded the check.
    SidebarHoverChanged,
    /// The first responder is the named AppKit class.
    FirstResponderIs {
        /// Expected first-responder class name (JSON field `class`).
        #[serde(rename = "class")]
        class_name: String,
    },
    /// The first responder moved since the key that preceded the check.
    FirstResponderMoved,
    /// The page scroll offset moved since the scroll that preceded the check.
    PageScrollMoved,
    /// The page scroll offset is unchanged since the scroll that preceded the check.
    PageScrollUnchanged,
    /// The page scroll offset is at the top.
    PageAtTop,
    /// The live Settings size matches within `tolerance` points.
    SettingsSizeMatches {
        /// Expected width in points.
        width: u32,
        /// Expected height in points.
        height: u32,
        /// Per-dimension tolerance in points.
        tolerance: u32,
    },
    /// No activation was requested since the close that preceded the check.
    NoActivationRequests,
    /// The preceding capture has real content (not a blank opaque fill).
    CaptureHasContent,
    /// No hidden own window is routable from the WindowServer.
    Unroutable,
    /// Every own window sits below wallpaper.
    BelowWallpaper,
    /// A keystroke posted while inactive was dropped (`no_key_window`).
    InactiveKeystrokeDropped,
    /// The first sidebar click changed the page before any key handover.
    FirstClickPageBeforeKey,
    /// The shelf paste hotkey is registered (active) while the notch is expanded.
    HotkeyRegistered,
    /// The shelf paste hotkey has been released (inactive).
    HotkeyReleased,
    /// The shelf holds an item with exactly this text.
    ShelfTextStaged {
        /// Expected staged text; must be non-empty.
        text: String,
    },
    /// The preceding `CaptureNotch` has real content (an ok settled capture of
    /// at least 1000 pt wide, the hidden-flow notch-capture rule).
    NotchCaptureHasContent,
    /// The compact pill's time row is present (the app-side compact-time probe
    /// reported `ok=true`).
    CompactTimeRowPresent,
    /// The hidden-mode occlusion override is applied (`occlusion_override`
    /// with `enabled=true` in the harness event log).
    OcclusionOverrideApplied,
}

// Deserialization is hand-written over a flat field bag. Serde's
// `deny_unknown_fields` on an internally tagged enum still ignores unknown
// fields on unit variants (a `{"kind":"hover-notch","sleep_ms":1}` sleep in
// disguise decoded fine), so the bag itself carries `deny_unknown_fields` and
// each kind rejects fields that do not belong to it. The Swift interpreter
// decodes the same flat shape and applies the same per-kind key table.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StepFields {
    kind: String,
    #[serde(default)]
    row: Option<u32>,
    #[serde(default)]
    code: Option<u32>,
    #[serde(default)]
    flags: Option<Vec<String>>,
    #[serde(default)]
    dy: Option<i32>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    check_id: Option<String>,
    #[serde(default)]
    predicate: Option<Predicate>,
    #[serde(default)]
    timeout_ms: Option<u32>,
    #[serde(default)]
    ms: Option<u32>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    x: Option<u32>,
    #[serde(default)]
    y: Option<u32>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    expected: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PredicateFields {
    kind: String,
    #[serde(default)]
    require_key: Option<bool>,
    #[serde(default, rename = "class")]
    class_name: Option<String>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    tolerance: Option<u32>,
    #[serde(default)]
    text: Option<String>,
}

impl<'de> Deserialize<'de> for Step {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let fields = StepFields::deserialize(deserializer)?;
        let extra = |name: &str| -> String {
            format!("step kind {:?} does not take field {name:?}", fields.kind)
        };
        let reject_extra = |allowed: &[&str]| -> Result<(), String> {
            let present: [(&str, bool); 16] = [
                ("row", fields.row.is_some()),
                ("code", fields.code.is_some()),
                ("flags", fields.flags.is_some()),
                ("dy", fields.dy.is_some()),
                ("width", fields.width.is_some()),
                ("height", fields.height.is_some()),
                ("check_id", fields.check_id.is_some()),
                ("predicate", fields.predicate.is_some()),
                ("timeout_ms", fields.timeout_ms.is_some()),
                ("ms", fields.ms.is_some()),
                ("reason", fields.reason.is_some()),
                ("x", fields.x.is_some()),
                ("y", fields.y.is_some()),
                ("text", fields.text.is_some()),
                ("label", fields.label.is_some()),
                ("expected", fields.expected.is_some()),
            ];
            for (name, is_present) in present {
                if is_present && !allowed.contains(&name) {
                    return Err(extra(name));
                }
            }
            Ok(())
        };
        let build = |step: Step, allowed: &[&str]| -> Result<Step, String> {
            reject_extra(allowed)?;
            Ok(step)
        };

        let step: Result<Step, String> = match fields.kind.as_str() {
            "resign" => build(Step::Resign, &[]),
            "activate" => build(Step::Activate, &[]),
            "hover-notch" => build(Step::HoverNotch, &[]),
            "park-pointer" => build(Step::ParkPointer, &[]),
            "hover-edge" => match (fields.x, fields.y) {
                (Some(x), Some(y)) => build(Step::HoverEdge { x, y }, &["x", "y"]),
                _ => Err("step kind \"hover-edge\" requires fields \"x\" and \"y\"".into()),
            },
            "private-paste" => match &fields.text {
                Some(text) => build(Step::PrivatePaste { text: text.clone() }, &["text"]),
                None => Err("step kind \"private-paste\" is missing field \"text\"".into()),
            },
            "hotkey-paste" => build(Step::HotkeyPaste, &[]),
            "capture-notch" => match &fields.label {
                Some(label) => build(
                    Step::CaptureNotch {
                        label: label.clone(),
                    },
                    &["label"],
                ),
                None => Err("step kind \"capture-notch\" is missing field \"label\"".into()),
            },
            "check-hotkey-active" => match (fields.expected, &fields.check_id) {
                (Some(expected), Some(check_id)) => build(
                    Step::CheckHotkeyActive {
                        expected,
                        check_id: check_id.clone(),
                    },
                    &["expected", "check_id"],
                ),
                _ => Err(
                    "step kind \"check-hotkey-active\" requires fields \"expected\" \
                           and \"check_id\""
                        .into(),
                ),
            },
            "click-gear" => build(Step::ClickGear, &[]),
            "open-status-menu" => build(Step::OpenStatusMenu, &[]),
            "click-toggle" => build(Step::ClickToggle, &[]),
            "click-sidebar-row" => match fields.row {
                Some(row) => build(Step::ClickSidebarRow { row }, &["row"]),
                None => Err("step kind \"click-sidebar-row\" is missing field \"row\"".into()),
            },
            "click-settings-body" => build(Step::ClickSettingsBody, &[]),
            "hover-sidebar-row" => build(Step::HoverSidebarRow, &[]),
            "key" => match (fields.code, &fields.flags) {
                (Some(code), Some(flags)) => build(
                    Step::Key {
                        code,
                        flags: flags.clone(),
                    },
                    &["code", "flags"],
                ),
                _ => Err("step kind \"key\" requires fields \"code\" and \"flags\"".into()),
            },
            "scroll-settings" => match fields.dy {
                Some(dy) => build(Step::ScrollSettings { dy }, &["dy"]),
                None => Err("step kind \"scroll-settings\" is missing field \"dy\"".into()),
            },
            "resize-settings" => match (fields.width, fields.height) {
                (Some(width), Some(height)) => {
                    build(Step::ResizeSettings { width, height }, &["width", "height"])
                }
                _ => Err(
                    "step kind \"resize-settings\" requires fields \"width\" and \"height\"".into(),
                ),
            },
            "close-settings" => build(Step::CloseSettings, &[]),
            "capture-settings" => build(Step::CaptureSettings, &[]),
            "check-unroutable" => match &fields.check_id {
                Some(check_id) => build(
                    Step::CheckUnroutable {
                        check_id: check_id.clone(),
                    },
                    &["check_id"],
                ),
                None => Err("step kind \"check-unroutable\" is missing field \"check_id\"".into()),
            },
            "check-below-wallpaper" => match &fields.check_id {
                Some(check_id) => build(
                    Step::CheckBelowWallpaper {
                        check_id: check_id.clone(),
                    },
                    &["check_id"],
                ),
                None => {
                    Err("step kind \"check-below-wallpaper\" is missing field \"check_id\"".into())
                }
            },
            "wait-for" => {
                match (
                    fields.predicate.clone(),
                    fields.timeout_ms,
                    &fields.check_id,
                ) {
                    (Some(predicate), Some(timeout_ms), Some(check_id)) => build(
                        Step::WaitFor {
                            predicate,
                            timeout_ms,
                            check_id: check_id.clone(),
                        },
                        &["predicate", "timeout_ms", "check_id"],
                    ),
                    _ => Err("step kind \"wait-for\" requires fields \"predicate\", \
                               \"timeout_ms\" and \"check_id\""
                        .into()),
                }
            }
            "timed-wait" => match (fields.ms, &fields.reason) {
                (Some(ms), Some(reason)) => build(
                    Step::TimedWait {
                        ms,
                        reason: reason.clone(),
                    },
                    &["ms", "reason"],
                ),
                _ => Err("step kind \"timed-wait\" requires fields \"ms\" and \"reason\"".into()),
            },
            "assert" => match (&fields.check_id, &fields.predicate) {
                (Some(check_id), Some(predicate)) => build(
                    Step::Assert {
                        check_id: check_id.clone(),
                        predicate: predicate.clone(),
                    },
                    &["check_id", "predicate"],
                ),
                _ => Err(
                    "step kind \"assert\" requires fields \"check_id\" and \"predicate\"".into(),
                ),
            },
            other => Err(format!("unknown step kind {other:?}")),
        };
        step.map_err(D::Error::custom)
    }
}

impl<'de> Deserialize<'de> for Predicate {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let fields = PredicateFields::deserialize(deserializer)?;
        let reject_extra = |allowed: &[&str]| -> Result<(), String> {
            let present: [(&str, bool); 6] = [
                ("require_key", fields.require_key.is_some()),
                ("class", fields.class_name.is_some()),
                ("width", fields.width.is_some()),
                ("height", fields.height.is_some()),
                ("tolerance", fields.tolerance.is_some()),
                ("text", fields.text.is_some()),
            ];
            for (name, is_present) in present {
                if is_present && !allowed.contains(&name) {
                    return Err(format!(
                        "predicate kind {:?} does not take field {name:?}",
                        fields.kind
                    ));
                }
            }
            Ok(())
        };
        let build = |predicate: Predicate, allowed: &[&str]| -> Result<Predicate, String> {
            reject_extra(allowed)?;
            Ok(predicate)
        };

        let predicate: Result<Predicate, String> = match fields.kind.as_str() {
            "app-inactive" => build(Predicate::AppInactive, &[]),
            "app-active" => build(Predicate::AppActive, &[]),
            "notch-expanded" => build(Predicate::NotchExpanded, &[]),
            "notch-collapsed" => build(Predicate::NotchCollapsed, &[]),
            "expanded-regions-ready" => build(Predicate::ExpandedRegionsReady, &[]),
            "settings-open" => match fields.require_key {
                Some(require_key) => {
                    build(Predicate::SettingsOpen { require_key }, &["require_key"])
                }
                None => {
                    Err("predicate kind \"settings-open\" is missing field \"require_key\"".into())
                }
            },
            "settings-closed" => build(Predicate::SettingsClosed, &[]),
            "settings-non-key" => build(Predicate::SettingsNonKey, &[]),
            "settings-key" => build(Predicate::SettingsKey, &[]),
            "toggle-changed" => build(Predicate::ToggleChanged, &[]),
            "sidebar-hover-changed" => build(Predicate::SidebarHoverChanged, &[]),
            "first-responder-is" => match &fields.class_name {
                Some(class_name) => build(
                    Predicate::FirstResponderIs {
                        class_name: class_name.clone(),
                    },
                    &["class"],
                ),
                None => {
                    Err("predicate kind \"first-responder-is\" is missing field \"class\"".into())
                }
            },
            "first-responder-moved" => build(Predicate::FirstResponderMoved, &[]),
            "page-scroll-moved" => build(Predicate::PageScrollMoved, &[]),
            "page-scroll-unchanged" => build(Predicate::PageScrollUnchanged, &[]),
            "page-at-top" => build(Predicate::PageAtTop, &[]),
            "settings-size-matches" => match (fields.width, fields.height, fields.tolerance) {
                (Some(width), Some(height), Some(tolerance)) => build(
                    Predicate::SettingsSizeMatches {
                        width,
                        height,
                        tolerance,
                    },
                    &["width", "height", "tolerance"],
                ),
                _ => Err("predicate kind \"settings-size-matches\" requires fields \
                               \"width\", \"height\" and \"tolerance\""
                    .into()),
            },
            "no-activation-requests" => build(Predicate::NoActivationRequests, &[]),
            "capture-has-content" => build(Predicate::CaptureHasContent, &[]),
            "unroutable" => build(Predicate::Unroutable, &[]),
            "below-wallpaper" => build(Predicate::BelowWallpaper, &[]),
            "inactive-keystroke-dropped" => build(Predicate::InactiveKeystrokeDropped, &[]),
            "first-click-page-before-key" => build(Predicate::FirstClickPageBeforeKey, &[]),
            "hotkey-registered" => build(Predicate::HotkeyRegistered, &[]),
            "hotkey-released" => build(Predicate::HotkeyReleased, &[]),
            "shelf-text-staged" => match &fields.text {
                Some(text) => build(Predicate::ShelfTextStaged { text: text.clone() }, &["text"]),
                None => {
                    Err("predicate kind \"shelf-text-staged\" is missing field \"text\"".into())
                }
            },
            "notch-capture-has-content" => build(Predicate::NotchCaptureHasContent, &[]),
            "compact-time-row-present" => build(Predicate::CompactTimeRowPresent, &[]),
            "occlusion-override-applied" => build(Predicate::OcclusionOverrideApplied, &[]),
            other => Err(format!("unknown predicate kind {other:?}")),
        };
        predicate.map_err(D::Error::custom)
    }
}

/// Parse one scenario JSON document. Unknown fields at any level are rejected.
pub fn load_spec_json(text: &str) -> Result<ScenarioSpec, String> {
    serde_json::from_str(text).map_err(|error| format!("invalid scenario JSON: {error}"))
}

fn check_id_ok(check_id: &str) -> bool {
    !check_id.trim().is_empty() && !check_id.chars().any(char::is_whitespace)
}

fn timeout_ok(ms: u32) -> bool {
    ms > 0 && ms <= MAX_TIMEOUT_MS
}

/// Env keys `startSession` (VSSession.swift) treats as harness-owned
/// safety switches: a spec may never declare them, because the launch
/// would silently drop or override the harness value.
const LAUNCH_ENV_RESERVED: [&str; 12] = [
    "HOME",
    "VSESSION_SLOT",
    "DYLD_INSERT_LIBRARIES",
    "GLANCE_DATA_DIR",
    "GLANCE_VPOINTER_LOG",
    "GLANCE_VPOINTER_CMD",
    "GLANCE_VHIDDEN",
    "GLANCE_VFOCUS",
    "GLANCE_VTRACK",
    "GLANCE_VMONITORS",
    "GLANCE_VENFORCE",
    "GLANCE_VNOPIXEL",
];

fn config_key_ok(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn env_key_ok(key: &str) -> bool {
    let mut chars = key.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A capture label becomes one directory component under
/// `capture-data/<scenario>/` in the Swift interpreter, so it must be a single
/// component with no separators or traversal.
fn label_ok(label: &str) -> bool {
    !label.trim().is_empty()
        && label != "."
        && label != ".."
        && !label
            .chars()
            .any(|c| c.is_whitespace() || c == '/' || c == '\\')
}

fn collect_predicate_errors(predicate: &Predicate, errors: &mut Vec<String>) {
    match predicate {
        Predicate::FirstResponderIs { class_name } if class_name.trim().is_empty() => {
            errors.push("first-responder-is class must be non-empty".to_owned());
        }
        Predicate::SettingsSizeMatches { width, height, .. } if *width == 0 || *height == 0 => {
            errors.push("settings-size-matches width and height must be > 0".to_owned());
        }
        Predicate::ShelfTextStaged { text } if text.trim().is_empty() => {
            errors.push("shelf-text-staged text must be non-empty".to_owned());
        }
        _ => {}
    }
}

/// The harness paths a spec's steps actually exercise, by the same mapping the
/// Swift runner records (`ScenarioPath` in `Scenarios.swift`): the hover, gear
/// and status-menu actions record themselves, routed Settings clicks record
/// `routed-settings-click`, a key posts `keyboard`, an explicit `Activate`
/// records `activation-request`, a page scroll records `settings-scroll`, and
/// the shelf hotkey paste records `shelf-paste-hotkey`.
/// Asserting `AppActive` under the `immediate` activation contract also
/// exercises `activation-request`, whose whole point is that the open grants
/// activation.
pub fn exercised_paths(spec: &ScenarioSpec) -> BTreeSet<String> {
    fn predicate_paths(
        spec: &ScenarioSpec,
        predicate: &Predicate,
        exercised: &mut BTreeSet<String>,
    ) {
        if matches!(predicate, Predicate::AppActive) && spec.activation_debug.is_some() {
            exercised.insert("activation-request".to_owned());
        }
    }

    let mut exercised: BTreeSet<String> = BTreeSet::new();
    let insert = |path: &str, exercised: &mut BTreeSet<String>| {
        exercised.insert(path.to_owned());
    };
    for step in &spec.steps {
        match step {
            Step::Resign
            | Step::HoverSidebarRow
            | Step::ParkPointer
            | Step::PrivatePaste { .. }
            | Step::CaptureNotch { .. }
            | Step::CheckHotkeyActive { .. }
            | Step::ResizeSettings { .. }
            | Step::CloseSettings
            | Step::CaptureSettings
            | Step::CheckUnroutable { .. }
            | Step::CheckBelowWallpaper { .. }
            | Step::TimedWait { .. } => {}
            Step::Activate => insert("activation-request", &mut exercised),
            Step::HoverNotch | Step::HoverEdge { .. } => insert("notch-hover", &mut exercised),
            Step::HotkeyPaste => insert("shelf-paste-hotkey", &mut exercised),
            Step::ClickGear => insert("notch-gear-click", &mut exercised),
            Step::OpenStatusMenu => {
                insert("status-item-press", &mut exercised);
                insert("routed-menu-item-click", &mut exercised);
            }
            Step::ClickToggle | Step::ClickSidebarRow { .. } | Step::ClickSettingsBody => {
                insert("routed-settings-click", &mut exercised);
            }
            Step::Key { .. } => insert("keyboard", &mut exercised),
            Step::ScrollSettings { .. } => insert("settings-scroll", &mut exercised),
            Step::WaitFor { predicate, .. } => predicate_paths(spec, predicate, &mut exercised),
            Step::Assert { predicate, .. } => predicate_paths(spec, predicate, &mut exercised),
        }
    }
    exercised
}

/// Validate a decoded spec. Returns every problem found; never weakens a rule.
pub fn validate_spec(spec: &ScenarioSpec) -> Result<(), Vec<String>> {
    let mut errors: Vec<String> = Vec::new();

    if spec.name.trim().is_empty() {
        errors.push("name must be non-empty".to_owned());
    }
    if spec.description.trim().is_empty() {
        errors.push("description must be non-empty".to_owned());
    }
    if spec.steps.is_empty() {
        errors.push("steps must be non-empty".to_owned());
    }

    // Named launch contracts may use the QA open path, mirroring
    // main.swift's `--no-settings-qa cannot be combined with
    // --activation-debug` guard: activation and compact-time (QA on +
    // immediate; compact-time's proven script launches through
    // vsessionctl defaults with --activation-debug immediate), and
    // scroll (QA on, no activation debug — Swift's
    // scenarioSettingsScroll runs in the default QA session with the
    // window at the bottom-left, and its canary wheel point only
    // moves the page there). Every other name/shaped pairing is
    // rejected.
    let is_activation_contract = spec.name == "activation"
        && spec.settings_qa
        && spec.activation_debug.as_deref() == Some("immediate");
    let is_compact_time_contract = spec.name == "compact-time"
        && spec.settings_qa
        && spec.activation_debug.as_deref() == Some("immediate");
    let is_scroll_contract =
        spec.name == "scroll" && spec.settings_qa && spec.activation_debug.is_none();
    let launch_contract = is_activation_contract || is_compact_time_contract || is_scroll_contract;
    if spec.settings_qa && !launch_contract {
        errors.push(
            "settings_qa=true is rejected on a user-path scenario: Settings must open \
             the way a user opens it (only the activation, compact-time, and \
             scroll contracts may use settings_qa)"
                .to_owned(),
        );
    }
    match spec.activation_debug.as_deref() {
        None => {}
        Some("immediate") if is_activation_contract || is_compact_time_contract => {}
        Some("immediate") => errors.push(
            "activation_debug immediate requires a launch contract \
             (name activation or compact-time, with settings_qa=true)"
                .to_owned(),
        ),
        Some("") => errors.push("activation_debug must be null or \"immediate\"".to_owned()),
        Some(other) => errors.push(format!(
            "activation_debug {other:?} is unsupported; only \"immediate\" (with a \
             launch contract) is defined"
        )),
    }

    // Launch contract: args pass verbatim, so each must be a real argv
    // entry; env entries must survive startSession's own filter
    // (VSSession.swift: `GLANCE_*`/`RUNE_OVERLAY_TRACE_INPUT` only, never
    // a harness-owned safety key) instead of being silently dropped.
    for arg in &spec.app_args {
        if arg.is_empty() || arg.contains('\0') {
            errors.push("app_args entries must be non-empty without NUL".to_owned());
        }
    }
    for (key, value) in &spec.env {
        if !env_key_ok(key) {
            errors.push(format!(
                "env key {key:?} must be a valid environment name \
                 ([A-Za-z_][A-Za-z0-9_]*)"
            ));
        } else if LAUNCH_ENV_RESERVED.contains(&key.as_str()) {
            errors.push(format!(
                "env key {key:?} is harness-owned (startSession safety switch) \
                 and must not be declared by a scenario"
            ));
        } else if !key.starts_with("GLANCE_") && key != "RUNE_OVERLAY_TRACE_INPUT" {
            errors.push(format!(
                "env key {key:?} would be dropped by startSession: only \
                 GLANCE_* (non-reserved) and RUNE_OVERLAY_TRACE_INPUT may be declared"
            ));
        }
        if value.is_empty() || value.contains('\0') {
            errors.push(format!(
                "env value for {key:?} must be non-empty without NUL"
            ));
        }
    }
    // Session config is written verbatim as `key = value` TOML lines by
    // startSession, so keys must be TOML bare keys and values single-line:
    // a newline would inject arbitrary extra config lines.
    for (key, value) in &spec.config {
        if !config_key_ok(key) {
            errors.push(format!(
                "config key {key:?} must be a TOML bare key ([A-Za-z0-9_-]+)"
            ));
        }
        if value.is_empty() || value.contains('\0') || value.contains('\n') || value.contains('\r')
        {
            errors.push(format!(
                "config value for {key:?} must be non-empty without NUL or newline \
                 (written verbatim as one TOML line)"
            ));
        }
    }

    let exercised = exercised_paths(spec);
    let mut seen_paths: BTreeSet<&str> = BTreeSet::new();
    for required in &spec.required_paths {
        if !seen_paths.insert(required.as_str()) {
            errors.push(format!("duplicate required_path: {required}"));
        }
        if !KNOWN_PATHS.contains(&required.as_str()) {
            errors.push(format!(
                "unknown required_path: {required} (known paths: {})",
                KNOWN_PATHS.join(", ")
            ));
        } else if !exercised.contains(required) {
            errors.push(format!(
                "required_path {required} is not exercised by any step"
            ));
        }
    }

    let mut seen_check_ids: BTreeSet<String> = BTreeSet::new();
    let mut note_check_id = |check_id: &str, errors: &mut Vec<String>| {
        if !check_id_ok(check_id) {
            errors.push(format!(
                "check_id {check_id:?} must be non-empty with no whitespace"
            ));
        } else if !seen_check_ids.insert(check_id.to_owned()) {
            errors.push(format!("duplicate check_id: {check_id}"));
        }
    };

    for step in &spec.steps {
        match step {
            Step::WaitFor {
                predicate,
                timeout_ms,
                check_id,
            } => {
                if !timeout_ok(*timeout_ms) {
                    errors.push(format!(
                        "wait-for timeout_ms {timeout_ms} out of range (0, {MAX_TIMEOUT_MS}]"
                    ));
                }
                note_check_id(check_id, &mut errors);
                collect_predicate_errors(predicate, &mut errors);
            }
            Step::Assert {
                check_id,
                predicate,
            } => {
                note_check_id(check_id, &mut errors);
                collect_predicate_errors(predicate, &mut errors);
            }
            Step::CheckUnroutable { check_id } | Step::CheckBelowWallpaper { check_id } => {
                note_check_id(check_id, &mut errors);
            }
            Step::CheckHotkeyActive { check_id, .. } => {
                note_check_id(check_id, &mut errors);
            }
            Step::PrivatePaste { text } if text.trim().is_empty() => {
                errors.push("private-paste text must be non-empty".to_owned());
            }
            Step::CaptureNotch { label } if !label_ok(label) => {
                errors.push(format!(
                    "capture-notch label {label:?} must be one path component \
                     (non-empty, no whitespace, '/' or '\\', not . or ..)"
                ));
            }
            Step::TimedWait { ms, reason } => {
                if !timeout_ok(*ms) {
                    errors.push(format!(
                        "timed-wait timeout {ms} out of range (0, {MAX_TIMEOUT_MS}]"
                    ));
                }
                if !spec.tests_time_itself {
                    errors.push(
                        "TimedWait is rejected: fixed sleeps are not waits; set \
                         tests_time_itself=true only when time itself is under test"
                            .to_owned(),
                    );
                }
                if reason.trim().is_empty() {
                    errors.push(
                        "TimedWait requires a non-empty reason explaining why time \
                         itself is being tested"
                            .to_owned(),
                    );
                }
            }
            Step::Key { code, flags } => {
                if *code > u32::from(u16::MAX) {
                    errors.push(format!("key code {code} exceeds u16::MAX"));
                }
                for flag in flags {
                    if !KNOWN_KEY_FLAGS.contains(&flag.as_str()) {
                        errors.push(format!(
                            "unknown key flag {flag:?} (known flags: {})",
                            KNOWN_KEY_FLAGS.join(", ")
                        ));
                    }
                }
            }
            Step::ScrollSettings { dy } if *dy == 0 => {
                errors.push("scroll-settings dy must be non-zero".to_owned());
            }
            Step::ResizeSettings { width, height } if *width == 0 || *height == 0 => {
                errors.push("resize-settings width and height must be > 0".to_owned());
            }
            _ => {}
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// One named canary/mutation fault for the mock executor. `Healthy` is a real
/// machine pass; every other variant breaks exactly the behaviour its matching
/// check names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MockFault {
    /// No fault: the healthy simulated state machine.
    Healthy,
    /// 914edea-like: a non-key user open takes activation and the keyboard.
    NonKeyOpenTakesKeyboard,
    /// Pre076-like: the routed toggle click never reaches Settings.
    ToggleClickSwallowed,
    /// The routed page scroll never moves the page.
    ScrollSwallowed,
    /// REG-195-like: closing Settings requests activation.
    CloseRequestsActivation,
    /// Canary027-like: a sidebar hover behind another app never arrives.
    SidebarHoverSwallowed,
    /// The resized size is applied live but never persisted.
    SizeNotPersisted,
    /// The default size is the old 720x500 instead of 720x620.
    DefaultSizeWrong,
    /// The status menu never opens Settings.
    StatusMenuFails,
    /// A keystroke posted while inactive is consumed instead of dropped.
    InactiveKeystrokeConsumed,
    /// The first sidebar click takes key before changing the page.
    FirstClickKeysBeforePage,
    /// Tab never moves first responder.
    TabDoesNotMoveFocus,
    /// The immediate activation contract never grants active/key.
    ActivationNeverGrants,
    /// The Settings capture is a blank opaque fill.
    CaptureBlank,
    /// The expanded Rune regions are never published.
    RegionsNotReady,
    /// The notch never expands on hover (a cascade fault, not a single check).
    NotchHoverFails,
    /// Esc/close never closes Settings.
    SettingsCloseFails,
    /// A hidden own window is routable from the WindowServer.
    UnroutableLeak,
    /// An own window sits at or above wallpaper level.
    AboveWallpaper,
    /// `GLANCE_VOCCLUSION=0`: the hidden occlusion override is off, so a cold
    /// hover expands the frame but the Rune regions stay compact and the gear
    /// is dead (REG-157 negative control).
    OcclusionOverrideOff,
    /// `GLANCE_VHOTKEY=0`: the shelf hotkey never registers while expanded.
    HotkeyNeverRegisters,
    /// The shelf hotkey registers but the Cmd+V paste never stages the item.
    HotkeyPasteSwallowed,
    /// `GLANCE_VHOTKEYLEAK=1`: parking the pointer never releases the hotkey
    /// (REG-047).
    HotkeyLeak,
    /// The settled notch capture is blank/unusable.
    NotchCaptureBlank,
    /// The compact pill's time row is missing.
    CompactTimeRowMissing,
}

/// One check recorded by a mock run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MockCheck {
    /// The step's `check_id`.
    pub id: String,
    /// Whether the check passed.
    pub ok: bool,
}

/// The outcome of executing a spec against the mock protocol executor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MockRun {
    /// Every recorded check, in step order.
    pub checks: Vec<MockCheck>,
    /// Harness paths the spec's steps exercise.
    pub exercised_paths: BTreeSet<String>,
}

impl MockRun {
    /// Ids of the failed checks, in step order.
    pub fn failed_ids(&self) -> Vec<&str> {
        self.checks
            .iter()
            .filter(|check| !check.ok)
            .map(|check| check.id.as_str())
            .collect()
    }

    /// Whether every recorded check passed (and at least one was recorded).
    pub fn is_pass(&self) -> bool {
        !self.checks.is_empty() && self.checks.iter().all(|check| check.ok)
    }
}

struct MockState {
    fault: MockFault,
    active: bool,
    notch_expanded: bool,
    regions_ready: bool,
    settings_open: bool,
    settings_key: bool,
    live_size: (u32, u32),
    persisted_size: (u32, u32),
    toggle: bool,
    toggle_baseline: bool,
    sidebar_hovered: bool,
    sidebar_hover_baseline: bool,
    first_responder: String,
    first_responder_baseline: Option<String>,
    page_offset: i64,
    page_baseline: i64,
    capture_has_content: bool,
    activation_requests: u32,
    activation_baseline_at_close: u32,
    inactive_keystroke_dropped: bool,
    first_click_page_before_key: bool,
    unroutable_leak: bool,
    below_wallpaper_ok: bool,
    hotkey_active: bool,
    private_paste_text: Option<String>,
    shelf_text: Option<String>,
    notch_capture_has_content: bool,
    compact_time_row_present: bool,
    occlusion_applied: bool,
}

impl MockState {
    fn new(fault: MockFault) -> Self {
        let default_size = if fault == MockFault::DefaultSizeWrong {
            (720, 500)
        } else {
            (720, 620)
        };
        Self {
            fault,
            active: false,
            notch_expanded: false,
            regions_ready: false,
            settings_open: false,
            settings_key: false,
            live_size: default_size,
            persisted_size: default_size,
            toggle: true,
            toggle_baseline: true,
            sidebar_hovered: false,
            sidebar_hover_baseline: false,
            first_responder: "-".to_owned(),
            first_responder_baseline: None,
            page_offset: 0,
            page_baseline: 0,
            capture_has_content: false,
            activation_requests: 0,
            activation_baseline_at_close: 0,
            inactive_keystroke_dropped: false,
            first_click_page_before_key: false,
            unroutable_leak: fault == MockFault::UnroutableLeak,
            below_wallpaper_ok: fault != MockFault::AboveWallpaper,
            hotkey_active: false,
            private_paste_text: None,
            shelf_text: None,
            notch_capture_has_content: false,
            compact_time_row_present: fault != MockFault::CompactTimeRowMissing,
            occlusion_applied: fault != MockFault::OcclusionOverrideOff,
        }
    }

    /// One notch hover (either the named move or an explicit edge move): the
    /// frame expands, the expanded regions publish unless a fault stops them,
    /// and the shelf hotkey registers while expanded.
    fn expand_notch(&mut self) {
        if self.fault == MockFault::NotchHoverFails {
            return;
        }
        self.notch_expanded = true;
        self.regions_ready = self.fault != MockFault::RegionsNotReady
            && self.fault != MockFault::OcclusionOverrideOff;
        self.hotkey_active = self.fault != MockFault::HotkeyNeverRegisters;
    }

    /// Parking the virtual pointer collapses the notch and releases the
    /// hotkey through pointer-leave, unless the leak fault holds it.
    fn park(&mut self) {
        self.notch_expanded = false;
        self.regions_ready = false;
        if self.fault != MockFault::HotkeyLeak {
            self.hotkey_active = false;
        }
    }

    fn close(&mut self) {
        self.activation_baseline_at_close = self.activation_requests;
        if self.fault == MockFault::SettingsCloseFails {
            return;
        }
        self.settings_open = false;
        self.settings_key = false;
        self.first_responder = "-".to_owned();
        self.notch_expanded = false;
        self.regions_ready = false;
        if self.fault != MockFault::HotkeyLeak {
            self.hotkey_active = false;
        }
        if self.fault == MockFault::CloseRequestsActivation {
            self.activation_requests += 1;
        }
    }

    fn open_via_gear(&mut self, spec: &ScenarioSpec) {
        if !self.notch_expanded {
            return;
        }
        // With the occlusion override off the regions stay compact and the
        // gear is dead on a cold hover (REG-157 negative control).
        if self.fault == MockFault::OcclusionOverrideOff {
            return;
        }
        self.settings_open = true;
        self.live_size = self.persisted_size;
        self.page_offset = 0;
        self.page_baseline = 0;
        self.capture_has_content = false;
        let immediate = spec.activation_debug.as_deref() == Some("immediate");
        let will_be_key = match self.fault {
            MockFault::NonKeyOpenTakesKeyboard => true,
            MockFault::ActivationNeverGrants if immediate => false,
            _ if immediate || spec.settings_qa => true,
            _ => self.active,
        };
        self.settings_key = will_be_key;
        if self.fault == MockFault::NonKeyOpenTakesKeyboard && will_be_key {
            self.active = true;
        }
        if immediate && will_be_key {
            self.active = true;
        }
        self.first_responder = if will_be_key {
            "GlanceSettingsSidebarTable".to_owned()
        } else {
            "-".to_owned()
        };
    }

    fn evaluate(&self, predicate: &Predicate) -> bool {
        match predicate {
            Predicate::AppInactive => !self.active,
            Predicate::AppActive => self.active,
            Predicate::NotchExpanded => self.notch_expanded,
            Predicate::NotchCollapsed => !self.notch_expanded,
            Predicate::ExpandedRegionsReady => self.regions_ready,
            Predicate::SettingsOpen { require_key } => {
                self.settings_open && (!require_key || self.settings_key)
            }
            Predicate::SettingsClosed => !self.settings_open,
            Predicate::SettingsNonKey => self.settings_open && !self.settings_key,
            Predicate::SettingsKey => self.settings_open && self.settings_key,
            Predicate::ToggleChanged => self.toggle != self.toggle_baseline,
            Predicate::SidebarHoverChanged => self.sidebar_hovered != self.sidebar_hover_baseline,
            Predicate::FirstResponderIs { class_name } => self.first_responder == *class_name,
            Predicate::FirstResponderMoved => {
                self.first_responder_baseline
                    .as_ref()
                    .is_some_and(|before| *before != self.first_responder)
                    && !self.first_responder.is_empty()
                    && self.first_responder != "-"
            }
            Predicate::PageScrollMoved => self.page_offset != self.page_baseline,
            Predicate::PageScrollUnchanged => self.page_offset == self.page_baseline,
            Predicate::PageAtTop => self.page_offset == 0,
            Predicate::SettingsSizeMatches {
                width,
                height,
                tolerance,
            } => {
                self.live_size.0.abs_diff(*width) <= *tolerance
                    && self.live_size.1.abs_diff(*height) <= *tolerance
            }
            Predicate::NoActivationRequests => {
                self.activation_requests == self.activation_baseline_at_close
            }
            Predicate::CaptureHasContent => self.capture_has_content,
            Predicate::Unroutable => !self.unroutable_leak,
            Predicate::BelowWallpaper => self.below_wallpaper_ok,
            Predicate::InactiveKeystrokeDropped => self.inactive_keystroke_dropped,
            Predicate::FirstClickPageBeforeKey => self.first_click_page_before_key,
            Predicate::HotkeyRegistered => self.hotkey_active,
            Predicate::HotkeyReleased => !self.hotkey_active,
            Predicate::ShelfTextStaged { text } => {
                self.shelf_text.as_deref() == Some(text.as_str())
            }
            Predicate::NotchCaptureHasContent => self.notch_capture_has_content,
            Predicate::CompactTimeRowPresent => self.compact_time_row_present,
            Predicate::OcclusionOverrideApplied => self.occlusion_applied,
        }
    }
}

/// Execute a spec against the deterministic mock protocol executor. An
/// invalid spec is an error, never a pass.
pub fn execute_mock(spec: &ScenarioSpec, fault: MockFault) -> Result<MockRun, Vec<String>> {
    validate_spec(spec)?;

    let mut state = MockState::new(fault);
    let mut checks: Vec<MockCheck> = Vec::new();

    for step in &spec.steps {
        match step {
            Step::Resign => state.active = false,
            Step::Activate => state.active = true,
            Step::HoverNotch | Step::HoverEdge { .. } => state.expand_notch(),
            Step::ParkPointer => state.park(),
            Step::PrivatePaste { text } => {
                state.private_paste_text = Some(text.clone());
            }
            Step::HotkeyPaste => {
                if state.hotkey_active && fault != MockFault::HotkeyPasteSwallowed {
                    state.shelf_text = state.private_paste_text.clone();
                }
            }
            Step::CaptureNotch { .. } => {
                state.notch_capture_has_content = fault != MockFault::NotchCaptureBlank;
            }
            Step::CheckHotkeyActive { expected, check_id } => checks.push(MockCheck {
                id: check_id.clone(),
                ok: state.hotkey_active == *expected,
            }),
            Step::ClickGear => state.open_via_gear(spec),
            Step::OpenStatusMenu => {
                if fault != MockFault::StatusMenuFails {
                    state.settings_open = true;
                    state.active = true;
                    state.settings_key = true;
                    state.live_size = state.persisted_size;
                    state.page_offset = 0;
                    state.page_baseline = 0;
                    state.capture_has_content = false;
                    state.first_responder = "GlanceSettingsSidebarTable".to_owned();
                }
            }
            Step::ClickToggle => {
                state.toggle_baseline = state.toggle;
                if state.settings_open && fault != MockFault::ToggleClickSwallowed {
                    state.toggle = !state.toggle;
                }
            }
            Step::ClickSidebarRow { .. } => {
                if state.settings_open {
                    state.first_click_page_before_key =
                        fault != MockFault::FirstClickKeysBeforePage;
                    state.settings_key = true;
                    state.first_responder = "GlanceSettingsSidebarTable".to_owned();
                }
            }
            Step::ClickSettingsBody => {
                if state.settings_open {
                    state.settings_key = true;
                    if state.first_responder == "-" || state.first_responder.is_empty() {
                        state.first_responder = "GlanceSettingsSidebarTable".to_owned();
                    }
                }
            }
            Step::HoverSidebarRow => {
                state.sidebar_hover_baseline = state.sidebar_hovered;
                if fault != MockFault::SidebarHoverSwallowed {
                    state.sidebar_hovered = true;
                }
            }
            Step::Key { code, .. } => {
                state.first_responder_baseline = Some(state.first_responder.clone());
                if !state.settings_key {
                    state.inactive_keystroke_dropped =
                        fault != MockFault::InactiveKeystrokeConsumed;
                } else {
                    state.inactive_keystroke_dropped = false;
                    if *code == 48 && fault != MockFault::TabDoesNotMoveFocus {
                        state.first_responder = "NSPopUpButton".to_owned();
                    } else if *code == 53 {
                        state.close();
                    }
                }
            }
            Step::ScrollSettings { dy } => {
                state.page_baseline = state.page_offset;
                if state.settings_open && fault != MockFault::ScrollSwallowed {
                    state.page_offset = (state.page_offset - i64::from(*dy)).max(0);
                }
            }
            Step::ResizeSettings { width, height } => {
                if state.settings_open {
                    state.live_size = (*width, *height);
                    if fault != MockFault::SizeNotPersisted {
                        state.persisted_size = state.live_size;
                    }
                }
            }
            Step::CloseSettings => state.close(),
            Step::CaptureSettings => {
                state.capture_has_content = state.settings_open && fault != MockFault::CaptureBlank;
            }
            Step::CheckUnroutable { check_id } => checks.push(MockCheck {
                id: check_id.clone(),
                ok: state.evaluate(&Predicate::Unroutable),
            }),
            Step::CheckBelowWallpaper { check_id } => checks.push(MockCheck {
                id: check_id.clone(),
                ok: state.evaluate(&Predicate::BelowWallpaper),
            }),
            Step::WaitFor {
                predicate,
                check_id,
                ..
            }
            | Step::Assert {
                check_id,
                predicate,
            } => checks.push(MockCheck {
                id: check_id.clone(),
                ok: state.evaluate(predicate),
            }),
            Step::TimedWait { .. } => {}
        }
    }

    Ok(MockRun {
        checks,
        exercised_paths: exercised_paths(spec),
    })
}
