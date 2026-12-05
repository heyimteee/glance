#import "vp_pasteboard.h"
#import "vp_log.h"
#import "vp_swizzle.h"

#import <AppKit/AppKit.h>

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

void vp_pasteboard_set_text(NSString *text) {
    if (!gPrivatePasteboard) {
        gPrivatePasteboard = [NSPasteboard pasteboardWithName:
            @"com.heyimteee.glance.vsession.pasteboard"];
    }
    [gPrivatePasteboard clearContents];
    [gPrivatePasteboard setString:text forType:NSPasteboardTypeString];
    vp_log_event(@"private_pasteboard", @{ @"length": @(text.length) });
}
