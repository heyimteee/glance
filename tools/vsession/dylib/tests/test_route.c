// Unit tests for the pure routing model. Runs on Linux (clang/gcc) and macOS with no AppKit.
//
// Fixtures reproduce every routing rule measured on the Mac on 2026-12-04 (see
// tools/vsession/dylib/EVIDENCE.md and prototype/EVIDENCE.md):
//   * on-screen filter (AppKit isVisible can lie)
//   * WindowServer tag bits 0x200 / 0x400 / per-pixel alpha
//   * half-open top-left containment, including the top row
//   * 4 pt resize band on resizable windows only
//   * intended level from the hidden-band side table
//   * same-level tie order (front-to-back) and virtual front app
#include "../include/vp_route.h"

#include <stdio.h>
#include <string.h>

static int failures;
static int checks;

#define CHECK(cond, ...) do { \
    checks++; \
    if (!(cond)) { failures++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } \
} while (0)

#define NEAR(a, b) ((a) - (b) < 0.0001 && (b) - (a) < 0.0001)

static vp_candidate cand(double x, double y, double w, double h, int level) {
    vp_candidate c;
    memset(&c, 0, sizeof c);
    c.wid = 100;
    c.frame.x = x; c.frame.y = y; c.frame.width = w; c.frame.height = h;
    c.intended_level = level;
    c.mouse_mode = VP_WS_MOUSE_ACCEPT;
    c.onscreen = 1;
    c.pixel_alpha_hit = 1;
    return c;
}

static vp_ws_answer ws(uint32_t wid, pid_t pid, int level) {
    vp_ws_answer a = { wid, pid, level };
    return a;
}

static void test_containment(void) {
    // Recorded geometry: the 1800x1169 screen's notch window is 680x220 at WS (560,0); Settings is
    // 720x500 at WS (0,669) (bottom-left visible frame).
    vp_candidate notch = cand(560, 0, 680, 220, 25);
    CHECK(vp_route_contains(&notch, (vp_point){900, 0}), "top row must belong to the window");
    CHECK(vp_route_contains(&notch, (vp_point){560, 0}), "top-left corner inclusive");
    CHECK(vp_route_contains(&notch, (vp_point){1239.99, 219.99}), "inside max edge");
    CHECK(!vp_route_contains(&notch, (vp_point){1240, 100}), "max x is half-open");
    CHECK(!vp_route_contains(&notch, (vp_point){900, 220}), "max y is half-open");
    CHECK(!vp_route_contains(&notch, (vp_point){559.99, 100}), "left of min x");
    CHECK(!vp_route_contains(&notch, (vp_point){900, -0.01}), "above the top row");

    vp_candidate settings = cand(0, 669, 720, 500, 20);
    CHECK(vp_route_contains(&settings, (vp_point){0, 669}), "Settings top-left (its top edge)");
    CHECK(vp_route_contains(&settings, (vp_point){100, 796}), "sidebar row point used by hidden-flow");
    CHECK(vp_route_contains(&settings, (vp_point){719.9, 1168.9}), "bottom-right inside");
    CHECK(!vp_route_contains(&settings, (vp_point){720, 800}), "Settings x max half-open");
    CHECK(!vp_route_contains(&settings, (vp_point){100, 1169}), "Settings y max half-open");

    // 4 pt resize band, measured on every edge with the WindowServer oracle.
    vp_candidate resizable = cand(100, 100, 200, 100, 0);
    resizable.resizable = 1;
    CHECK(vp_route_contains(&resizable, (vp_point){96, 150}), "resize band left");
    CHECK(vp_route_contains(&resizable, (vp_point){303.9, 150}), "resize band right");
    CHECK(vp_route_contains(&resizable, (vp_point){150, 96}), "resize band top");
    CHECK(vp_route_contains(&resizable, (vp_point){150, 203.9}), "resize band bottom");
    CHECK(!vp_route_contains(&resizable, (vp_point){95.9, 150}), "outside resize band");
    vp_candidate fixed = cand(100, 100, 200, 100, 0);
    CHECK(!vp_route_contains(&fixed, (vp_point){96, 150}), "no band when not resizable");
    CHECK(!vp_route_contains(&fixed, (vp_point){150, 204}), "no band when not resizable (bottom)");
}

static void test_filters(void) {
    vp_candidate c = cand(100, 100, 200, 100, 0);
    vp_ws_answer none = ws(0, 0, 0);
    vp_focus_state front = {0};

    c.onscreen = 0;
    vp_route_decision d = vp_route_decide(&c, 1, (vp_point){150, 150}, 1, &none, front, 4242);
    CHECK(d.kind == VP_ROUTE_NONE, "off-screen candidate must not receive events");
    CHECK(d.reason == VP_REASON_CANDIDATE_OFFSCREEN, "offscreen reason, got %s", vp_route_reason_name(d.reason));

    c = cand(100, 100, 200, 100, 0);
    c.mouse_mode = VP_WS_MOUSE_IGNORE;
    d = vp_route_decide(&c, 1, (vp_point){150, 150}, 1, &none, front, 4242);
    CHECK(d.kind == VP_ROUTE_NONE, "tag 0x200 (ignore) must not receive events");
    CHECK(d.reason == VP_REASON_CANDIDATE_IGNORES_MOUSE, "ignore reason");

    c = cand(100, 100, 200, 100, 0);
    c.mouse_mode = VP_WS_MOUSE_ACCEPT;
    d = vp_route_decide(&c, 1, (vp_point){150, 150}, 1, &none, front, 4242);
    CHECK(d.kind == VP_ROUTE_OURS && d.candidate_index == 0, "tag 0x400 accepts");

    // Neither tag bit: per-pixel alpha decides. A transparent pixel passes through.
    c = cand(100, 100, 200, 100, 0);
    c.mouse_mode = VP_WS_MOUSE_PER_PIXEL;
    c.pixel_alpha_hit = 0;
    d = vp_route_decide(&c, 1, (vp_point){150, 150}, 1, &none, front, 4242);
    CHECK(d.kind == VP_ROUTE_NONE, "transparent per-pixel point passes through");
    CHECK(d.reason == VP_REASON_CANDIDATE_TRANSPARENT, "transparent reason");
    c.pixel_alpha_hit = 1;
    d = vp_route_decide(&c, 1, (vp_point){150, 150}, 1, &none, front, 4242);
    CHECK(d.kind == VP_ROUTE_OURS, "opaque per-pixel point accepts");
    c.pixel_alpha_hit = 0;
    d = vp_route_decide(&c, 1, (vp_point){150, 150}, 0, &none, front, 4242);
    CHECK(d.kind == VP_ROUTE_OURS, "pixel rule disabled: per-pixel window accepted");

    d = vp_route_decide(NULL, 0, (vp_point){150, 150}, 1, &none, front, 4242);
    CHECK(d.kind == VP_ROUTE_NONE && d.reason == VP_REASON_NONE_OF_OURS, "no candidates");
}

static void test_levels_and_ties(void) {
    vp_focus_state front = {0};
    vp_focus_state other = {1};
    vp_point p = {150, 150};

    // Candidate above the WindowServer answer wins regardless of virtual focus.
    vp_candidate high = cand(100, 100, 200, 100, 25);
    vp_ws_answer low_ws = ws(77, 999, 0);
    vp_route_decision d = vp_route_decide(&high, 1, p, 1, &low_ws, other, 4242);
    CHECK(d.kind == VP_ROUTE_OURS && d.reason == VP_REASON_ABOVE_WS, "higher level wins");
    vp_candidate below = cand(100, 100, 200, 100, -1);
    d = vp_route_decide(&below, 1, p, 1, &low_ws, front, 4242);
    CHECK(d.kind == VP_ROUTE_OTHER && d.reason == VP_REASON_BELOW_WS, "lower level loses");

    // Same level: the virtually frontmost app wins; when another app is front, it loses.
    vp_candidate same = cand(100, 100, 200, 100, 0);
    vp_ws_answer same_ws = ws(77, 999, 0);
    d = vp_route_decide(&same, 1, p, 1, &same_ws, front, 4242);
    CHECK(d.kind == VP_ROUTE_OURS && d.reason == VP_REASON_EQUAL_LEVEL_FRONT, "same level, we front");
    d = vp_route_decide(&same, 1, p, 1, &same_ws, other, 4242);
    CHECK(d.kind == VP_ROUTE_OTHER && d.reason == VP_REASON_EQUAL_LEVEL_BEHIND, "same level, other front");

    // WindowServer already says us (or nothing): deliver to our best candidate.
    vp_ws_answer ours = ws(100, 4242, 0);
    d = vp_route_decide(&same, 1, p, 1, &ours, other, 4242);
    CHECK(d.kind == VP_ROUTE_OURS && d.reason == VP_REASON_WS_IS_SELF, "WS owner is us");
    vp_ws_answer empty = ws(0, 0, 0);
    d = vp_route_decide(&same, 1, p, 1, &empty, other, 4242);
    CHECK(d.kind == VP_ROUTE_OURS && d.reason == VP_REASON_WS_EMPTY, "WS empty");

    // Equal levels: first candidate in front-to-back order wins; a later one never replaces it.
    vp_candidate ties[2] = { cand(100, 100, 200, 100, 0), cand(100, 100, 200, 100, 0) };
    ties[0].wid = 11; ties[1].wid = 12;
    vp_ws_answer other_ws = ws(77, 999, 0);
    d = vp_route_decide(ties, 2, p, 1, &other_ws, front, 4242);
    CHECK(d.kind == VP_ROUTE_OURS && d.candidate_index == 0, "same-level tie keeps orderedWindows order");
    // Higher level later in the array still wins (levels beat order).
    ties[1].intended_level = 1;
    d = vp_route_decide(ties, 2, p, 1, &other_ws, other, 4242);
    CHECK(d.kind == VP_ROUTE_OURS && d.candidate_index == 1, "highest level wins even when later");
    // First candidate filtered out (offscreen) -> the second becomes the best.
    ties[0].onscreen = 0;
    ties[1].intended_level = 0;
    d = vp_route_decide(ties, 2, p, 1, &other_ws, front, 4242);
    CHECK(d.kind == VP_ROUTE_OURS && d.candidate_index == 1, "filtering promotes the next candidate");
}

static void test_hidden_band(void) {
    int base = vp_route_hidden_base();
    CHECK(base == -2147483643, "measured minimum window level");
    CHECK(vp_route_hidden_base() == base, "constant stable");
    CHECK(vp_route_in_hidden_band(base, base), "base inside");
    CHECK(vp_route_in_hidden_band(base + 3, base), "rank inside");
    CHECK(!vp_route_in_hidden_band(base + VP_HIDDEN_BAND, base), "band end exclusive");
    CHECK(!vp_route_in_hidden_band(base - 1, base), "below band");
    CHECK(vp_route_hidden_level(base, 3) == base + 3, "hidden level = base + rank");

    // While a window's AppKit level reads inside the band (a menu window reports WindowServer's
    // level), the side table's recorded intended level is authoritative.
    CHECK(vp_route_intended_level(base + 2, base, 1, 25) == 25, "side table wins inside band");
    CHECK(vp_route_intended_level(base + 2, base, 0, 0) == base + 2, "no record: raw level");
    CHECK(vp_route_intended_level(25, base, 1, 25) == 25, "outside band: AppKit level");
}

// The actual wallpaper stack recorded on macOS 27.2.1 (fixtures/windowserver-stack-2026-12-04.json):
// wallpaper -2147483624/-2147483625, WindowServer backdrop -2147483626, desktop -2147483623.
static void test_wallpaper_stack_fixture(void) {
    const int lowest_fullscreen_wallpaper = -2147483626;
    const int base = vp_route_hidden_base();
    // The app has at most a handful of distinct levels; every hidden rank must stay strictly below
    // the lowest wallpaper window. Preflight checks this against the live stack.
    for (int rank = 0; rank < 16; rank++) {
        CHECK(vp_route_hidden_level(base, rank) < lowest_fullscreen_wallpaper,
              "hidden rank %d (%d) below wallpaper %d", rank, vp_route_hidden_level(base, rank),
              lowest_fullscreen_wallpaper);
    }
    CHECK(!(vp_route_hidden_level(base, 17) < lowest_fullscreen_wallpaper),
          "rank 15 would collide with the wallpaper stack: the band must be re-measured");
}

int main(void) {
    test_containment();
    test_filters();
    test_levels_and_ties();
    test_hidden_band();
    test_wallpaper_stack_fixture();
    printf("route tests: %d checks, %d failures\n", checks, failures);
    // REG-177: a test panel at level 27 must not claim the Finder menu-bar row.
    {
        vp_candidate menu = { .wid = 9, .frame = { 560, 0, 680, 220 },
                              .intended_level = 27, .mouse_mode = VP_WS_MOUSE_ACCEPT,
                              .onscreen = 1, .pixel_alpha_hit = 1 };
        vp_ws_answer finder = { 107260, 658, 24 };
        vp_route_decision d = vp_route_decide(&menu, 1, (vp_point){ 986, 0 }, 1,
                                              &finder, (vp_focus_state){ 1 }, 100);
        CHECK(d.kind == VP_ROUTE_OTHER && d.reason == VP_REASON_MENU_BAR,
              "menu-bar row must route to Finder");
        vp_ws_answer self = { 144915, 100, 27 };
        d = vp_route_decide(&menu, 1, (vp_point){ 986, 8 }, 1, &self,
                            (vp_focus_state){ 1 }, 100);
        CHECK(d.kind == VP_ROUTE_OURS, "panel row below the menu bar remains ours");
    }

    return failures == 0 ? 0 : 1;
}
