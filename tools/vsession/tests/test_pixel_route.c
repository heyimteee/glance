/* REG-165: no trustworthy capture must fail the per-pixel route, never default to YES. */
#include <assert.h>
#include "vp_route.h"
int main(void) {
    assert(vp_pixel_route_decision(0, 255) == -1);
    assert(vp_pixel_route_decision(0, 0) == -1);
    assert(vp_pixel_route_decision(1, 255) == 1);
    assert(vp_pixel_route_decision(1, 0) == 0);
    return 0;
}
