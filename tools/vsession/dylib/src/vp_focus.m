#import "vp_focus.h"
#import "vp_log.h"
#import "vp_swizzle.h"
#import "vp_state.h"

#import <objc/message.h>
#import <objc/runtime.h>

// Virtual focus. macOS 14+ cooperative activation rules (NSApplication.h on macOS 27.2.1):
//   -[NSApplication activate] "Makes the receiver the active app, if possible ... does not
//   guarantee that the app will be activated at all. For cooperative activation, the other
//   application should call -yieldActivationToApplication: or equivalent prior to the target
//   application invoking -activate."
//   -[NSApplication activateIgnoringOtherApps:] is the deprecated escape hatch used by menu-bar
//   apps (REG-069); it still forces activation on this OS.
//   NSApplicationActivateIgnoringOtherApps "is deprecated in macOS 14 and will have no effect."
// A window cannot become key while its app is not active, so -makeKeyWindow is declined too.
static NSWindow *gKeyWindow;
static NSWindow *gMainWindow;

static void vp_post(NSNotificationName name, id object) {
    [NSNotificationCenter.defaultCenter postNotificationName:name object:object];
}



static void vp_clear_key(void) {
    if (!gKeyWindow) return;
    NSWindow *key = gKeyWindow;
    gKeyWindow = nil;
    [key resignKeyWindow];
    // `resignKeyWindow` already posts NSWindowDidResignKeyNotification and invokes the delegate
    // through AppKit. Posting/calling it again duplicated the delegate and observers (REG-027).
    vp_log_event(@"focus_resign_key", @{
        @"window": @(key.windowNumber),
        @"delegate": key.delegate ? NSStringFromClass([key.delegate class]) : @"nil",
        @"responds": @([key.delegate respondsToSelector:@selector(windowDidResignKey:)]),
    });
    if (key.delegate && [key.delegate respondsToSelector:@selector(windowDidResignKey:)]) {
        NSNotification *notification =
            [NSNotification notificationWithName:NSWindowDidResignKeyNotification object:key];
        ((void (*)(id, SEL, id))objc_msgSend)(key.delegate, @selector(windowDidResignKey:),
                                              notification);
    }
}

void vp_focus_set_active(BOOL active) {
    if (gVP.active == active) return;
    vp_log_event(@"focus_change", @{ @"active": @(active) });
    vp_post(active ? NSApplicationWillBecomeActiveNotification
                   : NSApplicationWillResignActiveNotification,
            NSApp);
    gVP.active = active;
    gVP.other_front = !active;
    if (!active) vp_clear_key();
    vp_post(active ? NSApplicationDidBecomeActiveNotification
                   : NSApplicationDidResignActiveNotification,
            NSApp);
}

void vp_focus_grant_activation(void) {
    gVPActivationGrant = YES;
    vp_log_event(@"activation_grant", @{ @"granted": @YES });
}

BOOL vp_focus_is_active(void) { return gVP.active; }
NSWindow *vp_focus_key_window(void) { return gVP.active ? gKeyWindow : nil; }

static BOOL vp_is_nonactivating_panel(NSWindow *window) {
    return [window isKindOfClass:[NSPanel class]] &&
           (window.styleMask & NSWindowStyleMaskNonactivatingPanel) != 0;
}

static BOOL vp_make_key(NSWindow *window) {
    if (!gVP.active && !vp_is_nonactivating_panel(window)) {
        vp_log_event(@"focus_key_declined", @{
            @"window": @(window.windowNumber),
            @"reason": @"app_not_active",
        });
        return NO;
    }
    if (!window.canBecomeKeyWindow) {
        vp_log_event(@"focus_key_declined", @{
            @"window": @(window.windowNumber),
            @"reason": @"cannot_become_key",
        });
        return NO;
    }
    if (gKeyWindow == window) return YES;
    NSWindow *old = gKeyWindow;
    if (old) {
        gKeyWindow = nil;
        [old resignKeyWindow];
        if (old.delegate && [old.delegate respondsToSelector:@selector(windowDidResignKey:)]) {
            NSNotification *notification =
                [NSNotification notificationWithName:NSWindowDidResignKeyNotification object:old];
            ((void (*)(id, SEL, id))objc_msgSend)(old.delegate, @selector(windowDidResignKey:),
                                                  notification);
        }
    }
    gKeyWindow = window;
    [window becomeKeyWindow];
    if (window.delegate && [window.delegate respondsToSelector:@selector(windowDidBecomeKey:)]) {
        NSNotification *notification =
            [NSNotification notificationWithName:NSWindowDidBecomeKeyNotification object:window];
        ((void (*)(id, SEL, id))objc_msgSend)(window.delegate, @selector(windowDidBecomeKey:),
                                              notification);
    }
    if (window.canBecomeMainWindow) {
        gMainWindow = window;
        vp_post(NSWindowDidBecomeMainNotification, window);
    }
    vp_log_event(@"focus_key", @{
        @"window": @(window.windowNumber),
        @"app_active": @(gVP.active),
        @"nonactivating": @(vp_is_nonactivating_panel(window)),
    });
    return YES;
}

static void vp_make_main(NSWindow *window) {
    if (!window.canBecomeMainWindow) return;
    if (gMainWindow == window) return;
    if (gMainWindow) vp_post(NSWindowDidResignMainNotification, gMainWindow);
    gMainWindow = window;
    [window becomeMainWindow];
    vp_post(NSWindowDidBecomeMainNotification, window);
}

static BOOL vp_request_cooperative(void) {
    if (gVP.active) {
        gVPActivationGrant = NO;   // activating an already-active app cancels pending yields
        return YES;
    }
    if (gVPActivationGrant) {
        gVPActivationGrant = NO;
        vp_focus_set_active(YES);
        return YES;
    }
    vp_log_event(@"activation_declined", @{
        @"reason": @"cooperative_no_yield",
        @"policy": @(NSApp.activationPolicy),
    });
    return NO;
}

static void vp_request_force(void) {
    gVPActivationGrant = NO;
    vp_log_event(@"activation_forced", @{});
    vp_focus_set_active(YES);
}

static void vp_activate_imp(id self, SEL cmd) {
    vp_log_event(@"activate_called", @{ @"kind": @"NSApp.activate" });
    vp_request_cooperative();
}
static void vp_activate_ignoring_imp(id self, SEL cmd, BOOL ignore) {
    vp_log_event(@"activate_called", @{ @"kind": @"NSApp.activateIgnoringOtherApps",
                                        @"ignore": @(ignore) });
    if (ignore) {
        vp_request_force();
    } else {
        vp_request_cooperative();
    }
}
static void vp_deactivate_imp(id self, SEL cmd) { vp_focus_set_active(NO); }
static BOOL vp_is_active_imp(id self, SEL cmd) { return gVP.active; }
static id vp_key_window_imp(id self, SEL cmd) {
    if (!gKeyWindow) return nil;
    return (gVP.active || vp_is_nonactivating_panel(gKeyWindow)) ? gKeyWindow : nil;
}
static id vp_main_window_imp(id self, SEL cmd) { return gMainWindow; }
static BOOL vp_window_is_key(id self, SEL cmd) {
    return self == gKeyWindow && (gVP.active || vp_is_nonactivating_panel(self));
}
static BOOL vp_window_is_main(id self, SEL cmd) { return self == gMainWindow; }
static void vp_make_key_imp(id self, SEL cmd) { vp_make_key(self); }
static void vp_make_main_imp(id self, SEL cmd) { vp_make_main(self); }

static IMP gOrigOrderFront;
static void vp_make_key_and_order_front_imp(id self, SEL cmd, id sender) {
    ((void (*)(id, SEL, id))gOrigOrderFront)(self, @selector(orderFront:), sender);
    vp_make_key(self);
    vp_make_main(self);   // prototype: main window even when the panel cannot become key
}

static IMP gOrigOrderOut;
static void vp_order_out_imp(id self, SEL cmd, id sender) {
    if (self == gKeyWindow) vp_clear_key();
    if (self == gMainWindow) {
        gMainWindow = nil;
        vp_post(NSWindowDidResignMainNotification, self);
    }
    ((void (*)(id, SEL, id))gOrigOrderOut)(self, cmd, sender);
}

// NSRunningApplication activation. The session never activates another application for real: it
// models the result. Activating our own app is cooperative (the ignoring flag has no effect on
// macOS 14). Activating another app from our active app is the Settings close handoff.
static BOOL vp_run_app_activate_imp(id self, SEL cmd, NSUInteger options) {
    pid_t pid = [(NSRunningApplication *)self processIdentifier];
    vp_log_event(@"activate_called", @{ @"kind": @"NSRunningApplication.activateWithOptions",
                                        @"pid": @(pid), @"options": @(options) });
    if (pid == getpid()) return vp_request_cooperative();
    if (gVP.active) {
        vp_log_event(@"model_activate_other", @{ @"pid": @(pid), @"options": @(options) });
        vp_focus_set_active(NO);   // we yield; the other app is frontmost virtually
        return YES;
    }
    vp_log_event(@"decline_activate_other", @{ @"pid": @(pid), @"reason": @"not_active" });
    return NO;
}

static BOOL vp_run_app_activate_from_imp(id self, SEL cmd, id application, NSUInteger options) {
    pid_t selfPid = [(NSRunningApplication *)self processIdentifier];
    if (selfPid == getpid()) return vp_request_cooperative();
    if (gVP.active) {
        vp_log_event(@"model_activate_other", @{ @"pid": @(selfPid), @"options": @(options),
                                                 @"from": @([(NSRunningApplication *)application
                                                             processIdentifier]) });
        vp_focus_set_active(NO);
        return YES;
    }
    return NO;
}

// Another app yielding activation to us cannot happen inside this process for real (hidden mode
// keeps WindowServer focus where it is); the driver models it with cmd grant-activation. Our app
// yielding to another app is the Settings close path and is modelled by becoming inactive.
static void vp_yield_imp(id self, SEL cmd, id application) {
    pid_t pid = [(NSRunningApplication *)application processIdentifier];
    if (pid == getpid()) return;
    vp_log_event(@"yield_activation", @{ @"to_pid": @(pid) });
    vp_focus_set_active(NO);
}

static IMP gOrigSendEvent;
static void vp_send_event_imp(id self, SEL cmd, NSEvent *event) {
    NSEventType type = event.type;
    if ((type == NSEventTypeKeyDown || type == NSEventTypeKeyUp) && gKeyWindow &&
        (gVP.active || vp_is_nonactivating_panel(gKeyWindow))) {
        if (type == NSEventTypeKeyDown &&
            (event.modifierFlags & NSEventModifierFlagCommand)) {
            if ([gKeyWindow performKeyEquivalent:event] ||
                [NSApp.mainMenu performKeyEquivalent:event]) {
                vp_log_event(@"key_equivalent_handled", @{ @"window": @(gKeyWindow.windowNumber) });
                return;
            }
        }
        [gKeyWindow sendEvent:event];
        return;
    }
    if ((type == NSEventTypeKeyDown || type == NSEventTypeKeyUp) && !gKeyWindow) {
        vp_log_event(@"key_dropped", @{ @"reason": @"no_key_window" });
        return;
    }
    ((void (*)(id, SEL, NSEvent *))gOrigSendEvent)(self, cmd, event);
}

void vp_focus_install(void) {
    Class app = [NSApplication class];
    Class window = [NSWindow class];
    Class running = [NSRunningApplication class];

    // Start from the real world: the user's frontmost app owns focus; we do not.
    NSRunningApplication *front = NSWorkspace.sharedWorkspace.frontmostApplication;
    gVP.active = NO;
    gVP.other_front = front ? front.processIdentifier != getpid() : YES;

    vp_swizzle_instance(app, @selector(sendEvent:), (IMP)vp_send_event_imp, &gOrigSendEvent,
                        "v24@0:8@16", @"sendEvent");
    vp_swizzle_instance(app, sel_registerName("activate"), (IMP)vp_activate_imp, NULL, "v16@0:8",
                        @"activate");
    vp_swizzle_instance(app, @selector(activateIgnoringOtherApps:), (IMP)vp_activate_ignoring_imp,
                        NULL, "v20@0:8B16", @"activateIgnoringOtherApps");
    vp_swizzle_instance(app, @selector(deactivate), (IMP)vp_deactivate_imp, NULL, "v16@0:8",
                        @"deactivate");
    vp_swizzle_instance(app, @selector(yieldActivationToApplication:), (IMP)vp_yield_imp, NULL,
                        "v24@0:8@16", @"yieldActivation");
    vp_swizzle_instance(app, @selector(isActive), (IMP)vp_is_active_imp, NULL, "B16@0:8",
                        @"isActive");
    vp_swizzle_instance(app, @selector(keyWindow), (IMP)vp_key_window_imp, NULL, "@16@0:8",
                        @"keyWindow");
    vp_swizzle_instance(app, @selector(mainWindow), (IMP)vp_main_window_imp, NULL, "@16@0:8",
                        @"mainWindow");

    vp_swizzle_instance(running, @selector(activateWithOptions:), (IMP)vp_run_app_activate_imp,
                        NULL, "B24@0:8Q16", @"activateWithOptions");
    vp_swizzle_instance(running, sel_registerName("activateFromApplication:options:"),
                        (IMP)vp_run_app_activate_from_imp, NULL, "B32@0:8@16Q24",
                        @"activateFromApplication");

    vp_swizzle_instance(window, @selector(isKeyWindow), (IMP)vp_window_is_key, NULL, "B16@0:8",
                        @"isKeyWindow");
    vp_swizzle_instance(window, @selector(isMainWindow), (IMP)vp_window_is_main, NULL, "B16@0:8",
                        @"isMainWindow");
    vp_swizzle_instance(window, @selector(makeKeyWindow), (IMP)vp_make_key_imp, NULL, "v16@0:8",
                        @"makeKeyWindow");
    vp_swizzle_instance(window, @selector(makeMainWindow), (IMP)vp_make_main_imp, NULL, "v16@0:8",
                        @"makeMainWindow");
    vp_swizzle_instance(window, @selector(makeKeyAndOrderFront:),
                        (IMP)vp_make_key_and_order_front_imp, NULL, "v24@0:8@16",
                        @"makeKeyAndOrderFront");
    // Capture the original orderFront: for makeKeyAndOrderFront: and hook orderOut:.
    Method orderFront = class_getInstanceMethod(window, @selector(orderFront:));
    gOrigOrderFront = orderFront ? method_getImplementation(orderFront) : NULL;
    if (!gOrigOrderFront) gVP.hooks_ok = NO;
    vp_swizzle_instance(window, @selector(orderOut:), (IMP)vp_order_out_imp, &gOrigOrderOut,
                        "v24@0:8@16", @"orderOut");

    signal(SIGUSR1, SIG_IGN);
    signal(SIGUSR2, SIG_IGN);
    static dispatch_source_t resignSource, activateSource;
    resignSource = dispatch_source_create(DISPATCH_SOURCE_TYPE_SIGNAL, SIGUSR1, 0,
                                          dispatch_get_main_queue());
    dispatch_source_set_event_handler(resignSource, ^{ vp_focus_set_active(NO); });
    dispatch_resume(resignSource);
    activateSource = dispatch_source_create(DISPATCH_SOURCE_TYPE_SIGNAL, SIGUSR2, 0,
                                            dispatch_get_main_queue());
    dispatch_source_set_event_handler(activateSource, ^{
        vp_focus_grant_activation();
        vp_focus_set_active(YES);
    });
    dispatch_resume(activateSource);

    if (getenv("GLANCE_VSTART_ACTIVE")) {
        // Prototype parity: winit's startup activation posted the AppKit notifications before
        // the first UI frame. Post them here rather than only flipping the boolean.
        vp_focus_set_active(YES);
    }
    vp_log_event(@"focus_installed", @{
        @"active": @(gVP.active),
        @"other_front": @(gVP.other_front),
        @"policy": @(NSApp.activationPolicy),
    });
}
