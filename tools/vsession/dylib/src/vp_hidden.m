#import "vp_hidden.h"
#import "vp_features.h"
#import "vp_log.h"
#import "vp_route.h"
#import "vp_route_ws.h"
#import "vp_sky.h"
#import "vp_state.h"
#import "vp_swizzle.h"

#import <objc/runtime.h>

static NSMapTable *gIntendedLevels;   // NSWindow (weak) -> NSNumber: intended AppKit level
static ptrdiff_t gLevelOffset = -1;
static BOOL gBandExhaustedLogged;
static BOOL gEnforceDirty = YES;
static CFAbsoluteTime gLastEnforce;
static void vp_enforce_hidden(void);

// Hidden-mode fidelity override: hidden windows sit below the wallpaper, so AppKit reports them
// occluded and Rune's draw gate stops mid-spring. Reporting the panel visible lets the hidden
// session follow the same draw path as a visible one without showing it to the user.
static IMP gOrigOcclusionState;
static NSUInteger vp_occlusion_state_imp(id self, SEL cmd) {
    if (vp_feature_enabled("VOCCLUSION")) return NSWindowOcclusionStateVisible;
    return ((NSUInteger (*)(id, SEL))gOrigOcclusionState)(self, cmd);
}

static BOOL vp_in_hidden_band(NSInteger level) {
    return vp_route_in_hidden_band((int)level, vp_route_hidden_base());
}

int vp_intended_level(NSWindow *window) {
    NSInteger level = window.level;
    if (!vp_in_hidden_band(level)) return (int)level;
    NSNumber *recorded = [gIntendedLevels objectForKey:window];
    return recorded ? recorded.intValue : (int)level;
}

static NSArray *vp_sorted_levels(void) {
    NSMutableOrderedSet *levels = [NSMutableOrderedSet orderedSet];
    for (NSWindow *window in NSApp.windows) {
        if (window.windowNumber > 0 && window.windowNumber <= UINT32_MAX) {
            [levels addObject:@(vp_intended_level(window))];
        }
    }
    return [levels.array sortedArrayUsingSelector:@selector(compare:)];
}

static int vp_system_cap(void) {
    return (int)CGWindowLevelForKey(kCGStatusWindowLevelKey) - 1;
}

static int vp_highest_user_layer(void) {
    int highest = 0;
    NSArray *list = (__bridge_transfer NSArray *)CGWindowListCopyWindowInfo(
        kCGWindowListOptionOnScreenOnly, kCGNullWindowID);
    for (NSDictionary *d in list) {
        pid_t pid = [d[(id)kCGWindowOwnerPID] intValue];
        if (pid == getpid()) continue;
        NSString *owner = d[(id)kCGWindowOwnerName];
        if ([owner isEqualToString:@"Window Server"] || [owner isEqualToString:@"Dock"] ||
            [owner isEqualToString:@"SystemUIServer"] || [owner isEqualToString:@"ControlCenter"] ||
            [owner isEqualToString:@"Notification Center"]) {
            continue;
        }
        int layer = [d[(id)kCGWindowLayer] intValue];
        // System UI starts at the Dock layer (Notification Centre/Siri sit at 23). Ordinary
        // app windows (normal, floating, full-screen) are below it and are the only ones the
        // calibration may raise above.
        if (layer < (int)CGWindowLevelForKey(kCGDockWindowLevelKey) && layer > highest) {
            highest = layer;
        }
    }
    return highest;
}

static int vp_lowest_kept_level(int highestUser) {
    int lowest = INT_MAX;
    for (NSWindow *window in NSApp.windows) {
        if (window.windowNumber <= 0) continue;
        int intended = vp_intended_level(window);
        if (intended > highestUser && intended < lowest) lowest = intended;
    }
    return lowest == INT_MAX ? vp_system_cap() : lowest;
}

static void vp_raised_enable(void) {
    gVP.raised = YES;
    int cap = (int)CGWindowLevelForKey(kCGMainMenuWindowLevelKey);
    // The driver measures the base before it starts the repo peer, so the peer and Settings use
    // the same mapping; measuring here would see the peer's own raised window as a user layer.
    const char *override = getenv("GLANCE_RAISED_BASE");
    int forced = override ? atoi(override) : 0;
    if (forced > 0) {
        gVP.raised_base = forced;
        gVP.raised_high_user = forced - 1;
    } else {
        gVP.raised_high_user = vp_highest_user_layer();
        gVP.raised_base = gVP.raised_high_user + 1;
    }
    if (gVP.raised_base < 1) gVP.raised_base = 1;
    vp_log_event(@"raised_mode", @{ @"base": @(gVP.raised_base),
                                    @"highest_user": @(gVP.raised_high_user),
                                    @"lowest_kept": @(vp_lowest_kept_level(gVP.raised_high_user)),
                                    @"system_cap": @(cap),
                                    @"source": forced > 0 ? @"driver" : @"measured" });
    gEnforceDirty = YES;
    vp_enforce_hidden();
}

static NSInteger vp_raised_level(NSWindow *window, NSArray *sorted) {
    int intended = vp_intended_level(window);
    NSMutableOrderedSet *lifted = [NSMutableOrderedSet orderedSet];
    for (NSNumber *number in sorted) {
        if (number.intValue <= gVP.raised_high_user) [lifted addObject:number];
    }
    NSInteger rank = [lifted indexOfObject:@(intended)];
    if (rank == NSNotFound) rank = 0;
    int lowestKept = vp_lowest_kept_level(gVP.raised_high_user);
    int level = vp_route_raised_level(intended, (int)rank, gVP.raised_base,
                                      gVP.raised_high_user, lowestKept,
                                      (int)CGWindowLevelForKey(kCGMainMenuWindowLevelKey));
    vp_log_event(@"raised_level", @{ @"window": @(window.windowNumber),
                                     @"intended": @(intended),
                                     @"applied": @(level > 0 ? level : intended) });
    if (level > 0) return level;
    vp_log_event(@"raised_refused", @{ @"intended": @(intended), @"rank": @(rank),
                                       @"base": @(gVP.raised_base), @"lowest_kept": @(lowestKept) });
    return intended;
}

// ADR 0013: parallel hidden sessions each place their windows in their own 8-level sub-band
// of the 16-level hidden band (slots 0..=1 below wallpaper base+17). A missing/invalid
// VSESSION_SLOT means the single-session slot 0.
static int vp_hidden_slot(void) {
    const char *slotEnv = getenv("VSESSION_SLOT");
    int slot = slotEnv ? atoi(slotEnv) : 0;
    if (slot < 0 || slot > VP_MAX_HIDDEN_SLOT) slot = 0;
    return slot;
}

static NSInteger vp_hidden_level(NSWindow *window, NSArray *sorted) {
    int base = vp_route_hidden_base();
    NSInteger rank = [sorted indexOfObject:@(vp_intended_level(window))];
    if (rank == NSNotFound) rank = 0;
    int slot = vp_hidden_slot();
    int level = vp_route_hidden_slot_level(base, slot, (int)rank);
    int lowest = vp_lowest_wallpaper_layer();
    if (lowest != INT_MIN && level >= lowest) {
        if (!gBandExhaustedLogged) {
            gBandExhaustedLogged = YES;
            gVP.routing_enabled = NO;
            vp_log_event(@"hidden_band_exhausted", @{
                @"base": @(base),
                @"slot": @(slot),
                @"rank": @(rank),
                @"level": @(level),
                @"lowest_wallpaper": @(lowest),
            });
        }
        return lowest - 1;   // never above the wallpaper, even while failing closed
    }
    return level;
}

static void vp_enforce_hidden(void) {
    if ((!gVP.hidden && !gVP.raised) || !gSky.set_level || !gSky.get_level) return;
    CFAbsoluteTime now = CFAbsoluteTimeGetCurrent();
    if (!gEnforceDirty && now - gLastEnforce < 0.25) return;
    gEnforceDirty = NO;
    gLastEnforce = now;
    NSArray *sorted = vp_sorted_levels();
    for (NSWindow *window in NSApp.windows) {
        if (window.windowNumber <= 0 || window.windowNumber > UINT32_MAX) continue;
        int32_t current = 0;
        gSky.get_level(gSky.main_cid(), (uint32_t)window.windowNumber, &current);
        int32_t want = gVP.raised ? (int32_t)vp_raised_level(window, sorted)
                                  : (int32_t)vp_hidden_level(window, sorted);
        if (current == want) continue;
        int32_t err = gSky.set_level(gSky.main_cid(), (uint32_t)window.windowNumber, want);
        gVP.hide_fixes++;
        int32_t after = 0;
        gSky.get_level(gSky.main_cid(), (uint32_t)window.windowNumber, &after);
        NSArray *info = (__bridge_transfer NSArray *)CGWindowListCopyWindowInfo(
            kCGWindowListOptionIncludingWindow, (CGWindowID)window.windowNumber);
        BOOL onscreen = info.count && [info[0][(id)kCGWindowIsOnscreen] boolValue];
        if (onscreen && !vp_in_hidden_band(current)) gVP.visible_before_fix++;
        if (gVP.hide_fixes <= 40 || gVP.hide_fixes % 5000 == 0) {
            vp_log_event(@"hide_fix", @{
                @"count": @(gVP.hide_fixes),
                @"window": @(window.windowNumber),
                @"class": NSStringFromClass(window.class) ?: @"?",
                @"appkit_level": @(window.level),
                @"current": @(current),
                @"want": @(want),
                @"err": @(err),
                @"after": @(after),
                @"onscreen_before": @(onscreen),
                @"visible_before_fix": @(onscreen && !vp_in_hidden_band(current)),
            });
        }
    }
}

void vp_hidden_enforce(void) { vp_enforce_hidden(); }
void vp_hidden_mark_dirty(void) { gEnforceDirty = YES; }
BOOL vp_hidden_enabled(void) { return gVP.hidden; }

void vp_hidden_set_enabled(BOOL enabled) {
    gVP.hidden = enabled;
    vp_log_event(@"hidden_mode", @{ @"enabled": @(enabled) });
    if (enabled) {
        gEnforceDirty = YES;
        vp_enforce_hidden();
    } else if (gSky.set_level) {
        for (NSWindow *window in NSApp.windows) {
            if (window.windowNumber <= 0 || window.windowNumber > UINT32_MAX) continue;
            gSky.set_level(gSky.main_cid(), (uint32_t)window.windowNumber,
                           (int32_t)vp_intended_level(window));
        }
    }
}

// AppKit pushes a window's level to WindowServer from its `_level` ivar inside these private
// funnels, as part of its own transaction. During exactly those calls the ivar holds the hidden
// level, so the hidden level travels in AppKit's transaction (no race, no flash); everywhere else
// the app reads its intended level.
#define VP_WITH_HIDDEN_LEVEL(target, body)                                                    \
    do {                                                                                      \
        NSWindow *_w = (target);                                                              \
        int *_p = NULL;                                                                       \
        int _saved = 0;                                                                       \
        if ((gVP.hidden || gVP.raised) && gLevelOffset >= 0 && _w.windowNumber > 0 &&          \
            _w.windowNumber <= UINT32_MAX) {                                                  \
            _p = (int *)((char *)(__bridge void *)_w + gLevelOffset);                         \
            _saved = *_p;                                                                     \
            if (!vp_in_hidden_band(_saved)) {                                                 \
                if (!gIntendedLevels) gIntendedLevels = [NSMapTable weakToStrongObjectsMapTable]; \
                [gIntendedLevels setObject:@(_saved) forKey:_w];                              \
            }                                                                                 \
            *_p = (int)(gVP.raised ? vp_raised_level(_w, vp_sorted_levels()) : vp_hidden_level(_w, vp_sorted_levels())); \
        }                                                                                     \
        body;                                                                                 \
        if (_p) *_p = _saved;                                                                 \
    } while (0)

static IMP gOrigApplyLevel;
static IMP gOrigReallyOrder;
static IMP gOrigReallyOrderAboveBelow;
static IMP gOrigDoOrder;
static void vp_apply_level_imp(id self, SEL cmd, BOOL tag) {
    VP_WITH_HIDDEN_LEVEL(self, ((void (*)(id, SEL, BOOL))gOrigApplyLevel)(self, cmd, tag));
}
static void vp_really_order_imp(id self, SEL cmd, id arg) {
    VP_WITH_HIDDEN_LEVEL(self, ((void (*)(id, SEL, id))gOrigReallyOrder)(self, cmd, arg));
}
static void vp_really_order_above_below_imp(id self, SEL cmd, id arg) {
    VP_WITH_HIDDEN_LEVEL(self,
                         ((void (*)(id, SEL, id))gOrigReallyOrderAboveBelow)(self, cmd, arg));
}
static void vp_do_order_imp(id self, SEL cmd, id arg) {
    VP_WITH_HIDDEN_LEVEL(self, ((void (*)(id, SEL, id))gOrigDoOrder)(self, cmd, arg));
}

static IMP gOrigOrderWindow;
static void vp_order_window_imp(id self, SEL cmd, NSWindowOrderingMode mode, NSInteger relative) {
    NSWindow *window = self;
    if ((gVP.hidden || gVP.raised) && mode != NSWindowOut && window.windowNumber > 0 && gSky.set_level) {
        int32_t want = gVP.raised ? (int32_t)vp_raised_level(window, vp_sorted_levels())
                                  : (int32_t)vp_hidden_level(window, vp_sorted_levels());
        gSky.set_level(gSky.main_cid(), (uint32_t)window.windowNumber, want);
    }
    ((void (*)(id, SEL, NSWindowOrderingMode, NSInteger))gOrigOrderWindow)(self, cmd, mode,
                                                                          relative);
    if (gVP.hidden) {
        gEnforceDirty = YES;
        vp_enforce_hidden();
    }
}

void vp_hidden_install(void) {
    Ivar level = class_getInstanceVariable([NSWindow class], "_level");
    if (level && strcmp(ivar_getTypeEncoding(level), "i") == 0 &&
        ivar_getOffset(level) == 40) {
        gLevelOffset = ivar_getOffset(level);
    } else {
        vp_log_event(@"manifest_fail", @{
            @"entry": @"NSWindow._level",
            @"type": level ? @(ivar_getTypeEncoding(level)) : @"missing",
            @"offset": @(level ? (long)ivar_getOffset(level) : -1),
        });
        gVP.manifest_ok = NO;
        return;
    }
    gIntendedLevels = [NSMapTable weakToStrongObjectsMapTable];
    BOOL hooks = YES;
    hooks = vp_swizzle_instance([NSWindow class], sel_registerName("_applyWindowLevelWithTagUpdateNeeded:"),
                        (IMP)vp_apply_level_imp, &gOrigApplyLevel, "v20@0:8B16",
                        @"applyWindowLevel") && hooks;
    hooks = vp_swizzle_instance([NSWindow class], sel_registerName("_reallyDoOrderWindow:"),
                        (IMP)vp_really_order_imp, &gOrigReallyOrder, "v24@0:8@16",
                        @"reallyDoOrderWindow") && hooks;
    hooks = vp_swizzle_instance([NSWindow class], sel_registerName("_reallyDoOrderWindowAboveOrBelow:"),
                        (IMP)vp_really_order_above_below_imp, &gOrigReallyOrderAboveBelow,
                        "v24@0:8@16", @"reallyDoOrderWindowAboveOrBelow") && hooks;
    hooks = vp_swizzle_instance([NSWindow class], sel_registerName("_doOrderWindow:"),
                        (IMP)vp_do_order_imp, &gOrigDoOrder, "v24@0:8@16", @"doOrderWindow") && hooks;
    hooks = vp_swizzle_instance([NSWindow class], @selector(orderWindow:relativeTo:),
                        (IMP)vp_order_window_imp, &gOrigOrderWindow, "v32@0:8q16q24",
                        @"orderWindow") && hooks;
    gVP.hidden_hooks_ok = hooks;

    vp_log_event(@"hidden_installed", @{
        @"level_offset": @(gLevelOffset),
        @"hidden_base": @(vp_route_hidden_base()),
    });
    const char *hiddenEnv = getenv("GLANCE_VHIDDEN");
    BOOL hiddenOn = hiddenEnv != NULL && strcmp(hiddenEnv, "0") != 0;
    if (hiddenOn) {
        vp_hidden_set_enabled(YES);
    }
    const char *raisedEnv = getenv("GLANCE_RAISED");
    if (raisedEnv && strcmp(raisedEnv, "0") != 0) {
        vp_raised_enable();
    }
    // Hidden windows sit below the wallpaper, so AppKit reports them occluded and Rune's draw
    // gate stops mid-spring. The hidden session must follow the same draw path as a visible one;
    // report the panel visible without moving it above the wallpaper. `GLANCE_VOCCLUSION=0`
    // reproduces the frozen spring for the REG-157 guard.
    if (hiddenOn && vp_feature_enabled("VOCCLUSION")) {
        hooks = vp_swizzle_instance([NSWindow class], @selector(occlusionState),
                        (IMP)vp_occlusion_state_imp, &gOrigOcclusionState, "Q16@0:8",
                        @"occlusionState") && hooks;
        gVP.hidden_hooks_ok = hooks;
        vp_log_event(@"occlusion_override", @{ @"enabled": @(hooks) });
    }
    // Enforce at the end of every run-loop pass, in the same turn AppKit sent its change.
    if (vp_feature_enabled("VENFORCE")) {
        CFRunLoopObserverRef observer = CFRunLoopObserverCreateWithHandler(
            NULL, kCFRunLoopBeforeWaiting | kCFRunLoopBeforeTimers, true, INT_MAX,
            ^(CFRunLoopObserverRef o, CFRunLoopActivity activity) { vp_enforce_hidden(); });
        CFRunLoopAddObserver(CFRunLoopGetMain(), observer, kCFRunLoopCommonModes);
    }
}

BOOL vp_hidden_band_fits(int *hiddenBase, int *lowestWallpaper) {
    int base = vp_route_hidden_base();
    int lowest = vp_lowest_wallpaper_layer();
    if (hiddenBase) *hiddenBase = base;
    if (lowestWallpaper) *lowestWallpaper = lowest;
    if (lowest == INT_MIN) return NO;
    // The app uses few distinct levels; require this slot's whole 8-rank sub-band to stay
    // strictly below the wallpaper stack. Slots clamp to 0..=1, so the top is base + 15;
    // on the measured stack (lowest = base+17) it sits strictly below the wallpaper.
    int top = vp_route_hidden_slot_level(base, vp_hidden_slot(), 7);
    return base < lowest && top < lowest;
}

BOOL vp_hidden_levels_ok(NSMutableArray *details) {
    int base = 0, lowest = 0;
    if (!vp_hidden_band_fits(&base, &lowest)) {
        if (details) {
            [details addObject:@{ @"check": @"hidden_band", @"ok": @NO,
                                  @"base": @(base), @"lowest_wallpaper": @(lowest) }];
        }
        return NO;
    }
    if (details) {
        [details addObject:@{ @"check": @"hidden_band", @"ok": @YES,
                              @"base": @(base), @"lowest_wallpaper": @(lowest) }];
    }
    BOOL ok = YES;
    NSUInteger windows = 0;
    for (NSWindow *window in NSApp.windows) {
        if (window.windowNumber <= 0 || window.windowNumber > UINT32_MAX) continue;
        if (!window.isVisible) continue;
        windows++;
        int layer = vp_ws_window_level((uint32_t)window.windowNumber);
        BOOL onscreen = vp_window_is_onscreen(window);
        // Non-composited helper windows may report INT_MIN; interactive onscreen windows must sit
        // above the minimum level so WindowServer still composites and routes them.
        BOOL below = layer < lowest;
        if (!below) ok = NO;
        if (details) {
            [details addObject:@{
                @"check": @"below_wallpaper",
                @"ok": @(below),
                @"window": @(window.windowNumber),
                @"class": NSStringFromClass(window.class) ?: @"?",
                @"layer": @(layer),
                @"onscreen": @(onscreen),
                @"lowest_wallpaper": @(lowest),
            }];
        }
    }
    if (windows == 0) {
        ok = NO;
        if (details) [details addObject:@{ @"check": @"windows_present", @"ok": @NO }];
    }
    return ok;
}
