//! Custom AppKit views and layout helpers for the native Settings window.
//!
//! Everything is draw-rect based: no layer-backed cards, no visual-effect views, no blur and no
//! per-card `CALayer`. That is the measured-cheap variant from the audited prototype.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{
    AllocAnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message,
    define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSApplication, NSBezierPath, NSBitmapImageFileType,
    NSBitmapImageRep, NSBox, NSBoxType, NSButton, NSButtonType, NSColor, NSControlStateValueOff,
    NSControlStateValueOn, NSEventMask, NSFocusRingType, NSFontAttributeName,
    NSForegroundColorAttributeName, NSImage, NSImageScaling, NSImageView, NSKernAttributeName,
    NSLayoutAttribute, NSLayoutConstraintOrientation, NSLayoutPriorityDefaultHigh,
    NSLayoutPriorityDefaultLow, NSLayoutPriorityRequired, NSLineBreakMode, NSPopUpButton,
    NSScrollView, NSSegmentStyle, NSSegmentSwitchTracking, NSSegmentedControl, NSSlider,
    NSStackView, NSStackViewDistribution, NSTableRowView, NSTextField, NSTitlePosition,
    NSTrackingArea, NSTrackingAreaOptions, NSUserInterfaceLayoutOrientation, NSView,
    NSViewBoundsDidChangeNotification, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSAttributedString, NSDictionary, NSNotificationCenter, NSNumber, NSPoint, NSRect,
    NSSize, NSString, NSTimer,
};
use objc2_quartz_core::{CAMediaTiming, CAShapeLayer, CASpringAnimation, CATransform3D};

use glance_core::settings::StatusTone;

use super::theme::{Ink, Palette, RgbColor, font, medium, mono_font, palette, regular, semibold};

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
    let palette = palette();
    match control {
        ControlRef::Segmented(control) => {
            control.setSelectedSegmentBezelColor(Some(&palette.accent.color()));
        }
        ControlRef::Slider(control) => {
            control.setTrackFillColor(Some(&palette.accent.color()));
        }
        ControlRef::Popup(control) => {
            control.setBezelColor(Some(&palette.raised.color()));
        }
        ControlRef::PreviewButton(button) => {
            button.setContentTintColor(Some(&palette.accent_ink.color()));
        }
        ControlRef::PrimaryButton { button, title } => {
            set_primary_button_title(button, title, &palette);
        }
    }
}

pub fn set_primary_button_title(button: &NSButton, title: &str, palette: &Palette) {
    if let Some(attributed) = attributed_title(title, &palette.on_accent.color(), 12.0) {
        button.setAttributedTitle(&attributed);
    }
    button.setContentTintColor(Some(&palette.on_accent.color()));
}

pub fn attributed_title(
    title: &str,
    color: &NSColor,
    size: f64,
) -> Option<Retained<NSAttributedString>> {
    // SAFETY: These are AppKit-linked attributed-string key constants.
    let color_key = unsafe { NSForegroundColorAttributeName };
    // SAFETY: AppKit-linked attributed-string key constant.
    let font_key = unsafe { NSFontAttributeName };
    let color_obj: &AnyObject = color;
    let font = font(size, semibold());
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
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: objc2_foundation::NSRect) {
            crate::objc_guard::guarded_void("draw_rect", || {
            let bounds = self.bounds();
            let palette = palette();
            let style = self.ivars().style.get();
            let (radius, fill, stroke) = match style {
                PanelStyle::Canvas => (0.0, palette.canvas, None),
                PanelStyle::Sidebar => (0.0, palette.sidebar, None),
                PanelStyle::Card => (12.0, palette.card, Some(palette.hairline)),
                PanelStyle::Pill => (8.0, palette.raised, Some(palette.hairline)),
                PanelStyle::Tile => (9.0, palette.raised, Some(palette.hairline)),
                PanelStyle::Accent => (8.0, palette.accent, None),
                PanelStyle::ChipSage => (6.0, palette.sage.alpha(0.14), None),
                PanelStyle::ChipSand => (6.0, palette.sand.alpha(0.14), None),
                PanelStyle::ChipClay => (6.0, palette.clay.alpha(0.14), None),
                PanelStyle::ChipAccent => (6.0, palette.accent.alpha(0.12), None),
                PanelStyle::ChipNeutral => (6.0, palette.raised, None),
                PanelStyle::Hairline => (0.0, palette.hairline, None),
            };
            let path =
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, radius, radius);
            fill.color().setFill();
            path.fill();
            if let Some(stroke) = stroke {
                stroke.color().setStroke();
                path.setLineWidth(1.0);
                path.stroke();
            }
            if style == PanelStyle::Sidebar {
                let line_rect = NSRect::new(
                    NSPoint::new(bounds.origin.x + bounds.size.width - 1.0, bounds.origin.y),
                    NSSize::new(1.0, bounds.size.height),
                );
                palette.hairline.color().setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(line_rect, 0.0, 0.0).fill();
            }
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
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }

    pub fn set_style(&self, style: PanelStyle) {
        if self.ivars().style.replace(style) != style {
            self.setNeedsDisplayInRect(self.bounds());
        }
    }
}

// -------------------------------------------------------------------------------------------------
// Themed label

pub struct LabelIvars {
    ink: Cell<Ink>,
}

define_class!(
    #[unsafe(super(NSTextField))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsLabel"]
    #[ivars = LabelIvars]
    pub struct ThemedLabel;

    unsafe impl NSObjectProtocol for ThemedLabel {}

    impl ThemedLabel {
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
        size: f64,
        weight: objc2_app_kit::NSFontWeight,
        ink: Ink,
        mono: bool,
    ) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(LabelIvars {
            ink: Cell::new(ink),
        });
        // SAFETY: Initializing the allocated subclass with its superclass initializer.
        let label: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        label.setBezeled(false);
        label.setEditable(false);
        label.setSelectable(false);
        label.setDrawsBackground(false);
        label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        label.setMaximumNumberOfLines(1);
        label.setContentCompressionResistancePriority_forOrientation(
            NSLayoutPriorityDefaultLow,
            NSLayoutConstraintOrientation::Horizontal,
        );
        label.set_font_value(size, weight, mono);
        label.setStringValue(&NSString::from_str(value));
        label.apply();
        register_label(&label);
        label
    }

    pub fn set_ink(&self, ink: Ink) {
        self.ivars().ink.set(ink);
        self.apply();
    }

    pub fn set_text(&self, value: &str) {
        self.setStringValue(&NSString::from_str(value));
    }

    pub fn set_font_value(&self, size: f64, weight: objc2_app_kit::NSFontWeight, mono: bool) {
        let font = if mono {
            mono_font(size, weight)
        } else {
            font(size, weight)
        };
        self.setFont(Some(&font));
    }

    pub fn apply(&self) {
        let color = palette().ink(self.ivars().ink.get()).color();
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
            let icon = logo_icon(super::theme::is_dark());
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
        let icon = logo_icon(super::theme::is_dark());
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
    ink: Cell<Ink>,
}

define_class!(
    #[unsafe(super(NSImageView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsImage"]
    #[ivars = ImageIvars]
    pub struct ThemedImageView;

    unsafe impl NSObjectProtocol for ThemedImageView {}

    impl ThemedImageView {
        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            crate::objc_guard::guarded_void("appearance_changed", || {
            self.apply();
            });
        }
    }
);

impl ThemedImageView {
    pub fn new(mtm: MainThreadMarker, symbol: &str, ink: Ink) -> Retained<Self> {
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

    pub fn set_ink(&self, ink: Ink) {
        self.ivars().ink.set(ink);
        self.apply();
    }

    pub fn apply(&self) {
        self.setContentTintColor(Some(&palette().ink(self.ivars().ink.get()).color()));
    }
}

// -------------------------------------------------------------------------------------------------
// Focus helpers

pub fn is_first_responder(view: &NSView) -> bool {
    let Some(window) = view.window() else {
        return false;
    };
    let Some(responder) = window.firstResponder() else {
        return false;
    };
    let responder_ptr = Retained::as_ptr(&responder) as *const c_void;
    let view_ptr = view as *const NSView as *const c_void;
    responder_ptr == view_ptr
}

// -------------------------------------------------------------------------------------------------
// Toggle

define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsToggle"]
    #[ivars = ()]
    pub struct ToggleView;

    unsafe impl NSObjectProtocol for ToggleView {}

    impl ToggleView {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            crate::objc_guard::guarded_void("toggle_mouse_down", || {
                // SAFETY: Forwarding the same event to NSButton's tracking path. Without this
                // override, a first-open click delivered through -[NSWindow sendEvent:] never
                // reaches NSButton's cell tracking and the action is silently dropped.
                let _: () = unsafe { msg_send![super(self), mouseDown: event] };
            });
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            crate::objc_guard::guarded_void("draw_rect", || {
            let palette = palette();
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
                palette.accent.color().setFill();
                track.fill();
            } else {
                palette.well.color().setFill();
                track.fill();
                palette.ink3.color().setStroke();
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
                palette.knob_on.color().setFill();
            } else {
                palette.knob.color().setFill();
            }
            knob.fill();
            if !on {
                palette.ink3.color().setStroke();
                knob.setLineWidth(1.0);
                knob.stroke();
            }
            if self.isHighlighted() {
                let overlay = NSRect::new(
                    bounds.origin,
                    NSSize::new(bounds.size.width, bounds.size.height),
                );
                let path =
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(overlay, 11.0, 11.0);
                NSColor::blackColor()
                    .colorWithAlphaComponent(0.08)
                    .setFill();
                path.fill();
            }
            if is_first_responder(self) {
                let ring_rect = NSRect::new(
                    NSPoint::new(bounds.origin.x - 2.0, bounds.origin.y - 2.0),
                    NSSize::new(bounds.size.width + 4.0, bounds.size.height + 4.0),
                );
                let ring =
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(ring_rect, 9.0, 9.0);
                palette.focus.color().setStroke();
                ring.setLineWidth(1.5);
                ring.stroke();
            }
            });
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            crate::objc_guard::guarded("accepts_first_responder", false, || true)
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            crate::objc_guard::guarded_void("appearance_changed", || {
            self.setNeedsDisplayInRect(self.bounds());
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
        let this = mtm.alloc().set_ivars(());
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

    pub fn set_state_value(&self, on: bool) {
        self.setState(if on {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
    }
}

// -------------------------------------------------------------------------------------------------
// Focus button (primary / preview / steppers)

pub struct FocusButtonIvars {
    on_accent: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsFocusButton"]
    #[ivars = FocusButtonIvars]
    pub struct FocusButtonView;

    unsafe impl NSObjectProtocol for FocusButtonView {}

    impl FocusButtonView {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            crate::objc_guard::guarded_void("focus_button_mouse_down", || {
                // SAFETY: Forwarding the same event to NSButton's tracking path. Without this
                // override, a first-open click delivered through -[NSWindow sendEvent:] never
                // reaches NSButton's cell tracking and the action is silently dropped.
                let _: () = unsafe { msg_send![super(self), mouseDown: event] };
            });
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            crate::objc_guard::guarded("accepts_first_responder", false, || true)
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty_rect: NSRect) {
            crate::objc_guard::guarded_void("draw_rect", || {
            // SAFETY: Forwarding the same drawRect to NSButton's implementation.
            let _: () = unsafe { msg_send![super(self), drawRect: dirty_rect] };
            let palette = palette();
            let bounds = self.bounds();
            if self.isHighlighted() {
                let path =
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, 8.0, 8.0);
                NSColor::blackColor()
                    .colorWithAlphaComponent(0.08)
                    .setFill();
                path.fill();
            }
            if is_first_responder(self) {
                let ring_rect = NSRect::new(
                    NSPoint::new(bounds.origin.x - 3.0, bounds.origin.y - 3.0),
                    NSSize::new(bounds.size.width + 6.0, bounds.size.height + 6.0),
                );
                let ring =
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(ring_rect, 10.0, 10.0);
                let ring_ink = if self.ivars().on_accent.get() {
                    palette.focus_on_accent
                } else {
                    palette.focus
                };
                ring_ink.color().setStroke();
                ring.setLineWidth(2.0);
                ring.stroke();
            }
            });
        }
    }
);

impl FocusButtonView {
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

fn forward_sidebar_mouse_down(view: &NSView, event: &objc2_app_kit::NSEvent) {
    // SAFETY: The view is live; superview is a normal AppKit query.
    let mut current = unsafe { view.superview() };
    for _ in 0..8 {
        let Some(candidate) = current else {
            return;
        };
        // SAFETY: Class query and mouseDown on a live AppKit view.
        let is_table: bool =
            unsafe { msg_send![&*candidate, isKindOfClass: objc2_app_kit::NSTableView::class()] };
        if is_table {
            // SAFETY: The table is live and receives the same NSEvent AppKit would route.
            let _: () = unsafe { msg_send![&*candidate, mouseDown: event] };
            return;
        }
        // SAFETY: The candidate is live; superview is a normal AppKit query.
        current = unsafe { candidate.superview() };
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
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            crate::objc_guard::guarded_void("sidebar_row_mouse_down", || {
                // SAFETY: The superview chain is live; the helper forwards to the table.
                let me: &NSView = unsafe { &*(self as *const Self as *const NSView) };
                forward_sidebar_mouse_down(me, event);
            });
        }

        #[unsafe(method(drawBackgroundInRect:))]
        fn draw_background(&self, _dirty_rect: NSRect) {
            crate::objc_guard::guarded_void("draw_background", || {
            let selected = self.isSelected();
            let hovered = self.ivars().hovered.get();
            if !selected && !hovered {
                return;
            }
            let palette = palette();
            let bounds = self.bounds();
            let rect = NSRect::new(
                NSPoint::new(bounds.origin.x + 1.0, bounds.origin.y + 1.0),
                NSSize::new(bounds.size.width - 2.0, bounds.size.height - 2.0),
            );
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 9.0, 9.0);
            let fill = if selected {
                palette.accent
            } else {
                // Neutral hover: the selection accent is reserved for the selected row, so a
                // stale/real hover can never paint a second blue pill next to it.
                palette.hover
            };
            fill.color().setFill();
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
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            crate::objc_guard::guarded("nav_cell_hit_test", std::ptr::null_mut(), || {
                // SAFETY: Returning this live cell view; it forwards the click to the table and
                // the hierarchy owns the lifetime.
                self as *const Self as *mut NSView
            })
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            crate::objc_guard::guarded_void("nav_cell_mouse_down", || {
                // SAFETY: The superview chain is live; the helper forwards to the table.
                let me: &NSView = unsafe { &*(self as *const Self as *const NSView) };
                forward_sidebar_mouse_down(me, event);
            });
        }

        #[unsafe(method(setSelected:))]
        fn set_selected(&self, selected: bool) {
            crate::objc_guard::guarded_void("set_selected", || {
            let palette = palette();
            if selected {
                self.ivars().label.set_ink(Ink::OnAccent);
                self.ivars().image.set_ink(Ink::OnAccent);
                self.ivars().label.set_font_value(12.0, semibold(), false);
            } else {
                self.ivars().label.set_ink(Ink::Primary);
                self.ivars().image.set_ink(Ink::Tertiary);
                self.ivars().label.set_font_value(12.0, medium(), false);
            }
            let _ = palette;
            });
        }
    }
);

impl NavCell {
    pub fn new(mtm: MainThreadMarker, title: &str, symbol: &str, selected: bool) -> Retained<Self> {
        let label = text(mtm, title, 12.0, medium(), Ink::Primary);
        let image = ThemedImageView::new(mtm, symbol, Ink::Tertiary);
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
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsBar"]
    #[ivars = BarIvars]
    pub struct Bar;

    unsafe impl NSObjectProtocol for Bar {}

    impl Bar {
        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: NSRect) {
            crate::objc_guard::guarded_void("draw", || {
            let bounds = self.bounds();
            if bounds.size.width <= 0.0 || bounds.size.height <= 0.0 {
                return;
            }
            let palette = palette();
            let radius = bounds.size.height / 2.0;
            let track =
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, radius, radius);
            palette.well.color().setFill();
            track.fill();

            let fraction = self.ivars().fraction.get().clamp(0.0, 1.0);
            if fraction <= 0.0 {
                return;
            }
            let width = (bounds.size.width * fraction).max(bounds.size.height);
            let fill_rect = NSRect::new(
                bounds.origin,
                NSSize::new(width.min(bounds.size.width), bounds.size.height),
            );
            let fill_radius = fill_rect.size.height / 2.0;
            let fill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                fill_rect,
                fill_radius,
                fill_radius,
            );
            let color = match self.ivars().role.get() {
                1 => palette.accent.alpha(0.85),
                2 => palette.accent.alpha(0.62),
                3 => palette.accent.alpha(0.42),
                4 => palette.ink3,
                5 => palette.sage,
                6 => palette.clay,
                _ => palette.accent,
            };
            color.color().setFill();
            fill.fill();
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

impl Bar {
    pub fn new(mtm: MainThreadMarker, fraction: f64, role: u8) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(BarIvars {
            fraction: Cell::new(fraction),
            role: Cell::new(role),
        });
        // SAFETY: Initializing the allocated subclass with its superclass initializer.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        view.heightAnchor()
            .constraintEqualToConstant(6.0)
            .setActive(true);
        view
    }

    pub fn set_fraction(&self, fraction: f64) {
        self.ivars().fraction.set(fraction.clamp(0.0, 1.0));
        self.setNeedsDisplayInRect(self.bounds());
    }

    pub fn set_role(&self, role: u8) {
        if self.ivars().role.replace(role) != role {
            self.setNeedsDisplayInRect(self.bounds());
        }
    }
}

// -------------------------------------------------------------------------------------------------
// Animation-speed preview swatch

pub struct NotchPreviewIvars {
    silhouette: Retained<CAShapeLayer>,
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
        // SAFETY: Initializing the allocated NSView subclass with its superclass initializer.
        let view: Retained<Self> = unsafe {
            msg_send![super(this.set_ivars(NotchPreviewIvars { silhouette: silhouette.clone() })), initWithFrame: NSRect::new(NSPoint::ZERO, NSSize::new(128.0, 26.0))]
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
        let palette = palette();
        let path = silhouette_path();
        self.ivars().silhouette.setPath(Some(&path));
        self.ivars()
            .silhouette
            .setFillColor(Some(&palette.ink.color().CGColor()));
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
        for (key, from, to) in [
            ("transform.scale.x", 0.42, 1.0),
            ("transform.scale.y", 0.50, 1.0),
        ] {
            let animation = CASpringAnimation::animationWithKeyPath(Some(&NSString::from_str(key)));
            animation.setMass(1.0);
            animation.setStiffness(stiffness);
            animation.setDamping(damping);
            animation.setInitialVelocity(0.0);
            animation.setDuration(duration);
            animation.setAutoreverses(true);
            animation.setRemovedOnCompletion(true);
            let from = NSNumber::new_f64(from);
            let to = NSNumber::new_f64(to);
            // SAFETY: NSNumber values live through this call; the animation copies them.
            unsafe {
                animation.setFromValue(Some(&from));
                animation.setToValue(Some(&to));
            }
            self.ivars()
                .silhouette
                .addAnimation_forKey(&animation, None);
        }
    }

    pub fn stop(&self) {
        self.ivars().silhouette.removeAllAnimations();
        self.set_compact_transform();
    }
}

fn silhouette_path() -> Retained<objc2_core_graphics::CGPath> {
    let palette = palette();
    let _ = palette;
    // Expanded silhouette in the 128×26 layer: body plus two shoulders and a centre bump.
    let body = NSRect::new(NSPoint::new(5.0, 2.0), NSSize::new(118.0, 20.0));
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(body, 10.0, 10.0);
    for side in 0..2 {
        let shoulder = NSRect::new(
            NSPoint::new(if side == 0 { 14.0 } else { 94.0 }, 19.0),
            NSSize::new(20.0, 5.0),
        );
        let part = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(shoulder, 2.5, 2.5);
        path.appendBezierPath(&part);
    }
    let notch = NSRect::new(NSPoint::new(54.0, 20.0), NSSize::new(20.0, 5.0));
    let part = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(notch, 2.5, 2.5);
    path.appendBezierPath(&part);
    path.CGPath()
}

// -------------------------------------------------------------------------------------------------
// Settings window (Cmd-W / Escape close)

define_class!(
    #[unsafe(super(objc2_app_kit::NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsWindow"]
    #[ivars = ()]
    pub struct SettingsWindow;

    unsafe impl NSObjectProtocol for SettingsWindow {}

    impl SettingsWindow {
        #[unsafe(method(sendEvent:))]
        fn send_event(&self, event: &objc2_app_kit::NSEvent) {
            crate::objc_guard::guarded_void("send_event", || {
                if std::env::var_os("GLANCE_COLD_DEBUG").is_some() {
                    eprintln!(
                        "COLD_SEND type={:?} key={} active={}",
                        event.r#type(),
                        self.isKeyWindow(),
                        MainThreadMarker::new().is_some_and(|mtm| NSApplication::sharedApplication(mtm).isActive())
                    );
                }
                let app_active = objc2::MainThreadMarker::new().is_some_and(|mtm| {
                    objc2_app_kit::NSApplication::sharedApplication(mtm).isActive()
                });
                if matches!(event.r#type(), objc2_app_kit::NSEventType::LeftMouseDown)
                    && !app_active
                    && !self.isKeyWindow()
                    && background_mouse_down(self, event)
                {
                    // The fallback consumed the down without a tracking loop, so the matching
                    // synthetic up is still queued. Discard it instead of letting hundreds of
                    // dead events accumulate across a long soak.
                    drain_queued_mouse_up();
                    // A real user click is the activation event macOS is waiting for (synthetic
                    // events carry event number 0). Ask cooperatively — never
                    // `ignoringOtherApps` — so a harness or background gate never steals focus;
                    // if the system denies activation, the action above already took effect and
                    // only keyboard focus stays pending.
                    if event.eventNumber() != 0 {
                        if let Some(mtm) = objc2::MainThreadMarker::new() {
                            objc2_app_kit::NSApplication::sharedApplication(mtm).activate();
                        }
                        self.makeKeyWindow();
                    }
                    return;
                }
                if matches!(event.r#type(), objc2_app_kit::NSEventType::KeyDown)
                    && !self.isKeyWindow()
                    && background_key_down(self, event)
                {
                    return;
                }
                if matches!(
                    event.r#type(),
                    objc2_app_kit::NSEventType::LeftMouseDown
                        | objc2_app_kit::NSEventType::RightMouseDown
                        | objc2_app_kit::NSEventType::OtherMouseDown
                ) && !self.isKeyWindow()
                {
                    self.makeKeyWindow();
                }
                // SAFETY: Forwarding the same event to NSWindow's implementation.
                let _: () = unsafe { msg_send![super(self), sendEvent: event] };
            });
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

/// Routes a key event to the first responder when the window cannot be key. Popups change their
/// selection with the arrow keys without opening a menu, which is the background-safe path the
/// harness and gate use.
fn background_key_down(window: &SettingsWindow, event: &objc2_app_kit::NSEvent) -> bool {
    use objc2::ClassType;
    let Some(responder) = window.firstResponder() else {
        return false;
    };
    // SAFETY: The receiver is a live AppKit view/control from this window's view tree.
    let is_popup: bool =
        unsafe { msg_send![&*responder, isKindOfClass: objc2_app_kit::NSPopUpButton::class()] };
    if is_popup {
        let key = event.keyCode();
        let delta = match key {
            125 => 1isize,
            126 => -1,
            _ => 0,
        };
        if delta != 0 {
            let popup: &objc2_app_kit::NSPopUpButton =
                // SAFETY: The receiver is a live AppKit view/control from this window's view tree.
                unsafe { &*(Retained::as_ptr(&responder) as *const objc2_app_kit::NSPopUpButton) };
            let count = popup.numberOfItems();
            if count > 0 {
                let current = popup.indexOfSelectedItem();
                let next = if current < 0 {
                    0
                } else {
                    (current + delta).rem_euclid(count)
                };
                popup.selectItemAtIndex(next);
                // SAFETY: The receiver is a live AppKit view/control from this window's view tree.
                let _: bool = unsafe {
                    msg_send![popup, sendAction: popup.action(), to: popup.target().as_deref()]
                };
            }
            return true;
        }
    }
    false
}

/// Dispatches a synthesized click when the window cannot become key because the process is not
/// the active application (background gate, or the instant before macOS completes a foreground
/// activation). Returns true when the event was consumed.
fn background_mouse_down(window: &SettingsWindow, event: &objc2_app_kit::NSEvent) -> bool {
    use objc2::ClassType;
    let Some(content) = window.contentView() else {
        return false;
    };
    let point = event.locationInWindow();
    let Some(hit) = content.hitTest(point) else {
        return false;
    };
    let mut current: Retained<NSView> = hit;
    for _ in 0..8 {
        let local = current.convertPoint_fromView(point, None);
        // SAFETY: The receiver is a live AppKit view/control from this window's view tree.
        let is_popup: bool =
            unsafe { msg_send![&*current, isKindOfClass: objc2_app_kit::NSPopUpButton::class()] };
        if is_popup {
            // SAFETY: The receiver is a live AppKit view/control from this window's view tree.
            let popup: &objc2_app_kit::NSPopUpButton =
                unsafe { &*(Retained::as_ptr(&current) as *const objc2_app_kit::NSPopUpButton) };
            let count = popup.numberOfItems();
            if popup.isEnabled() && count > 0 {
                let current_index = popup.indexOfSelectedItem();
                let next = if current_index < 0 {
                    0
                } else {
                    (current_index + 1) % count
                };
                popup.selectItemAtIndex(next);
                // SAFETY: The receiver is a live AppKit view/control from this window's view tree.
                let _: bool = unsafe {
                    msg_send![popup, sendAction: popup.action(), to: popup.target().as_deref()]
                };
            }
            return true;
        }
        // SAFETY: The receiver is a live AppKit view/control from this window's view tree.
        let is_button: bool =
            unsafe { msg_send![&*current, isKindOfClass: objc2_app_kit::NSButton::class()] };
        if is_button {
            // SAFETY: The receiver is a live AppKit view/control from this window's view tree.
            let button: &objc2_app_kit::NSButton =
                unsafe { &*(Retained::as_ptr(&current) as *const objc2_app_kit::NSButton) };
            if button.isEnabled() {
                // SAFETY: The button is live and this is NSControl's own click simulation.
                unsafe { button.performClick(None) };
            }
            return true;
        }
        // SAFETY: The receiver is a live AppKit view/control from this window's view tree.
        let is_segmented: bool = unsafe {
            msg_send![&*current, isKindOfClass: objc2_app_kit::NSSegmentedControl::class()]
        };
        if is_segmented {
            // SAFETY: The receiver is a live AppKit view/control from this window's view tree.
            let control: &objc2_app_kit::NSSegmentedControl = unsafe {
                &*(Retained::as_ptr(&current) as *const objc2_app_kit::NSSegmentedControl)
            };
            let count = control.segmentCount().max(1);
            let frame = current.bounds();
            let index = ((local.x / (frame.size.width / count as f64)).floor() as isize)
                .clamp(0, count - 1);
            if control.isEnabledForSegment(index) {
                control.setSelectedSegment(index);
                // SAFETY: The receiver is a live AppKit view/control from this window's view tree.
                let _: bool = unsafe {
                    msg_send![
                        control,
                        sendAction: control.action(),
                        to: control.target().as_deref()
                    ]
                };
            }
            return true;
        }
        // SAFETY: The receiver is a live AppKit view/control from this window's view tree.
        let is_slider: bool =
            unsafe { msg_send![&*current, isKindOfClass: objc2_app_kit::NSSlider::class()] };
        if is_slider {
            // SAFETY: The receiver is a live AppKit view/control from this window's view tree.
            let slider: &objc2_app_kit::NSSlider =
                unsafe { &*(Retained::as_ptr(&current) as *const objc2_app_kit::NSSlider) };
            let frame = current.bounds();
            let fraction = ((local.x - frame.origin.x) / frame.size.width).clamp(0.0, 1.0);
            let value = slider.minValue() + fraction * (slider.maxValue() - slider.minValue());
            slider.setDoubleValue(value);
            // SAFETY: The receiver is a live AppKit view/control from this window's view tree.
            let _: bool = unsafe {
                msg_send![slider, sendAction: slider.action(), to: slider.target().as_deref()]
            };
            return true;
        }
        // SAFETY: The receiver is a live AppKit view/control from this window's view tree.
        let is_table: bool =
            unsafe { msg_send![&*current, isKindOfClass: objc2_app_kit::NSTableView::class()] };
        if is_table {
            // SAFETY: The receiver is a live AppKit view/control from this window's view tree.
            let table: &objc2_app_kit::NSTableView =
                unsafe { &*(Retained::as_ptr(&current) as *const objc2_app_kit::NSTableView) };
            let row = table.rowAtPoint(local);
            if row >= 0 {
                table.selectRowIndexes_byExtendingSelection(
                    &objc2_foundation::NSIndexSet::indexSetWithIndex(row as usize),
                    false,
                );
            }
            return true;
        }
        // SAFETY: The receiver is a live AppKit view/control from this window's view tree.
        let superview = unsafe { current.superview() };
        let Some(superview) = superview else {
            break;
        };
        current = superview;
    }
    false
}

pub(super) fn drain_queued_mouse_up() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let past = objc2_foundation::NSDate::distantPast();
    for _ in 0..4 {
        let Some(_) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::LeftMouseUp,
            Some(&past),
            // SAFETY: AppKit-linked run-loop mode constant.
            unsafe { objc2_foundation::NSDefaultRunLoopMode },
            true,
        ) else {
            break;
        };
    }
}

impl SettingsWindow {
    pub fn new(mtm: MainThreadMarker, rect: NSRect, style: NSWindowStyleMask) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(());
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
}

// -------------------------------------------------------------------------------------------------
// Layout helpers

pub fn text(
    mtm: MainThreadMarker,
    value: &str,
    size: f64,
    weight: objc2_app_kit::NSFontWeight,
    ink: Ink,
) -> Retained<ThemedLabel> {
    ThemedLabel::new(mtm, value, size, weight, ink, false)
}

pub fn monospaced(
    mtm: MainThreadMarker,
    value: &str,
    size: f64,
    weight: objc2_app_kit::NSFontWeight,
    ink: Ink,
) -> Retained<ThemedLabel> {
    ThemedLabel::new(mtm, value, size, weight, ink, true)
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
}

pub fn chip(mtm: MainThreadMarker, label: &str, ink: Ink) -> Chip {
    let style = match ink {
        Ink::Sand => PanelStyle::ChipSand,
        Ink::Clay => PanelStyle::ChipClay,
        Ink::Accent => PanelStyle::ChipAccent,
        Ink::Sage => PanelStyle::ChipSage,
        _ => PanelStyle::ChipNeutral,
    };
    let panel = Panel::new(mtm, style);
    let row = hstack(mtm, 4.0);
    let dot = NSBox::new(mtm);
    dot.setBoxType(NSBoxType::Custom);
    dot.setTitlePosition(NSTitlePosition::NoTitle);
    dot.setBorderWidth(0.0);
    dot.setCornerRadius(2.75);
    dot.setFillColor(&palette().ink(ink).color());
    dot.setTransparent(false);
    dot.widthAnchor()
        .constraintEqualToConstant(5.5)
        .setActive(true);
    dot.heightAnchor()
        .constraintEqualToConstant(5.5)
        .setActive(true);
    let label_ink = if ink == Ink::Accent {
        Ink::Primary
    } else {
        ink
    };
    let text_field = text(mtm, label, 10.5, medium(), label_ink);
    row.addArrangedSubview(&dot);
    row.addArrangedSubview(&text_field);
    panel.addSubview(&row);
    pin(&row, &panel, 4.0, 8.0, 4.0, 8.0);
    Chip {
        panel,
        dot,
        label: text_field,
    }
}

/// Applies a semantic status tone (used when the calendar or media state changes live).
pub fn set_chip(chip: &Chip, label: &str, tone: StatusTone) {
    let palette = palette();
    let (style, ink) = match tone {
        StatusTone::Neutral => (PanelStyle::ChipNeutral, Ink::Secondary),
        StatusTone::Sage => (PanelStyle::ChipSage, Ink::Sage),
        StatusTone::Sand => (PanelStyle::ChipSand, Ink::Sand),
        StatusTone::Clay => (PanelStyle::ChipClay, Ink::Clay),
        StatusTone::Accent => (PanelStyle::ChipAccent, Ink::Primary),
    };
    chip.panel.set_style(style);
    chip.dot.setFillColor(&palette.ink(ink).color());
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
    let image = ThemedImageView::new(mtm, symbol, Ink::Primary);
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

/// Builds a pane document (centered 760 pt column + stack) without installing the clip-width
/// constraint; the controller activates that only while the document is attached.
pub fn page_document(mtm: MainThreadMarker, stack: &NSStackView) -> Retained<NSView> {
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
    column
        .widthAnchor()
        .constraintLessThanOrEqualToConstant(760.0)
        .setActive(true);
    let cap = column.widthAnchor().constraintEqualToConstant(760.0);
    cap.setPriority(500.0);
    cap.setActive(true);
    let fill = column
        .widthAnchor()
        .constraintEqualToAnchor(&doc.widthAnchor());
    fill.setPriority(250.0);
    fill.setActive(true);

    stack.setTranslatesAutoresizingMaskIntoConstraints(false);
    column.addSubview(stack);
    pin(stack, &column, 0.0, 0.0, 0.0, 0.0);

    Retained::into_super(doc)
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
    let title = text(mtm, title, 26.0, semibold(), Ink::Primary);
    let subtitle = text(mtm, subtitle, 13.0, regular(), Ink::Secondary);
    stack.addArrangedSubview(&title);
    stack.addArrangedSubview(&subtitle);
    stack
}

pub fn section_header(mtm: MainThreadMarker, title: &str) -> Retained<ThemedLabel> {
    let upper = title.to_uppercase();
    let label = text(mtm, &upper, 11.0, semibold(), Ink::Tertiary);
    let kern = NSNumber::new_f64(0.6);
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
    let caption = text(mtm, caption, 11.5, regular(), Ink::Secondary);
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
    let title = text(mtm, title, 13.0, medium(), Ink::Primary);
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
    control.setFont(Some(&font(11.5, medium())));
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
    control.setSelectedSegmentBezelColor(Some(&palette().accent.color()));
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
    control.setFont(Some(&font(12.0, regular())));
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
    control.setBezelColor(Some(&palette().raised.color()));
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
    button.setFont(Some(&font(12.0, medium())));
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
    button.setFont(Some(&font(12.0, semibold())));
    button.setKeyEquivalent(&NSString::from_str("\r"));
    if let Some(attributed) = attributed_title(title, &palette().on_accent.color(), 12.0) {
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
        button.setContentTintColor(Some(&palette().on_accent.color()));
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
    button.setFont(Some(&font(11.5, medium())));
    button.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeading);
    button.setImageHugsTitle(true);
    if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str("play.fill"),
        Some(&NSString::from_str("Preview animation speed")),
    ) {
        button.setImage(Some(&image));
        button.setContentTintColor(Some(&palette().accent_ink.color()));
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
    button.setFont(Some(&font(12.0, semibold())));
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
            let dot = text(mtm, "·", 9.5, regular(), Ink::Tertiary);
            row.addArrangedSubview(&dot);
        }
        let item = hstack(mtm, 4.0);
        let dot = NSBox::new(mtm);
        dot.setBoxType(NSBoxType::Custom);
        dot.setTitlePosition(NSTitlePosition::NoTitle);
        dot.setBorderWidth(0.0);
        dot.setCornerRadius(2.75);
        if *active {
            dot.setFillColor(&palette().accent.color());
        } else {
            dot.setFillColor(&NSColor::clearColor());
        }
        dot.setTransparent(false);
        dot.widthAnchor()
            .constraintEqualToConstant(5.5)
            .setActive(true);
        dot.heightAnchor()
            .constraintEqualToConstant(5.5)
            .setActive(true);
        item.addArrangedSubview(&dot);
        let ink = if *active { Ink::Primary } else { Ink::Tertiary };
        let weight = if *active { semibold() } else { regular() };
        let label = text(mtm, label, 9.5, weight, ink);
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
    let palette = palette();
    for (index, (dot, label)) in dots.iter().zip(labels.iter()).enumerate() {
        if index == active_index {
            dot.setFillColor(&palette.accent.color());
            label.set_ink(Ink::Primary);
            label.set_font_value(9.5, semibold(), false);
        } else {
            dot.setFillColor(&NSColor::clearColor());
            label.set_ink(Ink::Tertiary);
            label.set_font_value(9.5, regular(), false);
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
    use objc2_core_graphics::{CGWindowImageOption, CGWindowListCreateImage, CGWindowListOption};
    let Some(image) = CGWindowListCreateImage(
        rect,
        CGWindowListOption::OptionOnScreenOnly,
        objc2_core_graphics::kCGNullWindowID,
        CGWindowImageOption::BoundsIgnoreFraming | CGWindowImageOption::BestResolution,
    ) else {
        return false;
    };
    write_image_png(&image, path)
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
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{CGWindowImageOption, CGWindowListCreateImage, CGWindowListOption};
    let Some(image) = CGWindowListCreateImage(
        CGRect::new(CGPoint::ZERO, CGSize::ZERO),
        CGWindowListOption::OptionIncludingWindow,
        window_id,
        CGWindowImageOption::BoundsIgnoreFraming | CGWindowImageOption::BestResolution,
    ) else {
        return false;
    };
    write_image_png(&image, path)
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
