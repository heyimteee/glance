// Event dequeue hooks: drop real input, deliver tagged events, route RAW events, feed global
// monitors. Hooks both -[NSApplication nextEventMatchingMask:...] and the private
// -[NSApplication _nextEventMatchingEventMask:...] twin used by menu/tracking loops.
#ifndef VP_EVENTS_H
#define VP_EVENTS_H

#import <AppKit/AppKit.h>

BOOL vp_events_install(void);

// Current virtual cursor in AppKit screen coordinates.
NSPoint vp_virtual_location(void);
NSUInteger vp_virtual_buttons(void);

#endif
