#include "vp_route.h"

// Measured on macOS 27.2.1 (2026-12-04): kCGMinimumWindowLevelKey = -2147483643. Kept as a
// constant so the pure model never links AppKit; the adapter compares it with
// CGWindowLevelForKey(kCGMinimumWindowLevelKey) in preflight and fails loudly on a mismatch.
#define VP_MEASURED_MIN_WINDOW_LEVEL (-2147483643)

int vp_pixel_route_decision(int measured, unsigned char alpha) {
    if (!measured) return -1;
    return alpha != 0 ? 1 : 0;
}

int vp_route_contains(const vp_candidate *c, vp_point p) {
    const double band = c->resizable ? 4.0 : 0.0;  // measured: 4 pt on every edge, resizable only
    const double min_x = c->frame.x - band;
    const double min_y = c->frame.y - band;
    const double max_x = c->frame.x + c->frame.width + band;
    const double max_y = c->frame.y + c->frame.height + band;
    // Half-open [min, max): the top-left row/column belongs to the window; the opposite edge does
    // not. WindowServer's own answer at y == top is the window (oracle, 2026-12-04).
    return p.x >= min_x && p.x < max_x && p.y >= min_y && p.y < max_y;
}

int vp_route_pick(const vp_candidate *candidates, size_t count, vp_point point,
                  int pixel_rule, vp_route_reason *reject_reason) {
    int best = -1;
    int best_level = 0;
    vp_route_reason reject = VP_REASON_NONE_OF_OURS;
    for (size_t i = 0; i < count; i++) {
        const vp_candidate *c = &candidates[i];
        if (!c->onscreen) {
            if (reject == VP_REASON_NONE_OF_OURS) reject = VP_REASON_CANDIDATE_OFFSCREEN;
            continue;
        }
        if (!vp_route_contains(c, point)) {
            if (reject == VP_REASON_NONE_OF_OURS) reject = VP_REASON_CANDIDATE_OUTSIDE;
            continue;
        }
        if (c->mouse_mode == VP_WS_MOUSE_IGNORE) {
            if (reject == VP_REASON_NONE_OF_OURS) reject = VP_REASON_CANDIDATE_IGNORES_MOUSE;
            continue;
        }
        if (c->mouse_mode == VP_WS_MOUSE_PER_PIXEL && pixel_rule && !c->pixel_alpha_hit) {
            if (reject == VP_REASON_NONE_OF_OURS) reject = VP_REASON_CANDIDATE_TRANSPARENT;
            continue;
        }
        if (best < 0 || c->intended_level > best_level) {
            best = (int)i;
            best_level = c->intended_level;
        }
    }
    if (reject_reason) *reject_reason = reject;
    return best;
}

vp_route_decision vp_route_decide(const vp_candidate *candidates, size_t count, vp_point point,
                                  int pixel_rule, const vp_ws_answer *ws,
                                  vp_focus_state focus, pid_t self_pid) {
    vp_route_decision d = { VP_ROUTE_NONE, -1, VP_REASON_NONE_OF_OURS };
    vp_route_reason reject = VP_REASON_NONE_OF_OURS;
    int best = vp_route_pick(candidates, count, point, pixel_rule, &reject);
    if (best < 0) {
        d.reason = reject;
        return d;
    }
    const int best_level = candidates[best].intended_level;
    if (ws->pid == self_pid) {
        d.kind = VP_ROUTE_OURS;
        d.candidate_index = best;
        d.reason = VP_REASON_WS_IS_SELF;
        return d;
    }
    if (ws->wid == 0) {
        d.kind = VP_ROUTE_OURS;
        d.candidate_index = best;
        d.reason = VP_REASON_WS_EMPTY;
        return d;
    }
    if (best_level > ws->level) {
        d.kind = VP_ROUTE_OURS;
        d.candidate_index = best;
        d.reason = VP_REASON_ABOVE_WS;
        return d;
    }
    if (focus.hidden && !focus.other_front && best_level < ws->level) {
        // Hidden windows intentionally sit below the user's windows. When the virtual focus is
        // ours, the routed click belongs to our window even though WindowServer's real front is
        // above it (the Discord-call case).
        d.kind = VP_ROUTE_OURS;
        d.candidate_index = best;
        d.reason = VP_REASON_HIDDEN_FRONT;
        return d;
    }
    if (best_level == ws->level) {
        if (!focus.other_front) {
            d.kind = VP_ROUTE_OURS;
            d.candidate_index = best;
            d.reason = VP_REASON_EQUAL_LEVEL_FRONT;
        } else {
            d.kind = VP_ROUTE_OTHER;
            d.reason = VP_REASON_EQUAL_LEVEL_BEHIND;
        }
        return d;
    }
    d.kind = VP_ROUTE_OTHER;
    d.reason = VP_REASON_BELOW_WS;
    return d;
}

int vp_route_in_hidden_band(int level, int hidden_base) {
    return level >= hidden_base && level < hidden_base + VP_HIDDEN_BAND;
}

int vp_route_hidden_base(void) { return VP_MEASURED_MIN_WINDOW_LEVEL; }

// Prototype semantics: hidden level = kCGMinimumWindowLevel + rank. Windows in this band are
// absent from CGWindowList .optionOnScreenOnly for a background app, which is why hidden-mode
// candidate collection uses the app's visible windows instead of that list. With at most 8
// ranks the top is base + 7, strictly below the lowest wallpaper layer (base + 17).
int vp_route_hidden_level(int hidden_base, int rank) { return hidden_base + rank; }

// Slot sub-bands partition the 16-level band into two disjoint 8-level ranges; slot 0 is
// exactly the pre-slot mapping. Clamp (never wrap) so slots >= 2 or negative slots cannot
// escape [base, base + VP_HIDDEN_BAND), keeping the top base + 15 below wallpaper base + 17.
int vp_route_hidden_slot_level(int hidden_base, int slot, int rank) {
    if (slot < 0) slot = 0;
    if (slot > VP_MAX_HIDDEN_SLOT) slot = VP_MAX_HIDDEN_SLOT;
    if (rank < 0) rank = 0;
    if (rank > 7) rank = 7;
    return hidden_base + slot * 8 + rank;
}

int vp_route_raised_level(int intended, int rank, int raised_base, int highest_user,
                          int lowest_kept, int system_cap) {
    if (intended > highest_user) return intended;   // panel/system-level windows keep theirs
    int level = raised_base + rank;
    if (level >= lowest_kept || level >= system_cap) return -1;
    return level;
}

int vp_route_intended_level(int appkit_level, int hidden_base, int has_recorded, int recorded) {
    if (!vp_route_in_hidden_band(appkit_level, hidden_base)) return appkit_level;
    return has_recorded ? recorded : appkit_level;
}

const char *vp_route_reason_name(vp_route_reason reason) {
    switch (reason) {
        case VP_REASON_WS_IS_SELF: return "ws_is_self";
        case VP_REASON_WS_EMPTY: return "ws_empty";
        case VP_REASON_ABOVE_WS: return "above_ws";
        case VP_REASON_EQUAL_LEVEL_FRONT: return "equal_level_front";
        case VP_REASON_EQUAL_LEVEL_BEHIND: return "equal_level_behind";
        case VP_REASON_HIDDEN_FRONT: return "hidden_front";
        case VP_REASON_BELOW_WS: return "below_ws";
        case VP_REASON_CANDIDATE_OFFSCREEN: return "candidate_offscreen";
        case VP_REASON_CANDIDATE_OUTSIDE: return "candidate_outside";
        case VP_REASON_CANDIDATE_IGNORES_MOUSE: return "candidate_ignores_mouse";
        case VP_REASON_CANDIDATE_TRANSPARENT: return "candidate_transparent";
        case VP_REASON_NONE_OF_OURS:
        default: return "none_of_ours";
    }
}
