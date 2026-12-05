#import "vp_install.h"
#import "vp_commands.h"
#import "vp_events.h"
#import "vp_features.h"
#import "vp_focus.h"
#import "vp_hidden.h"
#import "vp_hotkey.h"
#import "vp_pasteboard.h"
#import "vp_log.h"
#import "vp_manifest.h"
#import "vp_monitors.h"
#import "vp_state.h"
#import "vp_status.h"
#import "vp_tracking.h"

#import <AppKit/AppKit.h>
#import <stdlib.h>

__attribute__((constructor)) static void vp_install_constructor(void) {
    gVP.pid = getpid();
    gVP.routing_enabled = YES;
    gVP.hooks_ok = YES;
    const char *logPath = getenv("GLANCE_VPOINTER_LOG");
    vp_log_open(logPath ? @(logPath) : nil, getpid());

    BOOL manifest = vp_manifest_check();
    vp_log_event(@"manifest_checked", @{ @"ok": @(manifest) });

    if (getenv("GLANCE_VLEVELONLY")) {
        // Calibration-only injection: level funnels only, no virtual focus/event/filter hooks.
        vp_hidden_install();
        gVP.installed = YES;
        vp_log_event(@"installed_level_only", @{ @"raised": @(gVP.raised) });
        return;
    }

    // Prototype order: virtual focus first, then hidden support and the event filter.
    vp_hotkey_install();
    vp_pasteboard_install();
    if (vp_feature_enabled("VFOCUS")) vp_focus_install();
    vp_hidden_install();
    vp_events_install();
    if (vp_feature_enabled("VMONITORS")) vp_monitors_install();
    if (vp_feature_enabled("VTRACK")) vp_tracking_install();
    if (vp_feature_enabled("VSTATUS")) vp_status_install();
    vp_commands_install();

    gVP.installed = YES;
    vp_log_event(@"installed", @{
        @"manifest_ok": @(gVP.manifest_ok),
        @"hooks_ok": @(gVP.hooks_ok),
        @"hidden_hooks_ok": @(gVP.hidden_hooks_ok),
        @"hidden": @(gVP.hidden),
        @"focus": @(getenv("GLANCE_VFOCUS") != NULL),
        @"tracking": @(getenv("GLANCE_VTRACK") != NULL),
        @"fifo": @(getenv("GLANCE_VPOINTER_CMD") != NULL),
    });

    // A hidden-mode run whose visibility hooks did not install would show test windows to the
    // user. Refuse to start; never fall back to a visible run.
    if (getenv("GLANCE_VHIDDEN") && (!gVP.manifest_ok || !gVP.hidden_hooks_ok)) {
        vp_log_event(@"install_abort", @{
            @"reason": @"hidden_hooks_not_installed",
            @"manifest_ok": @(gVP.manifest_ok),
            @"hidden_hooks_ok": @(gVP.hidden_hooks_ok),
        });
        vp_log_close();
        _exit(70);
    }
}

void vp_install_all(void) { vp_install_constructor(); }
