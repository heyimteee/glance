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
    // WindowServer tags are an input mode, not a stable switch: 0x200 ignore / 0x400 accept when
    // present. The adapter falls back to AppKit's ignoresMouseEvents and rendered alpha because
    // the bits change with hover/animation on some windows (PRIVATE_APIS.md tag note).
    if (gSky.get_tags && gSky.main_cid) {
        uint64_t tags[2] = { 0, 0 };
        gSky.get_tags(gSky.main_cid(), (uint32_t)window.windowNumber, tags, 64);
        if (tags[0] & 0x200) return VP_WS_MOUSE_IGNORE;
        if (tags[0] & 0x400) return VP_WS_MOUSE_ACCEPT;
        return VP_WS_MOUSE_PER_PIXEL;
    }
    if (window.ignoresMouseEvents) return VP_WS_MOUSE_IGNORE;
    if (window.isOpaque) return VP_WS_MOUSE_ACCEPT;
    return VP_WS_MOUSE_PER_PIXEL;
}

static int vp_view_cache_alpha(NSWindow *window, CGPoint topLeftPoint) {
    NSView *view = window.contentView;
    if (!view) return -1;
    CGFloat height = NSScreen.screens.firstObject.frame.size.height;
    NSPoint screen = NSMakePoint(topLeftPoint.x, height - topLeftPoint.y);
    NSPoint local = [view convertPoint:screen fromView:nil];
    if (!NSPointInRect(local, view.bounds)) return -1;
    NSBitmapImageRep *rep = [view bitmapImageRepForCachingDisplayInRect:view.bounds];
    if (!rep) return -1;
    [view cacheDisplayInRect:view.bounds toBitmapImageRep:rep];
    CGFloat sx = rep.pixelsWide / MAX(view.bounds.size.width, 1.0);
    CGFloat sy = rep.pixelsHigh / MAX(view.bounds.size.height, 1.0);
    CGFloat localY = view.isFlipped ? local.y : view.bounds.size.height - local.y;
    NSInteger px = (NSInteger)floor(local.x * sx);
    NSInteger py = (NSInteger)floor(localY * sy);
    if (px < 0 || py < 0 || px >= rep.pixelsWide || py >= rep.pixelsHigh) return -1;
    NSColor *color = [rep colorAtX:px y:py];
    if (!color) return -1;
    NSColor *rgb = [color colorUsingColorSpace:[NSColorSpace deviceRGBColorSpace]];
    if (!rgb) return -1;
    return vp_pixel_route_decision(1, (unsigned char)(rgb.alphaComponent * 255.0));
}

int vp_pixel_takes_mouse(NSWindow *window, CGPoint topLeftPoint) {
    if (window.isOpaque) return 1;
    CGImageRef image = CGWindowListCreateImage(
        CGRectMake(floor(topLeftPoint.x), floor(topLeftPoint.y), 1, 1),
        kCGWindowListOptionIncludingWindow, (CGWindowID)window.windowNumber,
        kCGWindowImageBoundsIgnoreFraming);
    if (!image) {
        // Hidden windows below the wallpaper are absent from the WindowServer image API. The
        // app's own view cache still has the pixels (the Settings capture proved it); if even
        // that is unavailable, the route must fail, not assume the pixel is opaque.
        int cached = vp_view_cache_alpha(window, topLeftPoint);
        vp_log_event(@"pixel_route_source", @{ @"source": @"view_cache", @"decision": @(cached) });
        return cached;
    }
    uint8_t pixel[4] = { 0 };
    CGColorSpaceRef space = CGColorSpaceCreateDeviceRGB();
    CGContextRef context = CGBitmapContextCreate(pixel, 1, 1, 8, 4, space,
                                                  (CGBitmapInfo)kCGImageAlphaPremultipliedLast);
    if (!context) {
        CGColorSpaceRelease(space);
        CGImageRelease(image);
        vp_log_event(@"pixel_route_unavailable", @{ @"reason": @"context" });
        return -1;
    }
    CGContextDrawImage(context, CGRectMake(0, 0, 1, 1), image);
    CGContextRelease(context);
    CGColorSpaceRelease(space);
    CGImageRelease(image);
    return vp_pixel_route_decision(1, pixel[3]);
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
        // app (measured with a hidden probe). Hidden mode keeps opaque normal windows (Settings)
        // even when the list omits them, but still requires the on-screen list for non-opaque
        // helper windows (WinitWindow): routing those without WS visibility changes Rune's
        // tracking/regions. Visible mode keeps the strict on-screen filter.
        BOOL onScreen = [onscreen containsObject:@(w.windowNumber)];
        if (!gVP.hidden && !onScreen) continue;
        if (gVP.hidden && !onScreen && !w.isOpaque) continue;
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
    if (ws.wid != 0 && ws.level == INT_MIN) {
        if (reason) *reason = @"unknown_ws_level";
        vp_log_event(@"route_unknown_ws_level", @{ @"x": @(point.x), @"y": @(point.y),
                                                    @"wid": @(ws.wid), @"pid": @(ws.pid) });
        return nil;
    }
    vp_candidate *candidates = NULL;
    uint32_t *wids = NULL;
    BOOL pixelUnavailable = NO;
    size_t count = vp_collect_candidates(&candidates, &wids);
    for (size_t i = 0; i < count; i++) {
        // Pixel alpha only matters for a candidate that contains the point; measuring every
        // per-pixel window would turn an unrelated below-wallpaper window with no capture into
        // a false route failure.
        if (candidates[i].mouse_mode == VP_WS_MOUSE_PER_PIXEL && gVP.pixel_rule &&
            vp_route_contains(&candidates[i], (vp_point){ point.x, point.y })) {
            NSWindow *window = [NSApp windowWithWindowNumber:wids[i]];
            int decision = window ? vp_pixel_takes_mouse(window, point) : -1;
            if (decision < 0) {
                pixelUnavailable = YES;
                candidates[i].pixel_alpha_hit = 0;
                vp_log_event(@"pixel_route_unavailable", @{ @"window": @(wids[i]) });
            } else {
                candidates[i].pixel_alpha_hit = decision ? 1 : 0;
            }
        }
    }
    // The same validated otherFront model covers hidden, visible and real tiers.
    vp_focus_state focus = { gVP.other_front, gVP.hidden };
    vp_route_decision decision =
        vp_route_decide(candidates, count, (vp_point){ point.x, point.y }, gVP.pixel_rule, &ws,
                        focus, getpid());
    if (pixelUnavailable && decision.kind != VP_ROUTE_OURS) {
        // A lower per-pixel candidate with no capture must not veto a valid higher-level route.
        if (reason) *reason = @"pixel_unavailable";
        return nil;
    }
    NSWindow *target = nil;
    if (decision.kind == VP_ROUTE_OURS && decision.candidate_index >= 0) {
        target = [NSApp windowWithWindowNumber:wids[decision.candidate_index]];
    }
    if (reason) {
        *reason = [NSString stringWithFormat:@"%s ws=%u(%d lv=%d) best=%d/%zu",
                                             vp_route_reason_name(decision.reason), ws.wid, ws.pid,
                                             ws.level, decision.candidate_index, count];
    }
    NSMutableArray *detail = nil;
    if (getenv("GLANCE_VROUTE_DEBUG")) {
    detail = [NSMutableArray array];
    for (size_t i = 0; i < count; i++) {
        [detail addObject:@{
            @"wid": @(candidates[i].wid),
            @"x": @(candidates[i].frame.x),
            @"y": @(candidates[i].frame.y),
            @"w": @(candidates[i].frame.width),
            @"h": @(candidates[i].frame.height),
            @"level": @(candidates[i].intended_level),
            @"mode": @(candidates[i].mouse_mode),
            @"contains": @(vp_route_contains(&candidates[i], (vp_point){point.x, point.y})),
            @"onscreen": @(candidates[i].onscreen),
            @"pixel": @(candidates[i].pixel_alpha_hit),
            @"tags": @(({
                uint64_t t[2] = {0, 0};
                if (gSky.get_tags) gSky.get_tags(gSky.main_cid(), candidates[i].wid, t, 64);
                t[0];
            })),
        }];
    }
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
        @"candidate_detail": detail ?: @[],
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
