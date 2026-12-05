// Shared process state for the virtual input session dylib.
#ifndef VP_STATE_H
#define VP_STATE_H

#import <AppKit/AppKit.h>

#include "vp_route.h"

typedef struct {
    NSPoint location;        // virtual cursor, AppKit screen coordinates (bottom-left origin)
    NSUInteger buttons;      // virtual pressed mouse buttons (NSEvent bitmask)
    BOOL active;             // virtual NSApp.isActive
    BOOL other_front;        // another app is virtually frontmost (after a resign)
    BOOL hidden;             // hidden mode: windows live below the wallpaper
    BOOL raised;             // visible calibration: our windows are mapped above user windows
    int raised_base;         // first WindowServer level for intended rank 0
    int raised_high_user;    // highest ordinary user window layer measured at start
    BOOL pixel_rule;         // per-pixel alpha participates in routing (GLANCE_VNOPIXEL disables)
    BOOL installed;
    BOOL manifest_ok;        // every private API matched its measured signature
    BOOL hooks_ok;           // every hook installed
    BOOL hidden_hooks_ok;    // the hidden-level funnels are installed (visibility safety)
    BOOL routing_enabled;    // false after a failed preflight: fail closed, never degrade silently
    FILE *log;
    unsigned long seq;
    unsigned long dropped;   // real (untagged) mouse/key events dropped
    unsigned long local;     // events delivered to our windows
    unsigned long global_fed;// events fed to global monitors
    unsigned long oracle_ok; // visible-mode oracle agreements
    unsigned long oracle_bad;
    unsigned long hide_fixes;
    unsigned long visible_before_fix;
    pid_t pid;
} vp_state;

extern vp_state gVP;

// A cooperative activation grant: the system telling us another application yielded to us. In
// hidden mode nothing can really yield, so the driver models the user gesture explicitly.
extern BOOL gVPActivationGrant;

#endif
