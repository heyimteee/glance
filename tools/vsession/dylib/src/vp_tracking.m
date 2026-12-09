#import "vp_tracking.h"
#import "vp_events.h"
#import "vp_features.h"
#import "vp_log.h"
#import "vp_state.h"

#import <objc/message.h>

static NSMapTable *gInside;   // NSTrackingArea -> @YES (weak keys)
static NSMapTable *gUpdated;  // NSView -> NSValue(rect in window coordinates)

static void vp_tracking_refresh(NSView *view) {
    if (!gUpdated) gUpdated = [NSMapTable weakToStrongObjectsMapTable];
    NSRect rect = [view convertRect:view.bounds toView:nil];
    NSValue *old = [gUpdated objectForKey:view];
    if (!old || !NSEqualRects(old.rectValue, rect)) {
        [gUpdated setObject:[NSValue valueWithRect:rect] forKey:view];
        [view updateTrackingAreas];
    }
    for (NSView *child in view.subviews) vp_tracking_refresh(child);
}

static void vp_tracking_collect(NSView *view, NSMutableArray *out) {
    for (NSTrackingArea *area in view.trackingAreas) [out addObject:@[ area, view ]];
    for (NSView *child in view.subviews) vp_tracking_collect(child, out);
}

static BOOL vp_tracking_area_active(NSTrackingArea *area, NSView *view) {
    NSTrackingAreaOptions options = area.options;
    if (options & NSTrackingActiveAlways) return YES;
    if (options & NSTrackingActiveInActiveApp) return gVP.active;
    // A non-activating panel can be key while another app is active; its key-window tracking
    // areas are live then (the app is not active, the window is key).
    if (options & NSTrackingActiveInKeyWindow) return view.window.isKeyWindow;
    if (options & NSTrackingActiveWhenFirstResponder) {
        return view.window.isKeyWindow && view.window.firstResponder == view;
    }
    return NO;
}

void vp_tracking_install(void) {
    if (!gInside) gInside = [NSMapTable weakToStrongObjectsMapTable];
    vp_log_event(@"tracking_installed", @{});
}

void vp_tracking_update(NSInteger routedWindow, NSEvent *source) {
    if (!vp_feature_enabled("VTRACK")) return;
    if (!gInside) gInside = [NSMapTable weakToStrongObjectsMapTable];
    // Judge inside/outside from the source event's own location, not the driver-synced
    // cursor: the state file is written ahead of the posted event, so the synced cursor can
    // already describe the next step while an inside event is still being processed. That
    // synthesized a mouseExited ahead of its own mouseMoved, and the app then accepted the
    // late inside event as a fresh entry after the leave. REG-T60-1.
    NSPoint screenPoint = source.CGEvent ? vp_event_screen_point(source) : gVP.location;
    for (NSWindow *window in NSApp.windows) {
        if (!window.contentView) continue;
        // The routed window may be mid-order during the staged Settings build; process it even
        // if AppKit has not flipped isVisible yet.
        if (!window.isVisible && window.windowNumber != routedWindow) continue;
        NSMutableArray *areas = [NSMutableArray array];
        NSView *root = window.contentView.superview ?: window.contentView;
        if (window.windowNumber == routedWindow) vp_tracking_refresh(root);
        vp_tracking_collect(root, areas);
        NSPoint windowPoint = [window convertPointFromScreen:screenPoint];
        for (NSArray *pair in areas) {
            NSTrackingArea *area = pair[0];
            NSView *view = pair[1];
            NSRect rect = (area.options & NSTrackingInVisibleRect) ? view.visibleRect : area.rect;
            NSRect windowRect = [view convertRect:rect toView:nil];
            BOOL inside = window.windowNumber == routedWindow && NSPointInRect(windowPoint, windowRect) &&
                          vp_tracking_area_active(area, view);
            BOOL was = [gInside objectForKey:area] != nil;
            id owner = area.owner;
            if (inside != was) {
                NSEvent *event = [NSEvent
                    enterExitEventWithType:inside ? NSEventTypeMouseEntered : NSEventTypeMouseExited
                                location:windowPoint
                           modifierFlags:0
                               timestamp:source.timestamp
                            windowNumber:window.windowNumber
                                 context:nil
                             eventNumber:0
                          trackingNumber:(NSInteger)(__bridge void *)area
                                userData:area.userInfo ? (__bridge void *)area.userInfo : NULL];
                if (inside) {
                    [gInside setObject:@YES forKey:area];
                    if ([owner respondsToSelector:@selector(mouseEntered:)]) [owner mouseEntered:event];
                } else {
                    [gInside removeObjectForKey:area];
                    if ([owner respondsToSelector:@selector(mouseExited:)]) [owner mouseExited:event];
                }
                BOOL hovered = [owner respondsToSelector:@selector(isHovered)]
                                   ? ((BOOL (*)(id, SEL))objc_msgSend)(owner, @selector(isHovered))
                                   : NO;
                vp_log_event(inside ? @"track_enter" : @"track_exit", @{
                    @"owner": NSStringFromClass([owner class]) ?: @"?",
                    @"window": @(window.windowNumber),
                    @"rect": NSStringFromRect(windowRect),
                    @"hovered": @(hovered),
                });
            } else if (inside && (area.options & NSTrackingMouseMoved) &&
                       source.type == NSEventTypeMouseMoved &&
                       [owner respondsToSelector:@selector(mouseMoved:)]) {
                [owner mouseMoved:source];
            }
        }
    }
}
