#import "vp_manifest.h"
#import "vp_features.h"
#import "vp_log.h"
#import "vp_sky.h"
#import "vp_state.h"

#import <AppKit/AppKit.h>
#import <objc/runtime.h>
#import <string.h>

// Measured on macOS 27.2.1 (26B131), 2026-12-04 (tools/vsession/dylib/EVIDENCE.md).
#define kNextEventEncoding "@44@0:8Q16@24@32B40"
#define kApplyLevelEncoding "v20@0:8B16"
#define kOrderArgEncoding "v24@0:8@16"
#define kOrderWindowEncoding "v32@0:8q16q24"
static const int kLevelIvarOffset = 40;
static const int kMinWindowLevel = -2147483643;
static const int kDesktopWindowLevel = -2147483623;

typedef struct {
    const char *kind;
    const char *name;
    const char *encoding;
    const char *className;
    BOOL meta;
} vp_manifest_method;

static const vp_manifest_method kMethods[] = {
    { "method", "nextEventMatchingMask:untilDate:inMode:dequeue:", kNextEventEncoding,
      "NSApplication", NO },
    { "method", "_nextEventMatchingEventMask:untilDate:inMode:dequeue:", kNextEventEncoding,
      "NSApplication", NO },
    { "method", "_applyWindowLevelWithTagUpdateNeeded:", kApplyLevelEncoding,
      "NSWindow", NO },
    { "method", "_reallyDoOrderWindow:", kOrderArgEncoding, "NSWindow", NO },
    { "method", "_reallyDoOrderWindowAboveOrBelow:", kOrderArgEncoding, "NSWindow", NO },
    { "method", "_doOrderWindow:", kOrderArgEncoding, "NSWindow", NO },
    { "method", "orderWindow:relativeTo:", kOrderWindowEncoding, "NSWindow", NO },
    { "method", "activate", "v16@0:8", "NSApplication", NO },
    { "method", "activateIgnoringOtherApps:", "v20@0:8B16", "NSApplication", NO },
    { "method", "yieldActivationToApplication:", "v24@0:8@16", "NSApplication", NO },
    { "method", "deactivate", "v16@0:8", "NSApplication", NO },
    { "method", "activateWithOptions:", "B24@0:8Q16", "NSRunningApplication", NO },
    { "method", "activateFromApplication:options:", "B32@0:8@16Q24",
      "NSRunningApplication", NO },
    { "method", "makeKeyWindow", "v16@0:8", "NSWindow", NO },
    { "method", "makeKeyAndOrderFront:", "v24@0:8@16", "NSWindow", NO },
    { "method", "orderFrontRegardless", "v16@0:8", "NSWindow", NO },
    { "method", "mouseLocation", "{CGPoint=dd}16@0:8", "NSEvent", YES },
    { "method", "pressedMouseButtons", "Q16@0:8", "NSEvent", YES },
    { "method", "addGlobalMonitorForEventsMatchingMask:handler:", "@32@0:8Q16@?24",
      "NSEvent", YES },
    { "method", "removeMonitor:", "v24@0:8@16", "NSEvent", YES },
};

static NSMutableArray *gEntries;
static BOOL gStaticOK;

static void add_entry(NSString *kind, NSString *name, NSString *expected, NSString *measured,
                      BOOL ok) {
    if (!gEntries) gEntries = [NSMutableArray array];
    [gEntries addObject:@{
        @"kind": kind,
        @"name": name,
        @"expected": expected ?: @"-",
        @"measured": measured ?: @"-",
        @"ok": @(ok),
    }];
}

static BOOL check_method(const vp_manifest_method *spec) {
    Class cls = objc_getClass(spec->className);
    if (!cls) {
        add_entry([NSString stringWithUTF8String:spec->kind], [NSString stringWithUTF8String:spec->name], spec->encoding ? [NSString stringWithUTF8String:spec->encoding] : @"-", @"missing class", NO);
        return NO;
    }
    SEL sel = sel_registerName(spec->name);
    Method method = spec->meta ? class_getClassMethod(cls, sel) : class_getInstanceMethod(cls, sel);
    if (!method) {
        add_entry([NSString stringWithUTF8String:spec->kind], [NSString stringWithUTF8String:spec->name], spec->encoding ? [NSString stringWithUTF8String:spec->encoding] : @"exists", @"missing", NO);
        return NO;
    }
    const char *measured = method_getTypeEncoding(method);
    BOOL ok = !spec->encoding || (measured && strcmp(measured, spec->encoding) == 0);
    add_entry([NSString stringWithUTF8String:spec->kind], [NSString stringWithUTF8String:spec->name], spec->encoding ? [NSString stringWithUTF8String:spec->encoding] : @"exists",
              measured ? [NSString stringWithUTF8String:measured] : @"?", ok);
    return ok;
}

NSArray<NSDictionary *> *vp_manifest_entries(void) {
    if (!gEntries) vp_manifest_check();
    return gEntries ?: @[];
}

BOOL vp_manifest_check(void) {
    if (!vp_feature_enabled("VMANIFEST")) {
        gEntries = [NSMutableArray array];
        gStaticOK = YES;
        gVP.manifest_ok = YES;
        vp_log_event(@"manifest_skipped", @{});
        return YES;
    }
    gEntries = [NSMutableArray array];
    gStaticOK = YES;

    for (size_t i = 0; i < sizeof kMethods / sizeof kMethods[0]; i++) {
        if (!check_method(&kMethods[i])) gStaticOK = NO;
    }

    // The private hidden-level swap writes this ivar by offset. A different layout would corrupt
    // memory; refuse instead.
    Ivar level = class_getInstanceVariable(objc_getClass("NSWindow"), "_level");
    NSString *type = level ? @(ivar_getTypeEncoding(level)) : @"missing";
    NSInteger offset = level ? (NSInteger)ivar_getOffset(level) : -1;
    BOOL ivarOK = level && strcmp(ivar_getTypeEncoding(level), "i") == 0 &&
                  offset == kLevelIvarOffset;
    add_entry(@"ivar", @"NSWindow._level", [NSString stringWithFormat:@"i@%d", kLevelIvarOffset],
              [NSString stringWithFormat:@"%@@%ld", type, (long)offset], ivarOK);
    if (!ivarOK) gStaticOK = NO;

    NSInteger minimum = CGWindowLevelForKey(kCGMinimumWindowLevelKey);
    NSInteger desktop = CGWindowLevelForKey(kCGDesktopWindowLevelKey);
    BOOL levelsOK = minimum == kMinWindowLevel && desktop == kDesktopWindowLevel;
    add_entry(@"constant", @"kCGMinimumWindowLevelKey", @(kMinWindowLevel).stringValue,
              @(minimum).stringValue, levelsOK);
    add_entry(@"constant", @"kCGDesktopWindowLevelKey", @(kDesktopWindowLevel).stringValue,
              @(desktop).stringValue, levelsOK);
    if (!levelsOK) gStaticOK = NO;

    // SLSGetWindowTags is measured as an input mode: 0x200 ignore, 0x400 accept when present;
    // the adapter falls back to AppKit ignoresMouseEvents / rendered alpha because the bits are
    // not stable across all windows (PRIVATE_APIS.md tag note).
    add_entry(@"tag", @"SLSGetWindowTags", @"input-mode",
              @"0x200 ignore / 0x400 accept; appkit+alpha fallback", YES);
    add_entry(@"rule", @"mouseAcceptance", @"appkit+alpha", @"documented measurement", YES);
    add_entry(@"rule", @"resizeBand", @"4pt", @"documented measurement", YES);
    add_entry(@"rule", @"containment", @"half-open top-left", @"documented measurement", YES);
    add_entry(@"rule", @"hiddenLevel", @"base+rank", @"prototype semantics; below wallpaper", YES);

    BOOL skyOK = vp_sky_load();
    BOOL cgOK = vp_cg_load();
    add_entry(@"symbol", @"SkyLight private functions", @"6",
              [NSString stringWithFormat:@"%s", skyOK ? "all present" : "missing"], skyOK);
    add_entry(@"symbol", @"CGEventSetWindowLocation", @"present",
              cgOK ? @"present" : @"missing", cgOK);
    if (!skyOK || !cgOK) gStaticOK = NO;

    if (!gStaticOK) {
        gVP.manifest_ok = NO;
        NSMutableArray *failed = [NSMutableArray array];
        for (NSDictionary *entry in gEntries) {
            if (![entry[@"ok"] boolValue]) [failed addObject:entry];
        }
        vp_log_event(@"manifest_fail", @{ @"failed": failed });
    } else {
        gVP.manifest_ok = YES;
        vp_log_event(@"manifest_ok", @{ @"entries": @(gEntries.count) });
    }
    return gStaticOK;
}
