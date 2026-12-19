//! Tiny native elapsed/seek layer over the notch panel.
//!
//! A 1 Hz full Rune/Metal frame makes Apple Silicon's AGX/compositor pool dirty and has been
//! measured at ~135 MB. The expanded media card therefore keeps its static Rune tree and draws
//! only the moving elapsed/duration labels and seek fill through a small `NSView` of
//! `CATextLayer`/`CALayer` children attached to the overlay panel's content view.
//!
//! Invariants:
//! - `hitTest:` returns nil, so the existing Rune seek hit-region still receives drags.
//! - The view is a plain layer-backed `NSView`, never a `CAMetalLayer`: a 253×14 pt row at 2× is
//!   ~28 KB of backing store.
//! - The expanded row is updated by the UI's Rune poll at whole-second boundaries. The compact
//!   left wing is native-only: its elapsed digits are pre-rendered images, the seconds roll in
//!   a window-server `contents` animation, and a native tick only refreshes the prefix and its
//!   evidence. A Rune timer wake would invalidate the runtime and build a frame Rune never draws.
//! - The style (font, colors, track geometry) is passed in from `glance-ui`; this module never
//!   imports the theme.
//! - Hidden whenever the app hides it (compact/collapse/tab switch/paused) with no work.
//! - Retained hidden across prewarmed-panel reuse: it holds no window and no backing store, and
//!   the next install replaces it. [`clear_media_time_overlay`] is explicit teardown only, not a
//!   park path.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

#[cfg(not(target_os = "macos"))]
use glance_core::media_time::MediaTimeUpdate;

/// Y origin of the native row in its parent view's coordinate space.
///
/// Rune lays the card out top-down from the content view's top edge. A flipped AppKit parent
/// (winit's `WinitView` returns `isFlipped == true`) already uses that axis, so the row's `y` is
/// the view's frame origin. An unflipped parent is bottom-up, so the row's top edge must be
/// measured from the parent's bottom edge instead.
pub fn overlay_frame_origin_y(
    row_y: f32,
    row_height: f32,
    parent_height: f64,
    parent_is_flipped: bool,
) -> f64 {
    let row_y = f64::from(row_y);
    let row_height = f64::from(row_height);
    if parent_is_flipped {
        row_y
    } else {
        parent_height - row_y - row_height
    }
}

/// Converts a top-down offset inside the native view into its layer's bottom-up y.
///
/// The native `NSView` itself is **not** flipped, so its four sublayers keep a bottom-up axis
/// regardless of how the parent content view is oriented. The row's frame is the only value
/// that crosses the parent's coordinate system.
pub fn local_layer_y(top: f64, height: f64, view_height: f64) -> f64 {
    view_height - top - height
}

/// Returns true when the live view's AppKit frame has drifted away from the expected native frame.
///
/// Even with autoresizing disabled, comparing the current frame against the expected one makes
/// `apply_compact` self-healing if anything mutates the superview or frame between updates.
pub fn overlay_frame_drifted(current: [f64; 4], expected: [f64; 4]) -> bool {
    const EPS: f64 = 0.01;
    (current[0] - expected[0]).abs() > EPS
        || (current[1] - expected[1]).abs() > EPS
        || (current[2] - expected[2]).abs() > EPS
        || (current[3] - expected[3]).abs() > EPS
}

/// Downward optical nudge (in top-down points) so a digit row's cap-height centre aligns with
/// its `line_height` box (and the synth bars) instead of sitting high by half its unused
/// descender space. Applied identically to elapsed, slash and duration so all three share one
/// baseline.
pub fn compact_text_optical_nudge(ascender: f64, cap_height: f64, line_height: f64) -> f64 {
    if !(ascender.is_finite() && cap_height.is_finite() && line_height.is_finite())
        || ascender <= 0.0
        || cap_height <= 0.0
        || line_height <= 0.0
    {
        return 0.0;
    }
    let cap_centre = ascender - cap_height * 0.5;
    let target_centre = line_height * 0.5;
    (target_centre - cap_centre).clamp(0.0, 1.5)
}

/// Local x of the seek thumb inside the native view.
///
/// The thumb is centered on the fill's leading edge, clamped to the track, then moved by the
/// track's offset inside the row (the same `track.x - row.x` the fill layer uses). Missing that
/// offset draws the thumb from x = 0, over the elapsed label (#37 P1-3).
pub fn thumb_origin_x(
    track_x: f32,
    row_x: f32,
    track_width: f32,
    fill_width: f64,
    thumb: f64,
) -> f64 {
    let track_offset = f64::from(track_x - row_x);
    let track_width = f64::from(track_width);
    track_offset + (fill_width - thumb * 0.5).clamp(0.0, (track_width - thumb).max(0.0))
}

/// Counters and last native frame, for live probes and tests. Cheap atomics only.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MediaTimeOverlayStats {
    pub installed: bool,
    pub visible: bool,
    pub installs: u64,
    pub shows: u64,
    pub hides: u64,
    pub updates: u64,
    pub last_elapsed_ms: u64,
    pub last_duration_ms: u64,
    pub last_progress_bp: u64,
    /// Native row top in the Rune card's top-down points.
    pub row_top: f32,
    /// Parent content-view height used by the last apply.
    pub parent_height: f32,
    /// Whether that parent view was flipped (`WinitView` is).
    pub parent_flipped: bool,
    /// Frame origin actually assigned to the native view in parent coordinates.
    pub view_frame_y: f32,
    /// Frame origin that keeps the row at `row_top` in the parent's coordinates.
    pub expected_view_y: f32,
    /// Whether the last accepted frame was the compact left wing (not the expanded seek row).
    pub compact: bool,
    /// How many of the three compact bars carry a running window-server animation.
    pub synth_animating: u64,
    /// Bounded track-end probes fired since launch (#183).
    pub track_end_probes: u64,
    /// Whether the single settle-delayed track-end probe timer is armed.
    pub track_end_armed: bool,
}

/// Pure data view of the native layer for live tests and probes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaTimeOverlaySnapshot {
    pub visible: bool,
    pub hidden: bool,
    /// Whether the layer is showing the compact left wing.
    pub compact: bool,
    pub elapsed: String,
    pub duration: String,
    pub progress: f32,
    pub elapsed_secs: f64,
    pub sublayers: usize,
    /// Elapsed label frame in the native view's bottom-up points (`x, y, w, h`).
    pub elapsed_frame: [f32; 4],
    /// Duration label frame in the native view's bottom-up points (`x, y, w, h`).
    pub duration_frame: [f32; 4],
    /// Resolved native label font size in points.
    pub font_size: f32,
    /// Elapsed label alignment mode (`left`/`right`/`center`/…).
    pub elapsed_alignment: String,
    /// Duration label alignment mode (`left`/`right`/`center`/…).
    pub duration_alignment: String,
    /// Resolved elapsed label colour (`sRGB` components).
    pub elapsed_color: [f32; 4],
    /// Resolved duration label colour (`sRGB` components).
    pub duration_color: [f32; 4],
    /// Compact slash frame in the native view's bottom-up points (`x, y, w, h`).
    pub slash_frame: [f32; 4],
    /// Whether the compact slash layer is hidden.
    pub slash_hidden: bool,
    /// Resolved compact slash colour (`sRGB` components).
    pub slash_color: [f32; 4],
    /// The slash layer's current string.
    pub slash_string: String,
    /// Resolved fill colour of the first compact synth bar (all three share a colour).
    pub bar_color: [f32; 4],
    /// Whether the expanded seek fill is hidden (unknown elapsed position).
    pub fill_hidden: bool,
    /// Whether the expanded seek thumb is hidden (unknown elapsed position).
    pub thumb_hidden: bool,
    /// Compact synth bar frames in the native view's bottom-up points (`x, y, w, h`).
    pub bar_frames: [[f32; 4]; 3],
    /// Compact bars with a live `CAAnimation` attached.
    pub animating_bars: usize,
    /// Whether the expanded text layer is hidden (compact glyphs own the clock).
    pub elapsed_hidden: bool,
    /// Compact glyph layers currently visible.
    pub visible_glyphs: usize,
    /// The shared expanded text layers' current strings (diagnostic for blank-label races).
    pub elapsed_string: String,
    pub duration_string: String,
    /// The view's current alpha (compact crossfade value; 1.0 outside the fade window).
    pub alpha: f32,
}

static INSTALLED: AtomicBool = AtomicBool::new(false);
static VISIBLE: AtomicBool = AtomicBool::new(false);
static INSTALLS: AtomicU64 = AtomicU64::new(0);
static SHOWS: AtomicU64 = AtomicU64::new(0);
static HIDES: AtomicU64 = AtomicU64::new(0);
static UPDATES: AtomicU64 = AtomicU64::new(0);
static LAST_ELAPSED_MS: AtomicU64 = AtomicU64::new(0);
static LAST_DURATION_MS: AtomicU64 = AtomicU64::new(0);
static LAST_PROGRESS_BP: AtomicU64 = AtomicU64::new(0);
static ROW_TOP_BITS: AtomicU32 = AtomicU32::new(0);
static PARENT_HEIGHT_BITS: AtomicU32 = AtomicU32::new(0);
static VIEW_FRAME_Y_BITS: AtomicU32 = AtomicU32::new(0);
static EXPECTED_VIEW_Y_BITS: AtomicU32 = AtomicU32::new(0);
static PARENT_FLIPPED: AtomicBool = AtomicBool::new(false);
static COMPACT: AtomicBool = AtomicBool::new(false);
static SYNTH_ANIMATING: AtomicU64 = AtomicU64::new(0);
/// Whether the compact native one-shot label timer is armed (gate evidence).
static COMPACT_TIMER_ARMED: AtomicBool = AtomicBool::new(false);
/// Bounded track-end probes fired by the native layer since launch (#183).
static TRACK_END_PROBES: AtomicU64 = AtomicU64::new(0);
/// Whether the single settle-delayed track-end probe timer is armed.
static TRACK_END_ARMED: AtomicBool = AtomicBool::new(false);

/// Callback the app installs to probe Now Playing once at a track end (#183).
///
/// The native layer reaches a track end on the main thread from its own
/// one-shot timer, but it owns no media supervisor; the app wires this to the
/// same bounded probe a hover wake sends. Invoked at most once per
/// `(track, duration)` end (see core `TrackEndProbeGuard`), never as a loop.
pub type TrackEndCallback = std::sync::Arc<dyn Fn() + Send + Sync>;

static TRACK_END_CALLBACK: std::sync::Mutex<Option<TrackEndCallback>> = std::sync::Mutex::new(None);

/// Installs (or clears, with `None`) the track-end probe callback.
pub fn set_track_end_callback(callback: Option<TrackEndCallback>) {
    if let Ok(mut slot) = TRACK_END_CALLBACK.lock() {
        *slot = callback;
    }
}

/// Bounded track-end probes fired since launch.
pub fn track_end_probes() -> u64 {
    TRACK_END_PROBES.load(Ordering::Relaxed)
}

/// Whether the single settle-delayed track-end probe timer is armed.
pub fn track_end_probe_armed() -> bool {
    TRACK_END_ARMED.load(Ordering::Relaxed)
}

fn set_track_end_armed(armed: bool) {
    TRACK_END_ARMED.store(armed, Ordering::Relaxed);
}

/// Fires the installed track-end callback once and counts it.
fn fire_track_end_callback() {
    TRACK_END_PROBES.fetch_add(1, Ordering::Relaxed);
    let callback = TRACK_END_CALLBACK.lock().ok().and_then(|slot| slot.clone());
    if let Some(callback) = callback {
        callback();
    }
}

#[inline]
fn store_f32(slot: &AtomicU32, value: f32) {
    slot.store(value.to_bits(), Ordering::Relaxed);
}

#[inline]
fn load_f32(slot: &AtomicU32) -> f32 {
    f32::from_bits(slot.load(Ordering::Relaxed))
}

/// Whether the compact native label timer is armed right now. The gate asserts it is off while
/// hidden or paused and on while playing.
pub fn compact_timer_armed() -> bool {
    COMPACT_TIMER_ARMED.load(Ordering::Relaxed)
}

pub fn media_time_overlay_stats() -> MediaTimeOverlayStats {
    MediaTimeOverlayStats {
        installed: INSTALLED.load(Ordering::Relaxed),
        visible: VISIBLE.load(Ordering::Relaxed),
        installs: INSTALLS.load(Ordering::Relaxed),
        shows: SHOWS.load(Ordering::Relaxed),
        hides: HIDES.load(Ordering::Relaxed),
        updates: UPDATES.load(Ordering::Relaxed),
        last_elapsed_ms: LAST_ELAPSED_MS.load(Ordering::Relaxed),
        last_duration_ms: LAST_DURATION_MS.load(Ordering::Relaxed),
        last_progress_bp: LAST_PROGRESS_BP.load(Ordering::Relaxed),
        row_top: load_f32(&ROW_TOP_BITS),
        parent_height: load_f32(&PARENT_HEIGHT_BITS),
        parent_flipped: PARENT_FLIPPED.load(Ordering::Relaxed),
        view_frame_y: load_f32(&VIEW_FRAME_Y_BITS),
        expected_view_y: load_f32(&EXPECTED_VIEW_Y_BITS),
        compact: COMPACT.load(Ordering::Relaxed),
        synth_animating: SYNTH_ANIMATING.load(Ordering::Relaxed),
        track_end_probes: TRACK_END_PROBES.load(Ordering::Relaxed),
        track_end_armed: TRACK_END_ARMED.load(Ordering::Relaxed),
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::RefCell;

    use glance_core::display::Rect;
    use glance_core::media::format_media_time_into;
    use glance_core::media_time::{
        COMPACT_SYNTH_BARS, CompactMediaGeometry, CompactMediaTimeStyle, CompactSynth,
        MediaTimeFrame, MediaTimeGeometry, MediaTimeStyle, MediaTimeUpdate, RgbaSrgb,
        TRACK_END_SETTLE_SECS, TrackEndProbeGuard, clamp_elapsed_to_duration, clamp_playback_rate,
        compact_synth_key_times, compact_time_line_height, next_compact_tick,
    };
    use objc2::rc::{Retained, Weak};
    use objc2::runtime::{AnyObject, NSObjectProtocol};
    use objc2::{
        AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
    };
    use objc2_app_kit::{
        NSAutoresizingMaskOptions, NSBitmapImageFileType, NSBitmapImageRep,
        NSBitmapImageRepPropertyKey, NSColor, NSDeviceRGBColorSpace, NSFont, NSFontAttributeName,
        NSFontWeightBold, NSFontWeightMedium, NSFontWeightRegular, NSFontWeightSemibold,
        NSForegroundColorAttributeName, NSGraphicsContext, NSView, NSWindow,
    };
    use objc2_core_foundation::CGFloat;
    use objc2_core_graphics::{CGColor, CGContext, CGImage};
    use objc2_foundation::{
        NSArray, NSAttributedString, NSDictionary, NSMutableAttributedString, NSNumber, NSObject,
        NSPoint, NSRect, NSSize, NSString, NSTimer,
    };
    use objc2_quartz_core::{
        CAKeyframeAnimation, CALayer, CAMediaTiming, CATextLayer, CATransaction, CATransform3D,
        kCAAlignmentCenter, kCAAlignmentLeft, kCAAlignmentRight, kCATruncationNone,
    };
    use std::cell::Cell;
    use std::sync::atomic::Ordering;

    use super::MediaTimeOverlaySnapshot;
    use super::{
        COMPACT, COMPACT_TIMER_ARMED, EXPECTED_VIEW_Y_BITS, HIDES, INSTALLED, INSTALLS,
        LAST_DURATION_MS, LAST_ELAPSED_MS, LAST_PROGRESS_BP, PARENT_FLIPPED, PARENT_HEIGHT_BITS,
        ROW_TOP_BITS, SHOWS, SYNTH_ANIMATING, UPDATES, VIEW_FRAME_Y_BITS, VISIBLE,
        compact_text_optical_nudge, local_layer_y, overlay_frame_drifted, overlay_frame_origin_y,
        store_f32, thumb_origin_x,
    };

    /// Row height of the Rune scrubber row, used for vertically centering native labels.
    const LABEL_LINE_HEIGHT: f64 = 12.0;

    /// Compact elapsed cells (enough for `HH:MM:SS`; longer strings use the text layer).
    const COMPACT_GLYPH_CELLS: usize = 8;
    /// Glyph image slots: `0`-`9`, colon, dash.
    const COMPACT_GLYPH_IMAGES: usize = 12;
    const GLYPH_COLON: usize = 10;
    const GLYPH_DASH: usize = 11;

    struct MediaTimeIvars {
        elapsed: Retained<CATextLayer>,
        /// The compact `/` between elapsed and duration. Expanded mode hides it.
        slash: Retained<CATextLayer>,
        /// Compact elapsed digits as pre-rendered images. The clock tick swaps only the
        /// changed slots, so no `CATextLayer` re-lays-out the string every second.
        compact_glyphs: [Retained<CALayer>; COMPACT_GLYPH_CELLS],
        /// Glyph images for `0`-`9`, colon and dash (see [`COMPACT_GLYPH_IMAGES`]).
        compact_glyph_images: RefCell<Vec<Option<Retained<CGImage>>>>,
        compact_glyph_digit_width: Cell<f64>,
        compact_glyph_colon_width: Cell<f64>,
        compact_glyph_dash_width: Cell<f64>,
        /// Compact elapsed box in view-local points, set by the geometry pass.
        compact_glyph_box: Cell<[f64; 4]>,
        /// Last compact text laid out as glyph images, for change-only updates.
        compact_glyph_text: RefCell<String>,
        /// Shared top-down optical nudge so elapsed, slash and duration cap-heights centre on
        /// the synth bars rather than sitting high by unused descender space.
        compact_text_nudge: Cell<f64>,
        /// Whether the compact clock is shown. False in the minimal pill: the synth bars keep
        /// animating but no time layer is visible and no label timer is armed.
        compact_time_visible: Cell<bool>,
        /// Last compact crossfade opacity applied to the view alpha (1.0 in steady state).
        compact_opacity: Cell<f32>,
        duration: Retained<CATextLayer>,
        fill: Retained<CALayer>,
        thumb: Retained<CALayer>,
        /// Three compact synth bars. Always present (hidden in the expanded mode) so switching
        /// modes never adds or removes layers.
        bars: [Retained<CALayer>; COMPACT_SYNTH_BARS],
        compact: Cell<bool>,
        style: RefCell<Option<MediaTimeStyle>>,
        compact_style: RefCell<Option<CompactMediaTimeStyle>>,
        /// Last compact geometry applied, so the 1 Hz label tick never re-frames the view or
        /// its seven layers; only a real layout change pays that AppKit work.
        compact_geometry: RefCell<Option<CompactMediaGeometry>>,
        synth: RefCell<Option<CompactSynth>>,
        frame: RefCell<Option<MediaTimeFrame>>,
        /// One-shot native tick for the compact elapsed label (`None` while paused/hidden).
        compact_timer: RefCell<Option<Retained<NSTimer>>>,
        /// Reused weak timer target; the timer never retains the view.
        compact_target: RefCell<Option<Retained<CompactTickTarget>>>,
        /// Elapsed position and wall instant the next compact tick advances from.
        compact_base: Cell<Option<(f64, std::time::Instant)>>,
        /// Single bounded track-end probe guard for this view (#183).
        track_end_probe: RefCell<TrackEndProbeGuard>,
        /// The one settle-delayed track-end probe timer (`None` unless armed).
        track_end_timer: RefCell<Option<Retained<NSTimer>>>,
    }

    define_class!(
            #[unsafe(super(NSView))]
            #[thread_kind = MainThreadOnly]
            #[name = "GlanceMediaTimeOverlayView"]
            #[ivars = MediaTimeIvars]
            struct GlanceMediaTimeOverlayView;

            unsafe impl NSObjectProtocol for GlanceMediaTimeOverlayView {}

            impl GlanceMediaTimeOverlayView {
                /// The overlay is purely visual: every pointer event reaches the Rune seek bar.
                #[unsafe(method(hitTest:))]
                fn hit_test(&self, _point: NSPoint) -> *mut NSView {
                    crate::objc_guard::guarded(
                        "media_time.hit_test",
                        std::ptr::null_mut(),
                        std::ptr::null_mut,
                    )
                }

                #[unsafe(method(isOpaque))]
                fn is_opaque(&self) -> bool {
                    crate::objc_guard::guarded("media_time.is_opaque", false, || false)
                }

        }
    );

    struct CompactTickTargetIvars {
        view: Weak<GlanceMediaTimeOverlayView>,
    }

    define_class!(
        /// Weak NSTimer target: the timer never retains its view, so hide/teardown cannot
        /// leave a ticking cycle behind.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "GlanceCompactTickTarget"]
        #[ivars = CompactTickTargetIvars]
        struct CompactTickTarget;

        impl CompactTickTarget {
            #[unsafe(method(compactTick:))]
            fn compact_tick(&self, timer: &NSTimer) {
                crate::objc_guard::guarded_void("compact_tick", || {
                    let Some(view) = self.ivars().view.load() else {
                        timer.invalidate();
                        return;
                    };
                    view.compact_tick();
                });
            }

            #[unsafe(method(trackEndTick:))]
            fn track_end_tick(&self, timer: &NSTimer) {
                crate::objc_guard::guarded_void("track_end_tick", || {
                    let Some(view) = self.ivars().view.load() else {
                        timer.invalidate();
                        return;
                    };
                    view.track_end_tick();
                });
            }
        }
    );

    impl CompactTickTarget {
        fn new(mtm: MainThreadMarker, view: &GlanceMediaTimeOverlayView) -> Retained<Self> {
            let this = mtm.alloc().set_ivars(CompactTickTargetIvars {
                view: Weak::new(view),
            });
            // SAFETY: `NSObject`'s designated initializer runs on a freshly allocated proxy.
            unsafe { msg_send![super(this), init] }
        }
    }

    impl GlanceMediaTimeOverlayView {
        fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
            // SAFETY: `kCAAlignmentLeft` is an immutable QuartzCore string constant.
            let elapsed = make_text_layer(unsafe { kCAAlignmentLeft });
            // SAFETY: `kCAAlignmentCenter` is an immutable QuartzCore string constant.
            let slash = make_text_layer(unsafe { kCAAlignmentCenter });
            set_text(&slash, "/");
            // SAFETY: `kCAAlignmentRight` is an immutable QuartzCore string constant.
            let duration = make_text_layer(unsafe { kCAAlignmentRight });
            let fill = make_shape_layer();
            let thumb = make_shape_layer();
            let bars = std::array::from_fn(|_| make_bar_layer());
            let compact_glyphs = std::array::from_fn(|_| {
                let layer = CALayer::new();
                layer.setContentsScale(2.0);
                layer.setHidden(true);
                layer
            });
            let this = mtm.alloc().set_ivars(MediaTimeIvars {
                elapsed,
                slash,
                compact_glyphs,
                compact_glyph_images: RefCell::new(Vec::new()),
                compact_glyph_digit_width: Cell::new(0.0),
                compact_glyph_colon_width: Cell::new(0.0),
                compact_glyph_dash_width: Cell::new(0.0),
                compact_glyph_box: Cell::new([0.0; 4]),
                compact_glyph_text: RefCell::new(String::new()),
                compact_text_nudge: Cell::new(0.0),
                compact_time_visible: Cell::new(true),
                compact_opacity: Cell::new(1.0),
                duration,
                fill,
                thumb,
                bars,
                compact: Cell::new(false),
                style: RefCell::new(None),
                compact_style: RefCell::new(None),
                compact_geometry: RefCell::new(None),
                synth: RefCell::new(None),
                frame: RefCell::new(None),
                compact_timer: RefCell::new(None),
                compact_target: RefCell::new(None),
                compact_base: Cell::new(None),
                track_end_probe: RefCell::new(TrackEndProbeGuard::new()),
                track_end_timer: RefCell::new(None),
            });
            // SAFETY: `NSView`'s designated initializer runs on a freshly allocated subclass
            // whose ivars were initialized through `set_ivars`.
            let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
            view.setWantsLayer(true);
            if let Some(root) = view.layer() {
                root.setMasksToBounds(false);
                let ivars = view.ivars();
                root.addSublayer(&ivars.elapsed);
                root.addSublayer(&ivars.slash);
                root.addSublayer(&ivars.duration);
                for glyph in &ivars.compact_glyphs {
                    root.addSublayer(glyph);
                }
                root.addSublayer(&ivars.fill);
                root.addSublayer(&ivars.thumb);
                for bar in &ivars.bars {
                    bar.setHidden(true);
                    root.addSublayer(bar);
                }
            }
            view.setHidden(true);
            view
        }

        fn apply(
            &self,
            style: &MediaTimeStyle,
            geometry: &MediaTimeGeometry,
            frame: &MediaTimeFrame,
        ) {
            CATransaction::begin();
            CATransaction::setDisableActions(true);

            self.stop_compact_timer();
            self.stop_track_end_timer();
            self.enter_mode(false);
            self.apply_style(style);
            self.stop_synth();
            let ivars = self.ivars();
            // The expanded row owns the shared text layer; never leave a compact glyph slot
            // painting over the labels after a mode switch.
            for glyph in &ivars.compact_glyphs {
                glyph.setHidden(true);
            }
            ivars.elapsed.setHidden(false);
            ivars.slash.setHidden(true);
            ivars.fill.setHidden(!frame.elapsed_known);
            ivars.thumb.setHidden(!frame.elapsed_known);
            ivars.duration.setHidden(false);
            for bar in &ivars.bars {
                bar.setHidden(true);
            }

            // Anchor this view over the whole scrubber row. Rune reports the row top-down; the
            // panel's content view is winit's flipped `WinitView`, so the row's `y` is already
            // the frame origin there. An unflipped parent needs the bottom-up conversion.
            // SAFETY: the view is attached to the live panel's content view on the main thread.
            let parent = unsafe { self.superview() };
            let parent_height = parent
                .as_ref()
                .map(|parent| parent.bounds().size.height)
                .unwrap_or(geometry.scrubber.height as f64);
            let parent_flipped = parent.as_ref().is_some_and(|parent| parent.isFlipped());
            let row = geometry.scrubber;
            let assigned_y =
                overlay_frame_origin_y(row.y, row.height, parent_height, parent_flipped);
            let expected_y = if parent_flipped {
                f64::from(row.y)
            } else {
                parent_height - f64::from(row.y + row.height)
            };
            // Diagnostic-only placement evidence for #30/#33/#37 (cheap relaxed atomics).
            store_f32(&ROW_TOP_BITS, row.y);
            store_f32(&PARENT_HEIGHT_BITS, parent_height as f32);
            store_f32(&VIEW_FRAME_Y_BITS, assigned_y as f32);
            store_f32(&EXPECTED_VIEW_Y_BITS, expected_y as f32);
            PARENT_FLIPPED.store(parent_flipped, Ordering::Relaxed);
            self.setFrame(NSRect::new(
                NSPoint::new(row.x as f64, assigned_y),
                NSSize::new(row.width as f64, row.height as f64),
            ));

            let scale = self
                .window()
                .map(|window| window.backingScaleFactor())
                .unwrap_or(2.0);
            for layer in [
                &*ivars.elapsed,
                &*ivars.duration,
                &*ivars.fill,
                &*ivars.thumb,
            ] {
                layer.setContentsScale(scale);
            }

            let label_h = LABEL_LINE_HEIGHT.min(row.height as f64);
            let label_top = (f64::from(row.height) - label_h) * 0.5;
            ivars
                .elapsed
                .setFrame(local_rect(row, geometry.elapsed, label_top, label_h));
            ivars
                .duration
                .setFrame(local_rect(row, geometry.duration, label_top, label_h));

            let track = geometry.track;
            let track_w = f64::from(track.width);
            let fill_w = track_w * f64::from(frame.progress.clamp(0.0, 1.0));
            ivars.fill.setFrame(local_rect(
                row,
                Rect::new(track.x, track.y, fill_w as f32, track.height),
                0.0,
                f64::from(track.height),
            ));
            let thumb = f64::from(style.thumb_size);
            let thumb_x = thumb_origin_x(track.x, row.x, track.width, fill_w, thumb);
            let thumb_top = f64::from(track.y) + (f64::from(track.height) - thumb) * 0.5;
            ivars.thumb.setFrame(NSRect::new(
                NSPoint::new(
                    thumb_x,
                    local_layer_y(thumb_top - f64::from(row.y), thumb, f64::from(row.height)),
                ),
                NSSize::new(thumb, thumb),
            ));

            // Always write the shared text layers. After a compact->expanded switch the frame
            // can be unchanged, but the compact mode owned the clock through its glyph slots
            // and the expanded text layer was hidden with an empty/stale string.
            set_text(&ivars.elapsed, &frame.elapsed_text);
            set_text(&ivars.duration, &frame.duration_text);

            // The expanded row is never crossfaded: clear any compact fade alpha.
            if ivars.compact_opacity.get() != 1.0 {
                self.setAlphaValue(1.0);
                ivars.compact_opacity.set(1.0);
            }
            self.setHidden(false);
            CATransaction::commit();

            *self.ivars().frame.borrow_mut() = Some(frame.clone());
            VISIBLE.store(true, Ordering::Relaxed);
            SHOWS.fetch_add(1, Ordering::Relaxed);
            UPDATES.fetch_add(1, Ordering::Relaxed);
            LAST_ELAPSED_MS.store(
                (frame.elapsed_secs.max(0.0) * 1000.0) as u64,
                Ordering::Relaxed,
            );
            LAST_DURATION_MS.store(
                (frame.duration_secs.max(0.0) * 1000.0) as u64,
                Ordering::Relaxed,
            );
            LAST_PROGRESS_BP.store(
                (frame.progress.clamp(0.0, 1.0) * 10_000.0) as u64,
                Ordering::Relaxed,
            );
            COMPACT.store(false, Ordering::Relaxed);
        }

        /// Switches the shared elapsed/duration layers between the expanded and compact modes.
        ///
        /// Both modes write the same two text layers, so a stale per-mode style cache would keep
        /// the other mode's font, colour and alignment after a switch. The cache is keyed by the
        /// active mode: entering a different mode invalidates both caches and the next style
        /// apply writes every attribute again.
        fn enter_mode(&self, compact: bool) {
            let ivars = self.ivars();
            if ivars.compact.get() == compact {
                // A compact label tick can leave the glyph slots visible and the text layer
                // hidden without changing the mode flag. An expanded apply must always restore
                // its own text layer, otherwise the compact clock paints over the seek row.
                if !compact {
                    for glyph in &ivars.compact_glyphs {
                        glyph.setHidden(true);
                    }
                    ivars.elapsed.setHidden(false);
                    ivars.slash.setHidden(true);
                }
                return;
            }
            *ivars.style.borrow_mut() = None;
            *ivars.compact_style.borrow_mut() = None;
            *ivars.compact_geometry.borrow_mut() = None;
            for glyph in &ivars.compact_glyphs {
                glyph.removeAllAnimations();
                glyph.setHidden(true);
            }
            ivars.elapsed.setHidden(false);
            ivars.slash.setHidden(true);
            ivars.compact.set(compact);
        }

        fn apply_style(&self, style: &MediaTimeStyle) {
            let ivars = self.ivars();
            if ivars.style.borrow().as_ref() == Some(style) {
                return;
            }
            let font = resolved_font_parts(&style.font_family, style.font_size, style.font_weight);
            set_text_font(&ivars.elapsed, &font, style.font_size);
            set_text_font(&ivars.duration, &font, style.font_size);
            // SAFETY: the alignment constants are immutable QuartzCore strings.
            let left = unsafe { kCAAlignmentLeft };
            // SAFETY: the alignment constants are immutable QuartzCore strings.
            let right = unsafe { kCAAlignmentRight };
            ivars.elapsed.setAlignmentMode(left);
            ivars.duration.setAlignmentMode(right);
            set_text_color(&ivars.elapsed, style.elapsed_color);
            set_text_color(&ivars.duration, style.duration_color);
            set_layer_color(&ivars.fill, style.fill_color);
            set_layer_color(&ivars.thumb, style.thumb_color);
            ivars.fill.setCornerRadius(f64::from(style.corner_radius));
            ivars
                .thumb
                .setCornerRadius(f64::from(style.thumb_size) * 0.5);
            *self.ivars().style.borrow_mut() = Some(style.clone());
        }

        fn apply_compact_style(&self, style: &CompactMediaTimeStyle) {
            let ivars = self.ivars();
            if ivars.compact_style.borrow().as_ref() == Some(style) {
                return;
            }
            let font = resolved_font_parts(&style.font_family, style.font_size, style.font_weight);
            set_text_font(&ivars.elapsed, &font, style.font_size);
            set_text_font(&ivars.slash, &font, style.font_size);
            set_text_font(&ivars.duration, &font, style.font_size);
            // Rune lays the compact elapsed label with `.align(End)`, the slash centred and the
            // duration left-aligned right after it; the shared text layers are left/right in
            // expanded mode, so each mode owns the alignment.
            // SAFETY: the alignment constants are immutable QuartzCore strings.
            let right = unsafe { kCAAlignmentRight };
            // SAFETY: the alignment constants are immutable QuartzCore strings.
            let center = unsafe { kCAAlignmentCenter };
            // SAFETY: the alignment constants are immutable QuartzCore strings.
            let left = unsafe { kCAAlignmentLeft };
            ivars.elapsed.setAlignmentMode(right);
            ivars.slash.setAlignmentMode(center);
            ivars.duration.setAlignmentMode(left);
            set_text_color(&ivars.elapsed, style.elapsed_color);
            set_text_color(&ivars.slash, style.slash_color);
            set_text_color(&ivars.duration, style.duration_color);
            // Tabular SF Pro medium advances: every digit shares the widest cell so the
            // clock never jitters; colon and en dash keep their own narrower cells.
            let digit_width = (f64::from(style.font_size) * 0.664).max(1.0);
            let colon_width = (f64::from(style.font_size) * 0.334).max(1.0);
            let dash_width = (f64::from(style.font_size) * 0.618).max(1.0);
            ivars.compact_glyph_digit_width.set(digit_width);
            ivars.compact_glyph_colon_width.set(colon_width);
            ivars.compact_glyph_dash_width.set(dash_width);
            // One authoritative line height shared with `compact_time_row_layout`: the live
            // slash/duration layers and the glyph bitmap are both this tall, so the bitmap's
            // 2x backing pixels map 1:1 onto the layer and no glyph sits higher than the
            // slash (#154-2).
            let glyph_height = f64::from(compact_time_line_height(style.font_size));
            ivars.compact_text_nudge.set(compact_text_optical_nudge(
                font.ascender(),
                font.capHeight(),
                glyph_height,
            ));
            let mut images = Vec::with_capacity(COMPACT_GLYPH_IMAGES);
            for index in 0..COMPACT_GLYPH_IMAGES {
                let text = match index {
                    0..=9 => char::from_digit(index as u32, 10)
                        .map(|digit| digit.to_string())
                        .unwrap_or_default(),
                    GLYPH_COLON => String::from(":"),
                    _ => String::from("\u{2013}"),
                };
                let width = if index < 10 {
                    digit_width
                } else if index == GLYPH_DASH {
                    dash_width
                } else {
                    colon_width
                };
                images.push(render_glyph_image(
                    &text,
                    style,
                    width,
                    glyph_height,
                    digit_width,
                    2.0,
                ));
            }
            *ivars.compact_glyph_images.borrow_mut() = images;
            // Appearance/font changed: force the next layout to write every slot from the new
            // images instead of trusting the cached text.
            ivars.compact_glyph_text.borrow_mut().clear();
            for bar in &ivars.bars {
                bar.setCornerRadius(f64::from(style.bar_corner_radius));
                bar.setMasksToBounds(true);
            }
            // The playing/paused bar colour depends on the synth state, so force the next
            // `apply_synth` to run after a style change even for an unchanged chord.
            *ivars.synth.borrow_mut() = None;
            *self.ivars().compact_style.borrow_mut() = Some(style.clone());
        }

        /// Places the compact elapsed/duration labels and the three synth bars in one small
        /// native view. No Metal drawable, timer or thread is involved.
        fn apply_compact(
            &self,
            style: &CompactMediaTimeStyle,
            geometry: &CompactMediaGeometry,
            frame: &MediaTimeFrame,
            synth: &CompactSynth,
            time_visible: bool,
            opacity: f32,
        ) {
            let mode_changed = !self.ivars().compact.get();
            let style_changed = self.ivars().compact_style.borrow().as_ref() != Some(style);
            let geometry_changed =
                self.ivars().compact_geometry.borrow().as_ref() != Some(geometry);
            let text_changed = self.ivars().frame.borrow().as_ref() != Some(frame);
            let synth_changed = self.ivars().synth.borrow().as_ref() != Some(synth);
            let time_visibility_changed = self.ivars().compact_time_visible.get() != time_visible;
            // A fade step changes only the view alpha: no layer is re-framed (geometry is
            // byte-identical), so it must not disturb the #154 steady-state layout work.
            let opacity = if opacity.is_finite() {
                opacity.clamp(0.0, 1.0)
            } else {
                1.0
            };
            let opacity_changed =
                (self.ivars().compact_opacity.get() - opacity).abs() > f32::EPSILON;

            let row = geometry.native_frame();
            // SAFETY: the view is attached to the live panel's content view on the main thread.
            let parent = unsafe { self.superview() };
            let parent_height = parent
                .as_ref()
                .map(|parent| parent.bounds().size.height)
                .unwrap_or(row.height as f64);
            let parent_flipped = parent.as_ref().is_some_and(|parent| parent.isFlipped());
            let assigned_y =
                overlay_frame_origin_y(row.y, row.height, parent_height, parent_flipped);
            let expected_y = if parent_flipped {
                f64::from(row.y)
            } else {
                parent_height - f64::from(row.y + row.height)
            };
            let expected_frame = NSRect::new(
                NSPoint::new(row.x as f64, assigned_y),
                NSSize::new(row.width as f64, row.height as f64),
            );
            let current = self.frame();
            let frame_drifted = overlay_frame_drifted(
                [
                    current.origin.x,
                    current.origin.y,
                    current.size.width,
                    current.size.height,
                ],
                [
                    expected_frame.origin.x,
                    expected_frame.origin.y,
                    expected_frame.size.width,
                    expected_frame.size.height,
                ],
            );

            // A text-only tick is one `CATextLayer.string` write: no layer is re-framed and
            // nothing animates, so it needs neither a transaction nor a layout pass.
            let needs_transaction = mode_changed
                || style_changed
                || geometry_changed
                || frame_drifted
                || text_changed
                || synth_changed
                || time_visibility_changed
                || opacity_changed;
            if needs_transaction {
                CATransaction::begin();
                CATransaction::setDisableActions(true);
            }

            self.enter_mode(true);
            if style_changed {
                self.apply_compact_style(style);
            }
            let ivars = self.ivars();
            ivars.compact_time_visible.set(time_visible);
            if geometry_changed || style_changed || frame_drifted {
                ivars.fill.setHidden(true);
                ivars.thumb.setHidden(true);
                ivars
                    .slash
                    .setHidden(!time_visible || geometry.slash.is_none());
                ivars
                    .duration
                    .setHidden(!time_visible || geometry.duration.is_none());
                for bar in &ivars.bars {
                    bar.setHidden(false);
                }

                store_f32(&ROW_TOP_BITS, row.y);
                store_f32(&PARENT_HEIGHT_BITS, parent_height as f32);
                store_f32(&VIEW_FRAME_Y_BITS, assigned_y as f32);
                store_f32(&EXPECTED_VIEW_Y_BITS, expected_y as f32);
                PARENT_FLIPPED.store(parent_flipped, Ordering::Relaxed);
                self.setFrame(expected_frame);

                let scale = self
                    .window()
                    .map(|window| window.backingScaleFactor())
                    .unwrap_or(2.0);
                for layer in [
                    &*ivars.elapsed,
                    &*ivars.slash,
                    &*ivars.duration,
                    &*ivars.fill,
                    &*ivars.thumb,
                    &*ivars.bars[0],
                    &*ivars.bars[1],
                    &*ivars.bars[2],
                ] {
                    layer.setContentsScale(scale);
                }

                let nudge = ivars.compact_text_nudge.get();
                let elapsed_top = f64::from(geometry.elapsed.y - row.y) + nudge;
                let elapsed_h = f64::from(geometry.elapsed.height.max(1.0));
                let elapsed_x = f64::from(geometry.elapsed.x - row.x);
                let elapsed_w = f64::from(geometry.elapsed.width);
                let elapsed_y = local_layer_y(elapsed_top, elapsed_h, f64::from(row.height));
                ivars.elapsed.setFrame(NSRect::new(
                    NSPoint::new(elapsed_x, elapsed_y),
                    NSSize::new(elapsed_w, elapsed_h),
                ));
                ivars
                    .compact_glyph_box
                    .set([elapsed_x, elapsed_y, elapsed_w, elapsed_h]);
                if let Some(slash) = geometry.slash {
                    let top = f64::from(slash.y - row.y) + nudge;
                    let height = f64::from(slash.height.max(1.0));
                    ivars.slash.setFrame(NSRect::new(
                        NSPoint::new(
                            f64::from(slash.x - row.x),
                            local_layer_y(top, height, f64::from(row.height)),
                        ),
                        NSSize::new(f64::from(slash.width), height),
                    ));
                }
                if let Some(duration) = geometry.duration {
                    let top = f64::from(duration.y - row.y) + nudge;
                    let height = f64::from(duration.height.max(1.0));
                    ivars.duration.setFrame(NSRect::new(
                        NSPoint::new(
                            f64::from(duration.x - row.x),
                            local_layer_y(top, height, f64::from(row.height)),
                        ),
                        NSSize::new(f64::from(duration.width), height),
                    ));
                }

                let bar_h = style.bar_height.max(1.0);
                for (index, bar) in ivars.bars.iter().enumerate() {
                    let x = f64::from(geometry.spectrum.x - row.x)
                        + f64::from(index as f32 * style.bar_stride);
                    let top = f64::from(geometry.spectrum.y - row.y)
                        + (f64::from(geometry.spectrum.height) - f64::from(bar_h)) * 0.5;
                    set_bar_geometry(
                        bar,
                        x,
                        top,
                        f64::from(style.bar_width),
                        f64::from(bar_h),
                        f64::from(row.height),
                    );
                }
                *ivars.compact_geometry.borrow_mut() = Some(*geometry);
            } else {
                // A re-show after `hide` keeps the last geometry; re-assert the pieces the
                // hide path hid, without paying a frame write.
                ivars
                    .slash
                    .setHidden(!time_visible || geometry.slash.is_none());
                ivars
                    .duration
                    .setHidden(!time_visible || geometry.duration.is_none());
            }

            if !time_visible {
                // Minimal pill: the synth bars animate, but no clock layer may paint and no
                // label timer may run.
                self.stop_compact_timer();
                ivars.elapsed.setHidden(true);
                for glyph in &ivars.compact_glyphs {
                    glyph.setHidden(true);
                }
            } else if text_changed
                || geometry_changed
                || style_changed
                || frame_drifted
                || time_visibility_changed
            {
                // A pure text tick lays out from the changed string; a geometry/style/frame change
                // must re-frame every visible slot even when the string is byte-identical
                // (`0:05` -> `0:00`), or the glyphs keep the previous track's frame (#154-3).
                let force_layout = geometry_changed || style_changed || frame_drifted;
                self.update_compact_glyphs(&frame.elapsed_text, force_layout);
                if geometry.duration.is_some() {
                    set_text(&ivars.duration, &frame.duration_text);
                }
            }

            if synth_changed {
                self.apply_synth(style, synth);
            }

            if opacity_changed {
                // Inside the actions-disabled transaction: the UI steps this at display
                // cadence during the ~126 ms crossfade, so the view alpha tracks the Rune
                // wings exactly, in place, with no geometry or layer churn.
                self.setAlphaValue(f64::from(opacity));
                ivars.compact_opacity.set(opacity);
            }
            if self.isHidden() {
                self.setHidden(false);
            }
            if needs_transaction {
                CATransaction::commit();
            }

            *ivars.frame.borrow_mut() = Some(frame.clone());
            VISIBLE.store(true, Ordering::Relaxed);
            SHOWS.fetch_add(1, Ordering::Relaxed);
            UPDATES.fetch_add(1, Ordering::Relaxed);
            LAST_ELAPSED_MS.store(
                (frame.elapsed_secs.max(0.0) * 1000.0) as u64,
                Ordering::Relaxed,
            );
            LAST_DURATION_MS.store(
                (frame.duration_secs.max(0.0) * 1000.0) as u64,
                Ordering::Relaxed,
            );
            LAST_PROGRESS_BP.store(
                (frame.progress.clamp(0.0, 1.0) * 10_000.0) as u64,
                Ordering::Relaxed,
            );
            COMPACT.store(true, Ordering::Relaxed);
            self.schedule_compact_timer();
        }

        /// Starts or stops the window-server rhythm only when the synth spec changed.
        ///
        /// Label ticks pass the same [`CompactSynth`] again, so a 1 Hz update never restarts the
        /// loop or creates a second animation.
        fn apply_synth(&self, style: &CompactMediaTimeStyle, synth: &CompactSynth) {
            let ivars = self.ivars();
            if ivars.synth.borrow().as_ref() == Some(synth) {
                return;
            }
            // Bars are accent while the track plays and the dimmed Rune ink_tertiary while
            // paused; Reduce Motion only stops the animation, it does not recolour the bars.
            let bar_color = if synth.playing {
                style.bar_color
            } else {
                style.paused_bar_color
            };
            for bar in &ivars.bars {
                set_layer_color(bar, bar_color);
                bar.removeAllAnimations();
            }
            if synth.animate {
                let key_path = NSString::from_str("transform.scale.y");
                for (index, bar) in ivars.bars.iter().enumerate() {
                    let bar_synth = synth.bars[index];
                    let values: Vec<Retained<NSNumber>> = bar_synth
                        .values
                        .iter()
                        .map(|value| NSNumber::new_f32(*value))
                        .collect();
                    let values = NSArray::from_retained_slice(&values);
                    let key_times: Vec<Retained<NSNumber>> = compact_synth_key_times()
                        .iter()
                        .map(|time| NSNumber::new_f64(*time))
                        .collect();
                    let key_times = NSArray::from_retained_slice(&key_times);
                    let animation = CAKeyframeAnimation::animationWithKeyPath(Some(&key_path));
                    // SAFETY: every element is an `NSNumber`, the type the key path expects.
                    unsafe {
                        let values = &*(Retained::as_ptr(&values) as *const NSArray);
                        animation.setValues(Some(values));
                    }
                    animation.setKeyTimes(Some(&key_times));
                    animation.setDuration(f64::from(bar_synth.duration_secs));
                    animation.setRepeatCount(f32::INFINITY);
                    animation.setRemovedOnCompletion(false);
                    bar.addAnimation_forKey(
                        &animation,
                        Some(&NSString::from_str("glance-compact-synth")),
                    );
                    bar.setTransform(CATransform3D::new_scale(
                        1.0,
                        f64::from(bar_synth.values[0]),
                        1.0,
                    ));
                }
            } else {
                for (index, bar) in ivars.bars.iter().enumerate() {
                    let scale = f64::from(synth.heights[index] / style.bar_height.max(1.0));
                    bar.setTransform(CATransform3D::new_scale(1.0, scale.clamp(0.05, 1.0), 1.0));
                }
            }
            let animating = if synth.animate {
                COMPACT_SYNTH_BARS as u64
            } else {
                0
            };
            SYNTH_ANIMATING.store(animating, Ordering::Relaxed);
            *ivars.synth.borrow_mut() = Some(*synth);
        }

        fn stop_synth(&self) {
            let ivars = self.ivars();
            for bar in &ivars.bars {
                bar.removeAllAnimations();
                bar.setHidden(true);
            }
            *ivars.synth.borrow_mut() = None;
            SYNTH_ANIMATING.store(0, Ordering::Relaxed);
        }

        fn hide(&self) {
            self.stop_compact_timer();
            self.stop_track_end_timer();
            self.ivars().track_end_probe.borrow_mut().reset();
            for glyph in &self.ivars().compact_glyphs {
                glyph.removeAllAnimations();
                // Hiding resets the mode flag; also restore the shared text layer so the next
                // expanded apply cannot inherit a visible compact glyph clock.
                glyph.setHidden(true);
            }
            self.ivars().elapsed.setHidden(false);
            self.ivars().slash.setHidden(true);
            self.stop_synth();
            self.ivars().compact.set(false);
            // A hidden view must never retain a mid-fade alpha for its next show.
            if self.ivars().compact_opacity.get() != 1.0 {
                self.setAlphaValue(1.0);
                self.ivars().compact_opacity.set(1.0);
            }
            self.setHidden(true);
            VISIBLE.store(false, Ordering::Relaxed);
            COMPACT.store(false, Ordering::Relaxed);
            HIDES.fetch_add(1, Ordering::Relaxed);
        }
    }

    impl GlanceMediaTimeOverlayView {
        /// Stops the compact elapsed tick. Called when the left wing hides, playback pauses,
        /// the expanded row takes over, or the native view is replaced.
        fn stop_compact_timer(&self) {
            if let Some(timer) = self.ivars().compact_timer.borrow_mut().take() {
                timer.invalidate();
            }
            self.ivars().compact_base.set(None);
            COMPACT_TIMER_ARMED.store(false, Ordering::Relaxed);
        }

        /// Stops the single settle-delayed track-end probe timer, if armed.
        fn stop_track_end_timer(&self) {
            if let Some(timer) = self.ivars().track_end_timer.borrow_mut().take() {
                timer.invalidate();
            }
            super::set_track_end_armed(false);
        }

        /// Arms the one track-end probe wake after the bounded settle delay.
        ///
        /// The guard has already consumed this track's single shot, so this
        /// timer is armed at most once per `(track, duration)` end; if the
        /// probe still reports the old track, nothing re-arms it.
        fn start_track_end_timer(&self) {
            self.stop_track_end_timer();
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let target = {
                let mut slot = self.ivars().compact_target.borrow_mut();
                slot.get_or_insert_with(|| CompactTickTarget::new(mtm, self))
                    .clone()
            };
            // SAFETY: the target is the weak proxy for this live view and the selector is an
            // `@objc` method. `repeats=false`: the probe fires once and never re-arms itself.
            let timer = unsafe {
                NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                    TRACK_END_SETTLE_SECS.max(0.001),
                    &target,
                    sel!(trackEndTick:),
                    None,
                    false,
                )
            };
            *self.ivars().track_end_timer.borrow_mut() = Some(timer);
            super::set_track_end_armed(true);
        }

        /// The settle-delayed wake: fire the app's one bounded Now Playing probe.
        fn track_end_tick(&self) {
            self.stop_track_end_timer();
            super::fire_track_end_callback();
        }

        /// Clamps the stored frame's elapsed (and its text/progress) to its duration.
        fn clamp_stored_frame(&self) {
            let ivars = self.ivars();
            let mut frame_ref = ivars.frame.borrow_mut();
            if let Some(frame) = frame_ref.as_mut() {
                let clamped = clamp_elapsed_to_duration(frame.elapsed_secs, frame.duration_secs);
                if clamped != frame.elapsed_secs {
                    frame.elapsed_secs = clamped;
                    if frame.elapsed_known {
                        format_media_time_into(&mut frame.elapsed_text, clamped);
                    }
                    frame.progress = if frame.duration_secs > 0.0 {
                        (clamped / frame.duration_secs).clamp(0.0, 1.0) as f32
                    } else {
                        frame.progress
                    };
                }
            }
        }

        /// Arms exactly one one-shot tick at the next displayed-second boundary.
        fn start_compact_timer(&self, delay: f64, elapsed: f64) {
            self.stop_compact_timer();
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let target = {
                let mut slot = self.ivars().compact_target.borrow_mut();
                slot.get_or_insert_with(|| CompactTickTarget::new(mtm, self))
                    .clone()
            };
            // SAFETY: the target is the weak proxy for this live view and the selector is an
            // `@objc` method. `repeats=false`: the tick re-arms itself at the next boundary.
            let timer = unsafe {
                NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                    delay.max(0.001),
                    &target,
                    sel!(compactTick:),
                    None,
                    false,
                )
            };
            self.ivars()
                .compact_base
                .set(Some((elapsed, std::time::Instant::now())));
            *self.ivars().compact_timer.borrow_mut() = Some(timer);
            COMPACT_TIMER_ARMED.store(true, Ordering::Relaxed);
        }

        /// Re-arms from the authoritative frame at the next displayed-second boundary. Live
        /// streams with an unknown duration still tick; only a paused or unknown position
        /// stops. At a known duration's end the label timer stops for good and the single
        /// guarded track-end probe is armed instead (#183).
        fn schedule_compact_timer(&self) {
            if !self.ivars().compact_time_visible.get() {
                self.stop_compact_timer();
                self.stop_track_end_timer();
                return;
            }
            let (elapsed, duration, known, playing, rate, seed) = {
                let frame = self.ivars().frame.borrow();
                let Some(frame) = frame.as_ref() else {
                    return;
                };
                let seed = self
                    .ivars()
                    .synth
                    .borrow()
                    .as_ref()
                    .map(|synth| synth.seed)
                    .unwrap_or(0);
                (
                    frame.elapsed_secs,
                    frame.duration_secs,
                    frame.elapsed_known,
                    frame.playing,
                    frame.playback_rate,
                    seed,
                )
            };
            if !playing || !known {
                self.stop_track_end_timer();
                return;
            }
            let known_duration = duration.is_finite() && duration > 0.0;
            if known_duration && elapsed >= duration {
                // Track end: never tick past it, and probe exactly once.
                self.clamp_stored_frame();
                self.stop_compact_timer();
                let fire = self
                    .ivars()
                    .track_end_probe
                    .borrow_mut()
                    .observe(seed, elapsed, duration, known, playing);
                if fire {
                    self.start_track_end_timer();
                }
                return;
            }
            // Below the end: re-arm the guard for this track and drop any
            // probe still settling for a previous track/end.
            self.ivars()
                .track_end_probe
                .borrow_mut()
                .observe(seed, elapsed, duration, known, playing);
            self.stop_track_end_timer();
            let Some(delay) = next_compact_tick(elapsed, duration, known, playing, rate) else {
                return;
            };
            self.start_compact_timer(delay, elapsed);
        }

        /// One clock-driven tick: advance from the frame's authoritative position and rate,
        /// write the current glyphs, then request the next whole displayed second.
        fn compact_tick(&self) {
            if !self.ivars().compact.get() || !self.ivars().compact_time_visible.get() {
                self.stop_compact_timer();
                return;
            }
            let ivars = self.ivars();
            let mut frame_ref = ivars.frame.borrow_mut();
            let Some(frame) = frame_ref.as_mut() else {
                return;
            };
            if !frame.playing || !frame.elapsed_known {
                drop(frame_ref);
                self.stop_compact_timer();
                return;
            }
            let now = std::time::Instant::now();
            let (base, at) = ivars
                .compact_base
                .take()
                .unwrap_or((frame.elapsed_secs, now));
            let rate = clamp_playback_rate(frame.playback_rate);
            let raw = (base + now.saturating_duration_since(at).as_secs_f64() * rate).max(0.0);
            // Never display past a known duration (`3:53 / 3:22`, #183); the
            // schedule pass below then stops the label timer at the end.
            let elapsed = clamp_elapsed_to_duration(raw, frame.duration_secs);
            frame.elapsed_secs = elapsed;
            if frame.duration_secs > 0.0 {
                frame.progress = (elapsed / frame.duration_secs).clamp(0.0, 1.0) as f32;
            }
            format_media_time_into(&mut frame.elapsed_text, elapsed);
            self.update_compact_glyphs(&frame.elapsed_text, false);
            LAST_ELAPSED_MS.store((elapsed.max(0.0) * 1000.0) as u64, Ordering::Relaxed);
            LAST_PROGRESS_BP.store(
                (f64::from(frame.progress.clamp(0.0, 1.0)) * 10_000.0) as u64,
                Ordering::Relaxed,
            );
            UPDATES.fetch_add(1, Ordering::Relaxed);
            drop(frame_ref);
            self.schedule_compact_timer();
        }

        /// Writes the compact elapsed label as pre-rendered glyph images. Every text change
        /// re-lays the slots; only changed cells get a new image. No CoreText runs here.
        ///
        /// `force_layout` re-frames every visible slot even when the string is unchanged. A
        /// track change can keep the same digits (`0:05` -> `0:00`) while the elapsed box moves,
        /// and the glyph layers must follow it (#154-3).
        fn update_compact_glyphs(&self, text: &str, force_layout: bool) {
            let ivars = self.ivars();
            if !ivars.compact_time_visible.get() {
                ivars.elapsed.setHidden(true);
                for glyph in &ivars.compact_glyphs {
                    glyph.setHidden(true);
                }
                return;
            }
            if !force_layout && ivars.compact_glyph_text.borrow().as_str() == text {
                return;
            }
            let images = ivars.compact_glyph_images.borrow();
            let digit_width = ivars.compact_glyph_digit_width.get();
            let colon_width = ivars.compact_glyph_colon_width.get();
            let dash_width = ivars.compact_glyph_dash_width.get();
            let mut cells: [Option<(usize, f64)>; COMPACT_GLYPH_CELLS] =
                [None; COMPACT_GLYPH_CELLS];
            let mut cell_count = 0;
            for (cell, character) in text.chars().enumerate() {
                if cell >= COMPACT_GLYPH_CELLS {
                    break;
                }
                let index = match character {
                    '0'..='9' => character as usize - '0' as usize,
                    ':' => GLYPH_COLON,
                    '\u{2013}' => GLYPH_DASH,
                    _ => break,
                };
                cells[cell] = Some((
                    index,
                    if index < 10 {
                        digit_width
                    } else if index == GLYPH_DASH {
                        dash_width
                    } else {
                        colon_width
                    },
                ));
                cell_count += 1;
            }
            let usable = cell_count > 0
                && cell_count == text.chars().count()
                && images.len() >= COMPACT_GLYPH_IMAGES
                && images.iter().all(Option::is_some);
            if !usable {
                ivars.elapsed.setHidden(false);
                for glyph in &ivars.compact_glyphs {
                    glyph.setHidden(true);
                }
                set_text(&ivars.elapsed, text);
                *ivars.compact_glyph_text.borrow_mut() = text.to_owned();
                return;
            }
            ivars.elapsed.setHidden(true);
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            let [x, y, width, height] = ivars.compact_glyph_box.get();
            let total: f64 = cells.iter().flatten().map(|(_, cell)| *cell).sum();
            let mut cursor = x + (width - total).max(0.0);
            let mut previous = ['\0'; COMPACT_GLYPH_CELLS];
            for (cell, character) in ivars.compact_glyph_text.borrow().chars().enumerate() {
                if cell >= COMPACT_GLYPH_CELLS {
                    break;
                }
                previous[cell] = character;
            }
            let mut current = ['\0'; COMPACT_GLYPH_CELLS];
            for (cell, character) in text.chars().enumerate() {
                if cell >= COMPACT_GLYPH_CELLS {
                    break;
                }
                current[cell] = character;
            }
            let width_of = |character: char| match character {
                '0'..='9' => digit_width,
                ':' => colon_width,
                '\u{2013}' => dash_width,
                _ => 0.0,
            };
            // The layout is recomputed on every text change; frames are written only when the
            // computed geometry differs (a digit/colon swap moves every later slot) or the
            // owner forced a re-layout after a geometry/style change.
            let layout_changed = force_layout
                || (0..COMPACT_GLYPH_CELLS)
                    .any(|cell| width_of(current[cell]) != width_of(previous[cell]));
            for (cell, glyph) in ivars.compact_glyphs.iter().enumerate() {
                let Some((index, cell_width)) = cells[cell] else {
                    if previous[cell] != '\0' || !glyph.isHidden() {
                        glyph.setHidden(true);
                    }
                    continue;
                };
                if layout_changed || previous[cell] == '\0' {
                    glyph.setFrame(NSRect::new(
                        NSPoint::new(cursor, y),
                        NSSize::new(cell_width, height),
                    ));
                }
                if current[cell] != previous[cell] {
                    if let Some(image) = images.get(index).and_then(Option::as_ref) {
                        let contents: *const AnyObject = Retained::as_ptr(image).cast();
                        // SAFETY: `image` is a live `CGImage` and `contents` takes an object.
                        unsafe {
                            glyph.setContents(Some(&*contents));
                        }
                    }
                    glyph.setHidden(false);
                }
                cursor += cell_width;
            }
            CATransaction::commit();
            let mut last = ivars.compact_glyph_text.borrow_mut();
            last.clear();
            last.push_str(text);
        }
    }

    impl Drop for GlanceMediaTimeOverlayView {
        fn drop(&mut self) {
            self.stop_compact_timer();
            self.stop_track_end_timer();
        }
    }

    fn make_text_layer(
        alignment: &'static objc2_quartz_core::CATextLayerAlignmentMode,
    ) -> Retained<CATextLayer> {
        let layer = CATextLayer::new();
        layer.setWrapped(false);
        // SAFETY: `kCATruncationNone` is an immutable QuartzCore string constant.
        layer.setTruncationMode(unsafe { kCATruncationNone });
        layer.setAlignmentMode(alignment);
        layer.setContentsScale(2.0);
        layer
    }

    fn make_shape_layer() -> Retained<CALayer> {
        let layer = CALayer::new();
        layer.setMasksToBounds(true);
        layer.setContentsScale(2.0);
        layer
    }

    fn local_rect(row: Rect, rect: Rect, top_override: f64, height_override: f64) -> NSRect {
        let x = f64::from(rect.x - row.x);
        let top = if top_override > 0.0 {
            top_override
        } else {
            f64::from(rect.y - row.y)
        };
        let height = if height_override > 0.0 {
            height_override
        } else {
            f64::from(rect.height)
        };
        NSRect::new(
            NSPoint::new(x, local_layer_y(top, height, f64::from(row.height))),
            NSSize::new(f64::from(rect.width), height),
        )
    }

    /// Renders one compact clock glyph into a straight-alpha bitmap at `scale`.
    ///
    /// Scales the bitmap context by `scale` and lays out a `CATextLayer` at the exact logical
    /// `style.font_size` (never `font_size * scale`), so SF Pro optical sizing, hinting and
    /// baseline match the live `slash` and `duration` `CATextLayer`s pixel-for-pixel.
    ///
    /// For `":"`, CoreText only applies digit-contextual colon elevation when the colon sits
    /// between digits (as in `"4:09"`). We therefore shape `"0:0"` with transparent `'0'`
    /// neighbours in a wider layer shifted left by `digit_width`, capturing only the raised
    /// middle colon cleanly without digit bleed.
    fn render_glyph_image(
        text: &str,
        style: &CompactMediaTimeStyle,
        cell_width: f64,
        cell_height: f64,
        digit_width: f64,
        scale: f64,
    ) -> Option<Retained<CGImage>> {
        let width = (cell_width * scale).round().max(1.0) as isize;
        let height = (cell_height * scale).round().max(1.0) as isize;
        // SAFETY: null planes make AppKit allocate the bitmap; the remaining arguments are the
        // documented 8-bit RGBA non-planar device-RGB form.
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                width,
                height,
                8,
                4,
                true,
                false,
                NSDeviceRGBColorSpace,
                0,
                0,
            )
        }?;
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        let cg = context.CGContext();
        CGContext::scale_ctm(Some(&cg), scale, scale);
        let layer = CATextLayer::new();
        layer.setContentsScale(scale);
        let font = resolved_font_parts(&style.font_family, style.font_size, style.font_weight);
        set_text_font(&layer, &font, style.font_size);
        // SAFETY: the alignment constant is an immutable QuartzCore string.
        layer.setAlignmentMode(unsafe { kCAAlignmentCenter });
        set_text_color(&layer, style.elapsed_color);
        if text == ":" {
            layer.setFrame(NSRect::new(
                NSPoint::ZERO,
                NSSize::new(cell_width + 2.0 * digit_width, cell_height),
            ));
            let clear = NSColor::clearColor();
            let color = style.elapsed_color.clamped();
            let visible = NSColor::colorWithSRGBRed_green_blue_alpha(
                f64::from(color.r),
                f64::from(color.g),
                f64::from(color.b),
                f64::from(color.a),
            );
            // SAFETY: the AppKit attribute name constants are immutable string pointers and the
            // keys/values have the documented `NSFont` and `NSColor` types.
            let (zero_attrs, colon_attrs) = unsafe {
                let keys = [NSFontAttributeName, NSForegroundColorAttributeName];
                let zero_vals: [&AnyObject; 2] = [&*font, &*clear];
                let colon_vals: [&AnyObject; 2] = [&*font, &*visible];
                (
                    NSDictionary::from_slices(&keys, &zero_vals),
                    NSDictionary::from_slices(&keys, &colon_vals),
                )
            };
            let zero_str = NSString::from_str("0");
            let colon_str = NSString::from_str(":");
            // SAFETY: valid `NSString` and attribute dictionaries for `NSAttributedString`.
            let (zero_attr, colon_attr) = unsafe {
                (
                    NSAttributedString::initWithString_attributes(
                        NSAttributedString::alloc(),
                        &zero_str,
                        Some(&zero_attrs),
                    ),
                    NSAttributedString::initWithString_attributes(
                        NSAttributedString::alloc(),
                        &colon_str,
                        Some(&colon_attrs),
                    ),
                )
            };
            let combined = NSMutableAttributedString::new();
            combined.appendAttributedString(&zero_attr);
            combined.appendAttributedString(&colon_attr);
            combined.appendAttributedString(&zero_attr);
            // SAFETY: `CATextLayer.setString:` accepts an `NSAttributedString` and copies it.
            unsafe {
                layer.setString(Some(
                    &*(&*combined as *const NSMutableAttributedString as *const AnyObject),
                ));
            }
            CGContext::translate_ctm(Some(&cg), -digit_width, 0.0);
        } else {
            layer.setFrame(NSRect::new(
                NSPoint::ZERO,
                NSSize::new(cell_width, cell_height),
            ));
            set_text(&layer, text);
        }
        layer.renderInContext(&cg);
        NSGraphicsContext::restoreGraphicsState_class();
        rep.CGImage()
    }

    fn set_text(layer: &CATextLayer, text: &str) {
        let string = NSString::from_str(text);
        // SAFETY: `setString:` takes an object of the documented string type; the live
        // `NSString` outlives the call and the layer copies it.
        unsafe { layer.setString(Some(&*(&*string as *const NSString as *const AnyObject))) };
    }

    fn set_text_color(layer: &CATextLayer, color: RgbaSrgb) {
        let color = cg_color(color);
        layer.setForegroundColor(Some(&color));
    }

    fn set_layer_color(layer: &CALayer, color: RgbaSrgb) {
        let color = cg_color(color);
        layer.setBackgroundColor(Some(&color));
    }

    fn cg_color(color: RgbaSrgb) -> objc2_core_foundation::CFRetained<CGColor> {
        let color = color.clamped();
        CGColor::new_srgb(
            f64::from(color.r),
            f64::from(color.g),
            f64::from(color.b),
            f64::from(color.a),
        )
    }

    fn resolved_font_parts(family: &str, font_size: f32, font_weight: f32) -> Retained<NSFont> {
        let size = f64::from(font_size);
        let weight = ns_weight(font_weight);
        let family = family.trim();
        if !family.is_empty()
            && !family.eq_ignore_ascii_case("system")
            && !family.eq_ignore_ascii_case("system font")
        {
            let name = NSString::from_str(family);
            if let Some(font) = NSFont::fontWithName_size(&name, size) {
                return font;
            }
        }
        // The clock uses tabular (`tnum`) digits: every digit advances identically, so the
        // 1 Hz label update never shifts the colon or the seek-track edge.
        NSFont::monospacedDigitSystemFontOfSize_weight(size, weight)
    }

    fn set_text_font(layer: &CATextLayer, font: &NSFont, font_size: f32) {
        let font = font as *const NSFont as *const objc2_core_foundation::CFType;
        // SAFETY: `font` is a live `NSFont`/`CTFont` bridged object; `CATextLayer.setFont:`
        // copies its argument.
        unsafe {
            layer.setFont(Some(&*font));
        }
        layer.setFontSize(f64::from(font_size));
    }

    fn make_bar_layer() -> Retained<CALayer> {
        let layer = CALayer::new();
        layer.setMasksToBounds(true);
        layer.setContentsScale(2.0);
        layer
    }

    /// Places a bar by bounds/position (not `frame`) so a running scale transform never makes
    /// the frame setter ambiguous.
    fn set_bar_geometry(
        bar: &CALayer,
        x: f64,
        top: f64,
        width: f64,
        height: f64,
        view_height: f64,
    ) {
        bar.setBounds(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(width, height),
        ));
        let bottom = local_layer_y(top, height, view_height);
        bar.setPosition(NSPoint::new(x + width * 0.5, bottom + height * 0.5));
    }

    fn ns_weight(css_weight: f32) -> CGFloat {
        // `NSFontWeight*`: regular 0.0, medium 0.23, semibold 0.30, bold 0.40.
        // SAFETY: these are immutable AppKit CGFloat constants.
        unsafe {
            if css_weight >= 700.0 {
                NSFontWeightBold
            } else if css_weight >= 600.0 {
                NSFontWeightSemibold
            } else if css_weight >= 500.0 {
                NSFontWeightMedium
            } else {
                NSFontWeightRegular
            }
        }
    }

    thread_local! {
        /// Main-thread-only handle to the one native layer. Never used off the main thread.
        static VIEW: RefCell<Option<Retained<GlanceMediaTimeOverlayView>>> = const {
            RefCell::new(None)
        };
    }

    /// Installs (or replaces) the native layer on the overlay panel's content view.
    pub fn install_media_time_overlay(window_number: Option<u32>) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
        let Some(window) = window_number.and_then(|num| app.windowWithWindowNumber(num as isize))
        else {
            return false;
        };
        let Some(content) = window.contentView() else {
            return false;
        };

        // Replacing avoids stacking layers when on_created fires again for a recreated panel.
        for view in content.subviews().to_vec() {
            if let Ok(old) = view.clone().downcast::<GlanceMediaTimeOverlayView>() {
                old.stop_compact_timer();
                old.stop_track_end_timer();
                old.removeFromSuperview();
            }
        }
        VIEW.with_borrow_mut(|slot| *slot = None);

        let view = GlanceMediaTimeOverlayView::new(mtm, content.bounds());
        // The native row is placed with explicit coordinates on every mode/geometry update. Never
        // let AppKit autoresizing stretch or squash its height when the overlay panel resizes
        // between 44 pt (dormant), 52 pt (compact) and 220 pt (expanded): because this view is
        // unflipped, a stretched height drops the bottom-aligned synth bars and timer straight to
        // the floor of the compact pill, and a squashed height pins them to the ceiling (#154).
        view.setAutoresizingMask(NSAutoresizingMaskOptions::empty());
        content.addSubview(&view);
        VIEW.with_borrow_mut(|slot| *slot = Some(view));
        INSTALLED.store(true, Ordering::Relaxed);
        INSTALLS.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// Applies one UI-planned update. Returns `false` when no installed layer exists, so the
    /// caller keeps the Rune `Live` fallback visible instead of a blank seek row.
    pub fn apply_media_time_update(update: MediaTimeUpdate) -> bool {
        if MainThreadMarker::new().is_none() {
            return false;
        }
        VIEW.with_borrow(|slot| {
            let Some(view) = slot.as_ref() else {
                return false;
            };
            match update {
                MediaTimeUpdate::Hide => {
                    view.hide();
                }
                MediaTimeUpdate::Show {
                    style,
                    geometry,
                    frame,
                } => view.apply(&style, &geometry, &frame),
                MediaTimeUpdate::ShowCompact {
                    style,
                    geometry,
                    frame,
                    synth,
                    time_visible,
                    opacity,
                } => view.apply_compact(&style, &geometry, &frame, &synth, time_visible, opacity),
            }
            true
        })
    }

    /// Explicit teardown for the native layer (tests, or a future real panel teardown).
    ///
    /// Intentionally **not** called from `ParkGpuSurface`: the hidden view holds no window and
    /// no backing store, survives prewarmed-panel reuse, and is replaced by the next
    /// [`install_media_time_overlay`] when the panel is recreated (#30 polish).
    pub fn clear_media_time_overlay() {
        VIEW.with_borrow_mut(|slot| {
            if let Some(view) = slot.take() {
                view.stop_compact_timer();
                view.stop_track_end_timer();
                view.removeFromSuperview();
            }
        });
        INSTALLED.store(false, Ordering::Relaxed);
        VISIBLE.store(false, Ordering::Relaxed);
        COMPACT.store(false, Ordering::Relaxed);
        SYNTH_ANIMATING.store(0, Ordering::Relaxed);
    }

    /// Live-test seam: the native view must never capture the pointer.
    pub fn media_time_overlay_hit_test_is_transparent() -> bool {
        VIEW.with_borrow(|slot| {
            slot.as_ref()
                .map(|view| view.hitTest(NSPoint::new(1.0, 1.0)).is_none())
                .unwrap_or(false)
        })
    }

    /// Live-test seam: whether the installed view's parent uses a top-down axis.
    pub fn media_time_overlay_parent_is_flipped() -> Option<bool> {
        VIEW.with_borrow(|slot| {
            let view = slot.as_ref()?;
            // SAFETY: reading the live view's hierarchy on the main thread.
            unsafe { view.superview() }.map(|parent| parent.isFlipped())
        })
    }

    /// Live-test seam: the installed view's frame in its superview's coordinate space.
    pub fn media_time_overlay_frame() -> Option<NSRect> {
        VIEW.with_borrow(|slot| slot.as_ref().map(|view| view.frame()))
    }

    /// Live-test seam: sublayer frames in view coordinates (elapsed, duration, fill, thumb).
    pub fn media_time_overlay_sublayer_frames() -> Option<[NSRect; 4]> {
        VIEW.with_borrow(|slot| {
            let view = slot.as_ref()?;
            let ivars = view.ivars();
            Some([
                ivars.elapsed.frame(),
                ivars.duration.frame(),
                ivars.fill.frame(),
                ivars.thumb.frame(),
            ])
        })
    }

    /// Live-test seam: the installed view's frame converted to screen coordinates.
    pub fn media_time_overlay_screen_frame() -> Option<NSRect> {
        VIEW.with_borrow(|slot| {
            let view = slot.as_ref()?;
            let window = view.window()?;
            // `NSView` exposes no screen conversion here; go through the window's base space.
            let in_window = view.convertRect_toView(view.bounds(), None);
            Some(window.convertRectToScreen(in_window))
        })
    }

    /// Live-test seam: number of native sublayers (text ×3 including the compact slash, eight
    /// glyph slots, fill, thumb, 3 synth bars; no Metal layer). Fixed forever, so switching
    /// compact/expanded never leaks a layer.
    pub fn media_time_overlay_sublayer_count() -> usize {
        VIEW.with_borrow(|slot| {
            slot.as_ref()
                .and_then(|view| view.layer())
                .and_then(|layer| {
                    // SAFETY: reading the live layer's sublayers on the main thread.
                    unsafe { layer.sublayers() }
                })
                .map(|layers| layers.len())
                .unwrap_or(0)
        })
    }

    /// Live-test seam: what the native layer currently displays.
    pub fn media_time_overlay_snapshot() -> Option<MediaTimeOverlaySnapshot> {
        VIEW.with_borrow(|slot| {
            slot.as_ref().map(|view| {
                let ivars = view.ivars();
                let frame = ivars.frame.borrow();
                let frame = frame.as_ref();
                MediaTimeOverlaySnapshot {
                    visible: !view.isHidden(),
                    hidden: view.isHidden(),
                    elapsed: frame
                        .map(|frame| frame.elapsed_text.clone())
                        .unwrap_or_default(),
                    duration: frame
                        .map(|frame| frame.duration_text.clone())
                        .unwrap_or_default(),
                    progress: frame.map(|frame| frame.progress).unwrap_or(0.0),
                    elapsed_secs: frame.map(|frame| frame.elapsed_secs).unwrap_or(0.0),
                    sublayers: view
                        .layer()
                        .and_then(|layer| {
                            // SAFETY: reading the live layer's sublayers on the main thread.
                            unsafe { layer.sublayers() }
                        })
                        .map(|layers| layers.len())
                        .unwrap_or(0),
                    elapsed_frame: layer_frame(&ivars.elapsed),
                    duration_frame: layer_frame(&ivars.duration),
                    font_size: ivars.elapsed.fontSize() as f32,
                    elapsed_alignment: alignment_name(&ivars.elapsed),
                    duration_alignment: alignment_name(&ivars.duration),
                    elapsed_color: text_color(&ivars.elapsed),
                    duration_color: text_color(&ivars.duration),
                    slash_frame: layer_frame(&ivars.slash),
                    slash_hidden: ivars.slash.isHidden(),
                    slash_color: text_color(&ivars.slash),
                    slash_string: layer_string(&ivars.slash),
                    bar_color: layer_color(&ivars.bars[0]),
                    fill_hidden: ivars.fill.isHidden(),
                    thumb_hidden: ivars.thumb.isHidden(),
                    compact: ivars.compact.get(),
                    bar_frames: std::array::from_fn(|index| layer_frame(&ivars.bars[index])),
                    animating_bars: ivars
                        .bars
                        .iter()
                        .filter(|bar| bar.animationKeys().is_some_and(|keys| keys.count() > 0))
                        .count(),
                    elapsed_hidden: ivars.elapsed.isHidden(),
                    visible_glyphs: ivars
                        .compact_glyphs
                        .iter()
                        .filter(|glyph| !glyph.isHidden())
                        .count(),
                    elapsed_string: layer_string(&ivars.elapsed),
                    duration_string: layer_string(&ivars.duration),
                    alpha: view.alphaValue() as f32,
                }
            })
        })
    }

    /// Renders the live native layer to straight RGBA at its backing scale.
    ///
    /// Same in-memory `cacheDisplay` cache as [`capture_media_time_overlay_png`], but the
    /// pixels stay in a `Vec<u8>` so a hidden probe can assert ink geometry without a PNG
    /// decoder or an extra dependency.
    pub fn capture_media_time_overlay_rgba() -> Option<(u32, u32, Vec<u8>)> {
        VIEW.with_borrow(|slot| {
            let view = slot.as_ref()?;
            let bounds = view.bounds();
            let rep = view.bitmapImageRepForCachingDisplayInRect(bounds)?;
            view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
            let width = u32::try_from(rep.pixelsWide()).ok()?;
            let height = u32::try_from(rep.pixelsHigh()).ok()?;
            let stride = usize::try_from(rep.bytesPerRow()).ok()?;
            let samples = usize::try_from(rep.samplesPerPixel()).ok()?;
            if width == 0 || height == 0 || samples != 4 || stride < width as usize * 4 {
                return None;
            }
            let data = rep.bitmapData();
            if data.is_null() {
                return None;
            }
            let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
            for row in 0..height as usize {
                // SAFETY: `cacheDisplay` filled the rep's buffer with `height` rows of
                // `bytesPerRow` bytes; each row's first `width * 4` bytes are RGBA samples.
                let line = unsafe {
                    std::slice::from_raw_parts(data.add(row * stride), width as usize * 4)
                };
                rgba.extend_from_slice(line);
            }
            Some((width, height, rgba))
        })
    }

    /// Renders the live native layer to a PNG for font/baseline QA (`ticket #30/#33`).
    ///
    /// Diagnostic only: the view is cached through AppKit into an in-memory bitmap; no
    /// screenshot permission, offscreen GPU layer, timer or thread is involved.
    pub fn capture_media_time_overlay_png(path: &str) -> bool {
        VIEW.with_borrow(|slot| {
            let Some(view) = slot.as_ref() else {
                return false;
            };
            let bounds = view.bounds();
            let Some(rep) = view.bitmapImageRepForCachingDisplayInRect(bounds) else {
                return false;
            };
            view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
            let properties: Retained<NSDictionary<NSBitmapImageRepPropertyKey, AnyObject>> =
                NSDictionary::new();
            // SAFETY: the property dictionary is empty and has the documented key/value types.
            let Some(png) = (unsafe {
                rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
            }) else {
                return false;
            };
            png.writeToFile_atomically(&NSString::from_str(path), true)
        })
    }

    fn layer_string(layer: &CATextLayer) -> String {
        layer
            .string()
            .and_then(|value| {
                value
                    .downcast_ref::<NSString>()
                    .map(|text| text.to_string())
            })
            .unwrap_or_default()
    }

    fn layer_frame(layer: &CALayer) -> [f32; 4] {
        let frame = layer.frame();
        [
            frame.origin.x as f32,
            frame.origin.y as f32,
            frame.size.width as f32,
            frame.size.height as f32,
        ]
    }

    fn alignment_name(layer: &CATextLayer) -> String {
        layer.alignmentMode().to_string()
    }

    fn text_color(layer: &CATextLayer) -> [f32; 4] {
        layer
            .foregroundColor()
            .as_deref()
            .map(color_components)
            .unwrap_or([0.0; 4])
    }

    fn layer_color(layer: &CALayer) -> [f32; 4] {
        layer
            .backgroundColor()
            .as_deref()
            .map(color_components)
            .unwrap_or([0.0; 4])
    }

    fn color_components(color: &CGColor) -> [f32; 4] {
        let count = CGColor::number_of_components(Some(color));
        if count == 0 {
            return [0.0; 4];
        }
        // SAFETY: `components` returns `count` live `CGFloat` components owned by `color`.
        let components = CGColor::components(Some(color));
        if components.is_null() {
            return [0.0; 4];
        }
        let mut rgba = [0.0_f32; 4];
        for (index, value) in rgba.iter_mut().enumerate().take(count.min(4)) {
            // SAFETY: `index < count` is inside the component array.
            *value = unsafe { *components.add(index) } as f32;
        }
        if count == 3 {
            rgba[3] = 1.0;
        }
        rgba
    }

    /// A live window for the harness: creates a transparent borderless NSWindow and returns it.
    ///
    /// The window is fully transparent (alpha 0) so the harness can run on a live desktop — even
    /// under the quiz hold — without showing the native text on screen. Layer assignment,
    /// animations and the offscreen `cacheDisplay` QA capture are unaffected.
    pub fn test_window(frame: NSRect) -> Option<Retained<NSWindow>> {
        let mtm = MainThreadMarker::new()?;
        let _app = objc2_app_kit::NSApplication::sharedApplication(mtm);
        // SAFETY: main thread; a borderless buffered NSWindow with a valid content rect.
        let window: Retained<NSWindow> = unsafe {
            objc2_app_kit::NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
                objc2_app_kit::NSWindowStyleMask::Borderless,
                objc2_app_kit::NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: live main-thread window; the retained handle owns its lifetime.
        unsafe {
            window.setReleasedWhenClosed(false);
            window.setOpaque(false);
            window.setAlphaValue(0.0);
            window.setBackgroundColor(Some(&objc2_app_kit::NSColor::clearColor()));
        }
        window.orderFrontRegardless();
        Some(window)
    }
}

#[cfg(target_os = "macos")]
pub use imp::{
    apply_media_time_update, capture_media_time_overlay_png, capture_media_time_overlay_rgba,
    clear_media_time_overlay, install_media_time_overlay, media_time_overlay_frame,
    media_time_overlay_hit_test_is_transparent, media_time_overlay_parent_is_flipped,
    media_time_overlay_screen_frame, media_time_overlay_snapshot,
    media_time_overlay_sublayer_count, media_time_overlay_sublayer_frames, test_window,
};

#[cfg(not(target_os = "macos"))]
pub fn install_media_time_overlay(_window_number: Option<u32>) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn apply_media_time_update(_update: MediaTimeUpdate) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn capture_media_time_overlay_rgba() -> Option<(u32, u32, Vec<u8>)> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn clear_media_time_overlay() {}

#[cfg(not(target_os = "macos"))]
pub fn media_time_overlay_hit_test_is_transparent() -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn media_time_overlay_sublayer_count() -> usize {
    0
}

#[cfg(not(target_os = "macos"))]
pub fn media_time_overlay_snapshot() -> Option<MediaTimeOverlaySnapshot> {
    None
}

#[cfg(test)]
mod tests {
    use super::{
        compact_text_optical_nudge, local_layer_y, overlay_frame_drifted, overlay_frame_origin_y,
        thumb_origin_x,
    };

    #[test]
    fn overlay_frame_drifted_catches_height_and_origin_mutations() {
        let expected = [128.0, 12.5, 177.0, 13.0];
        assert!(!overlay_frame_drifted(expected, expected));
        // Simulates a 44 -> 52 pt panel resize stretching height by +8 pt (floor drop).
        assert!(overlay_frame_drifted([128.0, 12.5, 177.0, 21.0], expected));
        // Simulates a 220 -> 52 pt panel resize squashing height to 0 (ceiling jump).
        assert!(overlay_frame_drifted([128.0, 12.5, 177.0, 0.0], expected));
        assert!(overlay_frame_drifted([128.0, 20.5, 177.0, 13.0], expected));
    }

    #[test]
    fn compact_text_optical_nudge_centres_cap_height_and_is_bounded() {
        // SF Pro 9 pt: ascender ~8.57, capHeight ~6.34, line_height 13.0 -> cap centre 5.40 vs
        // box centre 6.50, so digits move ~1.10 pt down to meet the synth bars.
        let nudge = compact_text_optical_nudge(8.57, 6.34, 13.0);
        assert!(
            (nudge - 1.10).abs() < 0.02,
            "expected ~1.10 pt, got {nudge}"
        );
        assert_eq!(compact_text_optical_nudge(0.0, 6.34, 13.0), 0.0);
        assert_eq!(compact_text_optical_nudge(f64::NAN, 6.34, 13.0), 0.0);
        assert_eq!(compact_text_optical_nudge(4.0, 2.0, 13.0), 1.5);
    }

    // REG-118: see docs/regressions.md
    #[test]
    fn flipped_parent_uses_the_row_y_directly() {
        // The real panel content view is winit's flipped `WinitView`: a row 120 pt below the
        // canvas top must land at frame.y == 120, not at 220 - 120 - 14.
        assert_eq!(overlay_frame_origin_y(120.0, 14.0, 220.0, true), 120.0);
        assert_eq!(overlay_frame_origin_y(0.0, 14.0, 220.0, true), 0.0);
        assert_eq!(overlay_frame_origin_y(206.0, 14.0, 220.0, true), 206.0);
    }

    #[test]
    fn unflipped_parent_keeps_the_bottom_up_conversion() {
        assert_eq!(overlay_frame_origin_y(120.0, 14.0, 220.0, false), 86.0);
        assert_eq!(overlay_frame_origin_y(0.0, 14.0, 220.0, false), 206.0);
        assert_eq!(overlay_frame_origin_y(206.0, 14.0, 220.0, false), 0.0);
    }

    // REG-118: see docs/regressions.md
    #[test]
    fn flipped_and_unflipped_parents_differ_for_the_same_row() {
        // Regression guard for #37: the pre-fix code always took the unflipped branch.
        let flipped = overlay_frame_origin_y(120.0, 14.0, 220.0, true);
        let unflipped = overlay_frame_origin_y(120.0, 14.0, 220.0, false);
        assert_eq!(flipped - unflipped, 34.0);
    }

    #[test]
    fn native_sublayers_keep_their_bottom_up_local_axis() {
        // The view is not flipped, so a 3 pt track 5.5 pt below the row's top sits at y 5.5
        // in a 14 pt view, and the 8 pt thumb 3 pt down sits at y 3.
        assert_eq!(local_layer_y(5.5, 3.0, 14.0), 5.5);
        assert_eq!(local_layer_y(3.0, 8.0, 14.0), 3.0);
        assert_eq!(local_layer_y(1.0, 12.0, 14.0), 1.0);
        // Not a top-down pass-through for asymmetric boxes.
        assert_ne!(local_layer_y(3.0, 8.0, 14.0), 3.0 + 8.0);
    }

    #[test]
    fn thumb_is_offset_into_the_track_not_the_elapsed_label() {
        // Known expanded-card geometry: 253 pt row, 26 pt elapsed label, 6.5 pt gap, 188 pt
        // track at local x 32.5. At 40% the fill is 75.2 pt, so the 8 pt thumb starts at
        // 32.5 + 75.2 - 4 = 103.7 and stays inside the track.
        let (row_x, track_x, track_w) = (180.0f32, 212.5f32, 188.0f32);
        let thumb = 8.0;
        let fill_w = 0.4 * f64::from(track_w);
        let x = thumb_origin_x(track_x, row_x, track_w, fill_w, thumb);
        assert!((x - 103.7).abs() < 1e-9, "thumb x {x}");
        assert!((x - (f64::from(track_x - row_x) + fill_w - thumb * 0.5)).abs() < 1e-9);
        assert!(
            x >= f64::from(track_x - row_x),
            "thumb starts inside the track"
        );
        assert!(
            x + thumb <= f64::from(track_x - row_x) + f64::from(track_w),
            "thumb ends inside the track"
        );
        assert!(x > 26.0, "thumb must not overlap the 26 pt elapsed label");

        // Clamped to the track ends at 0% and 100%.
        assert_eq!(thumb_origin_x(track_x, row_x, track_w, 0.0, thumb), 32.5);
        assert_eq!(
            thumb_origin_x(track_x, row_x, track_w, f64::from(track_w), thumb),
            212.5
        );
        // A track narrower than the thumb still starts at the track, never at the row origin.
        assert_eq!(thumb_origin_x(40.0, 10.0, 4.0, 0.0, thumb), 30.0);
    }
}
