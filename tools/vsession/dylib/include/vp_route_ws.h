// Adapter between the live system (AppKit/SkyLight/CoreGraphics) and the pure routing model.
#ifndef VP_ROUTE_WS_H
#define VP_ROUTE_WS_H

#import <AppKit/AppKit.h>

#include "vp_route.h"

// WindowServer's answer for a point in top-left global coordinates.
void vp_ws_answer_at(CGPoint topLeftPoint, vp_ws_answer *answer);

// WindowServer level of a window id (INT_MIN when unknown).
int vp_ws_window_level(uint32_t wid);

// Lowest full-screen wallpaper/backdrop layer currently on screen (INT_MIN if none).
int vp_lowest_wallpaper_layer(void);

// Mouse-acceptance state from SLSGetWindowTags (tag bits 0x200/0x400/neither).
vp_mouse_mode vp_window_mouse_mode(NSWindow *window);

// Per-pixel alpha at a top-left point from the app's own capture (no permission needed).
BOOL vp_pixel_takes_mouse(NSWindow *window, CGPoint topLeftPoint);

// Decide where an event at an AppKit screen point goes. Returns the target window or nil.
NSWindow *vp_route_at(NSPoint appKitPoint, NSString **reason);

// Whether WindowServer has this window on screen for our process.
BOOL vp_window_is_onscreen(NSWindow *window);

#endif
