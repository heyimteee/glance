#import "vp_ax.h"
#import "vp_log.h"
#import "vp_state.h"

#import <AppKit/AppKit.h>
#import <objc/message.h>

static NSString *vp_ax_string(id value) {
    if (!value) return @"";
    if ([value isKindOfClass:[NSString class]]) return value;
    if ([value isKindOfClass:[NSNumber class]]) return [value stringValue];
    if ([value isKindOfClass:[NSAttributedString class]]) return [value string];
    return [value description] ?: @"";
}

static void vp_ax_walk(NSView *view, NSWindow *window, NSMutableArray *out, NSInteger depth) {
    if (!view || depth > 80) return;
    NSString *identifier = view.identifier ?: @"";
    NSString *role = [view accessibilityRole] ?: @"";
    NSString *title = [view accessibilityLabel] ?: @"";
    NSString *value = vp_ax_string([view accessibilityValue]);
    BOOL hasActions = [view isKindOfClass:[NSControl class]] ||
                      [view respondsToSelector:@selector(performClick:)] ||
                      view.accessibilityRole != nil;
    if (identifier.length || (role.length && hasActions)) {
        NSRect inWindow = [view convertRect:view.bounds toView:nil];
        NSRect screen = [window convertRectToScreen:inWindow];
        double height = NSScreen.screens.firstObject.frame.size.height;
        NSMutableDictionary *entry = [@{
            @"id": identifier,
            @"role": role,
            @"title": title,
            @"value": value,
            @"class": NSStringFromClass(view.class) ?: @"?",
            @"frame": @[ @(screen.origin.x), @(height - (screen.origin.y + screen.size.height)),
                         @(screen.size.width), @(screen.size.height) ],
            @"depth": @(depth),
        } mutableCopy];
        if ([view isKindOfClass:[NSControl class]]) {
            NSControl *control = (NSControl *)view;
            entry[@"enabled"] = @(control.isEnabled);
            entry[@"control_value"] = @(control.intValue);
        }
        if ([view respondsToSelector:@selector(isHovered)]) {
            BOOL hovered = ((BOOL (*)(id, SEL))objc_msgSend)(view, @selector(isHovered));
            entry[@"hovered"] = @(hovered);
        }
        [out addObject:entry];
    }
    for (NSView *child in view.subviews) vp_ax_walk(child, window, out, depth + 1);
}

NSArray<NSDictionary *> *vp_ax_dump(void) {
    NSMutableArray *out = [NSMutableArray array];
    for (NSWindow *window in NSApp.windows) {
        if (!window.isVisible || !window.contentView) continue;
        vp_ax_walk(window.contentView, window, out, 0);
    }
    return out;
}

static void vp_scroll_walk(NSView *view, NSWindow *window, NSMutableArray *out) {
    if (!view || view.isHiddenOrHasHiddenAncestor) return;
    if ([view isKindOfClass:[NSScrollView class]]) {
        NSScrollView *scroll = (NSScrollView *)view;
        NSView *document = scroll.documentView;
        if (document) {
            NSRect inWindow = [view convertRect:view.bounds toView:nil];
            NSRect screen = [window convertRectToScreen:inWindow];
            double height = NSScreen.screens.firstObject.frame.size.height;
            NSRect doc = document.bounds;
            NSRect clip = scroll.contentView.bounds;
            [out addObject:@{
                @"x": @(screen.origin.x),
                @"y": @(height - (screen.origin.y + screen.size.height)),
                @"w": @(screen.size.width),
                @"h": @(screen.size.height),
                @"offset_y": @(clip.origin.y),
                @"max_y": @(MAX(0.0, doc.size.height - clip.size.height)),
                @"doc_h": @(doc.size.height),
                @"clip_h": @(clip.size.height),
            }];
        }
    }
    for (NSView *child in view.subviews) vp_scroll_walk(child, window, out);
}

NSArray<NSDictionary *> *vp_scroll_state(void) {
    NSMutableArray *out = [NSMutableArray array];
    for (NSWindow *window in NSApp.windows) {
        if (!window.isVisible || !window.contentView) continue;
        vp_scroll_walk(window.contentView, window, out);
    }
    return out;
}

static NSView *vp_ax_find_exact(NSView *view, NSString *needle) {
    if (!view) return nil;
    if ([view.identifier isEqualToString:needle]) return view;
    if ([[view accessibilityLabel] isEqualToString:needle]) return view;
    for (NSView *child in view.subviews) {
        NSView *match = vp_ax_find_exact(child, needle);
        if (match) return match;
    }
    return nil;
}

static NSView *vp_ax_find_view(NSString *needle, NSWindow **outWindow) {
    // Exact identifiers win over label text ("auto-switch" must not match "Auto-Switch Display").
    for (NSWindow *window in NSApp.windows) {
        if (!window.isVisible || !window.contentView) continue;
        NSView *exact = vp_ax_find_exact(window.contentView, needle);
        if (exact) {
            if (outWindow) *outWindow = window;
            return exact;
        }
    }
    for (NSWindow *window in NSApp.windows) {
        if (!window.isVisible || !window.contentView) continue;
        NSMutableArray *all = [NSMutableArray array];
        vp_ax_walk(window.contentView, window, all, 0);
        for (NSDictionary *entry in all) {
            NSString *haystack = [NSString stringWithFormat:@"%@ %@ %@ %@",
                                  entry[@"id"], entry[@"title"], entry[@"value"], entry[@"class"]];
            if ([haystack localizedCaseInsensitiveContainsString:needle]) {
                if (outWindow) *outWindow = window;
                // Walk again to return the view object by matching identifier/class/frame.
                __block NSView *match = nil;
                __block void (^walk)(NSView *);
                walk = ^(NSView *view) {
                    if (match) return;
                    NSString *identifier = view.identifier ?: @"";
                    NSString *title = [view accessibilityLabel] ?: @"";
                    NSString *value = vp_ax_string([view accessibilityValue]);
                    NSString *hay = [NSString stringWithFormat:@"%@ %@ %@ %@", identifier, title,
                                                              value, NSStringFromClass(view.class)];
                    if (identifier == entry[@"id"] && [hay localizedCaseInsensitiveContainsString:needle]) {
                        match = view;
                        return;
                    }
                    for (NSView *child in view.subviews) walk(child);
                };
                walk(window.contentView);
                if (match) return match;
            }
        }
    }
    return nil;
}

NSDictionary *vp_ax_find(NSString *needle) {
    NSWindow *window = nil;
    NSView *view = vp_ax_find_view(needle, &window);
    if (!view) return @{ @"found": @NO };
    NSRect inWindow = [view convertRect:view.bounds toView:nil];
    NSRect screen = [window convertRectToScreen:inWindow];
    double height = NSScreen.screens.firstObject.frame.size.height;
    NSMutableDictionary *result = [@{
        @"found": @YES,
        @"id": view.identifier ?: @"",
        @"title": [view accessibilityLabel] ?: @"",
        @"value": vp_ax_string([view accessibilityValue]),
        @"class": NSStringFromClass(view.class) ?: @"?",
        @"frame": @[ @(screen.origin.x), @(height - (screen.origin.y + screen.size.height)),
                     @(screen.size.width), @(screen.size.height) ],
    } mutableCopy];
    if ([view isKindOfClass:[NSControl class]]) {
        result[@"control_value"] = @(((NSControl *)view).intValue);
        result[@"enabled"] = @(((NSControl *)view).isEnabled);
    }
    if ([view respondsToSelector:@selector(isHovered)]) {
        BOOL hovered = ((BOOL (*)(id, SEL))objc_msgSend)(view, @selector(isHovered));
        result[@"hovered"] = @(hovered);
    }
    return result;
}

BOOL vp_ax_press(NSString *needle) {
    NSWindow *window = nil;
    NSView *view = vp_ax_find_view(needle, &window);
    if (!view) return NO;
    if ([view isKindOfClass:[NSControl class]]) {
        [(NSControl *)view performClick:nil];
        return YES;
    }
    if ([view respondsToSelector:@selector(performClick:)]) {
        ((void (*)(id, SEL, id))objc_msgSend)(view, @selector(performClick:), nil);
        return YES;
    }
    return NO;
}

NSDictionary *vp_ax_hit(double x, double y) {
    double height = NSScreen.screens.firstObject.frame.size.height;
    NSPoint appKit = NSMakePoint(x, height - y);
    for (NSWindow *window in NSApp.windows) {
        if (!window.isVisible || !window.contentView) continue;
        NSPoint local = [window convertPointFromScreen:appKit];
        NSView *view = [window.contentView hitTest:local];
        if (view) {
            return @{
                @"window": @(window.windowNumber),
                @"class": NSStringFromClass(view.class) ?: @"?",
                @"id": view.identifier ?: @"",
                @"value": vp_ax_string([view accessibilityValue]),
            };
        }
    }
    return @{ @"window": @0 };
}
