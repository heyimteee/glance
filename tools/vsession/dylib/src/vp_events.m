#import "vp_events.h"
#import "vp_features.h"
#import "vp_focus.h"
#import "vp_monitors.h"
#import "vp_log.h"
#import "vp_route_ws.h"
#import "vp_sky.h"
#import "vp_hotkey.h"
#import "vp_state.h"
#import "vp_swizzle.h"
#import "vp_tags.h"
#import "vp_tracking.h"

#import <CoreGraphics/CoreGraphics.h>
#import <limits.h>
#import <stdio.h>
#import <objc/message.h>
#import <objc/runtime.h>

static IMP gOrigNext;
static IMP gOrigScrollWheel;

static void vp_scroll_wheel_imp(id self, SEL cmd, NSEvent *event) {
    NSScrollView *scroll = (NSScrollView *)self;
    NSPoint before = scroll.contentView.bounds.origin;
    vp_log_event(@"scroll_chain", @{
        @"view": NSStringFromClass([scroll class]) ?: @"?",
        @"document": scroll.documentView ? NSStringFromClass([scroll.documentView class]) : @"nil",
        @"hidden": @(scroll.isHidden),
        @"alpha": @(scroll.alphaValue),
        @"frame": NSStringFromRect(scroll.frame),
        @"before": NSStringFromPoint(before),
        @"phase": @(event.phase),
        @"momentum": @(event.momentumPhase),
        @"precise": @(event.hasPreciseScrollingDeltas),
        @"delta_y": @(event.scrollingDeltaY),
        @"delta_x": @(event.scrollingDeltaX),
    });
    ((void (*)(id, SEL, id))gOrigScrollWheel)(self, cmd, event);
    NSPoint after = scroll.contentView.bounds.origin;
    if (!NSEqualPoints(before, after)) {
        vp_log_event(@"scroll_chain_after", @{
            @"view": NSStringFromClass([scroll class]) ?: @"?",
            @"after": NSStringFromPoint(after),
            @"delta_y": @(after.y - before.y),
        });
    }
}
static IMP gOrigPrivateNext;
static IMP gOrigMouseLocation;
static char gDriverStatePath[PATH_MAX];

// The driver writes its authoritative virtual cursor before posting an event. AppKit may
// coalesce mouseMoved notifications, so the last dequeued event is not a reliable cursor
// position; NSEvent.mouseLocation/pressedMouseButtons must read this snapshot instead.
static BOOL vp_sync_driver_state(void) {
    if (!gDriverStatePath[0]) return NO;
    FILE *file = fopen(gDriverStatePath, "r");
    if (!file) return NO;
    double x = 0, y = 0;
    unsigned long long buttons = 0;
    int fields = fscanf(file, "%lf %lf %llu", &x, &y, &buttons);
    fclose(file);
    if (fields != 3) return NO;
    gVP.location = NSMakePoint(x, y);
    gVP.buttons = (NSUInteger)buttons;
    return YES;
}
static IMP gOrigPressedButtons;

static BOOL vp_is_mouse(NSEventType type) {
    switch (type) {
        case NSEventTypeMouseMoved:
        case NSEventTypeLeftMouseDown:
        case NSEventTypeLeftMouseUp:
        case NSEventTypeLeftMouseDragged:
        case NSEventTypeRightMouseDown:
        case NSEventTypeRightMouseUp:
        case NSEventTypeRightMouseDragged:
        case NSEventTypeMouseEntered:
        case NSEventTypeMouseExited:
        case NSEventTypeScrollWheel:
            return YES;
        default:
            return NO;
    }
}

BOOL vp_inject_inproc(void) {
    static int cached = -1;
    if (cached < 0) {
        const char *value = getenv("GLANCE_VINJECT");
        cached = (value && strcmp(value, "inproc") == 0) ? 1 : 0;
    }
    return cached == 1;
}

static NSMutableDictionary<NSNumber *, NSNumber *> *gInjectedTags;
// inject-cg runs on the command FIFO's reader thread (a modal menu tracking loop can hold the main
// thread for as long as it waits for these very events); the dequeue hook reads on main.
static NSLock *gInjectedLock;

static NSLock *vp_injected_lock(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{ gInjectedLock = [NSLock new]; });
    return gInjectedLock;
}

BOOL vp_inject_event(CGEventRef event, int64_t tag) {
    static uint64_t last = 0;
    uint64_t stamp = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    if (stamp <= last) stamp = last + 1000;   // strictly increasing, 1 us apart at least
    last = stamp;
    CGEventRef copy = CGEventCreateCopy(event);
    if (!copy) return NO;
    CGEventSetTimestamp(copy, stamp);
    NSEvent *ns = [NSEvent eventWithCGEvent:copy];
    CFRelease(copy);
    if (!ns) {
        vp_log_event(@"inject_failed", @{ @"reason": @"eventWithCGEvent" });
        return NO;
    }
    [vp_injected_lock() lock];
    if (!gInjectedTags) gInjectedTags = [NSMutableDictionary dictionary];
    if (gInjectedTags.count > 4096) [gInjectedTags removeAllObjects];   // never grows unbounded
    gInjectedTags[@(ns.timestamp)] = @(tag);
    [vp_injected_lock() unlock];
    // Documented as safe from secondary threads.
    [NSApp postEvent:ns atStart:NO];
    return YES;
}

void vp_post_self(CGEventRef event) {
    if (vp_inject_inproc() &&
        vp_inject_event(event, CGEventGetIntegerValueField(event, kCGEventSourceUserData))) {
        return;
    }
    CGEventPostToPid(getpid(), event);
}

static int64_t vp_event_tag(NSEvent *event) {
    // An event this process injected itself carries its tag in the side table: AppKit's
    // CGEvent -> NSEvent -> queue round trip does not preserve kCGEventSourceUserData.
    // Entries are not removed on lookup: the same event can pass both dequeue hooks (the public
    // call runs through the private twin), and both passes must see the same tag. Timestamps are
    // unique per injected event; the table is cleared when it exceeds its bound.
    [vp_injected_lock() lock];
    NSNumber *injected = gInjectedTags.count ? gInjectedTags[@(event.timestamp)] : nil;
    [vp_injected_lock() unlock];
    if (injected) return injected.longLongValue;
    CGEventRef cg = event.CGEvent;
    return cg ? CGEventGetIntegerValueField(cg, kCGEventSourceUserData) : 0;
}

static NSPoint vp_event_screen_point(NSEvent *event) {
    CGEventRef cg = event.CGEvent;
    CGPoint p = cg ? CGEventGetLocation(cg) : CGPointZero;
    CGFloat height = NSScreen.screens.firstObject.frame.size.height;
    return NSMakePoint(p.x, height - p.y);
}

static void vp_update_cursor(NSEvent *event) {
    NSPoint point = vp_event_screen_point(event);
    if (point.x > -9000) gVP.location = point;
    switch (event.type) {
        case NSEventTypeLeftMouseDown: gVP.buttons |= 1UL; break;
        case NSEventTypeLeftMouseUp: gVP.buttons &= ~1UL; break;
        case NSEventTypeRightMouseDown: gVP.buttons |= 2UL; break;
        case NSEventTypeRightMouseUp: gVP.buttons &= ~2UL; break;
        default: break;
    }
}

static void vp_set_window_fields(CGEventRef cg, NSWindow *window, CGPoint topLeftPoint) {
    CGEventSetIntegerValueField(cg, kCGMouseEventWindowUnderMousePointer,
                                (int64_t)window.windowNumber);
    CGEventSetIntegerValueField(cg, kCGMouseEventWindowUnderMousePointerThatCanHandleThisEvent,
                                (int64_t)window.windowNumber);
    if (gCGSetWindowLocation) {
        CGFloat height = NSScreen.screens.firstObject.frame.size.height;
        NSRect frame = window.frame;
        CGPoint local = CGPointMake(topLeftPoint.x - frame.origin.x,
                                    topLeftPoint.y - (height - (frame.origin.y + frame.size.height)));
        gCGSetWindowLocation(cg, local);
    }
}

// Re-post a mouse event as a window-addressed event to ourselves, so AppKit builds the real
// NSEvent (currentEvent, local monitors and views all see the same event).
static void vp_repost_mouse(NSEventType type, CGPoint topLeftPoint, NSWindow *window,
                            NSEvent *source) {
    NSPoint local = [window convertPointFromScreen:gVP.location];
    NSEvent *ns = [NSEvent mouseEventWithType:type
                                    location:local
                               modifierFlags:source.modifierFlags
                                   timestamp:source.timestamp
                                windowNumber:window.windowNumber
                                     context:nil
                                 eventNumber:0
                                  clickCount:(type == NSEventTypeMouseMoved ||
                                              type == NSEventTypeLeftMouseDragged ||
                                              type == NSEventTypeRightMouseDragged)
                                                 ? 0
                                                 : source.clickCount
                                    pressure:(type == NSEventTypeLeftMouseDown ||
                                              type == NSEventTypeRightMouseDown)
                                                 ? 1
                                                 : 0];
    CGEventRef out = ns ? CGEventCreateCopy(ns.CGEvent) : NULL;
    if (!out) return;
    CGEventSetLocation(out, topLeftPoint);
    vp_set_window_fields(out, window, topLeftPoint);
    CGEventSetIntegerValueField(out, kCGEventSourceUserData, VP_TAG_LOCAL);
    vp_post_self(out);
    CFRelease(out);
}

static void vp_repost_scroll(NSEvent *event, CGPoint topLeftPoint, NSWindow *window) {
    CGEventRef source = event.CGEvent;
    if (!source) return;
    CGEventRef out = CGEventCreateCopy(source);
    if (!out) return;
    vp_set_window_fields(out, window, topLeftPoint);
    CGEventSetIntegerValueField(out, kCGEventSourceUserData, VP_TAG_LOCAL);
    // AppKit's window dispatch is the real hit test (including any overlay placeholder). Sending
    // through the app's queue loses the scroll's window number; deliver the same NSEvent to the
    // routed window instead, then consume the raw event.
    NSEvent *local = [NSEvent eventWithCGEvent:out];
    if (local) {
        [window sendEvent:local];
    } else {
        vp_post_self(out);
    }
    CFRelease(out);
}

static NSEvent *vp_filter(IMP original, id self, SEL cmd, NSEventMask mask, NSDate *until,
                          NSRunLoopMode mode, BOOL dequeue) {
    for (;;) {
        NSEvent *event = ((NSEvent * (*)(id, SEL, NSEventMask, NSDate *, NSRunLoopMode, BOOL))original)(
            self, cmd, mask, until, mode, dequeue);
        if (!event || !dequeue) return event;
        NSEventType type = event.type;
        if (type == NSEventTypeKeyDown || type == NSEventTypeKeyUp ||
            type == NSEventTypeFlagsChanged) {
            int64_t tag = vp_event_tag(event);
            if (tag != VP_TAG_LOCAL) {
                gVP.dropped++;
                vp_log_event(@"drop_real_key", @{ @"type": @(type), @"tag": @(tag) });
                continue;
            }
            if (vp_hotkey_handle_key(event)) {
                vp_log_event(@"hotkey_consumed", @{
                    @"type": @(type),
                    @"keycode": @(event.keyCode),
                });
                continue;
            }
            vp_log_event(@"key_received", @{
                @"type": @(type),
                @"keycode": @(event.keyCode),
                @"key_window": @(NSApp.keyWindow.windowNumber),
            });
            return event;
        }
        if (!vp_is_mouse(type)) return event;

        int64_t tag = vp_event_tag(event);
        if (tag != VP_TAG_LOCAL && tag != VP_TAG_GLOBAL && tag != VP_TAG_RAW) {
            gVP.dropped++;   // the user's real cursor/keyboard can never disturb a run
            continue;
        }
        NSPoint appKit = vp_event_screen_point(event);
        CGFloat height = NSScreen.screens.firstObject.frame.size.height;
        CGPoint topLeft = CGPointMake(appKit.x, height - appKit.y);
        if (!vp_sync_driver_state()) {
            gVP.location = appKit;
            vp_update_cursor(event);
        }
        appKit = gVP.location;
        topLeft = CGPointMake(appKit.x, height - appKit.y);

        if (type == NSEventTypeLeftMouseDown || type == NSEventTypeRightMouseDown) {
            vp_log_event(@"button_down", @{ @"x": @(gVP.location.x), @"y": @(gVP.location.y),
                                            @"tag": @(tag), @"type": @(type) });
        }

        if (tag == VP_TAG_RAW && !vp_feature_enabled("VROUTE")) {
            tag = VP_TAG_GLOBAL;
        }
        if (tag == VP_TAG_RAW) {
            NSString *why = nil;
            NSWindow *target = vp_route_at(gVP.location, &why);
            if (!target && type == NSEventTypeScrollWheel && gVP.hidden && NSApp.keyWindow) {
                // Hidden windows sit below user windows. Clicks reach the virtual key window via
                // AppKit even when the WS answer is a user overlay; scroll has no such fallback,
                // so route it to the key window explicitly (never to the user window).
                target = NSApp.keyWindow;
                why = @"hidden_key_window";
            }
            if (target) {
                if (type == NSEventTypeScrollWheel) {
                    vp_repost_scroll(event, topLeft, target);
                } else {
                    vp_repost_mouse(type, topLeft, target, event);
                }
                vp_log_event(@"raw_to_local", @{
                    @"type": @(type),
                    @"window": @(target.windowNumber),
                    @"why": why ?: @"",
                });
                continue;
            }
            vp_log_event(@"raw_to_global", @{
                @"type": @(type),
                @"x": @(topLeft.x),
                @"y": @(topLeft.y),
                @"why": why ?: @"",
            });
            tag = VP_TAG_GLOBAL;
        }

        if (tag == VP_TAG_LOCAL) {
            gVP.local++;
            // Tracking enter/exit is cursor-motion driven; updating it on a button event can
            // re-enter the app's hover state before -sendEvent: dispatches the same click.
            if (vp_feature_enabled("VTRACK") &&
                (type == NSEventTypeMouseMoved || type == NSEventTypeLeftMouseDragged ||
                 type == NSEventTypeRightMouseDragged)) {
                vp_tracking_update(event.windowNumber, event);
            }
            return event;
        }

        gVP.global_fed++;
        vp_monitors_feed(event);
        if (vp_feature_enabled("VTRACK") &&
            (type == NSEventTypeMouseMoved || type == NSEventTypeLeftMouseDragged ||
             type == NSEventTypeRightMouseDragged)) {
            vp_tracking_update(-1, event);
        }
        vp_log_event(@"global_fed", @{
            @"type": @(type),
            @"x": @(gVP.location.x),
            @"y": @(gVP.location.y),
        });
    }
}

static NSEvent *vp_next(id self, SEL cmd, NSEventMask mask, NSDate *until, NSRunLoopMode mode,
                        BOOL dequeue) {
    return vp_filter(gOrigNext, self, cmd, mask, until, mode, dequeue);
}

static NSEvent *vp_private_next(id self, SEL cmd, NSEventMask mask, NSDate *until,
                                NSRunLoopMode mode, BOOL dequeue) {
    return vp_filter(gOrigPrivateNext, self, cmd, mask, until, mode, dequeue);
}

static NSPoint vp_mouse_location(id self, SEL cmd) {
    vp_sync_driver_state();
    return gVP.location;
}
static NSUInteger vp_pressed_buttons(id self, SEL cmd) {
    vp_sync_driver_state();
    return gVP.buttons;
}

NSPoint vp_virtual_location(void) {
    vp_sync_driver_state();
    return gVP.location;
}
NSUInteger vp_virtual_buttons(void) {
    vp_sync_driver_state();
    return gVP.buttons;
}

BOOL vp_events_install(void) {
    gVP.location = NSMakePoint(-10000, -10000);   // parked far from every window
    gVP.buttons = 0;
    const char *state = getenv("GLANCE_VPOINTER_STATE");
    if (state) snprintf(gDriverStatePath, sizeof gDriverStatePath, "%s", state);
    gVP.pixel_rule = getenv("GLANCE_VNOPIXEL") == NULL;
    vp_swizzle_instance([NSApplication class],
                        @selector(nextEventMatchingMask:untilDate:inMode:dequeue:), (IMP)vp_next,
                        &gOrigNext, "@44@0:8Q16@24@32B40", @"nextEvent");
    // Some tracking loops (menus) dequeue through the private twin, bypassing the public method.
    vp_swizzle_instance([NSApplication class],
                        sel_registerName("_nextEventMatchingEventMask:untilDate:inMode:dequeue:"),
                        (IMP)vp_private_next, &gOrigPrivateNext, "@44@0:8Q16@24@32B40",
                        @"privateNextEvent");
    vp_swizzle_class([NSEvent class], @selector(mouseLocation), (IMP)vp_mouse_location,
                     &gOrigMouseLocation, "{CGPoint=dd}16@0:8", @"mouseLocation");
    vp_swizzle_class([NSEvent class], @selector(pressedMouseButtons), (IMP)vp_pressed_buttons,
                     &gOrigPressedButtons, "Q16@0:8", @"pressedMouseButtons");
    vp_swizzle_instance([NSScrollView class], @selector(scrollWheel:),
                        (IMP)vp_scroll_wheel_imp, &gOrigScrollWheel, "v24@0:8@16",
                        @"scrollWheel");
    vp_log_event(@"events_installed", @{ @"private_twin": @(gOrigPrivateNext != NULL),
                                         @"scroll_probe": @(gOrigScrollWheel != NULL) });
    return gOrigNext && gOrigPrivateNext && gOrigMouseLocation && gOrigPressedButtons;
}
