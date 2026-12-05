// Tracking-area emulation: WindowServer derives mouseEntered/Exited from the real cursor, which
// never moves. Recompute tracking areas from the virtual cursor with AppKit's option semantics.
#ifndef VP_TRACKING_H
#define VP_TRACKING_H

#import <AppKit/AppKit.h>

void vp_tracking_install(void);
void vp_tracking_update(NSInteger routedWindow, NSEvent *source);

#endif
