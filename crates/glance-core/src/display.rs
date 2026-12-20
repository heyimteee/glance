use serde::{Deserialize, Serialize};

use crate::config::{CompactPillLayout, FullscreenAutoHide};

/// Logical axis-aligned rectangle in top-down screen or overlay points.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

/// Pure, platform-independent snapshot of a macOS `NSScreen`'s display and notch metrics.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DisplayGeometry {
    /// Persistent display UUID (`CGDisplayCreateUUIDFromDisplayID` via ColorSync).
    pub uuid: String,
    /// Active macOS `CGDirectDisplayID`.
    pub display_id: u32,
    /// Human-readable display name when available.
    pub name: Option<String>,
    /// Full display frame in top-down logical points.
    pub frame: Rect,
    /// Visible desktop frame excluding menu bar & Dock, in top-down logical points.
    pub visible_frame: Rect,
    /// Backing scale factor (`2.0` on Retina).
    pub scale: f64,
    /// Hardware notch inset (`NSScreen.safeAreaInsets.top`). Zero on non-notched displays.
    pub safe_area_top: f32,
    /// Width of `NSScreen.auxiliaryTopLeftArea` left of the hardware notch. Zero if absent.
    pub aux_top_left_width: f32,
    /// Width of `NSScreen.auxiliaryTopRightArea` right of the hardware notch. Zero if absent.
    pub aux_top_right_width: f32,
    /// Whether this is the primary display (`NSScreen.screens[0]`).
    pub is_primary: bool,
}

impl DisplayGeometry {
    /// Horizontal tolerance added to the closed silhouette for the passive wake band.
    pub const WAKE_BAND_EXTRA_WIDTH: f32 = 48.0;
    /// Vertical tolerance added to the closed silhouette for the passive wake band.
    pub const WAKE_BAND_EXTRA_HEIGHT: f32 = 8.0;
    /// Inset from the wake band used once the pointer is already inside (hysteresis).
    pub const WAKE_BAND_HYSTERESIS_X: f32 = 6.0;
    /// Vertical hysteresis added to the wake band once the pointer is inside.
    pub const WAKE_BAND_HYSTERESIS_Y: f32 = 4.0;

    /// Exact closed concave notch silhouette in top-down global screen points.
    ///
    /// This stays the visual and interactive silhouette; only the passive wake monitor uses
    /// the wider band around it.
    pub fn top_edge_silhouette_rect(&self) -> Rect {
        let notch = NotchGeometry::from_display(self);
        let closed = NotchDimensions::closed(notch);
        let total_w = closed.total_width().min(self.frame.width);
        let x = self.frame.x + (self.frame.width - total_w) * 0.5;
        Rect::new(x, self.frame.y, total_w, closed.height)
    }

    /// Top-center passive wake band for this display in top-down global screen points.
    ///
    /// The band is slightly larger than the closed silhouette (about 48 pt wider and 8 pt
    /// taller) so a pointer landing just beside or below the notch still wakes Glance. The
    /// visible silhouette hit rect stays exact.
    pub fn top_edge_wake_rect(&self) -> Rect {
        Self::band_from_silhouette(
            self.top_edge_silhouette_rect(),
            Self::WAKE_BAND_EXTRA_WIDTH,
            Self::WAKE_BAND_EXTRA_HEIGHT,
        )
    }

    /// Exit band used while the pointer is already inside the wake zone.
    ///
    /// Slightly larger than [`Self::top_edge_wake_rect`] so jitter across the outer entry
    /// boundary cannot spam leave/enter events; a deliberate move away still leaves promptly.
    pub fn top_edge_hysteresis_rect(&self) -> Rect {
        Self::band_from_silhouette(
            self.top_edge_silhouette_rect(),
            Self::WAKE_BAND_EXTRA_WIDTH + 2.0 * Self::WAKE_BAND_HYSTERESIS_X,
            Self::WAKE_BAND_EXTRA_HEIGHT + Self::WAKE_BAND_HYSTERESIS_Y,
        )
    }

    fn band_from_silhouette(silhouette: Rect, extra_width: f32, extra_height: f32) -> Rect {
        Rect::new(
            silhouette.x - extra_width * 0.5,
            silhouette.y,
            (silhouette.width + extra_width).max(silhouette.width),
            silhouette.height + extra_height,
        )
    }

    /// Exact visible compact-pill shape in top-down global screen points.
    ///
    /// The 680 pt overlay canvas is mostly transparent; only the centered pill (both wings
    /// plus the notch core) takes pointer input. The passive hover band and the click-through
    /// boundary both use this rect, never the canvas. This is the shipped `Full` layout; use
    /// [`Self::compact_pill_rect_for_layout`] for the user's preference.
    pub fn compact_pill_rect(&self, geometry: NotchGeometry) -> Rect {
        self.compact_pill_rect_for_layout(geometry, CompactPillLayout::Full)
    }

    /// Exact visible shape of the compact music pill for one layout preference.
    ///
    /// The minimal layout has tighter wings, so the passive hover and click-through boundary
    /// must follow that width instead of keeping the full pill's 460 pt rect.
    pub fn compact_pill_rect_for_layout(
        &self,
        geometry: NotchGeometry,
        layout: CompactPillLayout,
    ) -> Rect {
        let dimensions = NotchDimensions::compact_pill_for_layout(geometry, layout);
        let width = dimensions.total_width().min(self.frame.width);
        let height = NotchDimensions::COMPACT_PILL_CANVAS_HEIGHT.min(self.frame.height);
        let x = self.frame.x + (self.frame.width - width) * 0.5;
        Rect::new(x, self.frame.y, width, height)
    }
}

/// Resolved hardware notch (or non-notched fallback) dimensions for a display.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NotchGeometry {
    /// Black core width between the left and right concave shoulders (logical points).
    pub width: f32,
    /// Closed notch height flush with the top edge of the display (logical points).
    pub height: f32,
    /// `true` when derived from a physical MacBook hardware notch (`safe_area_top > 0`).
    pub has_hardware_notch: bool,
    /// Height of the macOS menu bar on this display (logical points).
    pub menu_bar_height: f32,
}

/// Hardware-notch metrics injected into a notch-less primary display, so a test session on a
/// virtual display (Stage) resolves the same `NotchGeometry` as the real built-in panel.
/// Parsed from `GLANCE_SIMULATED_NOTCH="<safe_top>,<aux_left>,<aux_right>"` in logical points
/// (the built-in 14" panel at 1800x1169 reports `38,790,790`). Only harness (dev/test) builds
/// read it; the production bundle never compiles the reader.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SimulatedNotch {
    pub safe_area_top: f32,
    pub aux_top_left_width: f32,
    pub aux_top_right_width: f32,
}

impl SimulatedNotch {
    pub const ENV: &'static str = "GLANCE_SIMULATED_NOTCH";

    /// Parses `"<safe_top>,<aux_left>,<aux_right>"`. Every value must be finite and positive and
    /// the two auxiliary areas must leave a notch at least 120 pt wide on a 600 pt display.
    pub fn parse(value: &str) -> Option<Self> {
        let parts: Vec<f32> = value
            .split(',')
            .map(|p| p.trim().parse::<f32>().ok())
            .collect::<Option<Vec<_>>>()?;
        let [top, left, right] = parts.as_slice() else {
            return None;
        };
        let ok = |v: f32| v.is_finite() && v > 0.0 && v < 10_000.0;
        (ok(*top) && ok(*left) && ok(*right)).then_some(Self {
            safe_area_top: *top,
            aux_top_left_width: *left,
            aux_top_right_width: *right,
        })
    }

    /// Applies the simulation to a display that has no hardware notch. A display that already
    /// reports a notch is left untouched: the simulation never overrides real hardware.
    pub fn apply(&self, display: &mut DisplayGeometry) -> bool {
        if display.safe_area_top > 0.0 {
            return false;
        }
        display.safe_area_top = self.safe_area_top;
        display.aux_top_left_width = self.aux_top_left_width;
        display.aux_top_right_width = self.aux_top_right_width;
        true
    }
}

impl NotchGeometry {
    /// Default fallback core width on displays without a hardware notch.
    pub const DEFAULT_FALLBACK_WIDTH: f32 = 185.0;
    /// Default fallback height when neither hardware notch nor visible menu bar is present.
    pub const DEFAULT_FALLBACK_HEIGHT: f32 = 32.0;
    /// Small horizontal overlap matching macOS notch bezel tolerances.
    pub const HARDWARE_NOTCH_WIDTH_PADDING: f32 = 4.0;

    /// Computes closed notch geometry from a display's metrics, falling back cleanly on
    /// non-notched external monitors.
    pub fn from_display(display: &DisplayGeometry) -> Self {
        let has_hardware_notch = display.safe_area_top > 0.0;
        let menu_bar_height = (display.visible_frame.y - display.frame.y).max(0.0);

        let width = if has_hardware_notch
            && display.aux_top_left_width > 0.0
            && display.aux_top_right_width > 0.0
        {
            let raw =
                display.frame.width - display.aux_top_left_width - display.aux_top_right_width
                    + Self::HARDWARE_NOTCH_WIDTH_PADDING;
            let max_width = (display.frame.width * 0.5).max(120.0);
            raw.clamp(120.0, max_width)
        } else {
            Self::DEFAULT_FALLBACK_WIDTH
        };

        let height = if has_hardware_notch {
            display.safe_area_top
        } else if menu_bar_height > 0.0 {
            menu_bar_height
        } else {
            Self::DEFAULT_FALLBACK_HEIGHT
        };

        Self {
            width,
            height,
            has_hardware_notch,
            menu_bar_height,
        }
    }

    /// Sensible default geometry when no display snapshot is available yet (e.g., headless).
    pub const fn fallback() -> Self {
        Self {
            width: Self::DEFAULT_FALLBACK_WIDTH,
            height: Self::DEFAULT_FALLBACK_HEIGHT,
            has_hardware_notch: false,
            menu_bar_height: Self::DEFAULT_FALLBACK_HEIGHT,
        }
    }

    /// Representative MacBook Pro hardware notch geometry for deterministic headless scenes.
    pub const fn macbook_pro_default() -> Self {
        Self {
            width: 202.0,
            height: 38.0,
            has_hardware_notch: true,
            menu_bar_height: 38.0,
        }
    }
}

impl Default for NotchGeometry {
    fn default() -> Self {
        Self::fallback()
    }
}

/// Concrete visual dimensions for the concave notch shell in closed or expanded state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NotchDimensions {
    /// Width of the central bottom-rounded black core (between the two concave shoulders).
    pub core_width: f32,
    /// Vertical height of the notch silhouette flush against `y = 0`.
    pub height: f32,
    /// Radius (and square side length) of each concave top shoulder fillet.
    pub top_corner_radius: f32,
    /// Radius of the bottom-left and bottom-right corners of the central core.
    pub bottom_corner_radius: f32,
}

impl NotchDimensions {
    pub const CLOSED_TOP_RADIUS: f32 = 6.0;
    pub const CLOSED_BOTTOM_RADIUS: f32 = 14.0;

    /// Total width of the Tier 1 compact live-activity pill (including shoulders).
    ///
    /// Fills the `460 pt` pill symmetrically for a 202 pt MacBook housing: a 448 pt core plus
    /// two 6 pt concave shoulders leaves 123 pt per wing (vs 97 pt at 408 pt total) for the
    /// 24 pt artwork and the two-line title/artist block. The pill is independent of the
    /// overlay canvas width, which stays at 680 pt in every phase (#53).
    pub const COMPACT_PILL_MIN_TOTAL_WIDTH: f32 = 460.0;
    /// Maximum visual width of the compact live-activity pill, including shoulders.
    ///
    /// The pill keeps its 460 pt geometry even though its overlay canvas is 680 pt wide, so
    /// the wider canvas never stretches the compact layout.
    pub const COMPACT_PILL_MAX_TOTAL_WIDTH: f32 = 460.0;
    /// Horizontal wing padding added to the hardware notch core for compact live activities.
    ///
    /// `202 + 246 = 448 pt` core (`460 pt` total with the two 6 pt shoulders).
    pub const COMPACT_PILL_WING_EXTRA: f32 = 246.0;

    /// Core width each wing adds in the minimal compact layout.
    ///
    /// 48 pt per wing holds the 24 x 24 pt album cover and the 11.5 pt synth column with
    /// their inner padding, so the minimal pill is `geometry.width + 96 pt` of core instead of
    /// the full layout's `+246 pt`.
    pub const COMPACT_MINIMAL_WING_WIDTH: f32 = 48.0;

    /// Minimum total width of the Tier 1 compact battery alert pill (including shoulders),
    /// giving ~97 pt per wing outside a 202 pt MacBook hardware notch so status text on the
    /// left and percentage + gauge + bolt on the right never collide with the camera housing.
    pub const COMPACT_BATTERY_PILL_MIN_TOTAL_WIDTH: f32 = 408.0;
    /// Horizontal wing padding added to the hardware notch core for battery alert pills.
    pub const COMPACT_BATTERY_PILL_WING_EXTRA: f32 = 194.0;

    pub const EXPANDED_TOTAL_WIDTH: f32 = 640.0;
    pub const EXPANDED_HEIGHT: f32 = 190.0;
    pub const EXPANDED_TOP_RADIUS: f32 = 19.0;
    pub const EXPANDED_BOTTOM_RADIUS: f32 = 24.0;

    /// Warm Dormant canvas (`680 × 44` pt).
    ///
    /// The width matches the expanded overlay canvas so the panel origin never moves when the
    /// shell widens; only the height changes between phases (#53). Warm Dormant draws an empty
    /// transparent root, so the extra drawable width costs memory but paints nothing.
    pub const WARM_DORMANT_CANVAS_WIDTH: f32 = 680.0;
    pub const WARM_DORMANT_CANVAS_HEIGHT: f32 = 44.0;

    /// Compact canvas for Tier 1 live-activity pills (`680 × 52` pt).
    ///
    /// The width is the fixed overlay width, not the pill's visual width; the pill itself
    /// stays capped at [`Self::COMPACT_PILL_MAX_TOTAL_WIDTH`].
    pub const COMPACT_PILL_CANVAS_WIDTH: f32 = 680.0;
    pub const COMPACT_PILL_CANVAS_HEIGHT: f32 = 52.0;

    /// Compact canvas for Tier 1 transient battery alert pills (`680 × 52` pt).
    pub const COMPACT_BATTERY_PILL_CANVAS_WIDTH: f32 = 680.0;
    pub const COMPACT_BATTERY_PILL_CANVAS_HEIGHT: f32 = 52.0;

    /// Overlay canvas width giving horizontal spring-overshoot headroom while keeping
    /// all surrounding area click-through via `OverlayInput::Regions`.
    pub const OVERLAY_CANVAS_WIDTH: f32 = 680.0;
    /// Overlay canvas height giving vertical spring-overshoot headroom.
    pub const OVERLAY_CANVAS_HEIGHT: f32 = 220.0;

    pub const fn overlay_canvas_size() -> (f32, f32) {
        (Self::OVERLAY_CANVAS_WIDTH, Self::OVERLAY_CANVAS_HEIGHT)
    }

    pub const fn warm_dormant_canvas_size() -> (f32, f32) {
        (
            Self::WARM_DORMANT_CANVAS_WIDTH,
            Self::WARM_DORMANT_CANVAS_HEIGHT,
        )
    }

    pub const fn compact_pill_canvas_size() -> (f32, f32) {
        (
            Self::COMPACT_PILL_CANVAS_WIDTH,
            Self::COMPACT_PILL_CANVAS_HEIGHT,
        )
    }

    pub const fn compact_battery_pill_canvas_size() -> (f32, f32) {
        (
            Self::COMPACT_BATTERY_PILL_CANVAS_WIDTH,
            Self::COMPACT_BATTERY_PILL_CANVAS_HEIGHT,
        )
    }

    /// Closed notch silhouette dimensions sized to the active screen's notch geometry.
    pub const fn closed(geometry: NotchGeometry) -> Self {
        Self {
            core_width: geometry.width,
            height: geometry.height,
            top_corner_radius: Self::CLOSED_TOP_RADIUS,
            bottom_corner_radius: Self::CLOSED_BOTTOM_RADIUS,
        }
    }

    /// Compact live-activity pill dimensions flanking the closed notch (460 pt total width).
    ///
    /// The total is capped to [`Self::COMPACT_PILL_MAX_TOTAL_WIDTH`] independently of the
    /// wider 680 pt overlay canvas so every wing stays symmetric and visible; a wider hardware
    /// notch gets narrower (but equal) wings rather than a pill clipped by the canvas.
    pub const fn compact_pill(geometry: NotchGeometry) -> Self {
        let min_core = Self::COMPACT_PILL_MIN_TOTAL_WIDTH - 2.0 * Self::CLOSED_TOP_RADIUS;
        let max_core = Self::COMPACT_PILL_MAX_TOTAL_WIDTH - 2.0 * Self::CLOSED_TOP_RADIUS;
        let grown = geometry.width + Self::COMPACT_PILL_WING_EXTRA;
        let core_width = grown.max(min_core).min(max_core).max(geometry.width);
        Self {
            core_width,
            height: geometry.height,
            top_corner_radius: Self::CLOSED_TOP_RADIUS,
            bottom_corner_radius: Self::CLOSED_BOTTOM_RADIUS,
        }
    }

    /// Compact music-pill dimensions for one layout preference.
    ///
    /// `Full` is the shipped 460 pt pill. `Minimal` adds
    /// [`Self::COMPACT_MINIMAL_WING_WIDTH`] per wing (`geometry.width + 96 pt` of core, plus
    /// the two shoulders), capped at the full pill's maximum total width. `None` never enters
    /// the compact-music phase; it keeps the full dimensions so a battery alert's shared
    /// canvas math is unchanged.
    pub const fn compact_pill_for_layout(
        geometry: NotchGeometry,
        layout: CompactPillLayout,
    ) -> Self {
        match layout {
            CompactPillLayout::Full | CompactPillLayout::None => Self::compact_pill(geometry),
            CompactPillLayout::Minimal => {
                let max_core = Self::COMPACT_PILL_MAX_TOTAL_WIDTH - 2.0 * Self::CLOSED_TOP_RADIUS;
                let core_width = (geometry.width + 2.0 * Self::COMPACT_MINIMAL_WING_WIDTH)
                    .min(max_core)
                    .max(geometry.width);
                Self {
                    core_width,
                    height: geometry.height,
                    top_corner_radius: Self::CLOSED_TOP_RADIUS,
                    bottom_corner_radius: Self::CLOSED_BOTTOM_RADIUS,
                }
            }
        }
    }

    /// Compact transient battery-alert pill dimensions flanking the closed notch (~408 pt total).
    pub const fn compact_battery_pill(geometry: NotchGeometry) -> Self {
        let min_core = Self::COMPACT_BATTERY_PILL_MIN_TOTAL_WIDTH - 2.0 * Self::CLOSED_TOP_RADIUS;
        let grown = geometry.width + Self::COMPACT_BATTERY_PILL_WING_EXTRA;
        let core_width = if grown > min_core { grown } else { min_core };
        Self {
            core_width,
            height: geometry.height,
            top_corner_radius: Self::CLOSED_TOP_RADIUS,
            bottom_corner_radius: Self::CLOSED_BOTTOM_RADIUS,
        }
    }

    /// Expanded notch silhouette dimensions (`640 × 190` pt total width including shoulders).
    pub const fn expanded() -> Self {
        Self {
            core_width: Self::EXPANDED_TOTAL_WIDTH - 2.0 * Self::EXPANDED_TOP_RADIUS,
            height: Self::EXPANDED_HEIGHT,
            top_corner_radius: Self::EXPANDED_TOP_RADIUS,
            bottom_corner_radius: Self::EXPANDED_BOTTOM_RADIUS,
        }
    }

    /// Total horizontal span including both left and right concave shoulder fillets.
    pub const fn total_width(&self) -> f32 {
        self.core_width + 2.0 * self.top_corner_radius
    }

    /// Exact interactive `.hit()` bounding box centered horizontally at the top of a canvas.
    pub fn hit_rect_in_canvas(&self, canvas_width: f32) -> Rect {
        let total_w = self.total_width();
        let x = (canvas_width - total_w) * 0.5;
        Rect::new(x, 0.0, total_w, self.height)
    }
}

/// Converts an AppKit bottom-up `NSRect` (`x, y, width, height`) to top-down logical points
/// relative to the primary screen's height (`NSScreen.screens[0].frame.height`).
pub fn appkit_rect_to_top_down(
    primary_height: f32,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> Rect {
    Rect::new(x, primary_height - y - height, width, height)
}

/// Converts an AppKit bottom-up global `NSPoint` (`NSEvent::mouseLocation()`) to top-down
/// logical points relative to the primary screen's height.
pub const fn appkit_point_to_top_down(primary_height: f32, x: f32, y: f32) -> (f32, f32) {
    (x, primary_height - y)
}

/// Resolution outcome when selecting the target display for Glance's single overlay.
#[derive(Clone, Debug, PartialEq)]
pub enum DisplaySelection {
    /// Pinned to the user's configured `preferred_display_uuid`.
    Preferred(DisplayGeometry),
    /// Targeting the primary display (`preferred_display_uuid` is `None`).
    Primary(DisplayGeometry),
    /// Preferred display is currently unavailable; automatically fell back because
    /// `auto_switch_display == true`.
    Fallback(DisplayGeometry),
    /// No eligible display is connected (e.g., preferred display disconnected with
    /// `auto_switch_display == false`, or zero displays connected).
    Suspended,
}

impl DisplaySelection {
    pub fn display(&self) -> Option<&DisplayGeometry> {
        match self {
            Self::Preferred(d) | Self::Primary(d) | Self::Fallback(d) => Some(d),
            Self::Suspended => None,
        }
    }

    pub const fn is_suspended(&self) -> bool {
        matches!(self, Self::Suspended)
    }

    pub const fn is_fallback(&self) -> bool {
        matches!(self, Self::Fallback(_))
    }
}

/// Resolves which display Glance should target from the current connected display list.
///
/// - When `preferred_uuid` matches a connected display (ASCII case-insensitive), pins there.
/// - When `preferred_uuid` is disconnected and `auto_switch == true`, falls back to the
///   active display (`active_uuid`) if connected, else the primary display, else the first.
/// - When `preferred_uuid` is disconnected and `auto_switch == false`, returns `Suspended`.
/// - When `preferred_uuid` is `None` (or empty), targets the primary display (or first).
pub fn resolve_target_display(
    displays: &[DisplayGeometry],
    preferred_uuid: Option<&str>,
    auto_switch: bool,
    active_uuid: Option<&str>,
) -> DisplaySelection {
    if displays.is_empty() {
        return DisplaySelection::Suspended;
    }

    if let Some(pref) = preferred_uuid.filter(|s| !s.is_empty()) {
        if let Some(matched) = displays.iter().find(|d| d.uuid.eq_ignore_ascii_case(pref)) {
            return DisplaySelection::Preferred(matched.clone());
        }
        if !auto_switch {
            return DisplaySelection::Suspended;
        }
        let fallback = active_uuid
            .filter(|s| !s.is_empty())
            .and_then(|active| {
                displays
                    .iter()
                    .find(|d| d.uuid.eq_ignore_ascii_case(active))
            })
            .or_else(|| displays.iter().find(|d| d.is_primary))
            .or_else(|| displays.first());
        return match fallback {
            Some(display) => DisplaySelection::Fallback(display.clone()),
            None => DisplaySelection::Suspended,
        };
    }

    match displays
        .iter()
        .find(|d| d.is_primary)
        .or_else(|| displays.first())
    {
        Some(display) => DisplaySelection::Primary(display.clone()),
        None => DisplaySelection::Suspended,
    }
}

/// Full-screen occupancy snapshot for a single macOS display.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayFullscreenState {
    /// Persistent ColorSync display UUID matching [`DisplayGeometry::uuid`].
    pub display_uuid: String,
    /// `true` when a native macOS full-screen Space or borderless full-screen window
    /// occupies this display.
    pub is_fullscreen: bool,
    /// Bundle identifiers of full-screen app(s) occupying this display (primary app plus
    /// any Split View secondary tile apps).
    pub app_bundle_ids: Vec<String>,
}

/// Single revisioned snapshot of all display, focus and full-screen state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DisplaySnapshot {
    pub revision: u64,
    pub displays: Vec<DisplayGeometry>,
    pub active_display: Option<DisplayGeometry>,
    pub focused_display_uuid: Option<String>,
    pub fullscreen_states: Vec<DisplayFullscreenState>,
}

/// Single-copy ownership inventory for [`DisplayWorld`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayWorldInventory {
    pub displays_copies: usize,
    pub active_display_copies: usize,
    pub fullscreen_state_copies: usize,
}

impl DisplayWorldInventory {
    pub const fn total_copies(&self) -> usize {
        self.displays_copies + self.active_display_copies + self.fullscreen_state_copies
    }
}

/// Sole owner of connected displays, the target/active display, focused-display UUID and
/// per-display full-screen state.
///
/// Every mutation that actually changes state bumps `revision`; identical notifications are
/// strict no-ops, so observers and logs can diff on the revision instead of tracking their own
/// copies.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DisplayWorld {
    revision: u64,
    displays: Vec<DisplayGeometry>,
    focused_display_uuid: Option<String>,
    fullscreen_states: Vec<DisplayFullscreenState>,
    target_display: Option<DisplayGeometry>,
}

impl DisplayWorld {
    pub const fn new() -> Self {
        Self {
            revision: 0,
            displays: Vec::new(),
            focused_display_uuid: None,
            fullscreen_states: Vec::new(),
            target_display: None,
        }
    }

    pub const fn revision(&self) -> u64 {
        self.revision
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }

    /// Replaces the connected display list. Returns `true` when the list changed.
    pub fn apply_displays(&mut self, displays: Vec<DisplayGeometry>) -> bool {
        if self.displays == displays {
            return false;
        }
        self.displays = displays;
        self.bump_revision();
        true
    }

    /// Replaces the focused display UUID (`NSScreen.mainScreen`). Returns `true` on change.
    pub fn apply_focused_display(&mut self, display_uuid: Option<String>) -> bool {
        if self.focused_display_uuid == display_uuid {
            return false;
        }
        self.focused_display_uuid = display_uuid;
        self.bump_revision();
        true
    }

    /// Replaces per-display full-screen states. Returns `true` on change.
    pub fn apply_fullscreen_states(&mut self, states: Vec<DisplayFullscreenState>) -> bool {
        if self.fullscreen_states == states {
            return false;
        }
        self.fullscreen_states = states;
        self.bump_revision();
        true
    }

    /// Applies one observation batch from the native monitor atomically, bumping the revision
    /// at most once when any field differs.
    pub fn apply_observation(
        &mut self,
        displays: Vec<DisplayGeometry>,
        focused_display_uuid: Option<String>,
        fullscreen_states: Vec<DisplayFullscreenState>,
    ) -> bool {
        let changed = self.displays != displays
            || self.focused_display_uuid != focused_display_uuid
            || self.fullscreen_states != fullscreen_states;
        if !changed {
            return false;
        }
        self.displays = displays;
        self.focused_display_uuid = focused_display_uuid;
        self.fullscreen_states = fullscreen_states;
        self.bump_revision();
        true
    }

    /// Resolves and stores the target display using the current displays and focused UUID.
    pub fn resolve_target(
        &mut self,
        preferred_uuid: Option<&str>,
        auto_switch: bool,
    ) -> DisplaySelection {
        let selection = resolve_target_display(
            &self.displays,
            preferred_uuid,
            auto_switch,
            self.focused_display_uuid.as_deref(),
        );
        let next_target = selection.display().cloned();
        if next_target != self.target_display {
            self.target_display = next_target;
            self.bump_revision();
        }
        selection
    }

    /// Full revisioned snapshot (one owned copy in the world, one clone per read).
    pub fn snapshot(&self) -> DisplaySnapshot {
        DisplaySnapshot {
            revision: self.revision,
            displays: self.displays.clone(),
            active_display: self.target_display.clone(),
            focused_display_uuid: self.focused_display_uuid.clone(),
            fullscreen_states: self.fullscreen_states.clone(),
        }
    }

    pub fn displays(&self) -> &[DisplayGeometry] {
        &self.displays
    }

    pub fn active_display(&self) -> Option<&DisplayGeometry> {
        self.target_display.as_ref()
    }

    pub fn focused_display_uuid(&self) -> Option<&str> {
        self.focused_display_uuid.as_deref()
    }

    pub fn fullscreen_states(&self) -> &[DisplayFullscreenState] {
        &self.fullscreen_states
    }

    /// Whether the current target display hosts a full-screen Space/window.
    pub fn is_target_fullscreen(&self) -> bool {
        let Some(target) = self.target_display.as_ref() else {
            return false;
        };
        self.fullscreen_states.iter().any(|state| {
            state.is_fullscreen && state.display_uuid.eq_ignore_ascii_case(&target.uuid)
        })
    }

    /// Exact compact-pill hover/click-through shape for the target display.
    pub fn compact_pill_focus_rect(&self, layout: CompactPillLayout) -> Option<Rect> {
        let display = self
            .target_display
            .as_ref()
            .or_else(|| self.displays.first())?;
        let geometry = NotchGeometry::from_display(display);
        Some(display.compact_pill_rect_for_layout(geometry, layout))
    }

    /// Single-copy ownership inventory: one displays list, one active display, one full-screen
    /// list.
    pub const fn inventory(&self) -> DisplayWorldInventory {
        DisplayWorldInventory {
            displays_copies: 1,
            active_display_copies: 1,
            fullscreen_state_copies: 1,
        }
    }
}

/// Evaluates whether the closed compact pill should be auto-hidden on `active_display_uuid`
/// according to the user's [`FullscreenAutoHide`] preference.
pub fn should_auto_hide_for_fullscreen(
    policy: FullscreenAutoHide,
    active_display_uuid: Option<&str>,
    fullscreen_states: &[DisplayFullscreenState],
    now_playing_bundle_id: Option<&str>,
) -> bool {
    if policy == FullscreenAutoHide::Never {
        return false;
    }
    let Some(active_uuid) = active_display_uuid.filter(|s| !s.is_empty()) else {
        return false;
    };
    let Some(fs) = fullscreen_states
        .iter()
        .find(|s| s.is_fullscreen && s.display_uuid.eq_ignore_ascii_case(active_uuid))
    else {
        return false;
    };

    match policy {
        FullscreenAutoHide::Never => false,
        FullscreenAutoHide::AnyApp => true,
        FullscreenAutoHide::NowPlayingOnly => {
            let Some(playing_bid) = now_playing_bundle_id.filter(|s| !s.is_empty()) else {
                return false;
            };
            fs.app_bundle_ids
                .iter()
                .any(|bid| bid.eq_ignore_ascii_case(playing_bid))
        }
    }
}
