//! The typed product↔harness protocol (ADR 0010): one `snapshot`/`act`/`wait` seam.
//!
//! The product serves [`Request`] lines and returns [`Response`] lines over a local socket; the
//! harness never scrapes logs or `qa_*` functions for this state. A snapshot is a
//! product-authored view of one surface at one instant. This first slice is the Settings
//! window: pages, rows, controls, frames, visibility, alpha, document-vs-content height, scroll-vs-pane
//! and focus. [`Snapshot::capture`] runs the same page-completeness check the product logs and
//! exposes the result as typed [`Violation`]s.
//!
//! Wire shape is line-delimited JSON. Every message carries [`PROTOCOL_VERSION`]; a mismatch is
//! refused rather than guessed. Only dev/test builds compile the endpoint (ADR 0009).

use serde::{Deserialize, Serialize};

use crate::display::Rect;
use crate::health::SubsystemHealthEntry;
use crate::platform::SettingsTab;
use crate::settings_geometry::{GeometryViolationKind, SettingsGeometry};

/// Bumped whenever the wire shape changes. The gate record binds to this value.
pub const PROTOCOL_VERSION: u32 = 4;

/// One harness request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub version: u32,
    #[serde(flatten)]
    pub kind: RequestKind,
}

/// The three request shapes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RequestKind {
    /// Read product-authored state at one instant.
    Snapshot,
    /// Apply one typed command.
    Act { action: Action },
    /// Wait for one predicate with a timeout instead of sleeping.
    Wait {
        predicate: Predicate,
        timeout_ms: u32,
    },
}

/// One typed command. The first slice is the Settings surface.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "act", rename_all = "snake_case")]
pub enum Action {
    /// Open Settings through the product's normal status-menu path.
    Open,
    /// Close the Settings window.
    Close,
    /// Close and open again, the user's "gear/menu again" lifecycle.
    Reopen,
    /// Select one Settings tab, which shows its page.
    ShowPage { tab: SettingsTab },
    /// Resize the Settings window in points.
    Resize { width: f32, height: f32 },
    /// Simulate a system wake through the product's sleep/wake resync lifecycle (#118).
    ///
    /// When `sleep_ms > 0`, dispatches `SystemWillSleep` followed by `SystemDidWake` advanced
    /// by `sleep_ms`; when `0`, runs an immediate wake resync.
    SimulateWake {
        #[serde(default)]
        sleep_ms: u64,
    },
}

/// One wait condition, evaluated against fresh snapshots.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "predicate", rename_all = "snake_case")]
pub enum Predicate {
    /// Settings is open and ready.
    Open,
    /// No Settings window exists.
    Closed,
    /// The active page is laid out.
    PageReady,
    /// The named page is active and laid out.
    Page { tab: SettingsTab },
    /// The window is at this size within `tolerance` points.
    Size {
        width: f32,
        height: f32,
        tolerance: f32,
    },
}

/// Why the harness-facing check failed. Codes are stable; `label` is the log/report name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ViolationCode {
    Missing,
    Duplicate,
    Unexpected,
    EmptyFrame,
    OutsideDocument,
    Hidden,
    Transparent,
    DocumentHeight,
    ScrollFrame,
    GeometryMissing,
    FocusStale,
    FocusForeign,
    FocusHidden,
    FocusEmpty,
    FocusOffPage,
    FocusOffscreen,
    FocusTransparent,
}

impl ViolationCode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Duplicate => "duplicate",
            Self::Unexpected => "unexpected",
            Self::EmptyFrame => "empty-frame",
            Self::OutsideDocument => "outside-document",
            Self::Hidden => "hidden",
            Self::Transparent => "transparent",
            Self::DocumentHeight => "document-height",
            Self::ScrollFrame => "scroll-frame",
            Self::GeometryMissing => "geometry-missing",
            Self::FocusStale => "focus-stale",
            Self::FocusForeign => "focus-foreign",
            Self::FocusHidden => "focus-hidden",
            Self::FocusEmpty => "focus-empty",
            Self::FocusOffPage => "focus-off-page",
            Self::FocusOffscreen => "focus-offscreen",
            Self::FocusTransparent => "focus-transparent",
        }
    }
}

/// One failed invariant, naming its page and (when it is about one) its row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Violation {
    pub code: ViolationCode,
    pub page: Option<SettingsTab>,
    pub row: Option<String>,
    pub detail: String,
}

impl Violation {
    /// A compact, stable list entry for a report: `card-timing:hidden,scroll-frame`.
    pub fn summary(&self) -> String {
        let code = self.code.label();
        match &self.row {
            Some(row) => format!("{row}:{code}"),
            None => code.to_owned(),
        }
    }
}

/// Where the keyboard focus is, and whether it is somewhere the user can see.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FocusRole {
    /// No first responder or a window-level responder.
    #[default]
    None,
    /// A view inside the active Settings page document.
    PageControl,
    /// The sidebar table or one of its rows.
    Sidebar,
    /// A Settings view outside the page document (title bar, footer, ...).
    SettingsOther,
    /// A view belonging to another window (the notch overlay, another app).
    Foreign,
}

/// The Settings focus state at one instant. `in_settings` and the visibility flags are measured
/// against the live view tree; the check only applies them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SettingsFocus {
    pub app_active: bool,
    pub key: bool,
    pub main: bool,
    pub first_responder: Option<String>,
    pub role: FocusRole,
    /// The first responder belongs to the Settings window.
    pub in_settings: bool,
    /// The first responder is inside the active page document.
    pub in_page: bool,
    /// The focused control's frame intersects the visible clip.
    pub in_viewport: bool,
    pub hidden: bool,
    pub alpha: f64,
    /// The focused control's frame in page-document coordinates.
    pub frame: Option<Rect>,
}

/// The Settings surface of one snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SettingsSnapshot {
    pub open: bool,
    pub ready: bool,
    pub visible: bool,
    pub active_tab: Option<SettingsTab>,
    /// The live geometry, when a window and page exist. `None` while closed.
    pub geometry: Option<SettingsGeometry>,
    pub focus: SettingsFocus,
}

/// A product-authored snapshot. `violations` is the harness-facing invariant result for this
/// instant; it is derived from `settings`, never a second source of truth.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub version: u32,
    pub settings: SettingsSnapshot,
    pub violations: Vec<Violation>,
    /// Subsystem startup health (#119), populated by the serving host from
    /// [`crate::health::report`]. Empty when the host recorded none; absent from the
    /// wire in that case, and a snapshot written by an older build (no such field)
    /// reads as empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subsystems: Vec<SubsystemHealthEntry>,
}

impl Snapshot {
    /// Capture one snapshot and run the one check.
    pub fn capture(settings: SettingsSnapshot) -> Self {
        let violations = check(&settings);
        Self {
            version: PROTOCOL_VERSION,
            settings,
            violations,
            subsystems: Vec::new(),
        }
    }

    pub fn is_ok(&self) -> bool {
        self.violations.is_empty()
    }

    /// Stable report list: `card-timing:hidden,scroll-frame`.
    pub fn summary(&self) -> String {
        self.violations
            .iter()
            .map(Violation::summary)
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// One response for one request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub version: u32,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    pub fn snapshot(snapshot: Snapshot) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            ok: true,
            snapshot: Some(snapshot),
            error: None,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            ok: false,
            snapshot: None,
            error: Some(message.into()),
        }
    }
}

/// The invariant check for one snapshot: Settings page completeness plus focus.
///
/// Page completeness is the product's single [`settings_geometry::check`]. Focus adds the
/// harness-facing rule: a focused page control is present, framed, visible and inside the
/// page's visible clip; a closed window retains no Settings focus; a key Settings window does
/// not leave focus in another window.
pub fn check(snapshot: &SettingsSnapshot) -> Vec<Violation> {
    let mut violations = Vec::new();
    if snapshot.open {
        match &snapshot.geometry {
            Some(geometry) => {
                for violation in geometry.verdict().violations {
                    violations.push(map_geometry_violation(
                        violation.tab,
                        violation.row,
                        violation.kind,
                        violation.detail,
                    ));
                }
            }
            None => violations.push(Violation {
                code: ViolationCode::GeometryMissing,
                page: snapshot.active_tab,
                row: None,
                detail: String::from("Settings is open but has no geometry snapshot"),
            }),
        }
    }

    let focus = &snapshot.focus;
    let row = focus.first_responder.clone();
    if !snapshot.open && focus.in_settings {
        violations.push(Violation {
            code: ViolationCode::FocusStale,
            page: snapshot.active_tab,
            row: row.clone(),
            detail: String::from("a closed Settings window still owns the first responder"),
        });
    }
    if snapshot.open && focus.key && !focus.in_settings {
        violations.push(Violation {
            code: ViolationCode::FocusForeign,
            page: snapshot.active_tab,
            row: row.clone(),
            detail: String::from("the key Settings window's first responder is outside it"),
        });
    }
    if focus.role == FocusRole::PageControl {
        if focus.hidden {
            violations.push(Violation {
                code: ViolationCode::FocusHidden,
                page: snapshot.active_tab,
                row: row.clone(),
                detail: String::from("the focused page control is hidden"),
            });
        } else if !focus.alpha.is_finite() || focus.alpha < 0.99 {
            violations.push(Violation {
                code: ViolationCode::FocusTransparent,
                page: snapshot.active_tab,
                row: row.clone(),
                detail: format!("alpha={:.2}", focus.alpha),
            });
        }
        let empty = focus
            .frame
            .is_none_or(|frame| frame.width <= 0.5 || frame.height <= 0.5);
        if empty {
            violations.push(Violation {
                code: ViolationCode::FocusEmpty,
                page: snapshot.active_tab,
                row: row.clone(),
                detail: String::from("the focused page control has no measurable frame"),
            });
        }
        if !focus.in_page {
            violations.push(Violation {
                code: ViolationCode::FocusOffPage,
                page: snapshot.active_tab,
                row: row.clone(),
                detail: String::from("the focused page control is not in the page document"),
            });
        }
        if !focus.in_viewport {
            violations.push(Violation {
                code: ViolationCode::FocusOffscreen,
                page: snapshot.active_tab,
                row,
                detail: String::from("the focused page control is outside the visible clip"),
            });
        }
    }
    violations
}

/// Map the product's one page-completeness check into the wire vocabulary.
fn map_geometry_violation(
    tab: SettingsTab,
    row: Option<String>,
    kind: GeometryViolationKind,
    detail: String,
) -> Violation {
    let code = match kind {
        GeometryViolationKind::Missing => ViolationCode::Missing,
        GeometryViolationKind::Duplicate => ViolationCode::Duplicate,
        GeometryViolationKind::Unexpected => ViolationCode::Unexpected,
        GeometryViolationKind::EmptyFrame => ViolationCode::EmptyFrame,
        GeometryViolationKind::OutsideDocument => ViolationCode::OutsideDocument,
        GeometryViolationKind::Hidden => ViolationCode::Hidden,
        GeometryViolationKind::Transparent => ViolationCode::Transparent,
        GeometryViolationKind::DocumentHeight => ViolationCode::DocumentHeight,
        GeometryViolationKind::ScrollFrame => ViolationCode::ScrollFrame,
    };
    Violation {
        code,
        page: Some(tab),
        row,
        detail,
    }
}

/// Parse one request line, refusing a protocol version this build does not serve.
pub fn parse_request(line: &str) -> Result<Request, String> {
    let request: Request =
        serde_json::from_str(line).map_err(|error| format!("invalid request JSON: {error}"))?;
    if request.version != PROTOCOL_VERSION {
        return Err(format!(
            "protocol version {} does not match {}",
            request.version, PROTOCOL_VERSION
        ));
    }
    Ok(request)
}
