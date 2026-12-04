// Global-monitor capture and feeding: when the virtual point is over another app, macOS delivers
// the event to addGlobalMonitorForEventsMatchingMask: handlers, not to this app's windows.
#ifndef VP_MONITORS_H
#define VP_MONITORS_H

#import <AppKit/AppKit.h>

void vp_monitors_install(void);
void vp_monitors_feed(NSEvent *event);
NSUInteger vp_monitors_count(void);

#endif
