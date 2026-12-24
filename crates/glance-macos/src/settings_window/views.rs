//! Custom AppKit views and layout helpers for the native Settings window.
//!
//! Everything is draw-rect based: no layer-backed cards, no visual-effect views, no blur and no
//! per-card `CALayer`. That is the measured-cheap variant from the audited prototype.

// REG-073: see docs/regressions.md
use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class,
    msg_send, sel,
};
use objc2_app_kit::NSEventType;
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSBezierPath, NSBitmapImageFileType, NSBitmapImageRep,
    NSBox, NSBoxType, NSButton, NSButtonType, NSColor, NSControlStateValueOff,
    NSControlStateValueOn, NSEvent, NSFocusRingType, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSImage, NSImageScaling, NSImageView, NSKernAttributeName,
    NSLayoutAttribute, NSLayoutConstraint, NSLayoutConstraintOrientation,
    NSLayoutPriorityDefaultHigh, NSLayoutPriorityDefaultLow, NSLayoutPriorityRequired,
    NSLineBreakMode, NSPopUpButton, NSResponder, NSScrollView, NSSegmentStyle,
    NSSegmentSwitchTracking, NSSegmentedControl, NSSlider, NSStackView, NSStackViewDistribution,
    NSTableRowView, NSTableView, NSTextField, NSTitlePosition, NSTrackingArea,
    NSTrackingAreaOptions, NSUserInterfaceLayoutOrientation, NSView,
    NSViewBoundsDidChangeNotification, NSWindowStyleMask,
};
use objc2_core_foundation::{
    CFRunLoop, CFRunLoopActivity, CFRunLoopObserver, CFType, CGPoint, CGRect, CGSize,
    kCFRunLoopCommonModes,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSDictionary, NSNotificationCenter, NSNumber, NSPoint, NSRect,
    NSRunLoop, NSRunLoopCommonModes, NSSize, NSString, NSTimer,
};
use objc2_quartz_core::{
    CADisplayLink, CAFrameRateRange, CALayer, CAMediaTiming, CAShapeLayer, CASpringAnimation,
    CATransaction, CATransform3D,
};

use glance_core::settings::{
    HOVER_DELAY_MS_MAX, HOVER_DELAY_MS_MIN, SettingsKeyAction, SettingsKeyHandover,
    SettingsKeyPhase, SettingsKeyTrigger, StatusTone, settings_may_take_keys,
};
use glance_core::settings_geometry::SettingsLayoutMode;
use glance_core::settings_registry::{self, SettingId};
use glance_design::tokens::{
    ACCENT_TINT_ALPHA, BAR_ACCENT_ALPHAS, CHIP_TINT_ALPHA, ColorRole, PRESSED_OVERLAY_ALPHA, Rgba,
    ThemeMode, TokenTable, TypeRole, radius_card, radius_chip, radius_control, radius_focus_ring,
    radius_preview_body, radius_preview_feature, radius_tile, type_spec,
};

fn token_table() -> TokenTable {
    TokenTable::for_mode(if super::is_dark() {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    })
}

fn ns_color(rgba: Rgba) -> Retained<NSColor> {
    let [r, g, b, a] = rgba.components();
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a)
}

/// Converts a semantic token role in the current effective appearance to AppKit color.
pub fn token_color(role: ColorRole) -> Retained<NSColor> {
    ns_color(token_table().rgba(role))
}

/// Converts a semantic token role with an authored alpha wash to AppKit color.
pub fn token_color_alpha(role: ColorRole, alpha: f32) -> Retained<NSColor> {
    ns_color(token_table().rgba(role).with_alpha(alpha))
}

/// Resolves a typography token role to the system (or tabular) AppKit font.
pub fn font_for(role: TypeRole) -> Retained<NSFont> {
    let spec = type_spec(role);
    // SAFETY: These are AppKit-linked font-weight constants.
    let weight = unsafe {
        match spec.weight {
            700 => objc2_app_kit::NSFontWeightBold,
            600 => objc2_app_kit::NSFontWeightSemibold,
            500 => objc2_app_kit::NSFontWeightMedium,
            _ => objc2_app_kit::NSFontWeightRegular,
        }
    };
    let size = f64::from(spec.size_pt);
    if spec.mono {
        NSFont::monospacedDigitSystemFontOfSize_weight(size, weight)
    } else {
        NSFont::systemFontOfSize_weight(size, weight)
    }
}

// -------------------------------------------------------------------------------------------------
// Theme registry

thread_local! {
    static LABELS: RefCell<Vec<Retained<ThemedLabel>>> = const { RefCell::new(Vec::new()) };
    static IMAGE_VIEWS: RefCell<Vec<Retained<ThemedImageView>>> = const { RefCell::new(Vec::new()) };
    static CONTROLS: RefCell<Vec<ControlRef>> = const { RefCell::new(Vec::new()) };
    static RESTYLE_HOOK: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    static LOGO_DARK: RefCell<Option<Retained<NSImage>>> = const { RefCell::new(None) };
    static LOGO_LIGHT: RefCell<Option<Retained<NSImage>>> = const { RefCell::new(None) };
}

pub fn register_label(label: &ThemedLabel) {
    LABELS.with(|labels| labels.borrow_mut().push(label.retain()));
}

pub fn register_image(view: &ThemedImageView) {
    IMAGE_VIEWS.with(|views| views.borrow_mut().push(view.retain()));
}

pub fn register_control(control: ControlRef) {
    CONTROLS.with(|controls| controls.borrow_mut().push(control));
}

pub fn install_restyle_hook(hook: Box<dyn Fn()>) {
    RESTYLE_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(hook);
    });
}

pub fn trigger_restyle() {
    RESTYLE_HOOK.with(|hook| {
        if let Some(restyle) = hook.borrow().as_ref() {
            restyle();
        }
    });
}

/// Re-applies palette colours to every registered label, symbol and native control.
pub fn restyle_registered() {
    LABELS.with(|labels| {
        for label in labels.borrow().iter() {
            label.apply();
        }
    });
    IMAGE_VIEWS.with(|views| {
        for view in views.borrow().iter() {
            view.apply();
        }
    });
    CONTROLS.with(|controls| {
        for control in controls.borrow().iter() {
            apply_control_theme(control);
        }
    });
}

/// Drops every retained view reference and the controller-backed restyle hook. Called from
/// `windowWillClose`; the next open rebuilds from scratch.
/// Drops labels created by the launch-time prewarm (they must not stay in the theme registry).
pub fn clear_prewarm_labels() {
    LABELS.with(|labels| labels.borrow_mut().clear());
}

pub fn clear_theme_registry() {
    LABELS.with(|labels| labels.borrow_mut().clear());
    IMAGE_VIEWS.with(|views| views.borrow_mut().clear());
    CONTROLS.with(|controls| controls.borrow_mut().clear());
    RESTYLE_HOOK.with(|hook| *hook.borrow_mut() = None);
    LOGO_DARK.with(|logo| *logo.borrow_mut() = None);
    LOGO_LIGHT.with(|logo| *logo.borrow_mut() = None);
}

pub enum ControlRef {
    Segmented(Retained<NSSegmentedControl>),
    Slider(Retained<NSSlider>),
    Popup(Retained<NSPopUpButton>),
    PreviewButton(Retained<NSButton>),
    PrimaryButton {
        button: Retained<NSButton>,
        title: String,
    },
}

pub fn apply_control_theme(control: &ControlRef) {
    match control {
        ControlRef::Segmented(control) => {
            control.setSelectedSegmentBezelColor(Some(&token_color(ColorRole::Accent)));
        }
        ControlRef::Slider(control) => {
            control.setTrackFillColor(Some(&token_color(ColorRole::Accent)));
        }
        ControlRef::Popup(control) => {
            control.setBezelColor(Some(&token_color(ColorRole::SurfaceRaised)));
        }
        ControlRef::PreviewButton(button) => {
            button.setContentTintColor(Some(&token_color(ColorRole::AccentText)));
        }
        ControlRef::PrimaryButton { button, title } => {
            set_primary_button_title(button, title);
        }
    }
}

pub fn set_primary_button_title(button: &NSButton, title: &str) {
    let color = token_color(ColorRole::AccentInk);
    if let Some(attributed) = attributed_title(title, &color, TypeRole::LabelStrong) {
        button.setAttributedTitle(&attributed);
    }
    button.setContentTintColor(Some(&color));
}

pub fn attributed_title(
    title: &str,
    color: &NSColor,
    role: TypeRole,
) -> Option<Retained<NSAttributedString>> {
    // SAFETY: These are AppKit-linked attributed-string key constants.
    let color_key = unsafe { NSForegroundColorAttributeName };
    // SAFETY: AppKit-linked attributed-string key constant.
    let font_key = unsafe { NSFontAttributeName };
    let color_obj: &AnyObject = color;
    let font = font_for(role);
    let font_obj: &AnyObject = &font;
    let attrs = NSDictionary::from_slices(&[color_key, font_key], &[color_obj, font_obj]);
    // SAFETY: Allocating and initializing an attributed string with copied attribute objects.
    Some(unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &NSString::from_str(title),
            Some(&attrs),
        )
    })
}

// -------------------------------------------------------------------------------------------------
// Panel

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelStyle {
    Canvas,
    Sidebar,
    Card,
    Pill,
    Tile,
    Accent,
    ChipSage,
    ChipSand,
    ChipClay,
    ChipAccent,
    ChipNeutral,
    Hairline,
}

pub struct PanelIvars {
    style: Cell<PanelStyle>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsPanel"]
    #[ivars = PanelIvars]
    pub struct Panel;

    unsafe impl NSObjectProtocol for Panel {}

    impl Panel {
        /// Panels are filled from their layer, never from `drawRect:`. A large drawing through
        /// `drawRect:` makes Core Animation acquire its accelerated-CG Metal renderer (~48 MB
        /// of AGX pages) for the window's layer contents; background colour, corner radius and
        /// border are plain layer properties and stay on the compositor's vector path.
        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            crate::objc_guard::guarded("wants_update_layer", true, || true)
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {
            crate::objc_guard::guarded_void("update_layer", || {
                self.apply_layer_style();
            });
        }

        #[unsafe(method(isOpaque))]
        fn is_opaque(&self) -> bool {
            crate::objc_guard::guarded("is_opaque", false, || {
                matches!(
                    self.ivars().style.get(),
                    PanelStyle::Canvas | PanelStyle::Sidebar
                )
            })
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            crate::objc_guard::guarded_void("appearance_changed", || {
                self.setNeedsDisplayInRect(self.bounds());
                self.apply_layer_style();
                if matches!(
                    self.ivars().style.get(),
                    PanelStyle::Canvas | PanelStyle::Sidebar
                ) {
                    trigger_restyle();
                }
            });
        }
    }
);

impl Panel {
    pub fn new(mtm: MainThreadMarker, style: PanelStyle) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(PanelIvars {
            style: Cell::new(style),
        });
        // SAFETY: Initializing the allocated subclass with its superclass initializer.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        // Do not call `setWantsLayer(true)`: AppKit's own backing layer keeps the text fields'
        // subpixel antialiasing path identical to the audited drawRect build. `updateLayer` is
        // used because the window is layer-backed and `wantsUpdateLayer` returns true.
        view.apply_layer_style();
        view
    }

    pub fn set_style(&self, style: PanelStyle) {
        if self.ivars().style.replace(style) != style {
            self.setNeedsDisplayInRect(self.bounds());
            self.apply_layer_style();
        }
    }

    fn apply_layer_style(&self) {
        let Some(layer) = self.layer() else {
            return;
        };
        let table = token_table();
        let style = self.ivars().style.get();
        let (radius, fill, stroke) = match style {
            PanelStyle::Canvas => (0.0, table.rgba(ColorRole::Background), None),
            PanelStyle::Sidebar => (0.0, table.rgba(ColorRole::Sidebar), None),
            PanelStyle::Card => (
                radius_card(),
                table.rgba(ColorRole::Surface),
                Some(table.rgba(ColorRole::Border)),
            ),
            PanelStyle::Pill => (
                radius_control(),
                table.rgba(ColorRole::SurfaceRaised),
                Some(table.rgba(ColorRole::Border)),
            ),
            PanelStyle::Tile => (
                radius_tile(),
                table.rgba(ColorRole::SurfaceRaised),
                Some(table.rgba(ColorRole::Border)),
            ),
            PanelStyle::Accent => (radius_control(), table.rgba(ColorRole::Accent), None),
            PanelStyle::ChipSage => (
                radius_chip(),
                table.rgba(ColorRole::Success).with_alpha(CHIP_TINT_ALPHA),
                None,
            ),
            PanelStyle::ChipSand => (
                radius_chip(),
                table.rgba(ColorRole::Warning).with_alpha(CHIP_TINT_ALPHA),
                None,
            ),
            PanelStyle::ChipClay => (
                radius_chip(),
                table.rgba(ColorRole::Danger).with_alpha(CHIP_TINT_ALPHA),
                None,
            ),
            PanelStyle::ChipAccent => (
                radius_chip(),
                table.rgba(ColorRole::Accent).with_alpha(ACCENT_TINT_ALPHA),
                None,
            ),
            PanelStyle::ChipNeutral => (radius_chip(), table.rgba(ColorRole::SurfaceRaised), None),
            PanelStyle::Hairline => (0.0, table.rgba(ColorRole::Border), None),
        };
        let fill_color = ns_color(fill);
        layer.setBackgroundColor(Some(&fill_color.CGColor()));
        layer.setCornerRadius(f64::from(radius));
        match stroke {
            Some(stroke) => {
                layer.setBorderWidth(1.0);
                let stroke_color = ns_color(stroke);
                layer.setBorderColor(Some(&stroke_color.CGColor()));
            }
            None => {
                layer.setBorderWidth(0.0);
            }
        }
    }
}

// -------------------------------------------------------------------------------------------------
// Themed label

pub struct LabelIvars {
    ink: Cell<ColorRole>,
    role: Cell<TypeRole>,
}

define_class!(
    #[unsafe(super(NSTextField))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsLabel"]
    #[ivars = LabelIvars]
    pub struct ThemedLabel;

    unsafe impl NSObjectProtocol for ThemedLabel {}

    impl ThemedLabel {
        /// Labels are decoration: a click must reach the row/table underneath, not stop here.
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            crate::objc_guard::guarded("hit_test", std::ptr::null_mut(), || {
                std::ptr::null_mut()
            })
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty: NSRect) {
            crate::objc_guard::guarded_void("draw_rect", || {
                super::ca_trace::count("Label");
                // SAFETY: Forwarding the same drawRect to NSTextField's implementation.
                let _: () = unsafe { msg_send![super(self), drawRect: dirty] };
            });
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            crate::objc_guard::guarded_void("appearance_changed", || {
            self.apply();
            });
        }
    }
);

impl ThemedLabel {
    pub fn new(
        mtm: MainThreadMarker,
        value: &str,
        role: TypeRole,
        ink: ColorRole,
    ) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(LabelIvars {
            ink: Cell::new(ink),
            role: Cell::new(role),
        });
        // SAFETY: Initializing the allocated subclass with its superclass initializer.
        let label: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        label.setBezeled(false);
        // #184: a label is decoration, never a text-input/AutoFill target (also covers the
        // explicit nil content type; rendering and hit-testing are unchanged).
        crate::autofill::disable_autofill_for_text_field(&label);
        label.setDrawsBackground(false);
        label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        label.setMaximumNumberOfLines(1);
        label.setContentCompressionResistancePriority_forOrientation(
            NSLayoutPriorityDefaultLow,
            NSLayoutConstraintOrientation::Horizontal,
        );
        label.setFont(Some(&font_for(role)));
        label.setStringValue(&NSString::from_str(value));
        label.apply();
        register_label(&label);
        label
    }

    pub fn set_ink(&self, ink: ColorRole) {
        if self.ivars().ink.replace(ink) != ink {
            self.apply();
        }
    }

    pub fn set_type_role(&self, role: TypeRole) {
        if self.ivars().role.replace(role) != role {
            self.setFont(Some(&font_for(role)));
        }
    }

    /// Sets the displayed text. An equal string is a no-op: `setStringValue` still invalidates
    /// the field and commits a window transaction, and the Memory heartbeat must not do that.
    pub fn set_text(&self, value: &str) {
        // Setting an equal string still invalidates the field and commits a window transaction;
        // the live Memory refresh must be a no-op when the displayed text did not change.
        if self.stringValue().to_string() == value {
            return;
        }
        if super::ca_trace::enabled() {
            glance_core::diag::event(glance_core::diag::Level::Debug, "settings.ca")
                .field("kind", "text")
                .field("value", value)
                .emit();
        }
        self.setStringValue(&NSString::from_str(value));
    }

    pub fn apply(&self) {
        let color = token_color(self.ivars().ink.get());
        self.setTextColor(Some(&color));
    }
}

// -------------------------------------------------------------------------------------------------
// Logo

fn logo_icon(dark: bool) -> Option<Retained<NSImage>> {
    let cache = if dark { &LOGO_DARK } else { &LOGO_LIGHT };
    cache.with(|slot| {
        if let Some(image) = slot.borrow().as_ref() {
            return Some(image.clone());
        }
        let bytes: &[u8] = if dark {
            include_bytes!("../../assets/logo-72.png")
        } else {
            include_bytes!("../../assets/logo-light-72.png")
        };
        let data = objc2_foundation::NSData::with_bytes(bytes);
        let image = NSImage::initWithData(NSImage::alloc(), &data)?;
        image.setSize(NSSize::new(36.0, 36.0));
        *slot.borrow_mut() = Some(image.clone());
        Some(image)
    })
}

/// Loads the Settings assets and text stack on an idle turn after launch, so the first
/// Settings open does not pay CoreText/CoreUI first-use costs on its critical path.
pub fn prewarm_text_system() {
    for dark in [false, true] {
        if let Some(image) = logo_icon(dark) {
            let mut rect = NSRect::new(NSPoint::ZERO, NSSize::new(36.0, 36.0));
            // SAFETY: the image is live; the rect is a local and the hints/context are optional.
            unsafe {
                let _ = image.CGImageForProposedRect_context_hints(&mut rect, None, None);
            }
        }
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    for role in TypeRole::ALL {
        let field = NSTextField::new(mtm);
        // #184: prewarm probes are throwaway sizing fields, never editable inputs.
        crate::autofill::disable_autofill_for_text_field(&field);
        let sample = if type_spec(role).mono {
            "173.0 MB 0.05 % 1,234 files"
        } else {
            "Glance Settings memory footprint and calendar access"
        };
        field.setStringValue(&NSString::from_str(sample));
        field.setFont(Some(&font_for(role)));
        field.sizeToFit();
    }
    // The Media pane's tile icon comes from CoreUI's symbol catalog; load it once off the
    // open path.
    let _ = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str("music.note"),
        None,
    );
    // The first page header's two wrapping labels were a 12 ms first-layout cost inside the
    // first pane; warm the same construction and wrap path here at the pane's real width.
    let header = page_header(
        mtm,
        "General",
        "Display, motion, capture, and system behavior",
    );
    header.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(450.0, 96.0)));
    header.layoutSubtreeIfNeeded();
    // Control cells and a two-label setting row are the expensive part of the first pane's
    // card construction. Build and lay out one of each, then drop the registered labels so
    // none of the prewarm survives into Settings memory.
    let popup = NSPopUpButton::new(mtm);
    let dormant_labels = settings_registry::descriptor(SettingId::DeepDormantSecs)
        .option_labels()
        .unwrap_or_default();
    let titles: Vec<Retained<NSString>> = dormant_labels
        .iter()
        .map(|item| NSString::from_str(item))
        .collect();
    popup.addItemsWithTitles(&NSArray::from_retained_slice(&titles));
    popup.setFont(Some(&font_for(TypeRole::ControlRegular)));
    popup.sizeToFit();
    let row = setting_row(mtm, "Prewarm", "Warm the row layout", &popup);
    row.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(450.0, 44.0)));
    row.layoutSubtreeIfNeeded();
    let motion_labels = settings_registry::descriptor(SettingId::MotionSpeed)
        .option_labels()
        .unwrap_or_default();
    let segmented = NSSegmentedControl::new(mtm);
    segmented.setSegmentCount(motion_labels.len() as isize);
    for (index, label) in motion_labels.iter().enumerate() {
        segmented.setLabel_forSegment(&NSString::from_str(label), index as isize);
    }
    segmented.setFont(Some(&font_for(TypeRole::ControlSmall)));
    segmented.sizeToFit();
    let (hover_min, hover_max) = settings_registry::descriptor(SettingId::HoverDelayMs)
        .unsigned_bounds()
        .unwrap_or((HOVER_DELAY_MS_MIN, HOVER_DELAY_MS_MAX));
    let slider = NSSlider::new(mtm);
    slider.setMinValue(hover_min as f64);
    slider.setMaxValue(hover_max as f64);
    slider.sizeToFit();
    // The first pane scroll view loads overlay-scroller templates; warm and drop one.
    let scroll = page_scroll_shell(mtm);
    scroll.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(450.0, 476.0)));
    scroll.layoutSubtreeIfNeeded();
    clear_prewarm_labels();
}

define_class!(
    #[unsafe(super(NSImageView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsLogoView"]
    #[ivars = ()]
    pub struct LogoView;

    unsafe impl NSObjectProtocol for LogoView {}

    impl LogoView {
        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            crate::objc_guard::guarded_void("appearance_changed", || {
            let icon = logo_icon(super::is_dark());
            self.setImage(icon.as_deref());
            self.setNeedsDisplayInRect(self.bounds());
            });
        }
    }
);

impl LogoView {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(());
        // SAFETY: Initializing the allocated subclass with its superclass initializer.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        let icon = logo_icon(super::is_dark());
        view.setImage(icon.as_deref());
        view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        view.widthAnchor()
            .constraintEqualToConstant(36.0)
            .setActive(true);
        view.heightAnchor()
            .constraintEqualToConstant(36.0)
            .setActive(true);
        view
    }
}

// -------------------------------------------------------------------------------------------------
// Themed SF Symbol image

pub struct ImageIvars {
    ink: Cell<ColorRole>,
}

define_class!(
    #[unsafe(super(NSImageView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsImage"]
    #[ivars = ImageIvars]
    pub struct ThemedImageView;

    unsafe impl NSObjectProtocol for ThemedImageView {}

    impl ThemedImageView {
        /// Icons are decoration: a click must reach the control underneath, not stop here.
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            crate::objc_guard::guarded("hit_test", std::ptr::null_mut(), || {
                std::ptr::null_mut()
            })
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            crate::objc_guard::guarded_void("appearance_changed", || {
            self.apply();
            });
        }
    }
);

impl ThemedImageView {
    pub fn new(mtm: MainThreadMarker, symbol: &str, ink: ColorRole) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(ImageIvars {
            ink: Cell::new(ink),
        });
        // SAFETY: Initializing the allocated subclass with its superclass initializer.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        view.setImage(
            NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(symbol),
                None,
            )
            .as_deref(),
        );
        view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        view.apply();
        register_image(&view);
        view
    }

    pub fn set_ink(&self, ink: ColorRole) {
        self.ivars().ink.set(ink);
        self.apply();
    }

    pub fn apply(&self) {
        self.setContentTintColor(Some(&token_color(self.ivars().ink.get())));
    }
}

// -------------------------------------------------------------------------------------------------
// Focus helpers

/// Focus ring inside the view's own bounds.
///
/// AppKit clips `drawRect:` to the dirty rect, and this QA path invalidates only `bounds`.
/// The old rings were drawn at negative origins, outside the bounds, so they were never
/// visible (and `cacheDisplayInRect` reproduced that). Keeping the ring inset guarantees it
/// is painted for both on-screen focus and the own-window capture.
pub fn focus_ring_rect(bounds: NSRect, inset: f64) -> NSRect {
    let (x, y, width, height) = glance_core::focus::inset_focus_ring(
        bounds.origin.x,
        bounds.origin.y,
        bounds.size.width,
        bounds.size.height,
        inset,
    );
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

/// Increase Contrast thickens the focus ring; Reduce Motion does not apply to this static ring.
fn focus_ring_width(normal: f64) -> f64 {
    let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
    // SAFETY: `NSWorkspace` is a live shared object and this is a read-only accessibility query.
    let increased: bool =
        unsafe { msg_send![&*workspace, accessibilityDisplayShouldIncreaseContrast] };
    if increased { normal + 1.0 } else { normal }
}

/// Dedicated focus-ring layer. Independent of `drawRect:` and cheap (one CAShapeLayer per
/// control), so it survives layer-backed views and the own-window QA capture.
fn update_focus_layer(
    view: &NSView,
    slot: &RefCell<Option<Retained<CAShapeLayer>>>,
    visible: bool,
    inset: f64,
    corner: f64,
    normal_width: f64,
    ink: ColorRole,
) {
    let layer = if let Some(layer) = slot.borrow().as_ref() {
        layer.clone()
    } else {
        if view.layer().is_none() {
            view.setWantsLayer(true);
        }
        let Some(parent) = view.layer() else {
            return;
        };
        let layer = CAShapeLayer::new();
        layer.setFillColor(None);
        layer.setZPosition(1000.0);
        parent.addSublayer(&layer);
        *slot.borrow_mut() = Some(layer.clone());
        layer
    };
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    let ring_rect = focus_ring_rect(view.bounds(), inset);
    layer.setFrame(ring_rect);
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(ring_rect, corner, corner);
    layer.setPath(Some(&path.CGPath()));
    let stroke = token_color(ink);
    layer.setStrokeColor(Some(&stroke.CGColor()));
    layer.setLineWidth(focus_ring_width(normal_width));
    layer.setHidden(!visible);
    CATransaction::commit();
}

// -------------------------------------------------------------------------------------------------
// Toggle

pub struct ToggleIvars {
    focused: Cell<bool>,
    ring: RefCell<Option<Retained<CAShapeLayer>>>,
}

define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsToggle"]
    #[ivars = ToggleIvars]
    pub struct ToggleView;

    unsafe impl NSObjectProtocol for ToggleView {}

    impl ToggleView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            crate::objc_guard::guarded_void("draw_rect", || {
            super::ca_trace::count("Toggle");
            let bounds = self.bounds();
            let on = self.state() == NSControlStateValueOn;
            let track_rect = NSRect::new(
                NSPoint::new(bounds.origin.x + 1.0, bounds.origin.y + 2.0),
                NSSize::new(bounds.size.width - 2.0, bounds.size.height - 4.0),
            );
            let track = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                track_rect,
                track_rect.size.height / 2.0,
                track_rect.size.height / 2.0,
            );
            if on {
                token_color(ColorRole::Accent).setFill();
                track.fill();
            } else {
                token_color(ColorRole::Well).setFill();
                track.fill();
                token_color(ColorRole::InkSubtle).setStroke();
                track.setLineWidth(1.0);
                track.stroke();
            }
            let knob_size = bounds.size.height - 6.0;
            let knob_x = if on {
                bounds.origin.x + bounds.size.width - knob_size - 3.0
            } else {
                bounds.origin.x + 3.0
            };
            let knob_rect = NSRect::new(
                NSPoint::new(knob_x, bounds.origin.y + 3.0),
                NSSize::new(knob_size, knob_size),
            );
            let knob = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                knob_rect,
                knob_size / 2.0,
                knob_size / 2.0,
            );
            if on {
                token_color(ColorRole::KnobOn).setFill();
            } else {
                token_color(ColorRole::Knob).setFill();
            }
            knob.fill();
            if !on {
                token_color(ColorRole::InkSubtle).setStroke();
                knob.setLineWidth(1.0);
                knob.stroke();
            }
            if self.isHighlighted() {
                let overlay = NSRect::new(
                    bounds.origin,
                    NSSize::new(bounds.size.width, bounds.size.height),
                );
                let overlay_radius = bounds.size.height / 2.0;
                let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    overlay,
                    overlay_radius,
                    overlay_radius,
                );
                token_color_alpha(ColorRole::OverlayScrim, PRESSED_OVERLAY_ALPHA).setFill();
                path.fill();
            }
            });
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            crate::objc_guard::guarded("accepts_first_responder", false, || true)
        }

        #[unsafe(method(setGlanceFocusVisible:))]
        fn set_glance_focus_visible(&self, visible: bool) {
            crate::objc_guard::guarded_void("set_glance_focus_visible", || {
                self.ivars().focused.set(visible);
                self.refresh_focus_ring();
            });
        }

        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> bool {
            crate::objc_guard::guarded("become_first_responder", false, || {
                // SAFETY: This is NSResponder's own focus transition on the live view.
                let accepted: bool = unsafe { msg_send![super(self), becomeFirstResponder] };
                if accepted {
                    self.ivars().focused.set(true);
                    self.refresh_focus_ring();
                }
                accepted
            })
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            crate::objc_guard::guarded("resign_first_responder", false, || {
                // SAFETY: This is NSResponder's own focus transition on the live view.
                let resigned: bool = unsafe { msg_send![super(self), resignFirstResponder] };
                if resigned {
                    self.ivars().focused.set(false);
                    self.refresh_focus_ring();
                }
                resigned
            })
        }

        /// A user open can be non-key while Glance is inactive; the first click must still be
        /// delivered to this toggle instead of being spent on the window transition (#84).
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: *mut objc2_app_kit::NSEvent) -> bool {
            crate::objc_guard::guarded("accepts_first_mouse", true, || true)
        }

        #[unsafe(method(mouseDown:))]
        fn toggle_mouse_down(&self, event: &NSEvent) {
            crate::objc_guard::guarded_void("toggle_mouse_down", || {
                // SAFETY: Forwarding the same event to NSButton's tracking path. Without this
                // override, a first-open click delivered through -[NSWindow sendEvent:] never
                // reaches NSButton's cell tracking and the action is silently dropped
                // (REG-154; the #84 native redesign dropped the v1.3.0 REG-065 fix).
                let _: () = unsafe { msg_send![super(self), mouseDown: event] };
            });
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            crate::objc_guard::guarded_void("appearance_changed", || {
            self.setNeedsDisplayInRect(self.bounds());
            self.refresh_focus_ring();
            });
        }

        #[unsafe(method(layout))]
        fn layout(&self) {
            crate::objc_guard::guarded_void("layout", || {
                // SAFETY: NSView's own layout pass on the live view.
                let _: () = unsafe { msg_send![super(self), layout] };
                self.refresh_focus_ring();
            });
        }
    }
);

impl ToggleView {
    pub fn new(
        mtm: MainThreadMarker,
        on: bool,
        label: &str,
        help: &str,
        target: &AnyObject,
        action: objc2::runtime::Sel,
    ) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(ToggleIvars {
            focused: Cell::new(false),
            ring: RefCell::new(None),
        });
        // SAFETY: Initializing the allocated subclass with its superclass initializer.
        let button: Retained<Self> = unsafe {
            msg_send![super(this), initWithFrame: NSRect::new(NSPoint::ZERO, NSSize::new(38.0, 22.0))]
        };
        button.setButtonType(NSButtonType::Toggle);
        button.setBordered(false);
        button.setTitle(&NSString::from_str(""));
        button.setFocusRingType(NSFocusRingType::None);
        let ns_label = NSString::from_str(label);
        let ns_help = NSString::from_str(help);
        // SAFETY: Both selectors are declared on `NSButton`'s NSAccessibility category and
        // accept an `NSString`; the strings outlive the call.
        unsafe {
            let _: () = msg_send![&*button, setAccessibilityLabel: &*ns_label];
            let _: () = msg_send![&*button, setAccessibilityHelp: &*ns_help];
        }
        button.set_state_value(on);
        // SAFETY: The target is the live controller and the selector is an `@objc` method on it.
        unsafe {
            button.setTarget(Some(target));
            button.setAction(Some(action));
        }
        button
            .widthAnchor()
            .constraintEqualToConstant(38.0)
            .setActive(true);
        button
            .heightAnchor()
            .constraintEqualToConstant(22.0)
            .setActive(true);
        button
    }

    fn refresh_focus_ring(&self) {
        let ink = if self.state() == NSControlStateValueOn {
            ColorRole::FocusOnTrack
        } else {
            ColorRole::Focus
        };
        update_focus_layer(
            self,
            &self.ivars().ring,
            self.ivars().focused.get(),
            2.0,
            f64::from(radius_focus_ring()),
            1.5,
            ink,
        );
    }

    pub fn set_state_value(&self, on: bool) {
        self.setState(if on {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        self.refresh_focus_ring();
    }
}

// -------------------------------------------------------------------------------------------------
// Focus button (primary / preview / steppers)

pub struct FocusButtonIvars {
    on_accent: Cell<bool>,
    focused: Cell<bool>,
    ring: RefCell<Option<Retained<CAShapeLayer>>>,
}

define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsFocusButton"]
    #[ivars = FocusButtonIvars]
    pub struct FocusButtonView;

    unsafe impl NSObjectProtocol for FocusButtonView {}

    impl FocusButtonView {
        /// A user open can be non-key while Glance is inactive; the first click must still be
        /// delivered to this button instead of being spent on the window transition (#84).
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: *mut objc2_app_kit::NSEvent) -> bool {
            crate::objc_guard::guarded("accepts_first_mouse", true, || true)
        }

        #[unsafe(method(mouseDown:))]
        fn focus_button_mouse_down(&self, event: &NSEvent) {
            crate::objc_guard::guarded_void("focus_button_mouse_down", || {
                // SAFETY: Forwarding the same event to NSButton's tracking path; see the
                // ToggleView override for why the first-open click needs it (REG-154).
                let _: () = unsafe { msg_send![super(self), mouseDown: event] };
            });
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            crate::objc_guard::guarded("accepts_first_responder", false, || true)
        }

        #[unsafe(method(setGlanceFocusVisible:))]
        fn set_glance_focus_visible(&self, visible: bool) {
            crate::objc_guard::guarded_void("set_glance_focus_visible", || {
                self.ivars().focused.set(visible);
                self.refresh_focus_ring();
            });
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            crate::objc_guard::guarded_void("appearance_changed", || {
                self.setNeedsDisplayInRect(self.bounds());
                self.refresh_focus_ring();
            });
        }

        #[unsafe(method(layout))]
        fn layout(&self) {
            crate::objc_guard::guarded_void("layout", || {
                // SAFETY: NSView's own layout pass on the live view.
                let _: () = unsafe { msg_send![super(self), layout] };
                self.refresh_focus_ring();
            });
        }

        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> bool {
            crate::objc_guard::guarded("become_first_responder", false, || {
                // SAFETY: This is NSResponder's own focus transition on the live view.
                let accepted: bool = unsafe { msg_send![super(self), becomeFirstResponder] };
                if accepted {
                    self.ivars().focused.set(true);
                    self.refresh_focus_ring();
                }
                accepted
            })
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            crate::objc_guard::guarded("resign_first_responder", false, || {
                // SAFETY: This is NSResponder's own focus transition on the live view.
                let resigned: bool = unsafe { msg_send![super(self), resignFirstResponder] };
                if resigned {
                    self.ivars().focused.set(false);
                    self.refresh_focus_ring();
                }
                resigned
            })
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty_rect: NSRect) {
            crate::objc_guard::guarded_void("draw_rect", || {
            super::ca_trace::count("FocusButton");
            // SAFETY: Forwarding the same drawRect to NSButton's implementation.
            let _: () = unsafe { msg_send![super(self), drawRect: dirty_rect] };
            let bounds = self.bounds();
            if self.isHighlighted() {
                let radius = f64::from(radius_control());
                let path =
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, radius, radius);
                token_color_alpha(ColorRole::OverlayScrim, PRESSED_OVERLAY_ALPHA).setFill();
                path.fill();
            }
            });
        }
    }
);

impl FocusButtonView {
    fn refresh_focus_ring(&self) {
        update_focus_layer(
            self,
            &self.ivars().ring,
            self.ivars().focused.get(),
            2.5,
            f64::from(radius_focus_ring()),
            2.0,
            if self.ivars().on_accent.get() {
                ColorRole::FocusOnAccent
            } else {
                ColorRole::Focus
            },
        );
    }

    pub fn new(
        mtm: MainThreadMarker,
        target: &AnyObject,
        action: objc2::runtime::Sel,
    ) -> Retained<Self> {
        Self::with_accent(mtm, target, action, false)
    }

    /// A button whose fill is the accent colour: its focus ring needs accent-aware ink.
    pub fn new_on_accent(
        mtm: MainThreadMarker,
        target: &AnyObject,
        action: objc2::runtime::Sel,
    ) -> Retained<Self> {
        Self::with_accent(mtm, target, action, true)
    }

    fn with_accent(
        mtm: MainThreadMarker,
        target: &AnyObject,
        action: objc2::runtime::Sel,
        on_accent: bool,
    ) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(FocusButtonIvars {
            on_accent: Cell::new(on_accent),
            focused: Cell::new(false),
            ring: RefCell::new(None),
        });
        // SAFETY: Initializing the allocated subclass with its superclass initializer.
        let button: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        button.setButtonType(NSButtonType::MomentaryPushIn);
        button.setBordered(false);
        button.setFocusRingType(NSFocusRingType::None);
        if let Some(cell) = button.cell() {
            cell.setFocusRingType(NSFocusRingType::None);
        }
        // SAFETY: The target is the live controller and the selector is an `@objc` method.
        unsafe {
            button.setTarget(Some(target));
            button.setAction(Some(action));
        }
        button
    }
}

// -------------------------------------------------------------------------------------------------
// Flipped document view

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsFlippedView"]
    #[ivars = ()]
    pub struct FlippedView;

    unsafe impl NSObjectProtocol for FlippedView {}

    impl FlippedView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            crate::objc_guard::guarded("is_flipped", true, || true)
        }
    }
);

impl FlippedView {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(());
        // SAFETY: Initializing the allocated subclass with its superclass initializer.
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }
}

// -------------------------------------------------------------------------------------------------
// Sidebar table row + cell

pub struct SidebarRowIvars {
    hovered: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSTableRowView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsSidebarRow"]
    #[ivars = SidebarRowIvars]
    pub struct SidebarRow;

    unsafe impl NSObjectProtocol for SidebarRow {}

    impl SidebarRow {
        /// The row is the click target (the cell and its labels are decoration).
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            crate::objc_guard::guarded("sidebar_row_hit_test", std::ptr::null_mut(), || {
                self as *const Self as *mut NSView
            })
        }

        /// A non-activating panel is key but not main on first open; a real first click must
        /// reach the row instead of being spent activating the window.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: *mut objc2_app_kit::NSEvent) -> bool {
            crate::objc_guard::guarded("accepts_first_mouse", true, || true)
        }

        /// Select on mouse-down, like Finder and System Settings, instead of waiting for the
        /// table's tracking loop to see the mouse-up.
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            crate::objc_guard::guarded_void("sidebar_row_mouse_down", || {
                // SAFETY: the row's superview in a view-based table is the NSTableView.
                let table = (unsafe { self.superview() })
                    .and_then(|view| view.downcast::<NSTableView>().ok());
                let Some(table) = table else {
                    glance_core::diag::event(
                        glance_core::diag::Level::Debug,
                        "settings.input",
                    )
                    .field("kind", "row_mouse_down")
                    .field("table", "missing")
                    .emit();
                    return;
                };
                let point = table.convertPoint_fromView(event.locationInWindow(), None);
                let row = table.rowAtPoint(point);
                let window = self.window();
                let key = window.as_ref().is_some_and(|window| window.isKeyWindow());
                let active = MainThreadMarker::new()
                    .is_some_and(|mtm| objc2_app_kit::NSApplication::sharedApplication(mtm).isActive());
                let responder = window
                    .as_ref()
                    .and_then(|window| window.firstResponder())
                    .map(|responder| {
                        objc2::runtime::AnyObject::class(&responder)
                            .name()
                            .to_string_lossy()
                            .into_owned()
                    })
                    .unwrap_or_default();
                let selected_before = table.selectedRow();
                glance_core::diag::event(glance_core::diag::Level::Debug, "settings.input")
                    .field("kind", "row_mouse_down")
                    .field("row", row)
                    .field("x", format_args!("{:.1}", point.x))
                    .field("y", format_args!("{:.1}", point.y))
                    .field("key", key)
                    .field("active", active)
                    .field("responder", responder)
                    .field("selected_before", selected_before)
                    .emit();
                if row < 0 {
                    return;
                }
                table.selectRowIndexes_byExtendingSelection(
                    &objc2_foundation::NSIndexSet::indexSetWithIndex(row as usize),
                    false,
                );
            });
        }

        #[unsafe(method(drawBackgroundInRect:))]
        fn draw_background(&self, _dirty_rect: NSRect) {
            crate::objc_guard::guarded_void("draw_background", || {
            super::ca_trace::count("SidebarRow");
            let selected = self.isSelected();
            let hovered = self.ivars().hovered.get();
            if !selected && !hovered {
                return;
            }
            let bounds = self.bounds();
            let rect = NSRect::new(
                NSPoint::new(bounds.origin.x + 1.0, bounds.origin.y + 1.0),
                NSSize::new(bounds.size.width - 2.0, bounds.size.height - 2.0),
            );
            let radius = f64::from(radius_tile());
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, radius, radius);
            let fill = if selected {
                ColorRole::Accent
            } else {
                // Neutral hover: the selection accent is reserved for the selected row, so a
                // stale/real hover can never paint a second blue pill next to it.
                ColorRole::Hover
            };
            token_color(fill).setFill();
            path.fill();
            });
        }

        #[unsafe(method(setHovered:))]
        fn set_hovered(&self, hovered: bool) {
            crate::objc_guard::guarded_void("set_hovered", || {
                if self.ivars().hovered.replace(hovered) != hovered {
                    self.setNeedsDisplayInRect(self.bounds());
                }
            });
        }

        #[unsafe(method(isHovered))]
        fn is_hovered(&self) -> bool {
            crate::objc_guard::guarded("is_hovered", false, || self.ivars().hovered.get())
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking(&self) {
            crate::objc_guard::guarded_void("update_tracking", || {
            for area in self.trackingAreas().iter() {
                self.removeTrackingArea(&area);
            }
            let options = NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::ActiveInActiveApp
                | NSTrackingAreaOptions::InVisibleRect;
            // SAFETY: The tracking area is initialized with this live row as its owner and no
            // user info; AppKit copies it into the row's tracking-area list.
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    self.bounds(),
                    options,
                    Some(self),
                    None,
                )
            };
            self.addTrackingArea(&area);
            });
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &objc2_app_kit::NSEvent) {
            crate::objc_guard::guarded_void("mouse_entered", || {
            self.ivars().hovered.set(true);
            self.setNeedsDisplayInRect(self.bounds());
            });
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &objc2_app_kit::NSEvent) {
            crate::objc_guard::guarded_void("mouse_exited", || {
            self.ivars().hovered.set(false);
            self.setNeedsDisplayInRect(self.bounds());
            });
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            crate::objc_guard::guarded_void("appearance_changed", || {
            self.setNeedsDisplayInRect(self.bounds());
            });
        }
    }
);

impl SidebarRow {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(SidebarRowIvars {
            hovered: Cell::new(false),
        });
        // SAFETY: Initializing the allocated subclass with its superclass initializer.
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }
}

pub struct NavCellIvars {
    label: Retained<ThemedLabel>,
    image: Retained<ThemedImageView>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsNavCell"]
    #[ivars = NavCellIvars]
    pub struct NavCell;

    unsafe impl NSObjectProtocol for NavCell {}

    impl NavCell {
        /// The cell is painted decoration; the enclosing NSTableView owns selection and clicks.
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            crate::objc_guard::guarded("hit_test", std::ptr::null_mut(), || {
                std::ptr::null_mut()
            })
        }

        #[unsafe(method(setSelected:))]
        fn set_selected(&self, selected: bool) {
            crate::objc_guard::guarded_void("set_selected", || {
            if selected {
                self.ivars().label.set_ink(ColorRole::AccentInk);
                self.ivars().image.set_ink(ColorRole::AccentInk);
                self.ivars().label.set_type_role(TypeRole::LabelStrong);
            } else {
                self.ivars().label.set_ink(ColorRole::Ink);
                self.ivars().image.set_ink(ColorRole::InkSubtle);
                self.ivars().label.set_type_role(TypeRole::Label);
            }
            });
        }
    }
);

impl NavCell {
    pub fn new(mtm: MainThreadMarker, title: &str, symbol: &str, selected: bool) -> Retained<Self> {
        let label = text(mtm, title, TypeRole::Label, ColorRole::Ink);
        let image = ThemedImageView::new(mtm, symbol, ColorRole::InkSubtle);
        let this = mtm.alloc().set_ivars(NavCellIvars {
            label: label.clone(),
            image: image.clone(),
        });
        // SAFETY: Initializing the allocated subclass with its superclass initializer.
        let cell: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        cell.addSubview(&image);
        cell.addSubview(&label);
        image.setTranslatesAutoresizingMaskIntoConstraints(false);
        label.setTranslatesAutoresizingMaskIntoConstraints(false);
        image
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&cell.leadingAnchor(), 12.0)
            .setActive(true);
        image
            .centerYAnchor()
            .constraintEqualToAnchor(&cell.centerYAnchor())
            .setActive(true);
        image
            .widthAnchor()
            .constraintEqualToConstant(16.0)
            .setActive(true);
        image
            .heightAnchor()
            .constraintEqualToConstant(16.0)
            .setActive(true);
        label
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&image.trailingAnchor(), 14.0)
            .setActive(true);
        label
            .centerYAnchor()
            .constraintEqualToAnchor(&cell.centerYAnchor())
            .setActive(true);
        label
            .trailingAnchor()
            .constraintLessThanOrEqualToAnchor_constant(&cell.trailingAnchor(), -4.0)
            .setActive(true);
        // SAFETY: `setSelected:` is the cell's own `@objc` method.
        let _: () = unsafe { msg_send![&*cell, setSelected: selected] };
        cell
    }
}

// -------------------------------------------------------------------------------------------------
// Meter bar

pub struct BarIvars {
    fraction: Cell<f64>,
    role: Cell<u8>,
    track: Retained<CALayer>,
    fill: Retained<CALayer>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsBar"]
    #[ivars = BarIvars]
    pub struct Bar;

    unsafe impl NSObjectProtocol for Bar {}

    impl Bar {
        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            crate::objc_guard::guarded_void("set_frame_size", || {
                // SAFETY: Forwarding the same frame-size change to NSView's implementation.
                let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
                self.sync_layers();
            });
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            crate::objc_guard::guarded_void("appearance_changed", || {
                self.apply_palette();
            });
        }
    }
);

impl Bar {
    pub fn new(mtm: MainThreadMarker, fraction: f64, role: u8) -> Retained<Self> {
        let track = CALayer::new();
        let fill = CALayer::new();
        let this = mtm.alloc().set_ivars(BarIvars {
            fraction: Cell::new(fraction.clamp(0.0, 1.0)),
            role: Cell::new(role),
            track: track.clone(),
            fill: fill.clone(),
        });
        // SAFETY: Initializing the allocated subclass with its superclass initializer.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            layer.addSublayer(&track);
            layer.addSublayer(&fill);
        }
        view.heightAnchor()
            .constraintEqualToConstant(6.0)
            .setActive(true);
        view.apply_palette();
        view
    }

    pub fn set_fraction(&self, fraction: f64) {
        let fraction = fraction.clamp(0.0, 1.0);
        if self.ivars().fraction.replace(fraction) != fraction {
            self.sync_layers();
        }
    }

    pub fn set_role(&self, role: u8) {
        if self.ivars().role.replace(role) != role {
            self.apply_palette();
        }
    }

    fn apply_palette(&self) {
        let table = token_table();
        let ivars = self.ivars();
        let track = ns_color(table.rgba(ColorRole::Well));
        ivars.track.setBackgroundColor(Some(&track.CGColor()));
        let color = match ivars.role.get() {
            1 => ns_color(
                table
                    .rgba(ColorRole::Accent)
                    .with_alpha(BAR_ACCENT_ALPHAS[0]),
            ),
            2 => ns_color(
                table
                    .rgba(ColorRole::Accent)
                    .with_alpha(BAR_ACCENT_ALPHAS[1]),
            ),
            3 => ns_color(
                table
                    .rgba(ColorRole::Accent)
                    .with_alpha(BAR_ACCENT_ALPHAS[2]),
            ),
            4 => ns_color(table.rgba(ColorRole::InkSubtle)),
            5 => ns_color(table.rgba(ColorRole::Success)),
            6 => ns_color(table.rgba(ColorRole::Danger)),
            _ => ns_color(table.rgba(ColorRole::Accent)),
        };
        ivars.fill.setBackgroundColor(Some(&color.CGColor()));
        self.sync_layers();
    }

    fn sync_layers(&self) {
        let bounds = self.bounds();
        let ivars = self.ivars();
        let radius = (bounds.size.height / 2.0).max(0.0);
        ivars.track.setFrame(bounds);
        ivars.track.setCornerRadius(radius);
        ivars.fill.setCornerRadius(radius);
        let fraction = ivars.fraction.get().clamp(0.0, 1.0);
        let width = if fraction <= 0.0 {
            0.0
        } else {
            (bounds.size.width * fraction)
                .max(bounds.size.height)
                .min(bounds.size.width)
        };
        ivars.fill.setFrame(NSRect::new(
            bounds.origin,
            NSSize::new(width.max(0.0), bounds.size.height),
        ));
        ivars.fill.setHidden(width <= 0.0);
    }
}

// -------------------------------------------------------------------------------------------------
// Animation-speed preview swatch

pub struct NotchPreviewIvars {
    silhouette: Retained<CAShapeLayer>,
    scale_x: Retained<CASpringAnimation>,
    scale_y: Retained<CASpringAnimation>,
}

fn preview_spring(key: &str) -> Retained<CASpringAnimation> {
    let animation = CASpringAnimation::animationWithKeyPath(Some(&NSString::from_str(key)));
    animation.setMass(1.0);
    animation.setInitialVelocity(0.0);
    animation.setAutoreverses(true);
    animation.setRemovedOnCompletion(true);
    animation
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsNotchPreview"]
    #[ivars = NotchPreviewIvars]
    pub struct NotchPreview;

    unsafe impl NSObjectProtocol for NotchPreview {}

    impl NotchPreview {
        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            crate::objc_guard::guarded_void("appearance_changed", || {
                self.apply_palette();
            });
        }
    }
);

impl NotchPreview {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc();
        let silhouette = CAShapeLayer::new();
        let scale_x = preview_spring("transform.scale.x");
        let scale_y = preview_spring("transform.scale.y");
        // SAFETY: Initializing the allocated NSView subclass with its superclass initializer.
        let view: Retained<Self> = unsafe {
            msg_send![super(this.set_ivars(NotchPreviewIvars {
                silhouette: silhouette.clone(),
                scale_x,
                scale_y,
            })), initWithFrame: NSRect::new(NSPoint::ZERO, NSSize::new(128.0, 26.0))]
        };
        view.widthAnchor()
            .constraintEqualToConstant(128.0)
            .setActive(true);
        view.heightAnchor()
            .constraintEqualToConstant(26.0)
            .setActive(true);
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            layer.addSublayer(&silhouette);
        }
        silhouette.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(128.0, 26.0)));
        view.apply_palette();
        view.set_compact_transform();
        view
    }

    fn apply_palette(&self) {
        let path = silhouette_path();
        self.ivars().silhouette.setPath(Some(&path));
        let fill = token_color(ColorRole::Ink);
        self.ivars().silhouette.setFillColor(Some(&fill.CGColor()));
    }

    fn set_compact_transform(&self) {
        let compact = CATransform3D::new_scale(0.42, 0.50, 1.0);
        self.ivars().silhouette.setTransform(compact);
    }

    /// Native Core Animation: the window server interpolates the spring; the app does no
    /// per-frame work. Reduce Motion is handled by the caller (no animation).
    pub fn animate(&self, duration_secs: f64, bounce: f64) {
        let duration = duration_secs.clamp(0.12, 2.4) / 2.0;
        let stiffness = (std::f64::consts::TAU / duration).powi(2);
        let damping = (2.0 * stiffness.sqrt() * (1.0 - bounce.clamp(0.0, 0.9))).max(0.1);
        for (animation, from, to) in [
            (&self.ivars().scale_x, 0.42, 1.0),
            (&self.ivars().scale_y, 0.50, 1.0),
        ] {
            // The CASpringAnimation objects are created with the view; only their numbers change.
            animation.setStiffness(stiffness);
            animation.setDamping(damping);
            animation.setDuration(duration);
            let from = NSNumber::new_f64(from);
            let to = NSNumber::new_f64(to);
            // SAFETY: NSNumber values live through this call; the animation copies them.
            unsafe {
                animation.setFromValue(Some(&from));
                animation.setToValue(Some(&to));
            }
            self.ivars().silhouette.addAnimation_forKey(animation, None);
        }
    }

    pub fn stop(&self) {
        self.ivars().silhouette.removeAllAnimations();
        self.set_compact_transform();
    }
}

fn silhouette_path() -> Retained<objc2_core_graphics::CGPath> {
    // Expanded silhouette in the 128×26 layer: body plus two shoulders and a centre bump.
    let body_radius = f64::from(radius_preview_body());
    let feature_radius = f64::from(radius_preview_feature());
    let body = NSRect::new(NSPoint::new(5.0, 2.0), NSSize::new(118.0, 20.0));
    let path =
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(body, body_radius, body_radius);
    for side in 0..2 {
        let shoulder = NSRect::new(
            NSPoint::new(if side == 0 { 14.0 } else { 94.0 }, 19.0),
            NSSize::new(20.0, 5.0),
        );
        let part = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
            shoulder,
            feature_radius,
            feature_radius,
        );
        path.appendBezierPath(&part);
    }
    let notch = NSRect::new(NSPoint::new(54.0, 20.0), NSSize::new(20.0, 5.0));
    let part = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
        notch,
        feature_radius,
        feature_radius,
    );
    path.appendBezierPath(&part);
    path.CGPath()
}

// -------------------------------------------------------------------------------------------------
// Settings window (Cmd-W / Escape close)

fn set_responder_focus_visible(responder: Option<&NSResponder>, visible: bool) {
    let Some(responder) = responder else {
        return;
    };
    // SAFETY: Only the two custom focusable classes implement this method; the selector check
    // keeps every other responder (table, field editor, window) untouched.
    let responds: bool =
        unsafe { msg_send![responder, respondsToSelector: sel!(setGlanceFocusVisible:)] };
    if responds {
        // SAFETY: `responds` proved the receiver implements `setGlanceFocusVisible:` (BOOL arg,
        // void return), which only the two custom focusable classes define.
        let _: () = unsafe { msg_send![responder, setGlanceFocusVisible: visible] };
    }
}

pub struct SettingsWindowIvars {
    /// True for a user open: a click may make the panel key. False for a background/gate open,
    /// which stays show-only even for the harness's synthetic clicks.
    focused_open: Cell<bool>,
    /// The one owner of "page first, then keyboard" (#155). Resting state is `Waiting`: the
    /// panel is open, not key, and a permitted click may start a handover.
    key_handover: RefCell<SettingsKeyHandover>,
    /// Which open/reopen this gate belongs to. A frame callback from an older open is ignored.
    key_generation: Cell<u64>,
    /// `canBecomeKeyWindow` is true only while a permitted handover (or key-on-open, Preview
    /// re-key, QA capture) is actually asking. This is what keeps AppKit's mouse-down funnel
    /// from keying the panel behind our back.
    key_allowed: Cell<bool>,
    /// A real click on a control that does not track is followed by a separate mouse-up. The
    /// handover waits for that up; a tracking loop consumes the up and ends the click itself.
    awaiting_mouse_up: Cell<bool>,
    /// One-shot Core Animation commit observer: records that the click's page transaction has
    /// committed. The display tick is armed independently at the click end so a tick that lands
    /// just before this commit is remembered rather than lost.
    commit_observer: RefCell<Option<objc2_core_foundation::CFRetained<CFRunLoopObserver>>>,
    /// One-shot frame probe: the handover consumes the first display tick after the click ends.
    /// A tick before the commit is remembered; the commit then completes the handover.
    frame_link: RefCell<Option<Retained<CADisplayLink>>>,
    /// True while the NSWorkspace activation observer is installed.
    workspace_observer: Cell<bool>,
}

define_class!(
    #[unsafe(super(objc2_app_kit::NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsWindow"]
    #[ivars = SettingsWindowIvars]
    pub struct SettingsWindow;

    unsafe impl NSObjectProtocol for SettingsWindow {}

    impl SettingsWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            // #155: the panel may become key only at a boundary the product chose: key-on-open
            // when Glance is active, the click handover after its frame, or an explicit Preview
            // re-key. AppKit's mouse-down funnel asks this too, so returning false while
            // `Waiting` is what keeps the key round-trip out of the click's first frame.
            crate::objc_guard::guarded("can_become_key_window", false, || {
                self.ivars().key_allowed.get()
            })
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool {
            crate::objc_guard::guarded("can_become_main_window", true, || true)
        }

        /// The click boundary of a non-key panel. This only *starts* the gate: AppKit's own
        /// click-to-key is declined by `canBecomeKeyWindow` and the product never keys in the
        /// mouse-down turn.
        #[unsafe(method(sendEvent:))]
        fn send_event(&self, event: &objc2_app_kit::NSEvent) {
            crate::objc_guard::guarded_void("settings_send_event", || {
                super::gate::trace_mark("mk_enter");
                let kind = event.r#type();
                let mut started_click = false;
                if kind == NSEventType::LeftMouseDown && !self.isKeyWindow() {
                    super::gate::trace_mark("mk_nonkey_down");
                    let mut handover = self.ivars().key_handover.borrow_mut();
                    if handover.phase() == SettingsKeyPhase::Waiting {
                        let mode = super::open_mode_from_focused(self.ivars().focused_open.get());
                        let allowed = settings_may_take_keys(
                            mode,
                            SettingsKeyTrigger::Click,
                            super::app_is_active(),
                        );
                        handover.on_click_began(allowed);
                        started_click = allowed;
                        if allowed {
                            super::gate::trace_mark("mk_click_begin");
                        } else {
                            super::gate::trace_mark("mk_click_declined");
                        }
                    }
                }
                super::gate::trace_mark("mk_super_begin");
                // SAFETY: Forwarding the same event to NSWindow's implementation.
                let _: () = unsafe { msg_send![super(self), sendEvent: event] };
                super::gate::trace_mark("mk_super_end");
                if started_click {
                    // A tracking loop (button, slider, popup) consumes the up inside sendEvent;
                    // a plain row select does not, so wait for the up the window will receive
                    // next. Either way the page change has already been dispatched here.
                    if objc2_app_kit::NSEvent::pressedMouseButtons() == 0 {
                        self.finish_click();
                    } else {
                        self.ivars().awaiting_mouse_up.set(true);
                    }
                } else if kind == NSEventType::LeftMouseUp && self.ivars().awaiting_mouse_up.replace(false)
                {
                    // The up has been delivered to the control; now the click is finished.
                    self.finish_click();
                }
            });
        }

        /// One-shot display-link callback: the click's frame boundary has been reached.
        #[unsafe(method(handoverFrame:))]
        fn handover_frame(&self, _link: &CADisplayLink) {
            crate::objc_guard::guarded_void("settings_handover_frame", || {
                super::gate::trace_mark("ho_frame");
                // One post-click tick is all the handover can ever use: it either completes the
                // handover now (the commit settled first) or is remembered until the commit
                // arrives. Invalidate before acting so no 120 Hz link survives either branch.
                self.invalidate_frame_link();
                let action = self.ivars().key_handover.borrow_mut().on_tick();
                if action == SettingsKeyAction::RequestKey {
                    self.request_key_after_click();
                }
            });
        }

        /// Another app came forward while a click handover was pending: drop it. The level is
        /// already the normal-window level from the open, so no level work belongs here.
        #[unsafe(method(workspaceActivated:))]
        fn workspace_activated(&self, _notification: &objc2_foundation::NSNotification) {
            crate::objc_guard::guarded_void("settings_workspace_activated", || {
                if self.ivars().key_handover.borrow().phase().is_pending() {
                    super::gate::trace_mark("ho_cancel_app");
                    self.cancel_key_handover();
                }
            });
        }

        #[unsafe(method(makeFirstResponder:))]
        fn make_first_responder(&self, responder: Option<&NSResponder>) -> bool {
            crate::objc_guard::guarded("make_first_responder", false, || {
                let previous = self.firstResponder();
                // SAFETY: NSWindow's own responder transition on the live window.
                let accepted: bool =
                    unsafe { msg_send![super(self), makeFirstResponder: responder] };
                if accepted {
                    // The product focus ring follows AppKit's real responder transition, not
                    // each control's becomeFirstResponder dispatch (which AppKit may skip for
                    // NSButton subclasses).
                    set_responder_focus_visible(previous.as_deref(), false);
                    set_responder_focus_visible(responder, true);
                }
                accepted
            })
        }

        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(
            &self,
            event: &objc2_app_kit::NSEvent,
        ) -> objc2::runtime::Bool {
            crate::objc_guard::guarded("perform_key_equivalent", false.into(), || {
                let command = event
                    .modifierFlags()
                    .contains(objc2_app_kit::NSEventModifierFlags::Command);
                let characters = event.charactersIgnoringModifiers();
                if command
                    && characters.as_deref().is_some_and(|characters| {
                        characters.to_string().eq_ignore_ascii_case("w")
                    })
                {
                    self.performClose(None);
                    return true.into();
                }
                // SAFETY: Forwarding the same key equivalent to NSWindow's implementation.
                unsafe { msg_send![super(self), performKeyEquivalent: event] }
            })
        }

        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _sender: Option<&AnyObject>) {
            crate::objc_guard::guarded_void("cancel_operation", || {
            self.performClose(None);
            });
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &objc2_app_kit::NSEvent) {
            crate::objc_guard::guarded_void("key_down", || {
            if event.keyCode() == 53 {
                self.performClose(None);
                return;
            }
            // SAFETY: Forwarding the same key event to NSWindow's implementation.
            let _: () = unsafe { msg_send![super(self), keyDown: event] };
            });
        }
    }
);

impl SettingsWindow {
    pub fn new(mtm: MainThreadMarker, rect: NSRect, style: NSWindowStyleMask) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(SettingsWindowIvars {
            focused_open: Cell::new(false),
            key_handover: RefCell::new(SettingsKeyHandover::new()),
            key_generation: Cell::new(0),
            key_allowed: Cell::new(false),
            awaiting_mouse_up: Cell::new(false),
            commit_observer: RefCell::new(None),
            frame_link: RefCell::new(None),
            workspace_observer: Cell::new(false),
        });
        // SAFETY: Initializing the allocated NSWindow subclass with the superclass initializer.
        unsafe {
            msg_send![
                super(this),
                initWithContentRect: rect,
                styleMask: style,
                backing: objc2_app_kit::NSBackingStoreType::Buffered,
                defer: false
            ]
        }
    }

    /// Records whether this open is a user open (clicks may key it) or a background/gate open
    /// (show-only, even for synthetic clicks).
    pub fn set_focused_open(&self, focused: bool) {
        self.ivars().focused_open.set(focused);
    }

    /// Starts a fresh gate for this open/reopen. The panel is not key and AppKit may not key it
    /// from a click until the product's handover boundary.
    pub fn configure_key_gate(&self, generation: u64, focused: bool) {
        self.set_focused_open(focused);
        self.ivars().key_generation.set(generation);
        let was_key = self.isKeyWindow();
        if was_key {
            self.ivars().key_handover.borrow_mut().on_keyed();
            self.ivars().key_allowed.set(true);
            self.setBecomesKeyOnlyIfNeeded(false);
        } else {
            self.ivars().key_handover.borrow_mut().reset_for_open();
            self.ivars().key_allowed.set(false);
            self.setBecomesKeyOnlyIfNeeded(true);
        }
        self.ivars().awaiting_mouse_up.set(false);
        self.invalidate_commit_observer();
        self.invalidate_frame_link();
        self.install_workspace_observer();
    }

    /// A close, resign, app switch or explicit cancellation drops any pending handover.
    pub fn cancel_key_handover(&self) {
        self.ivars().key_handover.borrow_mut().cancel();
        self.ivars().awaiting_mouse_up.set(false);
        self.invalidate_commit_observer();
        self.invalidate_frame_link();
        self.ivars().key_allowed.set(false);
        self.setBecomesKeyOnlyIfNeeded(true);
    }

    /// The product is about to make the panel key for a permitted reason (key-on-open, the
    /// click handover, Preview re-key or the QA capture path).
    pub fn allow_key_request(&self) {
        self.ivars().key_allowed.set(true);
        // `becomesKeyOnlyIfNeeded` also suppresses an explicit `makeKeyWindow`; it is only a
        // guard for the waiting state, never for a permitted request.
        self.setBecomesKeyOnlyIfNeeded(false);
    }

    /// The key request failed or was withdrawn; put the click gate back in charge.
    pub fn deny_key_request(&self) {
        self.ivars().key_allowed.set(false);
        self.setBecomesKeyOnlyIfNeeded(true);
        self.ivars().key_handover.borrow_mut().cancel();
    }

    /// The panel is key now: later clicks are ordinary and must not re-run the handover.
    pub fn note_keyed(&self) {
        self.ivars().key_handover.borrow_mut().on_keyed();
        self.ivars().key_allowed.set(true);
        self.ivars().awaiting_mouse_up.set(false);
        self.invalidate_commit_observer();
        self.invalidate_frame_link();
        self.setBecomesKeyOnlyIfNeeded(false);
    }

    /// The panel lost key: the next click must earn the keyboard again.
    pub fn note_resigned(&self) {
        self.ivars().key_handover.borrow_mut().on_resigned();
        self.ivars().key_allowed.set(false);
        self.ivars().awaiting_mouse_up.set(false);
        self.invalidate_commit_observer();
        self.invalidate_frame_link();
        self.setBecomesKeyOnlyIfNeeded(true);
    }

    /// Test/diagnostic view of the gate phase.
    pub fn key_handover_phase(&self) -> SettingsKeyPhase {
        self.ivars().key_handover.borrow().phase()
    }

    fn finish_click(&self) {
        let action = self.ivars().key_handover.borrow_mut().on_click_ended();
        super::gate::trace_mark("mk_click_end");
        if action == SettingsKeyAction::RequestKey {
            self.request_key_after_click();
        } else {
            // Both remaining boundaries are armed together. The frame link is what catches a
            // display tick that lands a few tens of microseconds before Core Animation's
            // commit; without it that tick is lost and the handover waits a whole frame.
            self.arm_commit_observer();
            self.arm_frame_link();
        }
    }

    /// Record the Core Animation transaction containing the click's page change.
    ///
    /// A display tick can arrive before that commit (the 69c2c3a race); the tick link armed at
    /// the click end remembers such a tick. This observer is ordered after Core Animation's
    /// before-waiting commit observer, so it records the commit rather than racing it.
    fn arm_commit_observer(&self) {
        if !self.isVisible() || self.isKeyWindow() {
            self.cancel_key_handover();
            return;
        }
        if self.ivars().commit_observer.borrow().is_some() {
            return;
        }
        // SAFETY: `self` is a live Objective-C window on the main thread. The retained +1 keeps
        // it alive while the one-shot observer holds the block, and the retain is released when
        // the observer and its block are released.
        let Some(keep_alive) = (unsafe { Retained::retain(self as *const Self as *mut Self) })
        else {
            return;
        };
        let block = crate::objc_guard::guarded_block2(
            "settings_handover_commit",
            move |_observer: *mut CFRunLoopObserver, _activity: CFRunLoopActivity| {
                keep_alive.handle_commit_observer();
            },
        );
        // Core Animation commits its before-waiting transaction at order 2_000_000. Running one
        // step later makes this observer see the commit, not race it.
        const AFTER_CA_COMMIT_OBSERVER: isize = 2_000_001;
        // SAFETY: the observer is a main-run-loop object, the block is copied by Core
        // Foundation, and the callback only touches the retained window on the main thread.
        let observer = unsafe {
            CFRunLoopObserver::with_handler(
                None,
                CFRunLoopActivity::BeforeWaiting.bits(),
                false,
                AFTER_CA_COMMIT_OBSERVER,
                Some(&block),
            )
        };
        let Some(observer) = observer else {
            return;
        };
        if let Some(run_loop) = CFRunLoop::main() {
            // SAFETY: the common-mode constant is a Core Foundation static and the observer is
            // a live main-run-loop observer.
            unsafe {
                run_loop.add_observer(Some(&observer), kCFRunLoopCommonModes);
            }
        }
        *self.ivars().commit_observer.borrow_mut() = Some(observer);
    }

    fn handle_commit_observer(&self) {
        self.invalidate_commit_observer();
        super::gate::trace_mark("ho_commit");
        if !self.isVisible() || self.isKeyWindow() {
            self.cancel_key_handover();
            return;
        }
        glance_core::diag::event(glance_core::diag::Level::Info, "settings.key")
            .field("stage", "commit")
            .field("generation", self.ivars().key_generation.get())
            .emit();
        let action = self.ivars().key_handover.borrow_mut().on_commit();
        if action == SettingsKeyAction::RequestKey {
            // The tick settled first and was remembered; the commit is the second boundary.
            // This runs inside `BeforeWaiting` at order 2_000_001, AFTER Core Animation's own
            // commit observer (2_000_000) has flushed this turn, so making the panel key here
            // would spill the key transition across the next display frames. Post the request
            // to the next normal main-run-loop turn instead; its block runs before that turn's
            // Core Animation commit, which flushes the key transition in one turn.
            self.invalidate_frame_link();
            self.post_key_after_commit();
        } else if self.ivars().key_handover.borrow().phase() == SettingsKeyPhase::Committed {
            // The commit settled first; the one-shot display link is already armed from the
            // click end (arm is a no-op when a link exists), and its next tick hands over.
            self.arm_frame_link();
        }
    }

    fn arm_frame_link(&self) {
        if !self.isVisible() || self.isKeyWindow() {
            self.cancel_key_handover();
            return;
        }
        if self.ivars().frame_link.borrow().is_some() {
            return;
        }
        super::gate::trace_mark("ho_arm");
        // SAFETY: `self` is a live Objective-C object; the cast only re-types the receiver for
        // the display-link target, which retains it for the link's lifetime.
        let target: &AnyObject = unsafe { &*(self as *const Self).cast() };
        // SAFETY: `self` is a live main-thread NSWindow and the selector is defined on this
        // class; the display link retains the target until it is invalidated.
        unsafe {
            let link = self.displayLinkWithTarget_selector(target, sel!(handoverFrame:));
            link.setPreferredFrameRateRange(CAFrameRateRange {
                minimum: 60.0,
                maximum: 120.0,
                preferred: 120.0,
            });
            link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes);
            *self.ivars().frame_link.borrow_mut() = Some(link);
        }
    }

    /// Posts the key request settled by the commit observer to the next normal main-run-loop
    /// turn (#155).
    ///
    /// The commit observer runs in `BeforeWaiting` at order 2_000_001, after Core Animation's
    /// commit observer (2_000_000) has flushed the turn. Making the panel key there adds the
    /// key transition's level and focus-ring work after the flush, so it spills across the next
    /// 2-3 display frames. A performed block runs at the run loop's next wakeup, before that
    /// turn's `BeforeWaiting` observers, so the next commit flushes the key transition in one
    /// turn. There is no timer and no delay: the block re-checks the open generation, the
    /// handover phase and visibility, and does nothing when the panel closed, was keyed, or the
    /// user switched apps in between.
    fn post_key_after_commit(&self) {
        let expected_generation = self.ivars().key_generation.get();
        // SAFETY: `self` is a live Objective-C window on the main thread. The retained +1 keeps
        // it alive while the performed block holds it.
        let Some(keep_alive) = (unsafe { Retained::retain(self as *const Self as *mut Self) })
        else {
            return;
        };
        let block = crate::objc_guard::guarded_block0("settings_handover_post_commit", move || {
            super::gate::trace_mark("ho_post_commit_run");
            let presented =
                keep_alive.ivars().key_handover.borrow().phase() == SettingsKeyPhase::Presented;
            if keep_alive.ivars().key_generation.get() != expected_generation
                || !presented
                || !keep_alive.isVisible()
                || keep_alive.isKeyWindow()
            {
                return;
            }
            keep_alive.request_key_after_click();
        });
        let Some(run_loop) = CFRunLoop::main() else {
            return;
        };
        // SAFETY: the common-mode constant is a Core Foundation static that the run loop has
        // already been using since `arm_commit_observer`.
        let Some(mode) = (unsafe { kCFRunLoopCommonModes }) else {
            return;
        };
        // SAFETY: `CFRunLoopMode` is a `CFString`, and every CF string is a `CFType`.
        let mode: &CFType = unsafe { &*std::ptr::from_ref(mode).cast::<CFType>() };
        super::gate::trace_mark("ho_post_commit_arm");
        // SAFETY: the main run loop is live, the mode is a Core Foundation static, and Core
        // Foundation copies the block. The block only touches main-thread state.
        unsafe {
            run_loop.perform_block(Some(mode), Some(&block));
        }
        run_loop.wake_up();
    }

    fn request_key_after_click(&self) {
        let generation = self.ivars().key_generation.get();
        if !self.isVisible() || self.isKeyWindow() {
            self.cancel_key_handover();
            return;
        }
        let mode = super::open_mode_from_focused(self.ivars().focused_open.get());
        if !settings_may_take_keys(mode, SettingsKeyTrigger::Click, super::app_is_active()) {
            super::gate::trace_mark("ho_key_declined");
            self.cancel_key_handover();
            return;
        }
        if generation != self.ivars().key_generation.get() {
            self.cancel_key_handover();
            return;
        }
        self.allow_key_request();
        super::gate::trace_mark("ho_key_begin");
        self.makeKeyWindow();
        super::gate::trace_mark("ho_key_end");
        if self.isKeyWindow() {
            self.note_keyed();
            // Complete the key-window redraw and its Core Animation commit in this same
            // run-loop turn (#155, REG-T155-5). Returning to `CFRunLoop` with the key
            // transition still dirty lets a display-link tick land between `makeKeyWindow`
            // and the implicit commit, splitting one ~30 ms transition into two ~15 ms
            // dropped frames. No timer, delay or retry: this only moves the flush that the
            // run loop would do at `BeforeWaiting` to before the next tick can interleave.
            super::gate::trace_mark("ho_key_display_begin");
            self.displayIfNeeded();
            super::gate::trace_mark("ho_key_flush_begin");
            CATransaction::flush();
            super::gate::trace_mark("ho_key_flush_end");
            glance_core::diag::event(glance_core::diag::Level::Info, "settings.key")
                .field("stage", "handover")
                .field("generation", generation)
                .field("active", super::app_is_active())
                .emit();
        } else {
            super::gate::trace_mark("ho_key_failed");
            self.deny_key_request();
        }
    }

    fn invalidate_commit_observer(&self) {
        if let Some(observer) = self.ivars().commit_observer.borrow_mut().take()
            && let Some(run_loop) = CFRunLoop::main()
        {
            // SAFETY: the observer was added to this run loop in common modes and is removed
            // exactly once while it is alive.
            unsafe {
                run_loop.remove_observer(Some(&observer), kCFRunLoopCommonModes);
            }
        }
    }

    fn invalidate_frame_link(&self) {
        if let Some(link) = self.ivars().frame_link.borrow_mut().take() {
            link.invalidate();
        }
    }

    fn install_workspace_observer(&self) {
        if self.ivars().workspace_observer.replace(true) {
            return;
        }
        let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
        let center = workspace.notificationCenter();
        // SAFETY: `self` is a live Objective-C object; the cast only re-types the receiver for
        // the notification centre, which retains its observers.
        let observer: &AnyObject = unsafe { &*(self as *const Self).cast() };
        // SAFETY: the observer is this live window, the selector is defined on this class, and
        // the notification is posted on NSWorkspace's own notification centre.
        unsafe {
            center.addObserver_selector_name_object(
                observer,
                sel!(workspaceActivated:),
                Some(objc2_app_kit::NSWorkspaceDidActivateApplicationNotification),
                None,
            );
        }
    }

    pub fn remove_workspace_observer(&self) {
        if !self.ivars().workspace_observer.replace(false) {
            return;
        }
        let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
        let center = workspace.notificationCenter();
        // SAFETY: `self` is a live Objective-C object; the cast only re-types the receiver for
        // the notification centre, which retains its observers.
        let observer: &AnyObject = unsafe { &*(self as *const Self).cast() };
        // SAFETY: the observer was registered by this method and is removed once.
        unsafe {
            center.removeObserver(observer);
        }
    }
}

// -------------------------------------------------------------------------------------------------
// Sidebar table

define_class!(
    #[unsafe(super(NSTableView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsSidebarTable"]
    #[ivars = ()]
    pub struct SidebarTable;

    unsafe impl NSObjectProtocol for SidebarTable {}

    impl SidebarTable {
        #[unsafe(method(insertTab:))]
        fn insert_tab(&self, sender: Option<&AnyObject>) {
            crate::objc_guard::guarded_void("sidebar_insert_tab", || {
                if let Some(window) = self.window() {
                    window.selectNextKeyView(sender);
                }
            });
        }

        #[unsafe(method(insertBacktab:))]
        fn insert_backtab(&self, sender: Option<&AnyObject>) {
            crate::objc_guard::guarded_void("sidebar_insert_backtab", || {
                if let Some(window) = self.window() {
                    window.selectPreviousKeyView(sender);
                }
            });
        }

        /// Tab must walk the Settings focus chain, not the table's selection. NSTableView
        /// otherwise consumes Tab for cell navigation and the key view never moves.
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &objc2_app_kit::NSEvent) {
            crate::objc_guard::guarded_void("sidebar_table_key_down", || {
                if event.keyCode() == 48 {
                    // SAFETY: key-view links are ordinary live-view reads.
                    let next = unsafe {
                        if event
                            .modifierFlags()
                            .contains(objc2_app_kit::NSEventModifierFlags::Shift)
                        {
                            self.previousKeyView()
                        } else {
                            self.nextKeyView()
                        }
                    };
                    let next_class = next
                        .as_ref()
                        .map(|view| {
                            objc2::runtime::AnyObject::class(view)
                                .name()
                                .to_string_lossy()
                                .into_owned()
                        })
                        .unwrap_or_else(|| String::from("nil"));
                    glance_core::diag::event(
                        glance_core::diag::Level::Debug,
                        "settings.input",
                    )
                    .field("kind", "tab")
                    .field("next", next_class)
                    .emit();
                    if let Some(window) = self.window() {
                        // `selectNextKeyView` can refuse when the loop has not been
                        // recalculated; the chain is explicit, so set the responder directly.
                        if let Some(next) = next {
                            if !window.makeFirstResponder(Some(&next)) {
                                window.selectNextKeyView(None);
                            }
                        } else {
                            window.selectNextKeyView(None);
                        }
                    }
                    return;
                }
                // SAFETY: Forwarding the same key event to NSTableView's implementation.
                let _: () = unsafe { msg_send![super(self), keyDown: event] };
            });
        }
    }
);

// -------------------------------------------------------------------------------------------------
// Layout helpers

pub fn text(
    mtm: MainThreadMarker,
    value: &str,
    role: TypeRole,
    ink: ColorRole,
) -> Retained<ThemedLabel> {
    ThemedLabel::new(mtm, value, role, ink)
}

pub fn monospaced(
    mtm: MainThreadMarker,
    value: &str,
    role: TypeRole,
    ink: ColorRole,
) -> Retained<ThemedLabel> {
    ThemedLabel::new(mtm, value, role, ink)
}

pub fn vstack(mtm: MainThreadMarker, spacing: f64) -> Retained<NSStackView> {
    let stack = NSStackView::new(mtm);
    stack.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
    stack.setAlignment(NSLayoutAttribute::Leading);
    stack.setDistribution(NSStackViewDistribution::Fill);
    stack.setSpacing(spacing);
    stack.setTranslatesAutoresizingMaskIntoConstraints(false);
    stack
}

pub fn hstack(mtm: MainThreadMarker, spacing: f64) -> Retained<NSStackView> {
    let stack = NSStackView::new(mtm);
    stack.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    stack.setAlignment(NSLayoutAttribute::CenterY);
    stack.setDistribution(NSStackViewDistribution::Fill);
    stack.setSpacing(spacing);
    stack.setTranslatesAutoresizingMaskIntoConstraints(false);
    stack
}

pub fn add_full(stack: &NSStackView, view: &NSView) {
    stack.addArrangedSubview(view);
    let equal = view
        .widthAnchor()
        .constraintEqualToAnchor(&stack.widthAnchor());
    equal.setPriority(NSLayoutPriorityDefaultHigh);
    equal.setActive(true);
    view.widthAnchor()
        .constraintLessThanOrEqualToConstant(760.0)
        .setActive(true);
}

pub fn pin(child: &NSView, parent: &NSView, top: f64, leading: f64, bottom: f64, trailing: f64) {
    child.setTranslatesAutoresizingMaskIntoConstraints(false);
    child
        .topAnchor()
        .constraintEqualToAnchor_constant(&parent.topAnchor(), top)
        .setActive(true);
    child
        .leadingAnchor()
        .constraintEqualToAnchor_constant(&parent.leadingAnchor(), leading)
        .setActive(true);
    parent
        .bottomAnchor()
        .constraintEqualToAnchor_constant(&child.bottomAnchor(), bottom)
        .setActive(true);
    parent
        .trailingAnchor()
        .constraintEqualToAnchor_constant(&child.trailingAnchor(), trailing)
        .setActive(true);
}

pub fn spacer(mtm: MainThreadMarker) -> Retained<NSView> {
    let view = NSView::new(mtm);
    view.setContentHuggingPriority_forOrientation(
        NSLayoutPriorityDefaultLow,
        NSLayoutConstraintOrientation::Horizontal,
    );
    view.widthAnchor()
        .constraintGreaterThanOrEqualToConstant(8.0)
        .setActive(true);
    view
}

pub fn rule(mtm: MainThreadMarker, leading: f64) -> Retained<NSView> {
    let host = NSView::new(mtm);
    let line = Panel::new(mtm, PanelStyle::Hairline);
    host.addSubview(&line);
    host.setTranslatesAutoresizingMaskIntoConstraints(false);
    line.setTranslatesAutoresizingMaskIntoConstraints(false);
    line.leadingAnchor()
        .constraintEqualToAnchor_constant(&host.leadingAnchor(), leading)
        .setActive(true);
    line.trailingAnchor()
        .constraintEqualToAnchor_constant(
            &host.trailingAnchor(),
            if leading > 0.0 { -16.0 } else { 0.0 },
        )
        .setActive(true);
    line.topAnchor()
        .constraintEqualToAnchor(&host.topAnchor())
        .setActive(true);
    line.bottomAnchor()
        .constraintEqualToAnchor(&host.bottomAnchor())
        .setActive(true);
    host.heightAnchor()
        .constraintEqualToConstant(1.0)
        .setActive(true);
    host
}

pub struct Chip {
    pub panel: Retained<Panel>,
    pub dot: Retained<NSBox>,
    pub label: Retained<ThemedLabel>,
    tone: Cell<Option<StatusTone>>,
    dark: Cell<bool>,
}

pub fn chip(mtm: MainThreadMarker, label: &str, ink: ColorRole) -> Chip {
    let style = match ink {
        ColorRole::Warning => PanelStyle::ChipSand,
        ColorRole::Danger => PanelStyle::ChipClay,
        ColorRole::Accent => PanelStyle::ChipAccent,
        ColorRole::Success => PanelStyle::ChipSage,
        _ => PanelStyle::ChipNeutral,
    };
    let panel = Panel::new(mtm, style);
    let row = hstack(mtm, 4.0);
    let dot = NSBox::new(mtm);
    dot.setBoxType(NSBoxType::Custom);
    dot.setTitlePosition(NSTitlePosition::NoTitle);
    dot.setBorderWidth(0.0);
    let dot_size = 5.5;
    dot.setCornerRadius(dot_size / 2.0);
    dot.setFillColor(&token_color(ink));
    dot.setTransparent(false);
    dot.widthAnchor()
        .constraintEqualToConstant(dot_size)
        .setActive(true);
    dot.heightAnchor()
        .constraintEqualToConstant(dot_size)
        .setActive(true);
    let label_ink = if ink == ColorRole::Accent {
        ColorRole::Ink
    } else {
        ink
    };
    let text_field = text(mtm, label, TypeRole::Chip, label_ink);
    row.addArrangedSubview(&dot);
    row.addArrangedSubview(&text_field);
    panel.addSubview(&row);
    pin(&row, &panel, 4.0, 8.0, 4.0, 8.0);
    Chip {
        panel,
        dot,
        label: text_field,
        tone: Cell::new(None),
        dark: Cell::new(super::is_dark()),
    }
}

/// Applies a semantic status tone (used when the calendar or media state changes live).
pub fn set_chip(chip: &Chip, label: &str, tone: StatusTone) {
    let dark = super::is_dark();
    if chip.tone.get() == Some(tone) && chip.dark.get() == dark {
        chip.label.set_text(label);
        return;
    }
    chip.tone.set(Some(tone));
    chip.dark.set(dark);
    let (style, ink) = match tone {
        StatusTone::Neutral => (PanelStyle::ChipNeutral, ColorRole::InkMuted),
        StatusTone::Sage => (PanelStyle::ChipSage, ColorRole::Success),
        StatusTone::Sand => (PanelStyle::ChipSand, ColorRole::Warning),
        StatusTone::Clay => (PanelStyle::ChipClay, ColorRole::Danger),
        StatusTone::Accent => (PanelStyle::ChipAccent, ColorRole::Ink),
    };
    chip.panel.set_style(style);
    chip.dot.setFillColor(&token_color(ink));
    chip.label.set_ink(ink);
    chip.label.set_text(label);
}

pub fn icon_tile(mtm: MainThreadMarker, symbol: &str, size: f64, point: f64) -> Retained<NSView> {
    let tile = Panel::new(mtm, PanelStyle::Tile);
    tile.widthAnchor()
        .constraintEqualToConstant(size)
        .setActive(true);
    tile.heightAnchor()
        .constraintEqualToConstant(size)
        .setActive(true);
    let image = ThemedImageView::new(mtm, symbol, ColorRole::Ink);
    tile.addSubview(&image);
    image.setTranslatesAutoresizingMaskIntoConstraints(false);
    image
        .centerXAnchor()
        .constraintEqualToAnchor(&tile.centerXAnchor())
        .setActive(true);
    image
        .centerYAnchor()
        .constraintEqualToAnchor(&tile.centerYAnchor())
        .setActive(true);
    image
        .widthAnchor()
        .constraintEqualToConstant(point)
        .setActive(true);
    image
        .heightAnchor()
        .constraintEqualToConstant(point)
        .setActive(true);
    Retained::into_super(tile)
}

pub fn page_scroll_shell(mtm: MainThreadMarker) -> Retained<NSScrollView> {
    let scroll = NSScrollView::new(mtm);
    scroll.setHasVerticalScroller(true);
    scroll.setHasHorizontalScroller(false);
    scroll.setBorderType(objc2_app_kit::NSBorderType::NoBorder);
    scroll.setDrawsBackground(false);
    scroll.setScrollerStyle(objc2_app_kit::NSScrollerStyle::Overlay);
    scroll.setAutomaticallyAdjustsContentInsets(false);
    scroll.setContentHuggingPriority_forOrientation(
        NSLayoutPriorityDefaultLow,
        NSLayoutConstraintOrientation::Horizontal,
    );
    scroll.setContentCompressionResistancePriority_forOrientation(
        1.0,
        NSLayoutConstraintOrientation::Horizontal,
    );
    let clip = scroll.contentView();
    clip.setDrawsBackground(false);
    scroll.setWantsLayer(false);
    clip.setWantsLayer(false);
    scroll
}

/// The built page document's responsive layout: the centered column, the body that either stacks
/// its two columns or puts them side by side, and the constraints that switch between the two.
/// It owns no frames; Auto Layout derives every one from the page stack and the detail width.
pub struct PageLayout {
    body: Retained<NSStackView>,
    left: Retained<NSStackView>,
    right: Retained<NSStackView>,
    max_width: Retained<NSLayoutConstraint>,
    /// In the one-column page each column fills the body, so rows keep the exact existing width.
    narrow_left: Retained<NSLayoutConstraint>,
    narrow_right: Retained<NSLayoutConstraint>,
    /// The gutter the rows had where the one-column page stacked the two groups.
    single_gap: f64,
    two_column: Cell<bool>,
}

impl PageLayout {
    /// Applies `mode` and reports whether it changed. Resize calls this every pass; the cheap
    /// comparison keeps the constraint churn at the breakpoint crossings only.
    pub fn set_mode(&self, mode: SettingsLayoutMode) -> bool {
        let two_column = mode.is_two_column();
        if self.two_column.replace(two_column) == two_column {
            return false;
        }
        self.max_width.setConstant(f64::from(mode.max_width()));
        self.narrow_left.setActive(!two_column);
        self.narrow_right.setActive(!two_column);
        if two_column {
            self.body
                .setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
            self.body
                .setDistribution(NSStackViewDistribution::FillEqually);
            self.body.setAlignment(NSLayoutAttribute::Top);
            self.body.setSpacing(f64::from(mode.column_gap()));
        } else {
            self.body
                .setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
            self.body.setDistribution(NSStackViewDistribution::Fill);
            self.body.setAlignment(NSLayoutAttribute::Leading);
            self.body.setSpacing(self.single_gap);
        }
        true
    }

    /// The page's logical top-level rows in build order. The page stack holds the header and the
    /// responsive body; the body holds the two columns. Descending only through those known
    /// containers keeps cards opaque, exactly like the old direct arranged-subview roster.
    pub fn rows(&self, page: &NSStackView) -> Vec<Retained<NSView>> {
        let mut rows = Vec::new();
        for view in page.arrangedSubviews().iter() {
            let is_body = std::ptr::eq(
                &*view as *const NSView,
                &*self.body as *const NSStackView as *const NSView,
            );
            if is_body {
                for column in [&self.left, &self.right] {
                    for row in column.arrangedSubviews().iter() {
                        rows.push(row);
                    }
                }
            } else {
                rows.push(view);
            }
        }
        rows
    }
}

/// Builds the page's two-column scaffold without installing a document. The builder adds the
/// header to `page`, and each top-level section/card/note to `left` or `right` in build order;
/// [`PageScaffold::document`] then attaches the responsive body and wraps everything in the
/// centered page document.
pub struct PageScaffold {
    pub page: Retained<NSStackView>,
    pub left: Retained<NSStackView>,
    pub right: Retained<NSStackView>,
    body: Retained<NSStackView>,
    narrow_left: Retained<NSLayoutConstraint>,
    narrow_right: Retained<NSLayoutConstraint>,
    single_gap: f64,
    mode: SettingsLayoutMode,
}

impl PageScaffold {
    /// `single_gap` is the vertical spacing the old one-column stack had between the two groups
    /// at the seam (so the two groups stack with exactly the previous spacing).
    pub fn new(mtm: MainThreadMarker, mode: SettingsLayoutMode, single_gap: f64) -> Self {
        let page = vstack(mtm, 0.0);
        let body = vstack(mtm, single_gap);
        let left = vstack(mtm, 0.0);
        let right = vstack(mtm, 0.0);
        body.addArrangedSubview(&left);
        body.addArrangedSubview(&right);
        let narrow_left = left
            .widthAnchor()
            .constraintEqualToAnchor(&body.widthAnchor());
        let narrow_right = right
            .widthAnchor()
            .constraintEqualToAnchor(&body.widthAnchor());
        let scaffold = Self {
            page,
            left,
            right,
            body,
            narrow_left,
            narrow_right,
            single_gap,
            mode,
        };
        if mode.is_two_column() {
            scaffold
                .body
                .setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
            scaffold
                .body
                .setDistribution(NSStackViewDistribution::FillEqually);
            scaffold.body.setAlignment(NSLayoutAttribute::Top);
            scaffold.body.setSpacing(f64::from(mode.column_gap()));
        } else {
            scaffold.narrow_left.setActive(true);
            scaffold.narrow_right.setActive(true);
        }
        scaffold
    }

    /// Attaches the body under the header and builds the pane document (centered column with
    /// the mode's width cap + stack) without installing the clip-width constraint; the controller
    /// activates that only while the document is attached.
    pub fn document(self, mtm: MainThreadMarker) -> (Retained<NSView>, PageLayout) {
        let PageScaffold {
            page,
            left,
            right,
            body,
            narrow_left,
            narrow_right,
            single_gap,
            mode,
        } = self;
        page.addArrangedSubview(&body);
        let body_width = body
            .widthAnchor()
            .constraintEqualToAnchor(&page.widthAnchor());
        body_width.setPriority(NSLayoutPriorityDefaultHigh);
        body_width.setActive(true);

        let doc = FlippedView::new(mtm);
        doc.setTranslatesAutoresizingMaskIntoConstraints(false);
        doc.setContentHuggingPriority_forOrientation(
            NSLayoutPriorityDefaultLow,
            NSLayoutConstraintOrientation::Horizontal,
        );
        doc.setContentCompressionResistancePriority_forOrientation(
            1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let column = NSView::new(mtm);
        column.setTranslatesAutoresizingMaskIntoConstraints(false);
        doc.addSubview(&column);
        column
            .topAnchor()
            .constraintEqualToAnchor(&doc.topAnchor())
            .setActive(true);
        column
            .centerXAnchor()
            .constraintEqualToAnchor(&doc.centerXAnchor())
            .setActive(true);
        doc.bottomAnchor()
            .constraintEqualToAnchor(&column.bottomAnchor())
            .setActive(true);
        column
            .widthAnchor()
            .constraintLessThanOrEqualToAnchor(&doc.widthAnchor())
            .setActive(true);
        let max_width = column
            .widthAnchor()
            .constraintLessThanOrEqualToConstant(f64::from(mode.max_width()));
        max_width.setActive(true);
        let fill = column
            .widthAnchor()
            .constraintEqualToAnchor(&doc.widthAnchor());
        fill.setPriority(250.0);
        fill.setActive(true);

        page.setTranslatesAutoresizingMaskIntoConstraints(false);
        column.addSubview(&page);
        pin(&page, &column, 0.0, 0.0, 0.0, 0.0);

        let layout = PageLayout {
            body,
            left,
            right,
            max_width,
            narrow_left,
            narrow_right,
            single_gap,
            two_column: Cell::new(mode.is_two_column()),
        };
        (Retained::into_super(doc), layout)
    }
}

pub fn observe_scroll_edge(target: &AnyObject, scroll: &NSScrollView) {
    let clip = scroll.contentView();
    clip.setPostsBoundsChangedNotifications(true);
    // SAFETY: The observer is the live controller, the selector is an `@objc` method on it, and
    // the notification is scoped to this clip view. `removeObserver:` runs in teardown.
    unsafe {
        NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
            target,
            sel!(clipBoundsChanged:),
            Some(NSViewBoundsDidChangeNotification),
            Some(&clip),
        );
    }
}

pub fn page_header(mtm: MainThreadMarker, title: &str, subtitle: &str) -> Retained<NSStackView> {
    let stack = vstack(mtm, 4.0);
    let title = text(mtm, title, TypeRole::PageTitle, ColorRole::Ink);
    let subtitle = text(mtm, subtitle, TypeRole::PageSubtitle, ColorRole::InkMuted);
    stack.addArrangedSubview(&title);
    stack.addArrangedSubview(&subtitle);
    stack
}

pub fn section_header(mtm: MainThreadMarker, title: &str) -> Retained<ThemedLabel> {
    let upper = title.to_uppercase();
    let label = text(mtm, &upper, TypeRole::SectionHeader, ColorRole::InkSubtle);
    let kern = NSNumber::new_f64(f64::from(type_spec(TypeRole::SectionHeader).tracking));
    let kern_obj: &AnyObject = &kern;
    // SAFETY: This is the AppKit-linked `NSKernAttributeName` constant.
    let kern_key = unsafe { NSKernAttributeName };
    let attrs = NSDictionary::from_slices(&[kern_key], &[kern_obj]);
    // SAFETY: Allocating and initializing an attributed string with copied attribute objects.
    let attributed = unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &NSString::from_str(&upper),
            Some(&attrs),
        )
    };
    label.setAttributedStringValue(&attributed);
    label
}

pub fn card(mtm: MainThreadMarker) -> (Retained<Panel>, Retained<NSStackView>) {
    let panel = Panel::new(mtm, PanelStyle::Card);
    let stack = vstack(mtm, 0.0);
    panel.addSubview(&stack);
    pin(&stack, &panel, 0.0, 0.0, 0.0, 0.0);
    (panel, stack)
}

pub fn row_container(mtm: MainThreadMarker) -> (Retained<NSView>, Retained<NSStackView>) {
    let host = NSView::new(mtm);
    let stack = hstack(mtm, 12.0);
    host.addSubview(&stack);
    pin(&stack, &host, 9.0, 16.0, 9.0, 16.0);
    host.heightAnchor()
        .constraintGreaterThanOrEqualToConstant(44.0)
        .setActive(true);
    (host, stack)
}

pub fn setting_row(
    mtm: MainThreadMarker,
    title: &str,
    caption: &str,
    control: &NSView,
) -> Retained<NSView> {
    let caption = text(mtm, caption, TypeRole::RowCaption, ColorRole::InkMuted);
    setting_row_custom(mtm, title, &caption, control)
}

pub fn setting_row_custom(
    mtm: MainThreadMarker,
    title: &str,
    caption: &NSTextField,
    control: &NSView,
) -> Retained<NSView> {
    let (host, stack) = row_container(mtm);
    let labels = vstack(mtm, 2.0);
    let title = text(mtm, title, TypeRole::RowTitle, ColorRole::Ink);
    labels.addArrangedSubview(&title);
    labels.addArrangedSubview(caption);
    control.setContentHuggingPriority_forOrientation(
        NSLayoutPriorityRequired,
        NSLayoutConstraintOrientation::Horizontal,
    );
    stack.addArrangedSubview(&labels);
    stack.addArrangedSubview(&spacer(mtm));
    stack.addArrangedSubview(control);
    host
}

pub fn switch_control(
    mtm: MainThreadMarker,
    on: bool,
    label: &str,
    help: &str,
    target: &AnyObject,
    action: objc2::runtime::Sel,
) -> Retained<ToggleView> {
    ToggleView::new(mtm, on, label, help, target, action)
}

pub fn segmented(
    mtm: MainThreadMarker,
    labels: &[&str],
    selected: isize,
    target: &AnyObject,
    action: objc2::runtime::Sel,
) -> Retained<NSSegmentedControl> {
    let control = NSSegmentedControl::new(mtm);
    control.setSegmentCount(labels.len() as isize);
    for (index, label) in labels.iter().enumerate() {
        control.setLabel_forSegment(&NSString::from_str(label), index as isize);
    }
    control.setTrackingMode(NSSegmentSwitchTracking::SelectOne);
    control.setSegmentStyle(NSSegmentStyle::Rounded);
    control.setSelectedSegment(selected);
    control.setControlSize(objc2_app_kit::NSControlSize::Regular);
    control.setFont(Some(&font_for(TypeRole::ControlSmall)));
    control
        .heightAnchor()
        .constraintEqualToConstant(28.0)
        .setActive(true);
    control
        .widthAnchor()
        .constraintLessThanOrEqualToConstant(220.0)
        .setActive(true);
    // SAFETY: The target is the live controller and the selector is an `@objc` method.
    unsafe {
        control.setTarget(Some(target));
        control.setAction(Some(action));
    }
    control.setSelectedSegmentBezelColor(Some(&token_color(ColorRole::Accent)));
    register_control(ControlRef::Segmented(control.clone()));
    control
}

pub fn popup(
    mtm: MainThreadMarker,
    items: &[&str],
    selected: isize,
    target: &AnyObject,
    action: objc2::runtime::Sel,
) -> Retained<NSPopUpButton> {
    let control = NSPopUpButton::new(mtm);
    let titles: Vec<Retained<NSString>> =
        items.iter().map(|item| NSString::from_str(item)).collect();
    control.addItemsWithTitles(&NSArray::from_retained_slice(&titles));
    control.selectItemAtIndex(selected);
    control.setControlSize(objc2_app_kit::NSControlSize::Regular);
    control.setFont(Some(&font_for(TypeRole::ControlRegular)));
    control
        .heightAnchor()
        .constraintEqualToConstant(28.0)
        .setActive(true);
    control
        .widthAnchor()
        .constraintGreaterThanOrEqualToConstant(170.0)
        .setActive(true);
    control
        .widthAnchor()
        .constraintLessThanOrEqualToConstant(204.0)
        .setActive(true);
    control.setBezelColor(Some(&token_color(ColorRole::SurfaceRaised)));
    // SAFETY: The target is the live controller and the selector is an `@objc` method.
    unsafe {
        control.setTarget(Some(target));
        control.setAction(Some(action));
    }
    register_control(ControlRef::Popup(control.clone()));
    control
}

pub fn set_identifier(view: &NSView, identifier: &str) {
    let identifier = NSString::from_str(identifier);
    // SAFETY: NSUserInterfaceItemIdentification is adopted by NSView; the string is copied.
    unsafe {
        let _: () = msg_send![view, setIdentifier: &*identifier];
    }
}

pub fn push_button(
    mtm: MainThreadMarker,
    title: &str,
    target: &AnyObject,
    action: objc2::runtime::Sel,
) -> Retained<NSButton> {
    let button = NSButton::new(mtm);
    button.setTitle(&NSString::from_str(title));
    button.setBezelStyle(objc2_app_kit::NSBezelStyle::Push);
    button.setControlSize(objc2_app_kit::NSControlSize::Regular);
    button.setFont(Some(&font_for(TypeRole::Control)));
    button
        .heightAnchor()
        .constraintEqualToConstant(28.0)
        .setActive(true);
    // SAFETY: The target is the live controller and the selector is an `@objc` method.
    unsafe {
        button.setTarget(Some(target));
        button.setAction(Some(action));
    }
    button
}

pub fn primary_button(
    mtm: MainThreadMarker,
    title: &str,
    symbol: Option<&str>,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    help: &str,
) -> (Retained<NSView>, Retained<NSButton>) {
    let panel = Panel::new(mtm, PanelStyle::Accent);
    panel
        .heightAnchor()
        .constraintEqualToConstant(32.0)
        .setActive(true);
    panel
        .widthAnchor()
        .constraintGreaterThanOrEqualToConstant(138.0)
        .setActive(true);
    let button = FocusButtonView::new_on_accent(mtm, target, action);
    button.setControlSize(objc2_app_kit::NSControlSize::Regular);
    button.setFont(Some(&font_for(TypeRole::LabelStrong)));
    button.setKeyEquivalent(&NSString::from_str("\r"));
    let accent_ink = token_color(ColorRole::AccentInk);
    if let Some(attributed) = attributed_title(title, &accent_ink, TypeRole::LabelStrong) {
        button.setAttributedTitle(&attributed);
    }
    if let Some(symbol) = symbol
        && let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(symbol),
            Some(&NSString::from_str(title)),
        )
    {
        button.setImage(Some(&image));
        button.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeading);
        button.setImageHugsTitle(true);
        button.setContentTintColor(Some(&accent_ink));
    }
    let ns_label = NSString::from_str(title);
    let ns_help = NSString::from_str(help);
    // SAFETY: NSAccessibility selectors accept `NSString`; both strings outlive the call.
    unsafe {
        let _: () = msg_send![&*button, setAccessibilityLabel: &*ns_label];
        let _: () = msg_send![&*button, setAccessibilityHelp: &*ns_help];
    }
    panel.addSubview(&button);
    pin(&button, &panel, 0.0, 0.0, 0.0, 0.0);
    let button_super: Retained<NSButton> = Retained::into_super(button);
    register_control(ControlRef::PrimaryButton {
        button: button_super.clone(),
        title: title.to_string(),
    });
    (Retained::into_super(panel), button_super)
}

pub fn preview_button(
    mtm: MainThreadMarker,
    target: &AnyObject,
    action: objc2::runtime::Sel,
) -> Retained<NSButton> {
    let button = FocusButtonView::new(mtm, target, action);
    button.setTitle(&NSString::from_str("Preview"));
    button.setFont(Some(&font_for(TypeRole::ControlSmall)));
    button.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeading);
    button.setImageHugsTitle(true);
    if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str("play.fill"),
        Some(&NSString::from_str("Preview animation speed")),
    ) {
        button.setImage(Some(&image));
        button.setContentTintColor(Some(&token_color(ColorRole::AccentText)));
    }
    let ns_label = NSString::from_str("Preview animation speed");
    let ns_help = NSString::from_str("Preview the selected animation speed");
    // SAFETY: NSAccessibility selectors accept `NSString`; both strings outlive the call.
    unsafe {
        let _: () = msg_send![&*button, setAccessibilityLabel: &*ns_label];
        let _: () = msg_send![&*button, setAccessibilityHelp: &*ns_help];
    }
    let button_super: Retained<NSButton> = Retained::into_super(button);
    register_control(ControlRef::PreviewButton(button_super.clone()));
    button_super
}

pub fn step_button(
    mtm: MainThreadMarker,
    title: &str,
    label: &str,
    target: &AnyObject,
    action: objc2::runtime::Sel,
) -> Retained<NSView> {
    let panel = Panel::new(mtm, PanelStyle::Pill);
    panel
        .widthAnchor()
        .constraintEqualToConstant(24.0)
        .setActive(true);
    panel
        .heightAnchor()
        .constraintEqualToConstant(24.0)
        .setActive(true);
    let button = FocusButtonView::new(mtm, target, action);
    button.setTitle(&NSString::from_str(title));
    button.setFont(Some(&font_for(TypeRole::LabelStrong)));
    let ns_label = NSString::from_str(label);
    // SAFETY: NSAccessibility selectors accept `NSString`; the string outlives the call.
    unsafe {
        let _: () = msg_send![&*button, setAccessibilityLabel: &*ns_label];
    }
    panel.addSubview(&button);
    pin(&button, &panel, 0.0, 0.0, 0.0, 0.0);
    Retained::into_super(panel)
}

pub struct BudgetLedger {
    pub view: Retained<NSView>,
    pub dots: Vec<Retained<NSBox>>,
    pub labels: Vec<Retained<ThemedLabel>>,
}

pub fn budget_ledger(mtm: MainThreadMarker) -> BudgetLedger {
    let row = hstack(mtm, 5.0);
    let items = [
        ("Deep ≤ 18 MB", false),
        ("Warm ≤ 22 MB", false),
        ("Compact ≤ 30 MB", true),
        ("Expanded ≤ 46 MB", false),
    ];
    let mut dots = Vec::new();
    let mut labels = Vec::new();
    for (index, (label, active)) in items.iter().enumerate() {
        if index > 0 {
            let dot = text(mtm, "·", TypeRole::Footnote, ColorRole::InkSubtle);
            row.addArrangedSubview(&dot);
        }
        let item = hstack(mtm, 4.0);
        let dot = NSBox::new(mtm);
        dot.setBoxType(NSBoxType::Custom);
        dot.setTitlePosition(NSTitlePosition::NoTitle);
        dot.setBorderWidth(0.0);
        let dot_size = 5.5;
        dot.setCornerRadius(dot_size / 2.0);
        if *active {
            dot.setFillColor(&token_color(ColorRole::Accent));
        } else {
            dot.setFillColor(&NSColor::clearColor());
        }
        dot.setTransparent(false);
        dot.widthAnchor()
            .constraintEqualToConstant(dot_size)
            .setActive(true);
        dot.heightAnchor()
            .constraintEqualToConstant(dot_size)
            .setActive(true);
        item.addArrangedSubview(&dot);
        let (ink, role) = if *active {
            (ColorRole::Ink, TypeRole::FootnoteStrong)
        } else {
            (ColorRole::InkSubtle, TypeRole::Footnote)
        };
        let label = text(mtm, label, role, ink);
        item.addArrangedSubview(&label);
        row.addArrangedSubview(&item);
        dots.push(dot);
        labels.push(label);
    }
    row.addArrangedSubview(&spacer(mtm));
    BudgetLedger {
        view: Retained::into_super(row),
        dots,
        labels,
    }
}

/// Recolors the budget ledger from the live notch phase.
pub fn set_label_tooltip(label: &ThemedLabel, text: &str) {
    label.setToolTip(Some(&NSString::from_str(text)));
}

pub fn set_ledger_active(
    dots: &[Retained<NSBox>],
    labels: &[Retained<ThemedLabel>],
    active_index: usize,
) {
    for (index, (dot, label)) in dots.iter().zip(labels.iter()).enumerate() {
        if index == active_index {
            dot.setFillColor(&token_color(ColorRole::Accent));
            label.set_ink(ColorRole::Ink);
            label.set_type_role(TypeRole::FootnoteStrong);
        } else {
            dot.setFillColor(&NSColor::clearColor());
            label.set_ink(ColorRole::InkSubtle);
            label.set_type_role(TypeRole::Footnote);
        }
    }
}

pub fn set_window_for_appearance(window: &objc2_app_kit::NSWindow, dark: bool) {
    // SAFETY: These are AppKit-linked appearance name constants.
    let name = unsafe {
        if dark {
            objc2_app_kit::NSAppearanceNameDarkAqua
        } else {
            objc2_app_kit::NSAppearanceNameAqua
        }
    };
    if let Some(appearance) = NSAppearance::appearanceNamed(name) {
        window.setAppearance(Some(&appearance));
    }
}

pub fn set_window_appearance(mtm: MainThreadMarker, dark: bool) {
    if let Some(window) = crate::settings_window::WINDOW.with(|slot| {
        slot.borrow().as_ref().and_then(|open| {
            open.controller
                .ivars()
                .ui
                .borrow()
                .as_ref()
                .map(|ui| ui.window.clone())
        })
    }) {
        set_window_for_appearance(&window, dark);
    } else {
        set_app_appearance(mtm, dark);
    }
}

pub fn set_app_appearance(mtm: MainThreadMarker, dark: bool) {
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    // SAFETY: These are AppKit-linked appearance name constants.
    let name = unsafe {
        if dark {
            objc2_app_kit::NSAppearanceNameDarkAqua
        } else {
            objc2_app_kit::NSAppearanceNameAqua
        }
    };
    if let Some(appearance) = NSAppearance::appearanceNamed(name) {
        app.setAppearance(Some(&appearance));
    }
}

pub fn install_reduce_motion_observer(target: &AnyObject, selector: objc2::runtime::Sel) {
    // SAFETY: The workspace notification is a static AppKit constant and the observer is the
    // live controller; teardown removes it.
    unsafe {
        NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
            target,
            selector,
            Some(objc2_app_kit::NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
            None,
        );
    }
}

pub fn remove_observers(target: &AnyObject) {
    // SAFETY: Removing a selector observer this object registered is safe and idempotent.
    unsafe {
        NSNotificationCenter::defaultCenter().removeObserver(target);
    }
}

pub fn reduce_motion_enabled() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

pub fn capture_window_png(window: &objc2_app_kit::NSWindow, path: &str) -> bool {
    // A capture creates several MB of autoreleased bitmap/PNG objects. The QA loop runs on the
    // AppKit main thread outside a normal event turn, so without an explicit pool those objects
    // accumulate until the process exits and swamp the memory readout being audited.
    objc2::rc::autoreleasepool(|_pool| {
        window.displayIfNeeded();
        let Some(content) = window.contentView() else {
            return false;
        };
        // SAFETY: `content` is a live view; reading its superview is a normal AppKit query.
        let view = unsafe { content.superview() }.unwrap_or(content);
        view.layoutSubtreeIfNeeded();
        let bounds = view.bounds();
        let Some(rep) = view.bitmapImageRepForCachingDisplayInRect(bounds) else {
            return false;
        };
        view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
        let props = NSDictionary::new();
        // SAFETY: `rep` is a live bitmap representation; PNG encoding is a normal AppKit call.
        let Some(data) =
            (unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props) })
        else {
            return false;
        };
        data.writeToFile_atomically(&NSString::from_str(path), true)
    })
}

/// QA-only: highest on-screen window layer owned by `pid` (an open AppKit menu is > 50).
#[allow(deprecated)]
pub fn top_owned_window_id(pid: i32) -> Option<u32> {
    use objc2_core_foundation::{CFArray, CFDictionary, CFIndex, CFNumber, CFString, CFType};
    use objc2_core_graphics::{
        CGWindowListCopyWindowInfo, CGWindowListOption, kCGNullWindowID, kCGWindowLayer,
        kCGWindowNumber, kCGWindowOwnerPID,
    };
    use std::ptr::NonNull;

    fn value<'a>(dict: &'a CFDictionary, key: &CFString) -> Option<&'a CFType> {
        // SAFETY: `key` is a valid CFString and `dict` is a valid borrowed dictionary.
        let raw = unsafe { dict.value(std::ptr::from_ref(key).cast()) };
        // SAFETY: Non-null dictionary values are valid CFType objects for `dict`'s lifetime.
        unsafe {
            NonNull::new(raw.cast_mut())?
                .cast::<CFType>()
                .as_ref()
                .into()
        }
    }
    fn number(dict: &CFDictionary, key: &CFString) -> Option<i64> {
        value(dict, key)?.downcast_ref::<CFNumber>()?.as_i64()
    }

    let options =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let list: objc2_core_foundation::CFRetained<CFArray> =
        CGWindowListCopyWindowInfo(options, kCGNullWindowID)?;
    let mut best: Option<(i32, u32)> = None;
    for index in 0..list.count() {
        // SAFETY: `0 <= index < count` keeps the array access in bounds.
        let raw = unsafe { list.value_at_index(index as CFIndex) };
        let Some(item) = NonNull::new(raw.cast_mut()) else {
            continue;
        };
        // SAFETY: Array elements are valid CFDictionary objects retained by `list`.
        let Some(dict) = (unsafe { item.cast::<CFType>().as_ref() }).downcast_ref::<CFDictionary>()
        else {
            continue;
        };
        // SAFETY: CoreGraphics exports these as immutable CFString keys.
        let (owner_key, layer_key, number_key) =
            unsafe { (kCGWindowOwnerPID, kCGWindowLayer, kCGWindowNumber) };
        if number(dict, owner_key) != Some(i64::from(pid)) {
            continue;
        }
        let Some(layer) = number(dict, layer_key).and_then(|n| i32::try_from(n).ok()) else {
            continue;
        };
        let Some(id) = number(dict, number_key).and_then(|n| u32::try_from(n).ok()) else {
            continue;
        };
        if layer > 50 && best.is_none_or(|(best_layer, _)| layer > best_layer) {
            best = Some((layer, id));
        }
    }
    best.map(|(_, id)| id)
}

/// QA-only: capture an on-screen rectangle (the Settings window plus its open menu).
#[allow(deprecated)]
pub fn capture_screen_rect_png(rect: objc2_core_foundation::CGRect, path: &str) -> bool {
    objc2::rc::autoreleasepool(|_pool| {
        use objc2_core_graphics::{
            CGWindowImageOption, CGWindowListCreateImage, CGWindowListOption,
        };
        let Some(image) = CGWindowListCreateImage(
            rect,
            CGWindowListOption::OptionOnScreenOnly,
            objc2_core_graphics::kCGNullWindowID,
            CGWindowImageOption::BoundsIgnoreFraming | CGWindowImageOption::BestResolution,
        ) else {
            return false;
        };
        write_image_png(&image, path)
    })
}

/// QA-only: capture the union of several on-screen windows (Settings + its open menu).
#[allow(deprecated)]
pub fn capture_windows_png(window_ids: &[u32], path: &str) -> bool {
    use objc2_core_foundation::{CFArray, CFNumber, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{CGWindowImageOption, CGWindowListCreateImageFromArray};
    let numbers: Vec<_> = window_ids
        .iter()
        .map(|&id| CFNumber::new_i32(i32::try_from(id).unwrap_or(0)))
        .collect();
    let refs: Vec<&CFNumber> = numbers.iter().map(AsRef::as_ref).collect();
    let array: objc2_core_foundation::CFRetained<CFArray<CFNumber>> = CFArray::from_objects(&refs);
    let opaque: &CFArray = array.as_ref();
    // SAFETY: The array contains live CFNumber window IDs and the image option is valid.
    let image = unsafe {
        CGWindowListCreateImageFromArray(
            CGRect::new(CGPoint::ZERO, CGSize::ZERO),
            opaque,
            CGWindowImageOption::BoundsIgnoreFraming | CGWindowImageOption::BestResolution,
        )
    };
    let Some(image) = image else {
        return false;
    };
    write_image_png(&image, path)
}

/// QA-only: capture one on-screen window (such as an open `NSMenu`) by window number.
#[allow(deprecated)]
pub fn capture_window_id_png(window_id: u32, path: &str) -> bool {
    objc2::rc::autoreleasepool(|_pool| {
        use objc2_core_foundation::{CGPoint, CGRect, CGSize};
        use objc2_core_graphics::{
            CGWindowImageOption, CGWindowListCreateImage, CGWindowListOption,
        };
        let Some(image) = CGWindowListCreateImage(
            CGRect::new(CGPoint::ZERO, CGSize::ZERO),
            CGWindowListOption::OptionIncludingWindow,
            window_id,
            CGWindowImageOption::BoundsIgnoreFraming | CGWindowImageOption::BestResolution,
        ) else {
            return false;
        };
        write_image_png(&image, path)
    })
}

fn write_image_png(image: &objc2_core_graphics::CGImage, path: &str) -> bool {
    let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), image);
    let props = NSDictionary::new();
    // SAFETY: `rep` is a live bitmap representation; PNG encoding is a normal AppKit call.
    let Some(data) =
        (unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props) })
    else {
        return false;
    };
    data.writeToFile_atomically(&NSString::from_str(path), true)
}

pub fn timer_invalidate(timer: &NSTimer) {
    timer.invalidate();
}
