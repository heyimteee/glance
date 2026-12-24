//! Geometry and completeness of the live Settings window, as data.
//!
//! The macOS window snapshots its AppKit views into these types at each lifecycle event
//! (`settings.geometry` in the diagnostic log); [`SettingsGeometry::verdict`] is the one
//! completeness check. It is pure, so the same function runs in the product, in unit tests on
//! Linux, and in the harness once #103 exposes the snapshot through the typed seam.
//!
//! A page's **rows** are its top-level blocks in build order: the page header, section headers,
//! cards and notes. A page view that loses one of them (removed, detached or left hidden by a
//! deferred layout step) still scrolls; only this roster comparison notices.

use crate::display::Rect;
use crate::platform::SettingsTab;

/// Frames round to pixels; two rectangles within this distance are the same rectangle.
pub const FRAME_TOLERANCE: f32 = 0.5;

/// AppKit aligns a view's alignment rect, not its frame: a text field's frame can sit a couple
/// of points outside the stack's leading edge without being clipped. Structural clipping (the
/// bug this check exists for) is far larger, so the containment test allows this optical inset.
pub const EDGE_TOLERANCE: f32 = 4.0;

/// The visible pane scroll must fill the pane rect within one point; the frame is derived from
/// the window's layout on attach and after every resize, and a stale frame is tens of points off.
pub const SCROLL_TOLERANCE: f32 = 1.0;

/// Window parity constants for the native Settings panel (#198): default and minimum size,
/// and the sidebar width shared by the old and native layouts.
pub const SETTINGS_WINDOW_DEFAULT_WIDTH: f32 = 720.0;
pub const SETTINGS_WINDOW_DEFAULT_HEIGHT: f32 = 620.0;
pub const SETTINGS_WINDOW_MIN_WIDTH: f32 = 720.0;
pub const SETTINGS_WINDOW_MIN_HEIGHT: f32 = 500.0;
pub const SETTINGS_SIDEBAR_WIDTH: f32 = 222.0;

/// The page's inset from the detail panel's sides.
pub const PAGE_INSET_SIDE: f32 = 24.0;
/// The page's inset below the content layout guide's top (the titlebar band).
pub const PAGE_INSET_TOP: f32 = 8.0;
/// The page's inset above the content layout guide's bottom.
pub const PAGE_INSET_BOTTOM: f32 = 16.0;

/// The page column's width cap on a normal window: the existing one-column design.
pub const SINGLE_COLUMN_MAX_WIDTH: f32 = 760.0;
/// The page container's width cap on a large viewport: two equal columns plus [`TWO_COLUMN_GAP`].
pub const TWO_COLUMN_MAX_WIDTH: f32 = 1180.0;
/// The gutter between the two columns on a large viewport.
pub const TWO_COLUMN_GAP: f32 = 24.0;
/// The detail-panel width at which the page becomes two columns. The detail panel is the
/// window's content width minus the sidebar, so this is a window of about 1142 pt.
pub const WIDE_LAYOUT_BREAKPOINT: f32 = 920.0;

/// How a page lays its top-level rows out for the current detail width.
///
/// This is the one policy: the window derives it from the live detail width, checks it on every
/// resize, and only rebuilds the arrangement when the mode actually changes. Below the
/// [`WIDE_LAYOUT_BREAKPOINT`] the page is the exact existing one-column 760 pt page; at and above
/// it the page is two equal columns in an 1180 pt container.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SettingsLayoutMode {
    /// The existing vertical page stack, capped at [`SINGLE_COLUMN_MAX_WIDTH`].
    SingleColumn { max_width: f32 },
    /// Two equal-width columns separated by `column_gap`, capped at [`TWO_COLUMN_MAX_WIDTH`].
    TwoColumn { max_width: f32, column_gap: f32 },
}

impl SettingsLayoutMode {
    pub const fn is_two_column(self) -> bool {
        matches!(self, Self::TwoColumn { .. })
    }

    /// The widest the page's content column may be.
    pub const fn max_width(self) -> f32 {
        match self {
            Self::SingleColumn { max_width } | Self::TwoColumn { max_width, .. } => max_width,
        }
    }

    /// The gutter between the columns; zero for the one-column page.
    pub const fn column_gap(self) -> f32 {
        match self {
            Self::SingleColumn { .. } => 0.0,
            Self::TwoColumn { column_gap, .. } => column_gap,
        }
    }
}

/// The responsive page policy for a detail-panel width in points. Pure, so the macOS window and
/// the core tests agree on the one breakpoint. The default 720 pt window (498 pt detail) and the
/// 900 pt test window (678 pt detail) are both firmly below it.
pub fn page_layout_metrics(detail_width: f32) -> SettingsLayoutMode {
    if detail_width >= WIDE_LAYOUT_BREAKPOINT {
        SettingsLayoutMode::TwoColumn {
            max_width: TWO_COLUMN_MAX_WIDTH,
            column_gap: TWO_COLUMN_GAP,
        }
    } else {
        SettingsLayoutMode::SingleColumn {
            max_width: SINGLE_COLUMN_MAX_WIDTH,
        }
    }
}

/// The responsive page policy for a full Settings window width in points. The detail panel is
/// the window minus the [`SETTINGS_SIDEBAR_WIDTH`] sidebar, so the two-column branch begins at
/// a window width of about 1142 pt (920 pt of detail).
pub fn settings_window_layout_mode(window_width: f32) -> SettingsLayoutMode {
    let detail_width = (window_width - SETTINGS_SIDEBAR_WIDTH).max(0.0);
    page_layout_metrics(detail_width)
}

/// Restores the native panel's frame from the last saved frame, or returns the approved
/// 720x620 default centered in the screen's visible frame. Sizes clamp to the 720x500 minimum
/// and the frame is pulled back inside the visible frame so a disconnected display cannot
/// strand the panel offscreen.
pub fn restored_settings_window_frame(saved: Option<Rect>, visible: Rect) -> Rect {
    let visible_width = if visible.width.is_finite() && visible.width > 0.0 {
        visible.width
    } else {
        SETTINGS_WINDOW_DEFAULT_WIDTH
    };
    let visible_height = if visible.height.is_finite() && visible.height > 0.0 {
        visible.height
    } else {
        SETTINGS_WINDOW_DEFAULT_HEIGHT
    };
    let saved = saved.filter(|rect| {
        rect.x.is_finite()
            && rect.y.is_finite()
            && rect.width.is_finite()
            && rect.height.is_finite()
    });
    let width = saved
        .map_or(SETTINGS_WINDOW_DEFAULT_WIDTH, |rect| rect.width)
        .max(SETTINGS_WINDOW_MIN_WIDTH)
        .min(visible_width.max(SETTINGS_WINDOW_MIN_WIDTH));
    let height = saved
        .map_or(SETTINGS_WINDOW_DEFAULT_HEIGHT, |rect| rect.height)
        .max(SETTINGS_WINDOW_MIN_HEIGHT)
        .min(visible_height.max(SETTINGS_WINDOW_MIN_HEIGHT));
    let (x, y) = match saved {
        Some(rect) => (rect.x, rect.y),
        None => (
            visible.x + (visible_width - width) / 2.0,
            visible.y + (visible_height - height) / 2.0,
        ),
    };
    let max_x = (visible.x + visible_width - width).max(visible.x);
    let max_y = (visible.y + visible_height - height).max(visible.y);
    Rect::new(
        x.clamp(visible.x, max_x),
        y.clamp(visible.y, max_y),
        width,
        height,
    )
}

/// The one pane rectangle rule, in the detail panel's coordinates: [`PAGE_INSET_SIDE`] from
/// each side, and the content layout guide inset [`PAGE_INSET_TOP`] at the top and
/// [`PAGE_INSET_BOTTOM`] at the bottom. `detail` and `content_layout` must share a coordinate
/// space (the window's base coordinates); the result is relative to `detail`.
///
/// The macOS window calls this every time a page is attached and after every resize, and the
/// geometry snapshot calls it to derive the expected rectangle. No pane keeps a copied frame.
pub fn pane_rect(detail: Rect, content_layout: Rect) -> Rect {
    Rect::new(
        PAGE_INSET_SIDE,
        content_layout.y - detail.y + PAGE_INSET_BOTTOM,
        (detail.width - 2.0 * PAGE_INSET_SIDE).max(0.0),
        (content_layout.height - PAGE_INSET_TOP - PAGE_INSET_BOTTOM).max(0.0),
    )
}

/// One top-level block of a Settings page (header, section header, card or note).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SettingsRowGeometry {
    /// Stable row id (`page-header`, `card-timing`, ...), the name a failure report carries.
    pub id: String,
    /// Frame in the page document's coordinate space.
    pub frame: Rect,
    pub hidden: bool,
    pub alpha: f64,
}

/// One interactive control of a Settings page (`auto-switch`, `motion-speed`, ...).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SettingsControlGeometry {
    /// Stable control id, the name a failure report carries.
    pub id: String,
    /// Frame in the page document's coordinate space.
    pub frame: Rect,
    pub hidden: bool,
    pub alpha: f64,
    pub enabled: bool,
}

/// One built Settings page.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SettingsPageGeometry {
    pub tab: SettingsTab,
    /// The page has been laid out at least once; frames are meaningful only from then on.
    pub laid_out: bool,
    /// The page's scroll view frame (detail coordinates). Every laid-out page, visible or
    /// hidden, must fill the same pane rectangle: the frame is set when the page is installed,
    /// not on the user's first switch.
    pub scroll: Rect,
    /// The page document view's frame.
    pub document: Rect,
    /// The laid-out height of the page's content: the bottom of its lowest row. The document
    /// must be exactly this tall; a shorter or taller document is the blank-gap/clipped shape.
    pub content_height: f32,
    /// The height of the scroll clip the page is viewed through.
    pub clip_height: f32,
    /// Every row found in the live view tree, in build order.
    pub rows: Vec<SettingsRowGeometry>,
    /// Every row the page must render, in build order.
    pub expected_rows: Vec<String>,
    /// Every interactive control found in the live view tree, in view order.
    pub controls: Vec<SettingsControlGeometry>,
    /// Every control the page must render, in build order.
    pub expected_controls: Vec<String>,
}

/// The whole Settings window at one instant.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SettingsGeometry {
    pub active: SettingsTab,
    /// The effective appearance the window is drawn in.
    pub dark: bool,
    pub window: Rect,
    /// The window's content view frame (window coordinates).
    pub content: Rect,
    /// The detail panel frame (content coordinates).
    pub detail: Rect,
    /// The active page's scroll view frame (detail coordinates).
    pub scroll: Rect,
    /// The pane rectangle the window's own layout constraints compute for the active page
    /// (detail coordinates). The visible scroll must fill it; a copied stale frame leaves a
    /// blank band above or below the page.
    pub expected_scroll: Rect,
    pub pages: Vec<SettingsPageGeometry>,
}

/// Why a page failed the completeness check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeometryViolationKind {
    /// An expected row or control is absent from the live view tree.
    Missing,
    /// A row or control id appears more than once.
    Duplicate,
    /// A live element is not in the page's roster.
    Unexpected,
    /// Present but zero-sized in one axis.
    EmptyFrame,
    /// The element extends past the page document.
    OutsideDocument,
    /// A row or control on the active page is hidden (or detached by the stack).
    Hidden,
    /// A row or control on the active page is transparent.
    Transparent,
    /// The document height disagrees with the content height.
    DocumentHeight,
    /// The active page's scroll does not fill the pane rectangle the layout intends.
    ScrollFrame,
}

impl GeometryViolationKind {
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
        }
    }
}

/// One failed rule, naming its page and (when it is about one) its row.
#[derive(Clone, Debug, PartialEq)]
pub struct GeometryViolation {
    pub tab: SettingsTab,
    pub row: Option<String>,
    pub kind: GeometryViolationKind,
    /// Measured values, for the log line: never source text.
    pub detail: String,
}

/// The completeness verdict for one snapshot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GeometryVerdict {
    pub violations: Vec<GeometryViolation>,
}

impl GeometryVerdict {
    pub fn is_ok(&self) -> bool {
        self.violations.is_empty()
    }

    /// A compact, stable list for the log: `card-timing:hidden,document-height`.
    pub fn summary(&self) -> String {
        self.violations
            .iter()
            .map(|violation| match &violation.row {
                Some(row) => format!("{row}:{}", violation.kind.label()),
                None => violation.kind.label().to_owned(),
            })
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// The one completeness check: every row and control present, framed, inside the document and
/// visible, the document height equal to the content height, and the active page's scroll filling
/// the pane rectangle the window's layout computes.
///
/// Frame, visibility and height rules apply to the active page, the one the user is looking at.
/// Inactive pages are checked for their roster and for their scroll sitting at the pane rect
/// (a built page must not be waiting to be laid out on the click). A control that is
/// deliberately hidden (for example the Calendar CTA while access is authorized) is present in
/// the roster but skipped for framing.
pub fn check(geometry: &SettingsGeometry) -> GeometryVerdict {
    let mut verdict = GeometryVerdict::default();
    for page in &geometry.pages {
        check_roster(page, &mut verdict);
        check_control_roster(page, &mut verdict);
        if page.tab == geometry.active {
            check_active_page(page, &mut verdict);
            check_active_controls(page, &mut verdict);
        } else {
            check_inactive_scroll(page, geometry.expected_scroll, &mut verdict);
        }
    }
    check_active_scroll(geometry, &mut verdict);
    verdict
}

/// The active page's visible scroll must occupy exactly the pane rectangle the window's own
/// constraints compute (the hidden placeholder scroll). The visible pane keeps a frame copied
/// from that anchor at build time and never re-derives it, so a stale copy leaves the page
/// shifted and short — the user's "about 40% cropped" report.
fn check_active_scroll(geometry: &SettingsGeometry, verdict: &mut GeometryVerdict) {
    let Some(page) = geometry
        .pages
        .iter()
        .find(|page| page.tab == geometry.active)
    else {
        return;
    };
    let scroll = geometry.scroll;
    let expected = geometry.expected_scroll;
    let differs = (scroll.x - expected.x).abs() > SCROLL_TOLERANCE
        || (scroll.y - expected.y).abs() > SCROLL_TOLERANCE
        || (scroll.width - expected.width).abs() > SCROLL_TOLERANCE
        || (scroll.height - expected.height).abs() > SCROLL_TOLERANCE;
    if differs {
        verdict.violations.push(GeometryViolation {
            tab: page.tab,
            row: None,
            kind: GeometryViolationKind::ScrollFrame,
            detail: format!(
                "scroll={} expected={}",
                rect_field(scroll),
                rect_field(expected)
            ),
        });
    }
}

/// A hidden page is still a built page: its scroll frame is set when it is installed, so a
/// switch is a visibility toggle and never a first layout. A page that is only laid out at the
/// pane rect on the click pays that layout in the interaction budget; this is the invariant the
/// hidden tier measures. Unbuilt pages (`laid_out = false`) are mid-build and not checked.
fn check_inactive_scroll(
    page: &SettingsPageGeometry,
    expected: Rect,
    verdict: &mut GeometryVerdict,
) {
    if !page.laid_out {
        return;
    }
    let scroll = page.scroll;
    let differs = (scroll.x - expected.x).abs() > SCROLL_TOLERANCE
        || (scroll.y - expected.y).abs() > SCROLL_TOLERANCE
        || (scroll.width - expected.width).abs() > SCROLL_TOLERANCE
        || (scroll.height - expected.height).abs() > SCROLL_TOLERANCE;
    if differs {
        verdict.violations.push(GeometryViolation {
            tab: page.tab,
            row: None,
            kind: GeometryViolationKind::ScrollFrame,
            detail: format!(
                "scroll={} expected={}",
                rect_field(scroll),
                rect_field(expected)
            ),
        });
    }
}

impl SettingsGeometry {
    /// [`check`] for callers that already hold a snapshot.
    pub fn verdict(&self) -> GeometryVerdict {
        check(self)
    }

    /// The record written at every lifecycle event: window, content, detail, the active page's
    /// scroll frame, each built page's state and its document-vs-content heights, and the active
    /// page's per-row frame/visibility/alpha. Values avoid spaces so a line stays scannable;
    /// [`crate::diag`] quotes and escapes any that slip through.
    pub fn trace_fields(&self) -> Vec<(&'static str, String)> {
        let mut fields = vec![
            ("active", tab_label(self.active).to_owned()),
            (
                "appearance",
                if self.dark { "dark" } else { "light" }.to_owned(),
            ),
            ("window", rect_field(self.window)),
            ("content", rect_field(self.content)),
            ("detail", rect_field(self.detail)),
            ("scroll", rect_field(self.scroll)),
            ("scroll_expected", rect_field(self.expected_scroll)),
        ];
        for page in &self.pages {
            fields.push((
                "page",
                format!(
                    "{} laid_out={} scroll={} doc={:.1}x{:.1} content_h={:.1} clip_h={:.1} rows={}/{} controls={}/{}",
                    tab_label(page.tab),
                    page.laid_out,
                    rect_field(page.scroll),
                    page.document.width,
                    page.document.height,
                    page.content_height,
                    page.clip_height,
                    page.rows.len(),
                    page.expected_rows.len(),
                    page.controls.len(),
                    page.expected_controls.len()
                ),
            ));
        }
        if let Some(page) = self.pages.iter().find(|page| page.tab == self.active) {
            for row in &page.rows {
                fields.push((
                    "row",
                    format!(
                        "{}:{} {:.1},{:.1} {:.1}x{:.1} hidden={} alpha={:.2}",
                        tab_label(self.active),
                        row.id,
                        row.frame.x,
                        row.frame.y,
                        row.frame.width,
                        row.frame.height,
                        row.hidden,
                        row.alpha
                    ),
                ));
            }
            for control in &page.controls {
                fields.push((
                    "control",
                    format!(
                        "{}:{} {:.1},{:.1} {:.1}x{:.1} hidden={} alpha={:.2} enabled={}",
                        tab_label(self.active),
                        control.id,
                        control.frame.x,
                        control.frame.y,
                        control.frame.width,
                        control.frame.height,
                        control.hidden,
                        control.alpha,
                        control.enabled
                    ),
                ));
            }
        }
        fields
    }
}

/// Stable log names for the three tabs.
pub const fn tab_label(tab: SettingsTab) -> &'static str {
    match tab {
        SettingsTab::General => "general",
        SettingsTab::MediaAndCalendar => "media",
        SettingsTab::MemoryAndPerformance => "memory",
    }
}

fn rect_field(rect: Rect) -> String {
    format!(
        "{:.1},{:.1} {:.1}x{:.1}",
        rect.x, rect.y, rect.width, rect.height
    )
}

fn check_roster(page: &SettingsPageGeometry, verdict: &mut GeometryVerdict) {
    for expected in &page.expected_rows {
        if !page.rows.iter().any(|row| &row.id == expected) {
            verdict.violations.push(GeometryViolation {
                tab: page.tab,
                row: Some(expected.clone()),
                kind: GeometryViolationKind::Missing,
                detail: format!("expected {expected}"),
            });
        }
    }
    for row in &page.rows {
        let occurrences = page.rows.iter().filter(|other| other.id == row.id).count();
        if occurrences > 1 {
            verdict.violations.push(GeometryViolation {
                tab: page.tab,
                row: Some(row.id.clone()),
                kind: GeometryViolationKind::Duplicate,
                detail: format!("{occurrences} views named {}", row.id),
            });
        }
        if !page
            .expected_rows
            .iter()
            .any(|expected| expected == &row.id)
        {
            verdict.violations.push(GeometryViolation {
                tab: page.tab,
                row: Some(row.id.clone()),
                kind: GeometryViolationKind::Unexpected,
                detail: format!("{} is not in the page roster", row.id),
            });
        }
    }
}

fn check_control_roster(page: &SettingsPageGeometry, verdict: &mut GeometryVerdict) {
    for expected in &page.expected_controls {
        if !page.controls.iter().any(|control| &control.id == expected) {
            verdict.violations.push(GeometryViolation {
                tab: page.tab,
                row: Some(expected.clone()),
                kind: GeometryViolationKind::Missing,
                detail: format!("expected control {expected}"),
            });
        }
    }
    for control in &page.controls {
        let occurrences = page
            .controls
            .iter()
            .filter(|other| other.id == control.id)
            .count();
        if occurrences > 1 {
            verdict.violations.push(GeometryViolation {
                tab: page.tab,
                row: Some(control.id.clone()),
                kind: GeometryViolationKind::Duplicate,
                detail: format!("{occurrences} controls named {}", control.id),
            });
        }
        if !page
            .expected_controls
            .iter()
            .any(|expected| expected == &control.id)
        {
            verdict.violations.push(GeometryViolation {
                tab: page.tab,
                row: Some(control.id.clone()),
                kind: GeometryViolationKind::Unexpected,
                detail: format!("control {} is not in the page roster", control.id),
            });
        }
    }
}

/// A control is a setting the user can operate. Its frame must sit inside the page document,
/// whether or not the user has scrolled it into view; a control left outside the document is
/// the clipped-page shape and fails with its id instead of being skipped.
fn check_active_controls(page: &SettingsPageGeometry, verdict: &mut GeometryVerdict) {
    if !page.laid_out {
        return;
    }
    for control in &page.controls {
        // A hidden control is not the user-visible clipping defect (the Calendar CTA hides by
        // design when access is granted); it is still present in the roster above.
        if control.hidden {
            continue;
        }
        let frame = control.frame;
        let empty = frame.width <= FRAME_TOLERANCE || frame.height <= FRAME_TOLERANCE;
        if empty {
            verdict.violations.push(GeometryViolation {
                tab: page.tab,
                row: Some(control.id.clone()),
                kind: GeometryViolationKind::EmptyFrame,
                detail: format!("control frame={:.1}x{:.1}", frame.width, frame.height),
            });
            continue;
        }
        let outside = frame.x < -EDGE_TOLERANCE
            || frame.y < -FRAME_TOLERANCE
            || frame.x + frame.width > page.document.width + EDGE_TOLERANCE
            || frame.y + frame.height > page.document.height + FRAME_TOLERANCE;
        if outside {
            verdict.violations.push(GeometryViolation {
                tab: page.tab,
                row: Some(control.id.clone()),
                kind: GeometryViolationKind::OutsideDocument,
                detail: format!(
                    "control={:.1},{:.1} {:.1}x{:.1} document={:.1}x{:.1}",
                    frame.x,
                    frame.y,
                    frame.width,
                    frame.height,
                    page.document.width,
                    page.document.height
                ),
            });
        }
    }
}

fn check_active_page(page: &SettingsPageGeometry, verdict: &mut GeometryVerdict) {
    for row in &page.rows {
        if row.hidden {
            verdict.violations.push(GeometryViolation {
                tab: page.tab,
                row: Some(row.id.clone()),
                kind: GeometryViolationKind::Hidden,
                detail: "row is hidden".to_owned(),
            });
        }
        if !row.alpha.is_finite() || row.alpha < 0.99 {
            verdict.violations.push(GeometryViolation {
                tab: page.tab,
                row: Some(row.id.clone()),
                kind: GeometryViolationKind::Transparent,
                detail: format!("alpha={:.2}", row.alpha),
            });
        }
    }
    if !page.laid_out {
        return;
    }
    for row in &page.rows {
        let frame = row.frame;
        let empty = frame.width <= FRAME_TOLERANCE || frame.height <= FRAME_TOLERANCE;
        if empty {
            verdict.violations.push(GeometryViolation {
                tab: page.tab,
                row: Some(row.id.clone()),
                kind: GeometryViolationKind::EmptyFrame,
                detail: format!("frame={:.1}x{:.1}", frame.width, frame.height),
            });
            continue;
        }
        let outside = frame.x < -EDGE_TOLERANCE
            || frame.y < -FRAME_TOLERANCE
            || frame.x + frame.width > page.document.width + EDGE_TOLERANCE
            || frame.y + frame.height > page.document.height + FRAME_TOLERANCE;
        if outside {
            verdict.violations.push(GeometryViolation {
                tab: page.tab,
                row: Some(row.id.clone()),
                kind: GeometryViolationKind::OutsideDocument,
                detail: format!(
                    "row={:.1},{:.1} {:.1}x{:.1} document={:.1}x{:.1}",
                    frame.x,
                    frame.y,
                    frame.width,
                    frame.height,
                    page.document.width,
                    page.document.height
                ),
            });
        }
    }
    if (page.document.height - page.content_height).abs() > FRAME_TOLERANCE {
        verdict.violations.push(GeometryViolation {
            tab: page.tab,
            row: None,
            kind: GeometryViolationKind::DocumentHeight,
            detail: format!(
                "document={:.1} content={:.1}",
                page.document.height, page.content_height
            ),
        });
    }
}
