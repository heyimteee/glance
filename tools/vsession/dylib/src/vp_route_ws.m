#import "vp_route_ws.h"
#import "vp_events.h"
#import "vp_hidden.h"
#import "vp_log.h"
#import "vp_sky.h"
#import "vp_state.h"

#import <CoreGraphics/CoreGraphics.h>
#import <objc/runtime.h>
#import <stdlib.h>

static CGFloat vp_screen_height(void) {
    NSScreen *screen = NSScreen.screens.firstObject;
    return screen ? screen.frame.size.height : 0;
}

void vp_ws_answer_at(CGPoint p, vp_ws_answer *answer) {
    answer->wid = 0;
    answer->pid = 0;
    answer->level = INT_MIN;
    if (!gSky.find_window || !gSky.conn_pid || !gSky.main_cid) return;
    CGPoint sp = p;
    CGPoint wp = CGPointZero;
    uint32_t wid = 0;
    int32_t owner = 0;
    pid_t pid = 0;
    gSky.find_window(gSky.main_cid(), 0, 1, 0, &sp, &wp, &wid, &owner);
    if (wid) gSky.conn_pid(owner, &pid);
    answer->wid = wid;
    answer->pid = pid;
    if (wid) {
        NSArray *info = (__bridge_transfer NSArray *)CGWindowListCopyWindowInfo(
            kCGWindowListOptionIncludingWindow, (CGWindowID)wid);
        if (info.count) answer->level = [info[0][(id)kCGWindowLayer] intValue];
    }
}

int vp_ws_window_level(uint32_t wid) {
    if (!wid) return INT_MIN;
    NSArray *info = (__bridge_transfer NSArray *)CGWindowListCopyWindowInfo(
        kCGWindowListOptionIncludingWindow, (CGWindowID)wid);
    if (!info.count) return INT_MIN;
    return [info[0][(id)kCGWindowLayer] intValue];
}

int vp_lowest_wallpaper_layer(void) {
    CGFloat height = vp_screen_height();
    CGFloat width = NSScreen.screens.firstObject.frame.size.width;
    NSInteger desktop = CGWindowLevelForKey(kCGDesktopWindowLevelKey);
    int lowest = INT_MIN;
    NSArray *list = (__bridge_transfer NSArray *)CGWindowListCopyWindowInfo(
        kCGWindowListOptionOnScreenOnly, kCGNullWindowID);
    for (NSDictionary *d in list) {
        int layer = [d[(id)kCGWindowLayer] intValue];
        if (layer >= desktop) continue;
        NSDictionary *bounds = d[(id)kCGWindowBounds];
        CGFloat w = [bounds[@"Width"] doubleValue];
        CGFloat h = [bounds[@"Height"] doubleValue];
        if (w + 0.5 < width || h + 0.5 < height) continue;   // full-screen wallpaper/backdrop only
        if (lowest == INT_MIN || layer < lowest) lowest = layer;
    }
    return lowest;
}

vp_mouse_mode vp_window_mouse_mode(NSWindow *window) {
    // Raw SLSGetWindowTags bits proved ambiguous on macOS 27 (0x200 appears on windows that
    // accept the mouse; 0x400 comes and goes with hover state), so they are diagnostic only.
    // An opaque window's AppKit ignore switch is authoritative. A non-opaque window (the notch
    // and its wings) uses the rendered pixel: the app toggles ignoresMouseEvents for WindowServer
    // pass-through regions, but an in-process routed event must still reach a drawn pixel.
    if (window.ignoresMouseEvents) return VP_WS_MOUSE_IGNORE;
    if (window.isOpaque) return VP_WS_MOUSE_ACCEPT;
    return VP_WS_MOUSE_PER_PIXEL;
}

BOOL vp_pixel_takes_mouse(NSWindow *window, CGPoint topLeftPoint) {
    if (window.isOpaque) return YES;
    CGImageRef image = CGWindowListCreateImage(
        CGRectMake(floor(topLeftPoint.x), floor(topLeftPoint.y), 1, 1),
        kCGWindowListOptionIncludingWindow, (CGWindowID)window.windowNumber,
        kCGWindowImageBoundsIgnoreFraming);
    if (!image) return YES;
    uint8_t pixel[4] = { 0 };
    CGContextRef context = CGBitmapContextCreate(pixel, 1, 1, 8, 4, CGColorSpaceCreateDeviceRGB(),
                                                  (CGBitmapInfo)kCGImageAlphaPremultipliedLast);
    if (!context) {
        CGImageRelease(image);
        return YES;
    }
    CGContextDrawImage(context, CGRectMake(0, 0, 1, 1), image);
    CGContextRelease(context);
    CGImageRelease(image);
    return pixel[3] != 0;
}

BOOL vp_window_is_onscreen(NSWindow *window) {
    if (window.windowNumber <= 0 || window.windowNumber > UINT32_MAX) return NO;
    NSArray *info = (__bridge_transfer NSArray *)CGWindowListCopyWindowInfo(
        kCGWindowListOptionIncludingWindow, (CGWindowID)window.windowNumber);
    return info.count && [info[0][(id)kCGWindowIsOnscreen] boolValue];
}

static NSSet *vp_onscreen_our_windows(void) {
    NSMutableSet *set = [NSMutableSet set];
    NSArray *list = (__bridge_transfer NSArray *)CGWindowListCopyWindowInfo(
        kCGWindowListOptionOnScreenOnly, kCGNullWindowID);
    pid_t pid = getpid();
    for (NSDictionary *d in list) {
        if ([d[(id)kCGWindowOwnerPID] intValue] == pid) {
            [set addObject:d[(id)kCGWindowNumber]];
        }
    }
    return set;
}

// Candidates in NSApp.orderedWindows order (front-to-back among our own windows) followed by any
// remaining NSApp.windows entries. The pure model uses order only for equal levels.
static size_t vp_collect_candidates(vp_candidate **outCandidates, uint32_t **outWids) {
    NSSet *onscreen = vp_onscreen_our_windows();
    NSMutableArray *ordered = [NSMutableArray array];
    NSMutableSet *seen = [NSMutableSet set];
    for (NSWindow *w in NSApp.orderedWindows) {
        if (w.windowNumber <= 0 || w.windowNumber > UINT32_MAX) continue;
        if ([seen containsObject:@(w.windowNumber)]) continue;
        [seen addObject:@(w.windowNumber)];
        [ordered addObject:w];
    }
    for (NSWindow *w in NSApp.windows) {
        if (w.windowNumber <= 0 || w.windowNumber > UINT32_MAX) continue;
        if ([seen containsObject:@(w.windowNumber)]) continue;
        [seen addObject:@(w.windowNumber)];
        [ordered addObject:w];
    }
    CGFloat height = vp_screen_height();
    size_t capacity = ordered.count;
    vp_candidate *candidates = capacity ? calloc(capacity, sizeof(vp_candidate)) : NULL;
    uint32_t *wids = capacity ? calloc(capacity, sizeof(uint32_t)) : NULL;
    size_t count = 0;
    for (NSWindow *w in ordered) {
        if (!w.isVisible) continue;
        // WindowServer's on-screen list does not include a below-wallpaper window of a background
        // app (measured with a hidden probe: every level below the wallpaper is absent). In hidden
        // mode all of our visible windows are candidates; preflight separately proves that
        // WindowServer itself never routes a point to them. Visible mode keeps the on-screen filter.
        if (!gVP.hidden && ![onscreen containsObject:@(w.windowNumber)]) continue;
        NSRect frame = w.frame;
        vp_candidate *c = &candidates[count];
        c->wid = (uint32_t)w.windowNumber;
        c->frame.x = frame.origin.x;
        c->frame.y = height - (frame.origin.y + frame.size.height);
        c->frame.width = frame.size.width;
        c->frame.height = frame.size.height;
        c->intended_level = (int)vp_intended_level(w);
        c->mouse_mode = vp_window_mouse_mode(w);
        c->resizable = (w.styleMask & NSWindowStyleMaskResizable) != 0;
        c->onscreen = 1;
        c->pixel_alpha_hit = 1;
        wids[count] = (uint32_t)w.windowNumber;
        count++;
    }
    *outCandidates = candidates;
    *outWids = wids;
    return count;
}

NSWindow *vp_route_at(NSPoint appKitPoint, NSString **reason) {
    if (!gVP.routing_enabled) {
        if (reason) *reason = @"routing_disabled";
        return nil;
    }
    CGFloat height = vp_screen_height();
    CGPoint point = CGPointMake(appKitPoint.x, height - appKitPoint.y);
    vp_ws_answer ws;
    vp_ws_answer_at(point, &ws);
    vp_candidate *candidates = NULL;
    uint32_t *wids = NULL;
    size_t count = vp_collect_candidates(&candidates, &wids);
    for (size_t i = 0; i < count; i++) {
        if (candidates[i].mouse_mode == VP_WS_MOUSE_PER_PIXEL && gVP.pixel_rule) {
            NSWindow *window = [NSApp windowWithWindowNumber:wids[i]];
            candidates[i].pixel_alpha_hit =
                window && vp_pixel_takes_mouse(window, point) ? 1 : 0;
        }
    }
    vp_focus_state focus = { gVP.other_front };
    vp_route_decision decision =
        vp_route_decide(candidates, count, (vp_point){ point.x, point.y }, gVP.pixel_rule, &ws,
                        focus, getpid());
    NSWindow *target = nil;
    if (decision.kind == VP_ROUTE_OURS && decision.candidate_index >= 0) {
        target = [NSApp windowWithWindowNumber:wids[decision.candidate_index]];
    }
    if (reason) {
        *reason = [NSString stringWithFormat:@"%s ws=%u(%d lv=%d) best=%d/%zu",
                                             vp_route_reason_name(decision.reason), ws.wid, ws.pid,
                                             ws.level, decision.candidate_index, count];
    }
    vp_log_event(@"route", @{
        @"x": @(point.x),
        @"y": @(point.y),
        @"decision": decision.kind == VP_ROUTE_OURS ? @"ours"
                     : decision.kind == VP_ROUTE_OTHER ? @"other" : @"none",
        @"reason": @(vp_route_reason_name(decision.reason)),
        @"target": target ? @(target.windowNumber) : @0,
        @"ws_wid": @(ws.wid),
        @"ws_pid": @(ws.pid),
        @"ws_level": @(ws.level),
        @"other_front": @(gVP.other_front),
        @"candidates": @(count),
    });
    if (getenv("GLANCE_VORACLE")) {
        BOOL wsOurs = ws.pid == getpid();
        BOOL modelOurs = target != nil;
        BOOL match = wsOurs == modelOurs &&
                     (!wsOurs || (uint32_t)target.windowNumber == ws.wid);
        if (match) {
            gVP.oracle_ok++;
        } else {
            gVP.oracle_bad++;
            vp_log_event(@"oracle_mismatch", @{
                @"x": @(point.x),
                @"y": @(point.y),
                @"model": target ? @(target.windowNumber) : @0,
                @"ws_wid": @(ws.wid),
                @"ws_pid": @(ws.pid),
                @"reason": reason ? *reason : @"",
            });
        }
    }
    free(candidates);
    free(wids);
    return target;
}
