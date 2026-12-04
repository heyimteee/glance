// Own-window capture (WindowServer, no Screen Recording permission; works hidden).
#ifndef VP_CAPTURE_H
#define VP_CAPTURE_H

#import <AppKit/AppKit.h>

// Captures one window (or all visible windows when which == nil) into dir as PNG, logging a
// JSON event per window with size, coverage, luminance and WindowServer alpha.
void vp_capture_windows(NSString *which, NSString *dir);

#endif
