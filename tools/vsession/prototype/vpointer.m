// Test-only virtual input session for Glance test builds (never shipped; loaded with DYLD_INSERT_LIBRARIES into a
// .dev build). Gives the app its own cursor, separate from the user's:
//  * Isolation: real mouse events (anything without the driver's tag) are dropped, so the user's cursor can't
//    disturb a run, and +[NSEvent mouseLocation]/+pressedMouseButtons answer from the virtual cursor only.
//  * Routing fidelity: the driver asks WindowServer where a real event at that point would go
//    (SLSFindWindowAndOwner). Events routed to this app are dispatched normally (hit testing, mouseDown, tracking,
//    local monitors). Events routed to ANOTHER app are fed only to the global monitors this app installed —
//    exactly what macOS does when the real cursor is over another app.
// Every step is logged to $GLANCE_VPOINTER_LOG.
#import <AppKit/AppKit.h>
#import <objc/runtime.h>
#import <objc/message.h>
#import <dlfcn.h>
#import <sys/stat.h>

#define VP_TAG_LOCAL  0x474C4E4CLL   // 'GLNL'
#define VP_TAG_GLOBAL 0x474C4E47LL   // 'GLNG'

static NSPoint gLoc;
static NSUInteger gButtons;
static FILE *gLog;
static NSMutableArray *gGlobal;      // [mask, handler] pairs captured from addGlobalMonitorForEventsMatchingMask:
static unsigned long gDropped, gLocal, gGlobalFed, gOracleOK;

static void vp_log(NSString *s) { if (gLog) { fprintf(gLog, "%s\n", s.UTF8String); fflush(gLog); } }

static BOOL isMouse(NSEventType t) {
    switch (t) {
        case NSEventTypeMouseMoved: case NSEventTypeLeftMouseDown: case NSEventTypeLeftMouseUp:
        case NSEventTypeLeftMouseDragged: case NSEventTypeRightMouseDown: case NSEventTypeRightMouseUp:
        case NSEventTypeRightMouseDragged: case NSEventTypeMouseEntered: case NSEventTypeMouseExited:
        case NSEventTypeScrollWheel: return YES;
        default: return NO;
    }
}

static IMP origAddGlobal;
static id vp_addGlobal(id self, SEL _cmd, NSEventMask mask, void (^handler)(NSEvent *)) {
    id token = ((id (*)(id, SEL, NSEventMask, id))origAddGlobal)(self, _cmd, mask, handler);
    if (token) [gGlobal addObject:@[@(mask), [handler copy], token]];
    vp_log([NSString stringWithFormat:@"VP global-monitor captured mask=0x%llx count=%lu", (unsigned long long)mask, (unsigned long)gGlobal.count]);
    return token;
}
static IMP origRemove;
static void vp_remove(id self, SEL _cmd, id token) {
    ((void (*)(id, SEL, id))origRemove)(self, _cmd, token);
    NSUInteger before = gGlobal.count;
    for (NSArray *pair in [gGlobal copy]) if (pair[2] == token) [gGlobal removeObject:pair];
    vp_log([NSString stringWithFormat:@"VP global-monitor removed %lu->%lu", (unsigned long)before, (unsigned long)gGlobal.count]);
}


// ---------------------------------------------------------------------------------------------------------------
// Tracking-area emulation. WindowServer derives mouseEntered/Exited from the REAL cursor, so with a virtual cursor
// the app would never see them. On every virtual mouse event we recompute, for every NSTrackingArea in the app's
// visible windows, whether the virtual point is inside AND the area is active (options vs virtual focus) AND the
// area's window is the one WindowServer routed the event to (another app on top = outside), then deliver
// entered/exited (and mouseMoved for .mouseMoved areas) to the owner, as AppKit does.
static NSMapTable *gInside;   // area -> @YES (weak keys)
// Public-contract emulation of AppKit's lazy updateTrackingAreas: once per view when the virtual cursor first
// enters its window, and again only when the view's frame in window coordinates changed since the last call.
static NSMapTable *gUpdated;   // view -> NSValue(rect)
static void vp_refreshAreas(NSView *v) {
    if (!gUpdated) gUpdated = [NSMapTable weakToStrongObjectsMapTable];
    NSRect r = [v convertRect:v.bounds toView:nil];
    NSValue *old = [gUpdated objectForKey:v];
    if (!old || !NSEqualRects(old.rectValue, r)) { [gUpdated setObject:[NSValue valueWithRect:r] forKey:v]; [v updateTrackingAreas]; }
    for (NSView *c in v.subviews) vp_refreshAreas(c);
}
static void vp_collectAreas(NSView *v, NSMutableArray *out) {
    for (NSTrackingArea *a in v.trackingAreas) [out addObject:@[a, v]];
    for (NSView *c in v.subviews) vp_collectAreas(c, out);
}
static BOOL vp_areaActive(NSTrackingArea *a, NSView *v) {
    NSTrackingAreaOptions o = a.options;
    if (o & NSTrackingActiveAlways) return YES;
    if (o & NSTrackingActiveInActiveApp) return NSApp.isActive;
    if (o & NSTrackingActiveInKeyWindow) return v.window.isKeyWindow && NSApp.isActive;
    if (o & NSTrackingActiveWhenFirstResponder) return v.window.firstResponder == v && v.window.isKeyWindow;
    return NO;
}
static void vp_tracking(NSInteger routedWindow, NSEvent *src) {
    if (!gInside) gInside = [NSMapTable weakToStrongObjectsMapTable];
    for (NSWindow *w in NSApp.windows) {
        if (!w.isVisible || !w.contentView) continue;
        NSMutableArray *areas = [NSMutableArray new];
        if (w.windowNumber == routedWindow) vp_refreshAreas(w.contentView.superview ?: w.contentView);
        vp_collectAreas(w.contentView.superview ?: w.contentView, areas);
        NSPoint wp = [w convertPointFromScreen:gLoc];
        if (getenv("GLANCE_VTRACK_DEBUG") && w.windowNumber == routedWindow) {
            NSMutableString *d = [NSMutableString stringWithFormat:@"VP trackdbg window=%ld areas=%lu wp=%@", (long)w.windowNumber, (unsigned long)areas.count, NSStringFromPoint(wp)];
            for (NSArray *pair in areas) { NSTrackingArea *a = pair[0]; NSView *v = pair[1];
                NSRect r = (a.options & NSTrackingInVisibleRect) ? v.visibleRect : a.rect;
                [d appendFormat:@" | %@ %@ opt=0x%lx act=%d", NSStringFromClass(v.class), NSStringFromRect([v convertRect:r toView:nil]), (unsigned long)a.options, vp_areaActive(a, v)]; }
            vp_log(d);
        }
        for (NSArray *pair in areas) {
            NSTrackingArea *a = pair[0]; NSView *v = pair[1];
            NSRect r = (a.options & NSTrackingInVisibleRect) ? v.visibleRect : a.rect;
            NSRect wr = [v convertRect:r toView:nil];
            BOOL inside = w.windowNumber == routedWindow && NSPointInRect(wp, wr) && vp_areaActive(a, v);
            BOOL was = [gInside objectForKey:a] != nil;
            id owner = a.owner;
            if (inside != was) {
                NSEvent *ev = [NSEvent enterExitEventWithType:inside ? NSEventTypeMouseEntered : NSEventTypeMouseExited
                    location:wp modifierFlags:0 timestamp:src.timestamp windowNumber:w.windowNumber context:nil
                    eventNumber:0 trackingNumber:(NSInteger)(__bridge void *)a userData:a.userInfo ? (__bridge void *)a.userInfo : NULL];
                if (inside) { [gInside setObject:@YES forKey:a]; if ([owner respondsToSelector:@selector(mouseEntered:)]) [owner mouseEntered:ev]; }
                else { [gInside removeObjectForKey:a]; if ([owner respondsToSelector:@selector(mouseExited:)]) [owner mouseExited:ev]; }
                BOOL hovered = [owner respondsToSelector:@selector(isHovered)] ? ((BOOL (*)(id, SEL))objc_msgSend)(owner, @selector(isHovered)) : NO;
                vp_log([NSString stringWithFormat:@"VP track %@ owner=%@ window=%ld rect=%@ hovered=%d", inside ? @"entered" : @"exited",
                        NSStringFromClass([owner class]), (long)w.windowNumber, NSStringFromRect(wr), hovered]);
            } else if (inside && (a.options & NSTrackingMouseMoved) && src.type == NSEventTypeMouseMoved && [owner respondsToSelector:@selector(mouseMoved:)]) {
                [owner mouseMoved:src];
            }
        }
    }
}


// ---------------------------------------------------------------------------------------------------------------
// In-process routing (RAW events). WindowServer cannot route correctly to windows we hide below the desktop, so
// the app decides like WindowServer would if its windows were where the app put them:
//   * WS answer at the point (SLSFindWindowAndOwner) = the topmost OTHER window that takes mouse events there.
//   * Our candidates: visible windows, !ignoresMouseEvents, frame contains the point, at their INTENDED level.
//   * Ours wins if its intended level is above the WS answer's level, or equal and we are virtually frontmost.
// The decision is logged; in non-hidden mode it is cross-checked against WindowServer's own answer (oracle).
#define VP_TAG_RAW 0x474C4E52LL   // 'GLNR'
typedef int32_t (*MainCIDFn)(void);
typedef int32_t (*FindWinFn)(int32_t, int32_t, int32_t, int32_t, CGPoint *, CGPoint *, uint32_t *, int32_t *);
typedef int32_t (*ConnPIDFn)(int32_t, pid_t *);
static BOOL gHidden;
static NSInteger vp_intendedLevel(NSWindow *w);
static BOOL vp_otherFront;          // virtual: another app is frontmost (after resign)
static void vp_ws_answer(CGPoint p, uint32_t *wid, pid_t *pid, NSInteger *level) {
    static MainCIDFn mainCID; static FindWinFn find; static ConnPIDFn connPID;
    if (!find) { void *h = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_NOW);
        mainCID = (MainCIDFn)dlsym(h, "SLSMainConnectionID"); find = (FindWinFn)dlsym(h, "SLSFindWindowAndOwner"); connPID = (ConnPIDFn)dlsym(h, "SLSConnectionGetPID"); }
    CGPoint sp = p, wp; uint32_t w = 0; int32_t owner = 0; pid_t op = 0;
    find(mainCID(), 0, 1, 0, &sp, &wp, &w, &owner); connPID(owner, &op);
    *wid = w; *pid = op; *level = NSIntegerMin;
    NSArray *info = (__bridge_transfer NSArray *)CGWindowListCopyWindowInfo(kCGWindowListOptionIncludingWindow, w);
    if (info.count) *level = [info[0][(id)kCGWindowLayer] integerValue];
}
// WindowServer passes events through fully transparent pixels of non-opaque windows. Same rule here: sample the
// window's own composited pixel (own-window capture needs no permission and works for hidden windows).
typedef CGImageRef (*CreateImageFn2)(CGRect, uint32_t, uint32_t, uint32_t);
typedef int32_t (*GetTagsFn)(int32_t, uint32_t, uint64_t *, int32_t);
// WindowServer's own mouse-acceptance state for a window (measured, tagprobe.swift):
//   tag 0x200 = explicitly ignores mouse; 0x400 = explicitly accepts (whole shape); neither = per-pixel alpha.
static int vp_wsMouseMode(NSWindow *w) {
    static GetTagsFn getTags; static MainCIDFn cidFn;
    if (!getTags) { void *h = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_NOW);
        getTags = (GetTagsFn)dlsym(h, "SLSGetWindowTags"); cidFn = (MainCIDFn)dlsym(h, "SLSMainConnectionID"); }
    if (!getTags) return w.ignoresMouseEvents ? 0 : 1;
    uint64_t t[2] = {0, 0};
    getTags(cidFn(), (uint32_t)w.windowNumber, t, 64);
    if (t[0] & 0x200) return 0;   // ignore
    if (t[0] & 0x400) return 1;   // accept everywhere in shape
    return 2;                     // per-pixel
}
static BOOL vp_pixelTakesMouse(NSWindow *w, CGPoint topLeftPoint) {
    if (w.isOpaque) return YES;
    static CreateImageFn2 create;
    if (!create) create = (CreateImageFn2)dlsym(RTLD_DEFAULT, "CGWindowListCreateImage");
    if (!create) return YES;
    // In hidden mode the window sits below the desktop at the same coordinates, so the rect is unchanged.
    CGImageRef img = create(CGRectMake(floor(topLeftPoint.x), floor(topLeftPoint.y), 1, 1), 8, (uint32_t)w.windowNumber, 1);
    if (!img) return YES;
    uint8_t px[4] = {0};
    CGContextRef ctx = CGBitmapContextCreate(px, 1, 1, 8, 4, CGColorSpaceCreateDeviceRGB(), kCGImageAlphaPremultipliedLast);
    CGContextDrawImage(ctx, CGRectMake(0, 0, 1, 1), img);
    CGContextRelease(ctx); CGImageRelease(img);
    return px[3] != 0;
}
// Pixel-row containment in WindowServer's top-left space, half-open like WS ([min, max)).
static BOOL vp_containsTopLeft(NSWindow *w, CGPoint p) {
    CGFloat H = NSScreen.screens.firstObject.frame.size.height;
    NSRect f = w.frame;
    CGFloat top = H - (f.origin.y + f.size.height);
    // Resizable windows take events in a 4 pt resize band outside their frame (measured on all edges, WS oracle).
    CGFloat m = (w.styleMask & NSWindowStyleMaskResizable) ? 4.0 : 0.0;
    return p.x >= f.origin.x - m && p.x < f.origin.x + f.size.width + m && p.y >= top - m && p.y < top + f.size.height + m;
}
// Returns our window to deliver to, or nil (event goes to another app → global monitors).
static NSWindow *vp_route(CGPoint p, NSString **why) {
    BOOL pixelRule = getenv("GLANCE_VNOPIXEL") == NULL;
    uint32_t wsWid; pid_t wsPid; NSInteger wsLevel;
    vp_ws_answer(p, &wsWid, &wsPid, &wsLevel);
    NSPoint cocoa = gLoc;
    // Only windows WindowServer actually has on screen (AppKit's isVisible can be YES for windows WS never shows).
    NSMutableSet *onscreen = [NSMutableSet new];
    NSArray *list = (__bridge_transfer NSArray *)CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly, kCGNullWindowID);
    for (NSDictionary *d in list) if ([d[(id)kCGWindowOwnerPID] intValue] == getpid()) [onscreen addObject:d[(id)kCGWindowNumber]];
    NSWindow *best = nil; NSInteger bestLevel = NSIntegerMin;
    // NSApp.orderedWindows is front-to-back among our own windows (same level: most recently ordered first).
    for (NSWindow *w in NSApp.orderedWindows) {
        if (!w.isVisible || !vp_containsTopLeft(w, p) || ![onscreen containsObject:@(w.windowNumber)]) continue;
        int mode = vp_wsMouseMode(w);
        if (mode == 0) continue;
        if (mode == 2 && pixelRule && !vp_pixelTakesMouse(w, p)) continue;
        NSInteger lv = vp_intendedLevel(w);
        if (!best || lv > bestLevel) { best = w; bestLevel = lv; }
    }
    // Status-item / other windows not in orderedWindows (e.g. NSStatusBarWindow) are still in NSApp.windows.
    for (NSWindow *w in NSApp.windows) {
        if (!w.isVisible || !vp_containsTopLeft(w, p) || ![onscreen containsObject:@(w.windowNumber)]) continue;
        int mode = vp_wsMouseMode(w);
        if (mode == 0) continue;
        if (mode == 2 && pixelRule && !vp_pixelTakesMouse(w, p)) continue;
        NSInteger lv = vp_intendedLevel(w);
        if (!best || lv > bestLevel) { best = w; bestLevel = lv; }
    }
    BOOL wsIsUs = wsPid == getpid();
    if (!best) { *why = [NSString stringWithFormat:@"none-of-ours ws=%u(%d) lv=%ld", wsWid, wsPid, (long)wsLevel]; return nil; }
    if (wsIsUs || wsWid == 0) { *why = [NSString stringWithFormat:@"ours ws-is-us=%d", wsIsUs]; return best; }
    BOOL ours = bestLevel > wsLevel || (bestLevel == wsLevel && !vp_otherFront);
    *why = [NSString stringWithFormat:@"%@ our=%ld(lv%ld) ws=%u(%d lv%ld) otherFront=%d", ours ? @"ours" : @"other", (long)best.windowNumber, (long)bestLevel, wsWid, wsPid, (long)wsLevel, vp_otherFront];
    return ours ? best : nil;
}
// Hidden mode: WindowServer levels below the desktop, set directly at WindowServer (SLSSetWindowLevel) so AppKit's
// own `level` property — what Glance/Rune set and read — is never touched. Order among the app's windows is kept.
typedef int32_t (*SetLevelFn)(int32_t, uint32_t, int32_t);
typedef int32_t (*GetLevelFn)(int32_t, uint32_t, int32_t *);
static SetLevelFn slsSetLevel; static GetLevelFn slsGetLevel; static MainCIDFn hCid;
static unsigned long gHideFixes, gVisibleFixes;
// The hidden band [min, min+31] is reserved for this tool (no real window uses it). A level read inside it is our
// artefact (e.g. menu windows report WindowServer's level); the true intended level is the one recorded at swap time.
static NSMapTable *gIntended;   // window (weak) -> NSNumber
static BOOL vp_inHiddenBand(NSInteger lv) { NSInteger b = CGWindowLevelForKey(kCGMinimumWindowLevelKey); return lv >= b && lv < b + 32; }
static NSInteger vp_intendedLevel(NSWindow *w) {
    NSInteger lv = w.level;
    if (!vp_inHiddenBand(lv)) return lv;
    NSNumber *n = [gIntended objectForKey:w];
    return n ? n.integerValue : lv;
}
// Hidden levels start at the minimum window level and stay strictly below every wallpaper/backdrop window
// (measured on macOS 27: Wallpaper windows at -2147483624/-2147483625, WS backdrop at -2147483626 — i.e. BELOW the
// classic desktop level, so "below desktop" was still visible over the wallpaper).
static NSInteger vp_hiddenLevel(NSWindow *w, NSArray *sorted) {
    NSInteger base = CGWindowLevelForKey(kCGMinimumWindowLevelKey);
    NSInteger rank = [sorted indexOfObject:@(vp_intendedLevel(w))];
    if (rank == NSNotFound) rank = 0;
    return base + rank;
}
static NSArray *vp_sortedLevels(void) {
    NSMutableOrderedSet *levels = [NSMutableOrderedSet new];
    for (NSWindow *w in NSApp.windows) if (w.windowNumber > 0 && w.windowNumber <= UINT32_MAX) [levels addObject:@(vp_intendedLevel(w))];
    return [levels.array sortedArrayUsingSelector:@selector(compare:)];
}
static void vp_enforceHidden(void) {
    if (!gHidden || !slsSetLevel) return;
    NSArray *sorted = vp_sortedLevels();
    for (NSWindow *w in NSApp.windows) {
        if (w.windowNumber <= 0 || w.windowNumber > UINT32_MAX) continue;   // not a WindowServer window of this process (e.g. remote status items)
        int32_t cur = 0; slsGetLevel(hCid(), (uint32_t)w.windowNumber, &cur);
        int32_t want = (int32_t)vp_hiddenLevel(w, sorted);
        if (cur != want) {
            int32_t err = slsSetLevel(hCid(), (uint32_t)w.windowNumber, want); gHideFixes++;
            int32_t after = 0; slsGetLevel(hCid(), (uint32_t)w.windowNumber, &after);
            NSArray *inf = (__bridge_transfer NSArray *)CGWindowListCopyWindowInfo(kCGWindowListOptionIncludingWindow, (CGWindowID)w.windowNumber);
            BOOL onscreen = inf.count && [inf[0][(id)kCGWindowIsOnscreen] boolValue];
            if (onscreen && !vp_inHiddenBand(cur)) gVisibleFixes++;
            if (gHideFixes <= 40 || gHideFixes % 5000 == 0)
                vp_log([NSString stringWithFormat:@"VP hide fix#%lu window=%ld class=%@ appkit=%ld cur=%d want=%d err=%d after=%d onscreen_before=%d %@", gHideFixes, (long)w.windowNumber, NSStringFromClass(w.class), (long)w.level, cur, want, err, after, onscreen, (onscreen && !vp_inHiddenBand(cur)) ? @"VISIBLE-BEFORE-FIX" : @""]);
        }
    }
}
static void vp_applyHidden(void) { vp_enforceHidden(); }
static IMP origOrderWindow;
static void vp_orderWindow(id self, SEL _cmd, NSWindowOrderingMode m, NSInteger rel) {
    NSWindow *w = self;
    if (gHidden && m != NSWindowOut && w.windowNumber > 0 && slsSetLevel) slsSetLevel(hCid(), (uint32_t)w.windowNumber, (int32_t)vp_hiddenLevel(w, vp_sortedLevels()));
    ((void (*)(id, SEL, NSWindowOrderingMode, NSInteger))origOrderWindow)(self, _cmd, m, rel);
    if (gHidden) vp_enforceHidden();
}
// AppKit pushes a window's level to WindowServer from its `_level` ivar inside these private funnels, as part of its
// own transaction. During exactly those calls the ivar holds the hidden level, so the hidden level travels in
// AppKit's transaction (no race, no flash); everywhere else the app reads its intended level.
static ptrdiff_t gLevelOffset = -1;
static IMP origApplyLevel, origReallyOrder, origReallyOrderAB, origDoOrder;
#define VP_WITH_HIDDEN_LEVEL(self, body) do { \
    NSWindow *_w = (self); int *_p = NULL; int _saved = 0; \
    if (gHidden && gLevelOffset >= 0 && _w.windowNumber > 0 && _w.windowNumber <= UINT32_MAX) { \
        _p = (int *)((char *)(__bridge void *)_w + gLevelOffset); _saved = *_p; \
        if (!vp_inHiddenBand(_saved)) { if (!gIntended) gIntended = [NSMapTable weakToStrongObjectsMapTable]; [gIntended setObject:@(_saved) forKey:_w]; } \
        *_p = (int)vp_hiddenLevel(_w, vp_sortedLevels()); } \
    body; \
    if (_p) *_p = _saved; } while (0)
static void vp_applyLevel(id self, SEL _cmd, BOOL tag) { VP_WITH_HIDDEN_LEVEL(self, ((void (*)(id, SEL, BOOL))origApplyLevel)(self, _cmd, tag)); }
static void vp_reallyOrder(id self, SEL _cmd, id arg) { VP_WITH_HIDDEN_LEVEL(self, ((void (*)(id, SEL, id))origReallyOrder)(self, _cmd, arg)); }
static void vp_reallyOrderAB(id self, SEL _cmd, id arg) { VP_WITH_HIDDEN_LEVEL(self, ((void (*)(id, SEL, id))origReallyOrderAB)(self, _cmd, arg)); }
static void vp_doOrder(id self, SEL _cmd, id arg) { VP_WITH_HIDDEN_LEVEL(self, ((void (*)(id, SEL, id))origDoOrder)(self, _cmd, arg)); }
static void vp_install_hidden_support(void) {
    Ivar lv = class_getInstanceVariable([NSWindow class], "_level");
    if (lv && strcmp(ivar_getTypeEncoding(lv), "i") == 0) gLevelOffset = ivar_getOffset(lv);
    struct { const char *sel; const char *enc; IMP imp; IMP *orig; } hooks[] = {
        {"_applyWindowLevelWithTagUpdateNeeded:", "v20@0:8B16", (IMP)vp_applyLevel, &origApplyLevel},
        {"_reallyDoOrderWindow:", "v24@0:8@16", (IMP)vp_reallyOrder, &origReallyOrder},
        {"_reallyDoOrderWindowAboveOrBelow:", "v24@0:8@16", (IMP)vp_reallyOrderAB, &origReallyOrderAB},
        {"_doOrderWindow:", "v24@0:8@16", (IMP)vp_doOrder, &origDoOrder},
    };
    for (size_t i = 0; i < sizeof hooks / sizeof hooks[0]; i++) {
        Method m = class_getInstanceMethod([NSWindow class], sel_registerName(hooks[i].sel));
        // Only hook when the private signature is exactly what we measured; otherwise report and skip.
        if (!m || strcmp(method_getTypeEncoding(m), hooks[i].enc) != 0) { vp_log([NSString stringWithFormat:@"VP hidden-hook SKIPPED %s", hooks[i].sel]); continue; }
        *hooks[i].orig = method_setImplementation(m, hooks[i].imp);
    }
    vp_log([NSString stringWithFormat:@"VP hidden support level_ivar_offset=%ld", (long)gLevelOffset]);
    void *h = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_NOW);
    slsSetLevel = (SetLevelFn)dlsym(h, "SLSSetWindowLevel"); slsGetLevel = (GetLevelFn)dlsym(h, "SLSGetWindowLevel"); hCid = (MainCIDFn)dlsym(h, "SLSMainConnectionID");
    Method m = class_getInstanceMethod([NSWindow class], @selector(orderWindow:relativeTo:));
    origOrderWindow = method_setImplementation(m, (IMP)vp_orderWindow);
    if (getenv("GLANCE_VHIDDEN")) gHidden = YES;
    // Enforce at the end of every run-loop pass (before the app sleeps), i.e. in the same turn AppKit sent its change.
    CFRunLoopObserverRef obs = CFRunLoopObserverCreateWithHandler(NULL, kCFRunLoopBeforeWaiting | kCFRunLoopBeforeTimers, true, INT_MAX,
        ^(CFRunLoopObserverRef o, CFRunLoopActivity a) { vp_enforceHidden(); });
    CFRunLoopAddObserver(CFRunLoopGetMain(), obs, kCFRunLoopCommonModes);
}

static IMP origNext, origPrivNext;
static NSEvent *vp_filter(IMP orig, id self, SEL _cmd, NSEventMask mask, NSDate *until, NSRunLoopMode mode, BOOL dequeue);
static NSEvent *vp_next(id self, SEL _cmd, NSEventMask mask, NSDate *until, NSRunLoopMode mode, BOOL dequeue) { return vp_filter(origNext, self, _cmd, mask, until, mode, dequeue); }
// The private twin: tracking loops (menus) dequeue through it directly, bypassing the public method.
static NSEvent *vp_privNext(id self, SEL _cmd, NSEventMask mask, NSDate *until, NSRunLoopMode mode, BOOL dequeue) { return vp_filter(origPrivNext, self, _cmd, mask, until, mode, dequeue); }
static NSEvent *vp_filter(IMP orig, id self, SEL _cmd, NSEventMask mask, NSDate *until, NSRunLoopMode mode, BOOL dequeue) {
    for (;;) {
        NSEvent *e = ((NSEvent *(*)(id, SEL, NSEventMask, NSDate *, NSRunLoopMode, BOOL))orig)(self, _cmd, mask, until, mode, dequeue);
        if (!e || !dequeue) return e;
        if (e.type == NSEventTypeKeyDown || e.type == NSEventTypeKeyUp || e.type == NSEventTypeFlagsChanged) {
            CGEventRef kc = e.CGEvent;
            int64_t ktag = kc ? CGEventGetIntegerValueField(kc, kCGEventSourceUserData) : 0;
            if (ktag != VP_TAG_LOCAL) { gDropped++; vp_log(@"VP drop real key"); continue; }
            vp_log([NSString stringWithFormat:@"VP key type=%lu code=%d key=%ld", (unsigned long)e.type, e.keyCode, (long)NSApp.keyWindow.windowNumber]);
            return e;
        }
        if (!isMouse(e.type)) return e;
        CGEventRef cg = e.CGEvent;
        int64_t tag = cg ? CGEventGetIntegerValueField(cg, kCGEventSourceUserData) : 0;
        if (tag != VP_TAG_LOCAL && tag != VP_TAG_GLOBAL && tag != VP_TAG_RAW) { gDropped++; continue; }   // the user's real mouse
        CGPoint p = CGEventGetLocation(cg);
        CGFloat h = NSScreen.screens.firstObject.frame.size.height;
        gLoc = NSMakePoint(p.x, h - p.y);
        NSEventType t = e.type;
        if (t == NSEventTypeLeftMouseDown) gButtons |= 1;
        if (t == NSEventTypeLeftMouseUp) gButtons &= ~1UL;
        if (t == NSEventTypeRightMouseDown) gButtons |= 2;
        if (t == NSEventTypeRightMouseUp) gButtons &= ~2UL;
        if (tag == VP_TAG_RAW) {
            NSString *why = nil;
            NSWindow *target = vp_route(p, &why);
            if (getenv("GLANCE_VORACLE")) {
                uint32_t ow; pid_t opid; NSInteger olv; vp_ws_answer(p, &ow, &opid, &olv);
                BOOL wsOurs = opid == getpid();
                if (wsOurs != (target != nil) || (wsOurs && target && (uint32_t)target.windowNumber != ow))
                    vp_log([NSString stringWithFormat:@"VP ORACLE MISMATCH at=%.0f,%.0f model=%ld ws=%u(%d) why=%@", p.x, p.y, (long)target.windowNumber, ow, opid, why]);
                else gOracleOK++;
            }
            if (target) {
                // Re-post as a window-addressed event to ourselves (the exact construction proven in visible mode), so
                // AppKit builds the NSEvent itself — currentEvent, monitors and views all see the same, real event.
                NSPoint lp = [target convertPointFromScreen:gLoc];
                NSEvent *ns = [NSEvent mouseEventWithType:t location:lp modifierFlags:e.modifierFlags timestamp:e.timestamp
                                  windowNumber:target.windowNumber context:nil eventNumber:0
                                    clickCount:(t == NSEventTypeMouseMoved || t == NSEventTypeLeftMouseDragged) ? 0 : e.clickCount
                                      pressure:(t == NSEventTypeLeftMouseDown ? 1 : 0)];
                CGEventRef out = CGEventCreateCopy(ns.CGEvent);
                CGEventSetLocation(out, p);
                CGEventSetIntegerValueField(out, kCGMouseEventWindowUnderMousePointer, target.windowNumber);
                CGEventSetIntegerValueField(out, kCGMouseEventWindowUnderMousePointerThatCanHandleThisEvent, target.windowNumber);
                static void (*setWinLoc)(CGEventRef, CGPoint);
                if (!setWinLoc) setWinLoc = (void (*)(CGEventRef, CGPoint))dlsym(RTLD_DEFAULT, "CGEventSetWindowLocation");
                CGFloat H = NSScreen.screens.firstObject.frame.size.height;
                NSRect f = target.frame;
                if (setWinLoc) setWinLoc(out, CGPointMake(p.x - f.origin.x, p.y - (H - (f.origin.y + f.size.height))));
                CGEventSetIntegerValueField(out, kCGEventSourceUserData, VP_TAG_LOCAL);
                CGEventPostToPid(getpid(), out);
                CFRelease(out);
                vp_log([NSString stringWithFormat:@"VP raw->local type=%lu loc=%.1f,%.1f window=%ld %@", (unsigned long)t, gLoc.x, gLoc.y, (long)target.windowNumber, why]);
                continue;
            }
            vp_log([NSString stringWithFormat:@"VP raw->global type=%lu loc=%.1f,%.1f %@", (unsigned long)t, gLoc.x, gLoc.y, why]);
            tag = VP_TAG_GLOBAL;
        }
        if (tag == VP_TAG_LOCAL) {
            gLocal++;
            vp_log([NSString stringWithFormat:@"VP local type=%lu loc=%.1f,%.1f buttons=%lu window=%ld", (unsigned long)t, gLoc.x, gLoc.y, (unsigned long)gButtons, (long)e.windowNumber]);
            if (getenv("GLANCE_VTRACK")) vp_tracking(e.windowNumber, e);
            return e;
        }
        gGlobalFed++;
        NSEventMask bit = NSEventMaskFromType(t);
        int fed = 0;
        for (NSArray *pair in [gGlobal copy]) {
            if ([pair[0] unsignedLongLongValue] & bit) { ((void (^)(NSEvent *))pair[1])(e); fed++; }
        }
        vp_log([NSString stringWithFormat:@"VP global type=%lu loc=%.1f,%.1f buttons=%lu handlers=%d", (unsigned long)t, gLoc.x, gLoc.y, (unsigned long)gButtons, fed]);
        if (getenv("GLANCE_VTRACK")) vp_tracking(-1, e);
    }
}
static IMP origLoc, origButtons;
static NSPoint vp_loc(id self, SEL _cmd) { return gLoc; }
static NSUInteger vp_buttons(id self, SEL _cmd) { return gButtons; }

// ---------------------------------------------------------------------------------------------------------------
// Virtual focus: the app runs as if active with a key window, but WindowServer focus never moves (the user's
// frontmost app keeps the keyboard). Same AppKit callbacks + notifications, in AppKit's order.
static BOOL vActive;
static __weak NSWindow *vKey, *vMain;
static void vp_setActive(BOOL active) {
    if (vActive == active) return;
    NSNotificationCenter *nc = NSNotificationCenter.defaultCenter;
    vp_log([NSString stringWithFormat:@"VP focus %@", active ? @"activate" : @"resign-active"]);
    [nc postNotificationName:active ? NSApplicationWillBecomeActiveNotification : NSApplicationWillResignActiveNotification object:NSApp];
    vActive = active;
    vp_otherFront = !active;
    if (!active && vKey) { NSWindow *k = vKey; vKey = nil; [k resignKeyWindow]; [nc postNotificationName:NSWindowDidResignKeyNotification object:k]; }
    [nc postNotificationName:active ? NSApplicationDidBecomeActiveNotification : NSApplicationDidResignActiveNotification object:NSApp];
}
static void vp_makeKey(NSWindow *w) {
    if (vKey == w) return;
    if (!w.canBecomeKeyWindow) { vp_log([NSString stringWithFormat:@"VP focus refuse-key window=%ld", (long)w.windowNumber]); return; }
    NSNotificationCenter *nc = NSNotificationCenter.defaultCenter;
    NSWindow *old = vKey;
    if (old) { vKey = nil; [old resignKeyWindow]; [nc postNotificationName:NSWindowDidResignKeyNotification object:old]; }
    vKey = w;
    [w becomeKeyWindow];
    [nc postNotificationName:NSWindowDidBecomeKeyNotification object:w];
    vp_log([NSString stringWithFormat:@"VP focus key window=%ld", (long)w.windowNumber]);
}
static void vp_activate_imp(id self, SEL _cmd) { vp_setActive(YES); }
static void vp_activateIgnoring_imp(id self, SEL _cmd, BOOL flag) { vp_setActive(YES); }
static IMP origRunAppActivate;
static BOOL vp_runAppActivate(id self, SEL _cmd, NSUInteger opts) {
    if ([(NSRunningApplication *)self processIdentifier] == getpid()) { vp_setActive(YES); return YES; }
    return NO;   // a test build never activates another app (never touches the user's apps)
}
static BOOL vp_isActive(id self, SEL _cmd) { return vActive; }
static id vp_keyWindow(id self, SEL _cmd) { return vKey; }
static id vp_mainWindow(id self, SEL _cmd) { return vMain; }
static BOOL vp_isKey(id self, SEL _cmd) { return self == vKey; }
static BOOL vp_isMain(id self, SEL _cmd) { return self == vMain; }
static void vp_makeKeyWindow(id self, SEL _cmd) { vp_makeKey(self); }
static IMP origOrderFront;
static void vp_makeKeyAndOrderFront(id self, SEL _cmd, id sender) {
    ((void (*)(id, SEL, id))origOrderFront)(self, @selector(orderFront:), sender);
    vp_makeKey(self);
    if ([(NSWindow *)self canBecomeMainWindow]) vMain = self;
}
static void vp_makeMainWindow(id self, SEL _cmd) { if ([(NSWindow *)self canBecomeMainWindow]) vMain = self; }
static IMP origOrderOut;
static void vp_orderOut(id self, SEL _cmd, id sender) {
    if (self == vKey) { vKey = nil; [(NSWindow *)self resignKeyWindow]; [NSNotificationCenter.defaultCenter postNotificationName:NSWindowDidResignKeyNotification object:self]; }
    if (self == vMain) vMain = nil;
    ((void (*)(id, SEL, id))origOrderOut)(self, _cmd, sender);
}
static void vp_swap(Class c, SEL s, IMP imp, IMP *orig, BOOL meta) {
    Method m = meta ? class_getClassMethod(c, s) : class_getInstanceMethod(c, s);
    if (!m) { vp_log([NSString stringWithFormat:@"VP missing %@", NSStringFromSelector(s)]); return; }
    IMP o = method_setImplementation(m, imp);
    if (orig) *orig = o;
}
// Key dispatch for the virtual key window, in AppKit's order: key equivalents (menus, then the window's views),
// then -[NSWindow sendEvent:] (first responder keyDown, Tab/Esc handling).
static IMP origSendEvent;
static void vp_sendEvent(id self, SEL _cmd, NSEvent *e) {
    NSEventType t = e.type;
    if ((t == NSEventTypeKeyDown || t == NSEventTypeKeyUp) && vKey) {
        if (t == NSEventTypeKeyDown && (e.modifierFlags & NSEventModifierFlagCommand)) {
            if ([vKey performKeyEquivalent:e] || [NSApp.mainMenu performKeyEquivalent:e]) { vp_log(@"VP key equivalent handled"); return; }
        }
        [vKey sendEvent:e];
        return;
    }
    ((void (*)(id, SEL, NSEvent *))origSendEvent)(self, _cmd, e);
}
static void vp_install_focus(void) {
    vp_swap([NSApplication class], @selector(sendEvent:), (IMP)vp_sendEvent, &origSendEvent, NO);
    Class app = [NSApplication class], win = [NSWindow class];
    vp_swap(app, @selector(activateIgnoringOtherApps:), (IMP)vp_activateIgnoring_imp, NULL, NO);
    if ([app instancesRespondToSelector:@selector(activate)]) vp_swap(app, @selector(activate), (IMP)vp_activate_imp, NULL, NO);
    vp_swap([NSRunningApplication class], @selector(activateWithOptions:), (IMP)vp_runAppActivate, &origRunAppActivate, NO);
    vp_swap(app, @selector(isActive), (IMP)vp_isActive, NULL, NO);
    vp_swap(app, @selector(keyWindow), (IMP)vp_keyWindow, NULL, NO);
    vp_swap(app, @selector(mainWindow), (IMP)vp_mainWindow, NULL, NO);
    vp_swap(win, @selector(isKeyWindow), (IMP)vp_isKey, NULL, NO);
    vp_swap(win, @selector(isMainWindow), (IMP)vp_isMain, NULL, NO);
    vp_swap(win, @selector(makeKeyWindow), (IMP)vp_makeKeyWindow, NULL, NO);
    vp_swap(win, @selector(makeMainWindow), (IMP)vp_makeMainWindow, NULL, NO);
    origOrderFront = method_getImplementation(class_getInstanceMethod(win, @selector(orderFront:)));
    vp_swap(win, @selector(makeKeyAndOrderFront:), (IMP)vp_makeKeyAndOrderFront, NULL, NO);
    vp_swap(win, @selector(orderOut:), (IMP)vp_orderOut, &origOrderOut, NO);
    // Driver commands: SIGUSR1 = "another app became frontmost" (resign), SIGUSR2 = re-activate.
    signal(SIGUSR1, SIG_IGN); signal(SIGUSR2, SIG_IGN);
    static dispatch_source_t s1, s2;
    s1 = dispatch_source_create(DISPATCH_SOURCE_TYPE_SIGNAL, SIGUSR1, 0, dispatch_get_main_queue());
    dispatch_source_set_event_handler(s1, ^{ vp_setActive(NO); }); dispatch_resume(s1);
    s2 = dispatch_source_create(DISPATCH_SOURCE_TYPE_SIGNAL, SIGUSR2, 0, dispatch_get_main_queue());
    dispatch_source_set_event_handler(s2, ^{ vp_setActive(YES); }); dispatch_resume(s2);
}


// ---------------------------------------------------------------------------------------------------------------
// Command channel: a FIFO at $GLANCE_VPOINTER_CMD; one command per line, executed on the main thread.
//   capture <windowNumber|all> <dir>   in-process WindowServer capture of this app's own windows (no Screen
//                                       Recording needed for one's own windows); PNG + alpha/coverage stats
//   alpha <value>                      set WindowServer alpha of all app windows (0 = invisible to the user)
//   resign | activate                  virtual focus changes ("another app became frontmost" / back)
typedef CGImageRef (*CreateImageFn)(CGRect, uint32_t, uint32_t, uint32_t);
static void vp_capture(NSString *which, NSString *dir) {
    static CreateImageFn create;
    if (!create) create = (CreateImageFn)dlsym(RTLD_DEFAULT, "CGWindowListCreateImage");
    for (NSWindow *w in NSApp.windows) {
        if (!w.isVisible) continue;
        if (![which isEqualToString:@"all"] && w.windowNumber != which.integerValue) continue;
        CGImageRef img = create ? create(CGRectNull, 8 /*IncludingWindow*/, (uint32_t)w.windowNumber, 1 | 8 /*IgnoreFraming|BestResolution*/) : NULL;
        if (!img) { vp_log([NSString stringWithFormat:@"VP capture window=%ld FAILED", (long)w.windowNumber]); continue; }
        size_t W = CGImageGetWidth(img), H = CGImageGetHeight(img);
        // coverage: fraction of pixels with alpha > 0, and mean luminance, from a downsampled RGBA copy
        size_t sw = 64, sh = 64; uint8_t *buf = calloc(sw * sh * 4, 1);
        CGContextRef ctx = CGBitmapContextCreate(buf, sw, sh, 8, sw * 4, CGColorSpaceCreateDeviceRGB(), kCGImageAlphaPremultipliedLast);
        CGContextDrawImage(ctx, CGRectMake(0, 0, sw, sh), img);
        size_t opaque = 0; double lum = 0;
        for (size_t i = 0; i < sw * sh; i++) { if (buf[i*4+3]) opaque++; lum += (buf[i*4] + buf[i*4+1] + buf[i*4+2]) / 3.0; }
        CGContextRelease(ctx); free(buf);
        NSString *path = [dir stringByAppendingPathComponent:[NSString stringWithFormat:@"win-%ld.png", (long)w.windowNumber]];
        NSBitmapImageRep *rep = [[NSBitmapImageRep alloc] initWithCGImage:img];
        [[rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}] writeToFile:path atomically:YES];
        vp_log([NSString stringWithFormat:@"VP capture window=%ld size=%zux%zu coverage=%.2f lum=%.1f wsalpha=%.2f path=%@", (long)w.windowNumber, W, H,
                (double)opaque / (sw * sh), lum / (sw * sh), w.alphaValue, path]);
        CGImageRelease(img);
    }
}
static void vp_command(NSString *line) {
    NSArray *p = [line componentsSeparatedByString:@" "];
    if (p.count == 0) return;
    vp_log([NSString stringWithFormat:@"VP cmd %@", line]);
    if ([p[0] isEqualToString:@"capture"] && p.count >= 3) vp_capture(p[1], p[2]);
    else if ([p[0] isEqualToString:@"alpha"] && p.count >= 2) { for (NSWindow *w in NSApp.windows) w.alphaValue = [p[1] doubleValue]; }
    else if ([p[0] isEqualToString:@"level"] && p.count >= 2) { for (NSWindow *w in NSApp.windows) if (w.isVisible) [w setLevel:[p[1] integerValue]]; }
    else if ([p[0] isEqualToString:@"state"]) { for (NSWindow *w in NSApp.windows) vp_log([NSString stringWithFormat:@"VP win %ld class=%@ visible=%d onActiveSpace=%d level=%ld occl_visible=%d alpha=%.2f opaque=%d ignores=%d frame=%@", (long)w.windowNumber, NSStringFromClass(w.class), w.isVisible, w.isOnActiveSpace, (long)w.level, (w.occlusionState & NSWindowOcclusionStateVisible) != 0, w.alphaValue, w.isOpaque, w.ignoresMouseEvents, NSStringFromRect(w.frame)]); }
    else if ([p[0] isEqualToString:@"hide"] && p.count >= 2) { gHidden = [p[1] isEqualToString:@"on"]; if (gHidden) vp_applyHidden(); else for (NSWindow *w in NSApp.windows) if (w.windowNumber > 0 && slsSetLevel) slsSetLevel(hCid(), (uint32_t)w.windowNumber, (int32_t)w.level); }
    else if ([p[0] isEqualToString:@"stats"]) vp_log([NSString stringWithFormat:@"VP stats dropped=%lu local=%lu global=%lu oracle_ok=%lu hide_fixes=%lu visible_before_fix=%lu", gDropped, gLocal, gGlobalFed, gOracleOK, gHideFixes, gVisibleFixes]);
    else if ([p[0] isEqualToString:@"resign"]) vp_setActive(NO);
    else if ([p[0] isEqualToString:@"activate"]) vp_setActive(YES);
    vp_log([NSString stringWithFormat:@"VP cmd-done %@", p[0]]);
}
static void vp_install_commands(void) {
    const char *path = getenv("GLANCE_VPOINTER_CMD");
    if (!path) return;
    unlink(path); mkfifo(path, 0600);
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
        for (;;) {
            FILE *f = fopen(path, "r");
            if (!f) return;
            char line[1024];
            while (fgets(line, sizeof line, f)) {
                NSString *l = [[NSString stringWithUTF8String:line] stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
                dispatch_sync(dispatch_get_main_queue(), ^{ vp_command(l); });
            }
            fclose(f);
        }
    });
}

__attribute__((constructor)) static void vp_install(void) {
    const char *path = getenv("GLANCE_VPOINTER_LOG");
    if (path) gLog = fopen(path, "a");
    gGlobal = [NSMutableArray new];
    if (getenv("GLANCE_VFOCUS")) { vp_install_focus(); vp_log(@"VP virtual focus installed"); }
    vp_install_hidden_support();
    gLoc = NSMakePoint(-10000, -10000);   // parked far from every window until the driver moves it
    Method m = class_getInstanceMethod([NSApplication class], @selector(nextEventMatchingMask:untilDate:inMode:dequeue:));
    origNext = method_setImplementation(m, (IMP)vp_next);
    Method pm = class_getInstanceMethod([NSApplication class], sel_registerName("_nextEventMatchingEventMask:untilDate:inMode:dequeue:"));
    if (pm && strcmp(method_getTypeEncoding(pm), method_getTypeEncoding(m)) == 0) origPrivNext = method_setImplementation(pm, (IMP)vp_privNext);
    else vp_log(@"VP private dequeue hook SKIPPED");
    origLoc = method_setImplementation(class_getClassMethod([NSEvent class], @selector(mouseLocation)), (IMP)vp_loc);
    origButtons = method_setImplementation(class_getClassMethod([NSEvent class], @selector(pressedMouseButtons)), (IMP)vp_buttons);
    origAddGlobal = method_setImplementation(class_getClassMethod([NSEvent class], @selector(addGlobalMonitorForEventsMatchingMask:handler:)), (IMP)vp_addGlobal);
    origRemove = method_setImplementation(class_getClassMethod([NSEvent class], @selector(removeMonitor:)), (IMP)vp_remove);
    vp_log([NSString stringWithFormat:@"VP installed pid=%d", getpid()]);
    vp_install_commands();
    // State logger: the app's own view of activation and key window, logged on change.
    dispatch_async(dispatch_get_main_queue(), ^{
        __block NSString *last = @"";
        [NSTimer scheduledTimerWithTimeInterval:0.1 repeats:YES block:^(NSTimer *t) {
            NSResponder *fr = NSApp.keyWindow.firstResponder;
            NSString *s = [NSString stringWithFormat:@"VP state active=%d key=%ld main=%ld first=%@ id=%@", NSApp.isActive,
                           (long)NSApp.keyWindow.windowNumber, (long)NSApp.mainWindow.windowNumber,
                           fr ? NSStringFromClass(fr.class) : @"-", [fr respondsToSelector:@selector(identifier)] ? [(NSView *)fr identifier] : @"-"];
            if (![s isEqualToString:last]) { last = s; vp_log(s); }
        }];
    });
}
