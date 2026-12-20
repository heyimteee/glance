// Pure routing model for the Glance virtual input session.
//
// This is the part of the WindowServer emulation that must be provably right: given the point a
// real event would be at, our candidate windows (with the metadata WindowServer would use), the
// WindowServer's answer for other applications, and the virtual focus state, decide whether the
// event is delivered to one of our windows or only to the app's global monitors.
//
// No AppKit, no SkyLight, no globals: the adapter (vp_route_ws.m) samples the real system and
// this file decides. Unit tests live in tests/test_route.c and run on Linux and macOS.
#ifndef VP_ROUTE_H
#define VP_ROUTE_H

#include <stddef.h>
#include <stdint.h>
#include <sys/types.h>

typedef struct {
    double x;
    double y;
} vp_point;

typedef struct {
    double x;
    double y;
    double width;
    double height;
} vp_rect;

// WindowServer's measured mouse-acceptance state (SLSGetWindowTags, tagprobe 2026-12-04):
//   0x200 set  -> the window explicitly ignores the mouse (NSWindow.ignoresMouseEvents)
//   0x400 set  -> it accepts the mouse across its whole shape
//   neither    -> WindowServer uses per-pixel alpha (transparent pixels pass through)
typedef enum {
    VP_WS_MOUSE_IGNORE = 0,
    VP_WS_MOUSE_ACCEPT = 1,
    VP_WS_MOUSE_PER_PIXEL = 2,
} vp_mouse_mode;

// Per-pixel decision for the routing adapter: 1 = opaque/accepted, 0 = transparent, -1 =
// no trustworthy own-window capture (the route must fail loudly rather than assume accepted).
int vp_pixel_route_decision(int measured, unsigned char alpha);

typedef struct {
    uint32_t wid;
    vp_rect frame;        // WindowServer top-left global coordinates (pixels: points here)
    int intended_level;   // AppKit level before the hidden-band swap
    vp_mouse_mode mouse_mode;
    int resizable;        // NSWindowStyleMaskResizable: 4 pt resize band outside the frame
    int onscreen;         // present in CGWindowListCopyWindowInfo(.optionOnScreenOnly)
    int pixel_alpha_hit;  // per-pixel mode only: composited alpha at the point is non-zero
} vp_candidate;

typedef struct {
    uint32_t wid;         // 0 = WindowServer has no window at the point
    pid_t pid;            // owner pid of wid
    int level;            // WindowServer layer of wid
} vp_ws_answer;

typedef struct {
    int other_front;      // another application is virtually frontmost (after a resign)
    int hidden;           // hidden-tier routing: our windows are intentionally below user windows
} vp_focus_state;

typedef enum {
    VP_ROUTE_NONE = 0,    // no candidate window: deliver only to global monitors
    VP_ROUTE_OURS = 1,    // deliver to candidate_index
    VP_ROUTE_OTHER = 2,   // another application would receive it
} vp_route_kind;

typedef enum {
    VP_REASON_NONE_OF_OURS = 0,
    VP_REASON_WS_IS_SELF,
    VP_REASON_WS_EMPTY,
    VP_REASON_ABOVE_WS,
    VP_REASON_EQUAL_LEVEL_FRONT,
    VP_REASON_EQUAL_LEVEL_BEHIND,
    VP_REASON_HIDDEN_FRONT,
    VP_REASON_BELOW_WS,
    // Candidate rejection diagnostics (filled by vp_route_pick when nothing is deliverable).
    VP_REASON_CANDIDATE_OFFSCREEN,
    VP_REASON_CANDIDATE_OUTSIDE,
    VP_REASON_CANDIDATE_IGNORES_MOUSE,
    VP_REASON_CANDIDATE_TRANSPARENT,
} vp_route_reason;

typedef struct {
    vp_route_kind kind;
    int candidate_index;  // -1 when kind != VP_ROUTE_OURS
    vp_route_reason reason;
} vp_route_decision;

// WindowServer containment in top-left space, half-open like WindowServer itself ([min, max)).
// Resizable windows additionally accept events in the measured 4 pt resize band on every edge.
int vp_route_contains(const vp_candidate *candidate, vp_point point);

// Highest intended level wins. Candidates are supplied front-to-back among equal levels (the
// adapter passes NSApp.orderedWindows order), so an equal-level later candidate never replaces an
// earlier one. Returns the candidate index or -1.
int vp_route_pick(const vp_candidate *candidates, size_t count, vp_point point,
                  int pixel_rule, vp_route_reason *reject_reason);

// Full decision. `self_pid` is the test process pid.
vp_route_decision vp_route_decide(const vp_candidate *candidates, size_t count, vp_point point,
                                  int pixel_rule, const vp_ws_answer *ws,
                                  vp_focus_state focus, pid_t self_pid);

// Hidden mode moves a window's WindowServer level into a reserved band below every wallpaper
// window while AppKit's own `level` property keeps the app's intended value. Any level read back
// inside the band is the tool's artefact; the side table records the intended level at swap time.
//
// ADR 0013 addendum: the band is 16 levels so two disjoint 8-level slot sub-bands fit strictly
// below the wallpaper (slot 0 = base+0..7, slot 1 = base+8..15 < base+17).
#define VP_MAX_HIDDEN_SLOT 1
#define VP_HIDDEN_BAND 16
int vp_route_in_hidden_band(int level, int hidden_base);
int vp_route_hidden_base(void);
int vp_route_hidden_level(int hidden_base, int rank);
// ADR 0013: each parallel session slot owns an 8-level sub-band (base + slot*8 + rank, slots
// 0..=VP_MAX_HIDDEN_SLOT, ranks 0..7). Slots >= 2 or negative slots clamp to 0..=1 so the
// result always stays inside [base, base + VP_HIDDEN_BAND) and below wallpaper base + 17.
int vp_route_hidden_slot_level(int hidden_base, int slot, int rank);
int vp_route_intended_level(int appkit_level, int hidden_base, int has_recorded, int recorded);
int vp_route_raised_level(int intended, int rank, int raised_base, int highest_user,
                          int lowest_kept, int system_cap);

const char *vp_route_reason_name(vp_route_reason reason);

#endif
