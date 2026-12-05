#import "vp_status.h"
#import "vp_log.h"
#import "vp_swizzle.h"

#import <objc/runtime.h>

static NSStatusItem *gStatusItem;
static IMP gOrigStatusItemWithLength;

static id vp_status_item_with_length(id self, SEL cmd, CGFloat length) {
    NSStatusItem *item = ((id (*)(id, SEL, CGFloat))gOrigStatusItemWithLength)(self, cmd, length);
    if (item) gStatusItem = item;
    vp_log_event(@"status_item_captured", @{ @"length": @(length) });
    return item;
}

void vp_status_install(void) {
    Class bar = [NSStatusBar class];
    vp_swizzle_instance(bar, @selector(statusItemWithLength:), (IMP)vp_status_item_with_length,
                        &gOrigStatusItemWithLength, "@24@0:8d16", @"statusItemWithLength");
}

BOOL vp_status_invoke_menu_item(NSString *needle) {
    NSMenu *menu = gStatusItem.menu;
    if (!menu) {
        vp_log_event(@"status_menu_missing", @{ @"needle": needle ?: @"" });
        return NO;
    }
    for (NSInteger index = 0; index < menu.numberOfItems; index++) {
        NSMenuItem *item = [menu itemAtIndex:index];
        if (![item.title localizedCaseInsensitiveContainsString:needle]) continue;
        vp_log_event(@"status_menu_action", @{ @"title": item.title ?: @"",
                                               @"index": @(index) });
        // The same action the menu performs when the user chooses the item, without popping up
        // the system-hosted menu.
        BOOL sent = [NSApp sendAction:item.action to:item.target from:item];
        if (!sent) {
            [menu performActionForItemAtIndex:index];
            sent = YES;
        }
        return sent;
    }
    vp_log_event(@"status_menu_item_missing", @{ @"needle": needle ?: @"" });
    return NO;
}
