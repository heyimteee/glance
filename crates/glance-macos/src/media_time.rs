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
//! - No timer, thread or run loop is created here. The UI's existing Rune poll calls
//!   [`apply_media_time_update`] at whole-second boundaries.
//! - The style (font, colors, track geometry) is passed in from `glance-ui`; this module never
//!   imports the theme.
//! - Hidden whenever the app hides it (compact/collapse/tab switch/paused) with no work.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

#[cfg(not(target_os = "macos"))]
use glance_core::media_time::MediaTimeUpdate;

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
}

/// Pure data view of the native layer for live tests and probes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaTimeOverlaySnapshot {
    pub visible: bool,
    pub hidden: bool,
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

#[inline]
fn store_f32(slot: &AtomicU32, value: f32) {
    slot.store(value.to_bits(), Ordering::Relaxed);
}

#[inline]
fn load_f32(slot: &AtomicU32) -> f32 {
    f32::from_bits(slot.load(Ordering::Relaxed))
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
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::RefCell;

    use glance_core::display::Rect;
    use glance_core::media_time::{
        MediaTimeFrame, MediaTimeGeometry, MediaTimeStyle, MediaTimeUpdate, RgbaSrgb,
    };
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObjectProtocol};
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{
        NSAutoresizingMaskOptions, NSBitmapImageFileType, NSBitmapImageRepPropertyKey, NSFont,
        NSFontWeightBold, NSFontWeightMedium, NSFontWeightRegular, NSFontWeightSemibold, NSView,
        NSWindow,
    };
    use objc2_core_foundation::CGFloat;
    use objc2_core_graphics::CGColor;
    use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};
    use objc2_quartz_core::{
        CALayer, CATextLayer, CATransaction, kCAAlignmentLeft, kCAAlignmentRight, kCATruncationNone,
    };
    use std::sync::atomic::Ordering;

    use super::MediaTimeOverlaySnapshot;
    use super::{
        EXPECTED_VIEW_Y_BITS, HIDES, INSTALLED, INSTALLS, LAST_DURATION_MS, LAST_ELAPSED_MS,
        LAST_PROGRESS_BP, PARENT_FLIPPED, PARENT_HEIGHT_BITS, ROW_TOP_BITS, SHOWS, UPDATES,
        VIEW_FRAME_Y_BITS, VISIBLE, store_f32,
    };

    /// Row height of the Rune scrubber row, used for vertically centering native labels.
    const LABEL_LINE_HEIGHT: f64 = 12.0;

    struct MediaTimeIvars {
        elapsed: Retained<CATextLayer>,
        duration: Retained<CATextLayer>,
        fill: Retained<CALayer>,
        thumb: Retained<CALayer>,
        style: RefCell<Option<MediaTimeStyle>>,
        frame: RefCell<Option<MediaTimeFrame>>,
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
                std::ptr::null_mut()
            }

            #[unsafe(method(isOpaque))]
            fn is_opaque(&self) -> bool {
                false
            }
        }
    );

    impl GlanceMediaTimeOverlayView {
        fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
            // SAFETY: `kCAAlignmentLeft` is an immutable QuartzCore string constant.
            let elapsed = make_text_layer(unsafe { kCAAlignmentLeft });
            // SAFETY: `kCAAlignmentRight` is an immutable QuartzCore string constant.
            let duration = make_text_layer(unsafe { kCAAlignmentRight });
            let fill = make_shape_layer();
            let thumb = make_shape_layer();
            let this = mtm.alloc().set_ivars(MediaTimeIvars {
                elapsed,
                duration,
                fill,
                thumb,
                style: RefCell::new(None),
                frame: RefCell::new(None),
            });
            // SAFETY: `NSView`'s designated initializer runs on a freshly allocated subclass
            // whose ivars were initialized through `set_ivars`.
            let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
            view.setWantsLayer(true);
            if let Some(root) = view.layer() {
                root.setMasksToBounds(false);
                let ivars = view.ivars();
                root.addSublayer(&ivars.elapsed);
                root.addSublayer(&ivars.duration);
                root.addSublayer(&ivars.fill);
                root.addSublayer(&ivars.thumb);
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

            self.apply_style(style);
            let ivars = self.ivars();

            // Anchor this view over the whole scrubber row in the content view's bottom-up
            // AppKit space; Rune reports the row top-down.
            // SAFETY: the view is attached to the live panel's content view on the main thread.
            let parent = unsafe { self.superview() };
            let parent_height = parent
                .as_ref()
                .map(|parent| parent.bounds().size.height)
                .unwrap_or(geometry.scrubber.height as f64);
            let parent_flipped = parent.as_ref().is_some_and(|parent| parent.isFlipped());
            let row = geometry.scrubber;
            let assigned_y = parent_height - f64::from(row.y + row.height);
            let expected_y = if parent_flipped {
                f64::from(row.y)
            } else {
                assigned_y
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
            let thumb_x = (fill_w - thumb * 0.5).clamp(0.0, (track_w - thumb).max(0.0));
            let thumb_top = f64::from(track.y) + (f64::from(track.height) - thumb) * 0.5;
            ivars.thumb.setFrame(NSRect::new(
                NSPoint::new(
                    thumb_x,
                    f64::from(row.height) - (thumb_top - f64::from(row.y)) - thumb,
                ),
                NSSize::new(thumb, thumb),
            ));

            if ivars.frame.borrow().as_ref() != Some(frame) {
                set_text(&ivars.elapsed, &frame.elapsed_text);
                set_text(&ivars.duration, &frame.duration_text);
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
        }

        fn apply_style(&self, style: &MediaTimeStyle) {
            let ivars = self.ivars();
            if ivars.style.borrow().as_ref() == Some(style) {
                return;
            }
            let font = resolved_font(style);
            // SAFETY: `font` is a live `NSFont`/`CTFont` bridged object; `CATextLayer.setFont:`
            // copies its argument.
            unsafe {
                ivars.elapsed.setFont(Some(
                    &*(Retained::as_ptr(&font) as *const objc2_core_foundation::CFType),
                ));
                ivars.duration.setFont(Some(
                    &*(Retained::as_ptr(&font) as *const objc2_core_foundation::CFType),
                ));
            }
            ivars.elapsed.setFontSize(f64::from(style.font_size));
            ivars.duration.setFontSize(f64::from(style.font_size));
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

        fn hide(&self) {
            self.setHidden(true);
            VISIBLE.store(false, Ordering::Relaxed);
            HIDES.fetch_add(1, Ordering::Relaxed);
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
            NSPoint::new(x, f64::from(row.height) - top - height),
            NSSize::new(f64::from(rect.width), height),
        )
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

    fn resolved_font(style: &MediaTimeStyle) -> Retained<NSFont> {
        let size = f64::from(style.font_size);
        let weight = ns_weight(style.font_weight);
        let family = style.font_family.trim();
        if !family.is_empty()
            && !family.eq_ignore_ascii_case("system")
            && !family.eq_ignore_ascii_case("system font")
        {
            let name = NSString::from_str(family);
            if let Some(font) = NSFont::fontWithName_size(&name, size) {
                return font;
            }
        }
        NSFont::systemFontOfSize_weight(size, weight)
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
                old.removeFromSuperview();
            }
        }
        VIEW.with_borrow_mut(|slot| *slot = None);

        let view = GlanceMediaTimeOverlayView::new(mtm, content.bounds());
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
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
            }
            true
        })
    }

    /// Removes the native layer (Deep Dormant / panel teardown).
    pub fn clear_media_time_overlay() {
        VIEW.with_borrow_mut(|slot| {
            if let Some(view) = slot.take() {
                view.removeFromSuperview();
            }
        });
        INSTALLED.store(false, Ordering::Relaxed);
        VISIBLE.store(false, Ordering::Relaxed);
    }

    /// Live-test seam: the native view must never capture the pointer.
    pub fn media_time_overlay_hit_test_is_transparent() -> bool {
        VIEW.with_borrow(|slot| {
            slot.as_ref()
                .map(|view| view.hitTest(NSPoint::new(1.0, 1.0)).is_none())
                .unwrap_or(false)
        })
    }

    /// Live-test seam: number of native sublayers (text ×2, fill, thumb; no Metal layer).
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
                }
            })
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

    fn layer_frame(layer: &CATextLayer) -> [f32; 4] {
        let frame = layer.frame();
        [
            frame.origin.x as f32,
            frame.origin.y as f32,
            frame.size.width as f32,
            frame.size.height as f32,
        ]
    }

    /// A live window for the harness: creates a transparent borderless NSWindow and returns it.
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
            window.setBackgroundColor(Some(&objc2_app_kit::NSColor::clearColor()));
        }
        window.orderFrontRegardless();
        Some(window)
    }
}

#[cfg(target_os = "macos")]
pub use imp::{
    apply_media_time_update, capture_media_time_overlay_png, clear_media_time_overlay,
    install_media_time_overlay, media_time_overlay_hit_test_is_transparent,
    media_time_overlay_snapshot, media_time_overlay_sublayer_count, test_window,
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
