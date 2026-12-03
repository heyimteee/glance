#import "vp_monitors.h"
#import "vp_features.h"
#import "vp_log.h"
#import "vp_state.h"
#import "vp_swizzle.h"

#import <objc/runtime.h>

static NSMutableArray *gMonitors;   // [mask, handler copy, token]
static IMP gOrigAddMonitor;
static IMP gOrigRemoveMonitor;

static id vp_add_monitor(id self, SEL cmd, NSEventMask mask, void (^handler)(NSEvent *)) {
    id token = ((id (*)(id, SEL, NSEventMask, id))gOrigAddMonitor)(self, cmd, mask, handler);
    if (token && handler) {
        if (!gMonitors) gMonitors = [NSMutableArray array];
        [gMonitors addObject:@[ @(mask), [handler copy], token ]];
    }
    vp_log_event(@"global_monitor_added", @{
        @"mask": @(mask),
        @"count": @(gMonitors.count),
    });
    return token;
}

static void vp_remove_monitor(id self, SEL cmd, id token) {
    ((void (*)(id, SEL, id))gOrigRemoveMonitor)(self, cmd, token);
    NSUInteger before = gMonitors.count;
    for (NSArray *pair in [gMonitors copy]) {
        if (pair[2] == token) [gMonitors removeObject:pair];
    }
    vp_log_event(@"global_monitor_removed", @{
        @"before": @(before),
        @"count": @(gMonitors.count),
    });
}

void vp_monitors_install(void) {
    gMonitors = [NSMutableArray array];
    if (!vp_feature_enabled("VMONITORS")) return;
    vp_swizzle_class([NSEvent class], @selector(addGlobalMonitorForEventsMatchingMask:handler:),
                     (IMP)vp_add_monitor, &gOrigAddMonitor, "@32@0:8Q16@?24",
                     @"addGlobalMonitor");
    vp_swizzle_class([NSEvent class], @selector(removeMonitor:), (IMP)vp_remove_monitor,
                     &gOrigRemoveMonitor, "v24@0:8@16", @"removeMonitor");
    vp_log_event(@"monitors_installed", @{});
}

NSUInteger vp_monitors_count(void) { return gMonitors.count; }

void vp_monitors_feed(NSEvent *event) {
    if (!vp_feature_enabled("VMONITORS")) return;
    NSEventMask bit = NSEventMaskFromType(event.type);
    NSUInteger fed = 0;
    for (NSArray *pair in [gMonitors copy]) {
        if ([pair[0] unsignedLongLongValue] & bit) {
            ((void (^)(NSEvent *))pair[1])(event);
            fed++;
        }
    }
    vp_log_event(@"global_feed", @{ @"type": @(event.type), @"handlers": @(fed) });
}
