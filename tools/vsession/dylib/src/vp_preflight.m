#import "vp_preflight.h"
#import "vp_hidden.h"
#import "vp_log.h"
#import "vp_manifest.h"
#import "vp_route.h"
#import "vp_route_ws.h"
#import "vp_state.h"

#import <AppKit/AppKit.h>
#import <string.h>

static void add_check(NSMutableArray *checks, NSString *name, BOOL ok, NSDictionary *detail) {
    NSMutableDictionary *entry = [NSMutableDictionary dictionary];
    entry[@"check"] = name;
    entry[@"ok"] = @(ok);
    if (detail) [entry addEntriesFromDictionary:detail];
    [checks addObject:entry];
}

static BOOL routing_sanity(NSMutableArray *checks) {
    BOOL ok = YES;
    CGFloat width = NSScreen.screens.firstObject.frame.size.width;
    vp_candidate notch;
    memset(&notch, 0, sizeof notch);
    notch.wid = 1;
    notch.frame = (vp_rect){ width / 2 - 340, 0, 680, 220 };
    notch.intended_level = 25;
    notch.mouse_mode = VP_WS_MOUSE_ACCEPT;
    notch.onscreen = 1;
    notch.pixel_alpha_hit = 1;
    vp_ws_answer other = { 99, 999, 0 };
    vp_focus_state front = { 0, 0 };
    vp_focus_state otherFront = { 1, 0 };
    vp_point topRow = { width / 2, 0 };

    vp_route_decision above = vp_route_decide(&notch, 1, topRow, 1, &other, otherFront, getpid());
    BOOL aboveOK = above.kind == VP_ROUTE_OURS && above.reason == VP_REASON_ABOVE_WS;
    add_check(checks, @"routing_higher_level_wins", aboveOK,
              @{ @"reason": @(vp_route_reason_name(above.reason)) });
    ok = ok && aboveOK;

    notch.intended_level = 0;
    vp_route_decision tie = vp_route_decide(&notch, 1, topRow, 1, &other, otherFront, getpid());
    BOOL tieOK = tie.kind == VP_ROUTE_OTHER && tie.reason == VP_REASON_EQUAL_LEVEL_BEHIND;
    add_check(checks, @"routing_same_level_behind_yields", tieOK,
              @{ @"reason": @(vp_route_reason_name(tie.reason)) });
    ok = ok && tieOK;

    vp_route_decision tieFront = vp_route_decide(&notch, 1, topRow, 1, &other, front, getpid());
    BOOL tieFrontOK = tieFront.kind == VP_ROUTE_OURS &&
                      tieFront.reason == VP_REASON_EQUAL_LEVEL_FRONT;
    add_check(checks, @"routing_same_level_front_wins", tieFrontOK,
              @{ @"reason": @(vp_route_reason_name(tieFront.reason)) });
    ok = ok && tieFrontOK;

    vp_candidate transparent = notch;
    transparent.mouse_mode = VP_WS_MOUSE_PER_PIXEL;
    transparent.pixel_alpha_hit = 0;
    vp_route_decision pixel = vp_route_decide(&transparent, 1, topRow, 1, &other, front, getpid());
    BOOL pixelOK = pixel.kind == VP_ROUTE_NONE;
    add_check(checks, @"routing_transparent_pixel_passes_through", pixelOK,
              @{ @"reason": @(vp_route_reason_name(pixel.reason)) });
    ok = ok && pixelOK;

    BOOL topRowOK = vp_route_contains(&notch, topRow) &&
                    !vp_route_contains(&notch, (vp_point){ width / 2, 220 });
    add_check(checks, @"routing_half_open_top_left", topRowOK, nil);
    ok = ok && topRowOK;
    return ok;
}

// In hidden mode WindowServer must not hand any point over one of our windows to this process;
// that is the machine-checkable definition of "nothing is visible over the wallpaper".
// ADR 0013: with parallel sibling slots, WindowServer answering with ANY pid whose layer is in
// the hidden band is a leak (a sibling at the same point must not mask our own), so the band
// check replaces the old own-pid check and records the owner pid and layer.
static BOOL hidden_not_routable(NSMutableArray *checks) {
    BOOL ok = YES;
    NSUInteger windows = 0, leaks = 0;
    pid_t firstOwnerPid = 0;
    int firstLayer = 0;
    CGFloat height = NSScreen.screens.firstObject.frame.size.height;
    for (NSWindow *window in NSApp.windows) {
        if (!window.isVisible || window.windowNumber <= 0 || window.windowNumber > UINT32_MAX) {
            continue;
        }
        windows++;
        NSRect frame = window.frame;
        double top = height - (frame.origin.y + frame.size.height);
        for (int ix = 1; ix <= 9; ix += 4) {
            for (int iy = 1; iy <= 9; iy += 4) {
                CGPoint point = CGPointMake(frame.origin.x + frame.size.width * ix / 10.0,
                                            top + frame.size.height * iy / 10.0);
                vp_ws_answer ws;
                vp_ws_answer_at(point, &ws);
                if (ws.pid == getpid() ||
                    (ws.wid != 0 && vp_route_in_hidden_band(ws.level, vp_route_hidden_base()))) {
                    if (leaks == 0) {
                        firstOwnerPid = ws.pid;
                        firstLayer = ws.level;
                    }
                    leaks++;
                    vp_log_event(@"preflight_leak", @{
                        @"window": @(window.windowNumber),
                        @"x": @(point.x),
                        @"y": @(point.y),
                        @"ws_wid": @(ws.wid),
                        @"ws_pid": @(ws.pid),
                        @"ws_layer": @(ws.level),
                    });
                }
            }
        }
    }
    BOOL present = windows > 0;
    add_check(checks, @"window_present", present, @{ @"windows": @(windows) });
    NSMutableDictionary *routableDetail = [NSMutableDictionary dictionary];
    routableDetail[@"sample_points"] = @(windows * 9);
    routableDetail[@"leaks"] = @(leaks);
    if (leaks > 0) {
        routableDetail[@"owner_pid"] = @(firstOwnerPid);
        routableDetail[@"layer"] = @(firstLayer);
    }
    add_check(checks, @"hidden_not_routable", leaks == 0 && present, routableDetail);
    ok = present && leaks == 0;
    return ok;
}

NSDictionary *vp_preflight_run(void) {
    NSMutableArray *checks = [NSMutableArray array];
    BOOL ok = YES;

    BOOL manifest = gVP.manifest_ok;
    add_check(checks, @"manifest", manifest, nil);
    ok = ok && manifest;
    BOOL hooks = gVP.hooks_ok;
    add_check(checks, @"hooks", hooks, nil);
    ok = ok && hooks;

    int base = 0, lowest = 0;
    if (gVP.hidden) {
        BOOL band = vp_hidden_band_fits(&base, &lowest);
        add_check(checks, @"hidden_band_fits", band,
                  @{ @"base": @(base), @"lowest_wallpaper": @(lowest) });
        ok = ok && band;
        BOOL baseMatches = vp_route_hidden_base() == (int)CGWindowLevelForKey(kCGMinimumWindowLevelKey);
        add_check(checks, @"hidden_base_constant", baseMatches,
                  @{ @"pure": @(vp_route_hidden_base()),
                     @"appkit": @(CGWindowLevelForKey(kCGMinimumWindowLevelKey)) });
        ok = ok && baseMatches;

        NSMutableArray *hiddenDetails = [NSMutableArray array];
        BOOL levels = vp_hidden_levels_ok(hiddenDetails);
        add_check(checks, @"windows_below_wallpaper", levels, @{ @"details": hiddenDetails });
        ok = ok && levels;

        BOOL notRoutable = hidden_not_routable(checks);
        ok = ok && notRoutable;
    } else {
        // Visible tier: real levels and real WindowServer routing. Hidden-only checks must not
        // run; the app's windows must exist and be on screen.
        NSUInteger visible = 0, onscreen = 0;
        for (NSWindow *window in NSApp.windows) {
            if (!window.isVisible || window.windowNumber <= 0 ||
                window.windowNumber > UINT32_MAX) continue;
            visible++;
            if (vp_window_is_onscreen(window)) onscreen++;
        }
        // A dormant app legitimately has its notch panel ordered out until the first hover.
        // Do not require an on-screen window at launch; scenarios assert it after hover/Settings.
        BOOL visibleOK = visible > 0;
        add_check(checks, @"visible_window_present", visibleOK,
                  @{ @"windows": @(visible), @"onscreen": @(onscreen), @"deferred_onscreen": @(onscreen == 0) });
        ok = ok && visibleOK;
    }

    BOOL sanity = routing_sanity(checks);
    ok = ok && sanity;

    NSMutableArray *failed = [NSMutableArray array];
    for (NSDictionary *entry in checks) {
        if (![entry[@"ok"] boolValue]) [failed addObject:entry];
    }
    if (!ok) {
        gVP.routing_enabled = NO;   // fail closed: no event will be routed to a window
        vp_log_event(@"preflight_fail", @{ @"failed": failed, @"checks": checks });
    } else {
        gVP.routing_enabled = YES;
        vp_log_event(@"preflight_ok", @{ @"checks": @(checks.count) });
    }
    return @{
        @"ok": @(ok),
        @"checks": checks,
        @"manifest": vp_manifest_entries(),
        @"hidden": @{ @"enabled": @(gVP.hidden), @"base": @(base),
                      @"lowest_wallpaper": @(lowest) },
        @"routing_enabled": @(gVP.routing_enabled),
    };
}
