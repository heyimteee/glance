#import "vp_commands.h"
#import "vp_ax.h"
#import "vp_capture.h"
#import "vp_events.h"
#import "vp_focus.h"
#import "vp_hotkey.h"
#import "vp_pasteboard.h"
#import "vp_hidden.h"
#import "vp_log.h"
#import "vp_manifest.h"
#import "vp_preflight.h"
#import "vp_route_ws.h"
#import "vp_status.h"
#import "vp_sky.h"
#import "vp_state.h"

#import <AppKit/AppKit.h>
#import <errno.h>
#import <sys/stat.h>
#import <unistd.h>

static NSMutableArray *gTestWindows;

static NSString *vp_window_state(NSWindow *window) {
    return [NSString stringWithFormat:@"%@", @{
        @"window": @(window.windowNumber),
        @"class": NSStringFromClass(window.class) ?: @"?",
        @"visible": @(window.isVisible),
        @"onscreen": @(vp_window_is_onscreen(window)),
            @"occlusion": @((window.occlusionState & NSWindowOcclusionStateVisible) != 0),
        @"level": @(window.level),
        @"intended_level": @(vp_intended_level(window)),
        @"alpha": @(window.alphaValue),
        @"opaque": @(window.isOpaque),
        @"ignores_mouse": @(window.ignoresMouseEvents),
        @"key": @(window.isKeyWindow),
        @"main": @(window.isMainWindow),
        @"frame": NSStringFromRect(window.frame),
    }];
}

static NSDictionary *vp_state_snapshot(void) {
    NSMutableArray *windows = [NSMutableArray array];
    for (NSWindow *window in NSApp.windows) {
        if (window.windowNumber <= 0) continue;
        [windows addObject:@{
            @"window": @(window.windowNumber),
            @"class": NSStringFromClass(window.class) ?: @"?",
            @"visible": @(window.isVisible),
            @"onscreen": @(vp_window_is_onscreen(window)),
            @"occlusion": @((window.occlusionState & NSWindowOcclusionStateVisible) != 0),
            @"level": @(window.level),
            @"intended_level": @(vp_intended_level(window)),
            @"alpha": @(window.alphaValue),
            @"ignores_mouse": @(window.ignoresMouseEvents),
            @"key": @(window.isKeyWindow),
            @"main": @(window.isMainWindow),
            @"frame": NSStringFromRect(window.frame),
        }];
    }
    NSResponder *first = NSApp.keyWindow.firstResponder;
    return @{
        @"active": @(NSApp.isActive),
        @"other_front": @(gVP.other_front),
        @"key_window": @(NSApp.keyWindow.windowNumber),
        @"main_window": @(NSApp.mainWindow.windowNumber),
        @"first_responder": first ? NSStringFromClass(first.class) : @"-",
        @"hidden": @(gVP.hidden),
        @"routing_enabled": @(gVP.routing_enabled),
        @"activation_grant": @(gVPActivationGrant),
        @"monitors": @(0),
        @"windows": windows,
        @"cursor": NSStringFromPoint(vp_virtual_location()),
        @"buttons": @(vp_virtual_buttons()),
    };
}

static NSDictionary *vp_stats_snapshot(void) {
    return @{
        @"dropped": @(gVP.dropped),
        @"local": @(gVP.local),
        @"global": @(gVP.global_fed),
        @"oracle_ok": @(gVP.oracle_ok),
        @"oracle_bad": @(gVP.oracle_bad),
        @"hide_fixes": @(gVP.hide_fixes),
        @"visible_before_fix": @(gVP.visible_before_fix),
        @"manifest_ok": @(gVP.manifest_ok),
        @"hooks_ok": @(gVP.hooks_ok),
        @"routing_enabled": @(gVP.routing_enabled),
    };
}

static BOOL vp_command(NSString *line, NSDictionary **result) {
    NSMutableArray *tokens = [[line componentsSeparatedByCharactersInSet:
                                  [NSCharacterSet whitespaceCharacterSet]] mutableCopy];
    [tokens removeObject:@""];
    if (!tokens.count) return NO;
    unsigned long long commandID = 0;
    if ([tokens[0] rangeOfCharacterFromSet:[NSCharacterSet decimalDigitCharacterSet]].location == 0 &&
        [tokens[0] longLongValue] > 0) {
        commandID = [tokens[0] longLongValue];
        [tokens removeObjectAtIndex:0];
    }
    if (!tokens.count) return NO;
    NSString *verb = tokens[0];
    NSMutableDictionary *out = [NSMutableDictionary dictionary];
    out[@"id"] = @(commandID);
    out[@"verb"] = verb;
    BOOL ok = YES;

    if ([verb isEqualToString:@"preflight"]) {
        out[@"result"] = vp_preflight_run();
    } else if ([verb isEqualToString:@"normal-window"]) {
        NSWindow *window = [[NSWindow alloc]
            initWithContentRect:NSMakeRect(40, 40, 800, 560)
                      styleMask:NSWindowStyleMaskTitled
                        backing:NSBackingStoreBuffered
                          defer:NO];
        window.title = @"Glance Normal Window";
        window.level = (getenv("GLANCE_SETTINGS_ABOVE_DISCORD") || getenv("GLANCE_REAL_INPUT_ABOVE_USER"))
                           ? NSFloatingWindowLevel + 1
                           : NSNormalWindowLevel;
        window.opaque = YES;
        window.ignoresMouseEvents = NO;
        [window orderFrontRegardless];
        if (!gTestWindows) gTestWindows = [NSMutableArray array];
        [gTestWindows addObject:window];
        out[@"result"] = @{ @"window": @(window.windowNumber),
                            @"frame": NSStringFromRect(window.frame),
                            @"level": @(window.level) };
    } else if ([verb isEqualToString:@"state"]) {
        out[@"result"] = vp_state_snapshot();
    } else if ([verb isEqualToString:@"stats"]) {
        out[@"result"] = vp_stats_snapshot();
    } else if ([verb isEqualToString:@"manifest"]) {
        out[@"result"] = vp_manifest_entries();
    } else if ([verb isEqualToString:@"capture"] && tokens.count >= 3) {
        vp_capture_windows(tokens[1], tokens[2]);
        out[@"result"] = @{ @"dir": tokens[2], @"which": tokens[1] };
    } else if ([verb isEqualToString:@"alpha"] && tokens.count >= 2) {
        for (NSWindow *window in NSApp.windows) window.alphaValue = [tokens[1] doubleValue];
        out[@"result"] = @{ @"alpha": @([tokens[1] doubleValue]) };
    } else if ([verb isEqualToString:@"level"] && tokens.count >= 2) {
        for (NSWindow *window in NSApp.windows) {
            if (window.isVisible) [window setLevel:[tokens[1] integerValue]];
        }
        out[@"result"] = @{ @"level": @([tokens[1] integerValue]) };
    } else if ([verb isEqualToString:@"ax-dump"]) {
        out[@"result"] = vp_ax_dump();
    } else if ([verb isEqualToString:@"scroll-state"]) {
        out[@"result"] = vp_scroll_state();
    } else if ([verb isEqualToString:@"hotkey-state"]) {
        out[@"result"] = vp_hotkey_state();
    } else if ([verb isEqualToString:@"private-paste"] && tokens.count >= 2) {
        NSString *text = [[tokens subarrayWithRange:NSMakeRange(1, tokens.count - 1)]
            componentsJoinedByString:@" "];
        vp_pasteboard_set_text(text);
        out[@"result"] = @{ @"length": @(text.length) };
    } else if ([verb isEqualToString:@"ax-find"] && tokens.count >= 2) {
        NSString *needle = [[tokens subarrayWithRange:NSMakeRange(1, tokens.count - 1)]
            componentsJoinedByString:@" "];
        out[@"result"] = vp_ax_find(needle);
    } else if ([verb isEqualToString:@"ax-press"] && tokens.count >= 2) {
        NSString *needle = [[tokens subarrayWithRange:NSMakeRange(1, tokens.count - 1)]
            componentsJoinedByString:@" "];
        out[@"result"] = @{ @"pressed": @(vp_ax_press(needle)) };
    } else if ([verb isEqualToString:@"ax-hit"] && tokens.count >= 3) {
        out[@"result"] = vp_ax_hit([tokens[1] doubleValue], [tokens[2] doubleValue]);
    } else if ([verb isEqualToString:@"status-press"]) {
        out[@"result"] = @{ @"pressed": @(vp_status_press()) };
    } else if ([verb isEqualToString:@"menu-action"] && tokens.count >= 2) {
        NSString *needle = [[tokens subarrayWithRange:NSMakeRange(1, tokens.count - 1)]
            componentsJoinedByString:@" "];
        BOOL invoked = vp_status_invoke_menu_item(needle);
        out[@"result"] = @{ @"invoked": @(invoked), @"item": needle };
    } else if ([verb isEqualToString:@"makekey"] && tokens.count >= 2) {
        NSWindow *window = [NSApp windowWithWindowNumber:(NSInteger)[tokens[1] longLongValue]];
        if (window) {
            [window makeKeyWindow];
            [window orderFrontRegardless];
        }
        out[@"result"] = @{ @"window": @([tokens[1] longLongValue]),
                            @"key": @(window.isKeyWindow) };
    } else if ([verb isEqualToString:@"settings-resize"] && tokens.count >= 3) {
        // Harness-only stand-in for a user dragging the Settings edge: resize the live native
        // window so a scenario can prove the product keeps that size across `reopen()`.
        NSWindow *settings = nil;
        for (NSWindow *window in NSApp.windows) {
            if ([NSStringFromClass(window.class) containsString:@"Settings"]) {
                settings = window;
                break;
            }
        }
        if (settings) {
            NSRect frame = settings.frame;
            frame.size = NSMakeSize([tokens[1] doubleValue], [tokens[2] doubleValue]);
            [settings setFrame:frame display:YES];
        }
        out[@"result"] = @{ @"found": @(settings != nil),
                            @"width": @(settings ? settings.frame.size.width : 0),
                            @"height": @(settings ? settings.frame.size.height : 0) };
    } else if ([verb isEqualToString:@"hide"] && tokens.count >= 2) {
        vp_hidden_set_enabled([tokens[1] isEqualToString:@"on"]);
        out[@"result"] = @{ @"hidden": @(vp_hidden_enabled()) };
    } else if ([verb isEqualToString:@"enforce"]) {
        vp_hidden_enforce();
        out[@"result"] = vp_stats_snapshot();
    } else if ([verb isEqualToString:@"resign"]) {
        vp_focus_set_active(NO);
        out[@"result"] = @{ @"active": @(NO) };
    } else if ([verb isEqualToString:@"activate"]) {
        vp_focus_set_active(YES);
        out[@"result"] = @{ @"active": @(YES) };
    } else if ([verb isEqualToString:@"grant-activation"]) {
        vp_focus_grant_activation();
        out[@"result"] = @{ @"granted": @(YES) };
    } else if ([verb isEqualToString:@"route"] && tokens.count >= 3) {
        CGFloat height = NSScreen.screens.firstObject.frame.size.height;
        NSPoint point = NSMakePoint([tokens[1] doubleValue], height - [tokens[2] doubleValue]);
        NSString *why = nil;
        NSWindow *target = vp_route_at(point, &why);
        vp_ws_answer ws;
        vp_ws_answer_at(CGPointMake([tokens[1] doubleValue], [tokens[2] doubleValue]), &ws);
        out[@"result"] = @{
            @"target": target ? @(target.windowNumber) : @0,
            @"why": why ?: @"",
            @"ws_wid": @(ws.wid),
            @"ws_pid": @(ws.pid),
            @"ws_level": @(ws.level),
        };
    } else if ([verb isEqualToString:@"pixel"] && tokens.count >= 4) {
        uint32_t wid = (uint32_t)[tokens[1] longLongValue];
        NSWindow *window = [NSApp windowWithWindowNumber:wid];
        CGPoint point = CGPointMake([tokens[2] doubleValue], [tokens[3] doubleValue]);
        BOOL hit = window ? vp_pixel_takes_mouse(window, point) : NO;
        out[@"result"] = @{ @"window": @(wid), @"x": @(point.x), @"y": @(point.y),
                            @"alpha_hit": @(hit) };
    } else if ([verb isEqualToString:@"tags"] && tokens.count >= 2) {
        uint64_t tags[2] = { 0, 0 };
        uint32_t wid = (uint32_t)[tokens[1] longLongValue];
        if (gSky.get_tags) gSky.get_tags(gSky.main_cid(), wid, tags, 64);
        out[@"result"] = @{ @"window": @(wid), @"tags0": @(tags[0]), @"tags1": @(tags[1]) };
    } else if ([verb isEqualToString:@"inject-cg"] && tokens.count >= 3) {
        // In-process delivery for off-console (Stage) sessions: the driver serialises the exact
        // CGEvent it would have posted with CGEventPostToPid, plus its source tag (serialisation
        // does not keep kCGEventSourceUserData).
        int64_t tag = [tokens[1] longLongValue];
        NSData *data = [[NSData alloc] initWithBase64EncodedString:tokens[2] options:0];
        CGEventRef event = data ? CGEventCreateFromData(NULL, (__bridge CFDataRef)data) : NULL;
        if (event) {
            BOOL posted = vp_inject_event(event, tag);
            out[@"result"] = @{ @"type": @(CGEventGetType(event)), @"posted": @(posted) };
            ok = posted;
            CFRelease(event);
        } else {
            ok = NO;
            out[@"error"] = @"bad_event_data";
        }
    } else if ([verb isEqualToString:@"windows"]) {
        NSMutableArray *windows = [NSMutableArray array];
        for (NSWindow *window in NSApp.windows) {
            if (window.windowNumber <= 0) continue;
            [windows addObject:@{
                @"window": @(window.windowNumber),
                @"class": NSStringFromClass(window.class) ?: @"?",
                @"visible": @(window.isVisible),
                @"level": @(window.level),
                @"intended_level": @(vp_intended_level(window)),
                @"frame": NSStringFromRect(window.frame),
            }];
        }
        out[@"result"] = windows;
    } else {
        ok = NO;
        out[@"error"] = @"unknown_command";
    }
    *result = out;
    return ok;
}

static void vp_command_line(NSString *line) {
    vp_log_event(@"cmd_received", @{ @"line": line });
    NSDictionary *result = nil;
    BOOL ok = vp_command(line, &result);
    NSMutableDictionary *done = [result mutableCopy] ?: [NSMutableDictionary dictionary];
    done[@"ok"] = @(ok);
    vp_log_event(@"cmd_done", done);
}

void vp_commands_install(void) {
    const char *path = getenv("GLANCE_VPOINTER_CMD");
    if (!path) {
        vp_log_event(@"commands_disabled", @{ @"reason": @"no_fifo_path" });
        return;
    }
    unlink(path);
    if (mkfifo(path, 0600) != 0) {
        vp_log_event(@"commands_failed", @{ @"path": @(path), @"errno": @(errno) });
        return;
    }
    NSString *fifo = @(path);
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
        for (;;) {
            FILE *file = fopen(path, "r");
            if (!file) return;
            char buffer[4096];
            while (fgets(buffer, sizeof buffer, file)) {
                NSString *line = [[NSString stringWithUTF8String:buffer]
                    stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
                if (!line.length) continue;
                // Injected input must not wait for the main thread: a modal menu tracking loop
                // holds it until exactly these events arrive. Everything else runs on main.
                if ([line rangeOfString:@" inject-cg "].location != NSNotFound ||
                    [line hasPrefix:@"inject-cg "]) {
                    vp_command_line(line);
                } else {
                    dispatch_sync(dispatch_get_main_queue(), ^{ vp_command_line(line); });
                }
            }
            fclose(file);
        }
    });
    vp_log_event(@"commands_installed", @{ @"fifo": fifo });
}
