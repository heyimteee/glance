#import "vp_pasteboard.h"
#import "vp_log.h"
#import "vp_swizzle.h"

#import <AppKit/AppKit.h>
#import <stdlib.h>

static NSPasteboard *gPrivatePasteboard;
static IMP gOrigGeneralPasteboard;

static NSPasteboard *vp_general_pasteboard(id self, SEL cmd) {
    if (gPrivatePasteboard) return gPrivatePasteboard;
    if (gOrigGeneralPasteboard) {
        return ((NSPasteboard * (*)(id, SEL))gOrigGeneralPasteboard)(self, cmd);
    }
    return nil;
}

void vp_pasteboard_install(void) {
    BOOL ok = vp_swizzle_class([NSPasteboard class], @selector(generalPasteboard),
                               (IMP)vp_general_pasteboard, &gOrigGeneralPasteboard,
                               "@16@0:8", @"generalPasteboard");
    vp_log_event(@"pasteboard_installed", @{ @"ok": @(ok) });
}

// ADR 0013: one named pasteboard per session slot so parallel shelf stages cannot stomp each
// other's item. Slot 0 keeps the legacy name; slot 1 appends ".1". A missing or out-of-range
// VSESSION_SLOT falls back to slot 0 (only hidden slots 0..=1 are below wallpaper).
static NSString *vp_private_pasteboard_name(void) {
    const char *slotEnv = getenv("VSESSION_SLOT");
    int slot = slotEnv ? atoi(slotEnv) : 0;
    if (slot < 0 || slot > 1) slot = 0;
    if (slot == 0) return @"com.heyimteee.glance.vsession.pasteboard";
    return [NSString stringWithFormat:@"com.heyimteee.glance.vsession.pasteboard.%d", slot];
}

void vp_pasteboard_set_text(NSString *text) {
    if (!gPrivatePasteboard) {
        gPrivatePasteboard = [NSPasteboard pasteboardWithName:vp_private_pasteboard_name()];
    }
    [gPrivatePasteboard clearContents];
    [gPrivatePasteboard setString:text forType:NSPasteboardTypeString];
    vp_log_event(@"private_pasteboard", @{ @"length": @(text.length) });
}
