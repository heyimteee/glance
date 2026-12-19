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

// Delivers a tagged event to this process. Normally CGEventPostToPid(getpid()); with
// GLANCE_VINJECT=inproc (a Stage test session: macOS drops CGEventPostToPid for apps whose
// session is not on the console) it goes through this app's own event queue instead, where the
// dequeue hook handles it exactly like a posted event.
void vp_post_self(CGEventRef event);
BOOL vp_inject_inproc(void);
// Posts `event` through this app's own queue with source tag `tag`. AppKit's CGEvent -> NSEvent ->
// queue round trip keeps neither kCGEventSourceUserData nor a timestamp, so each injected event
// gets a unique timestamp and the dequeue hook looks its tag up by that. Thread-safe (the command
// FIFO calls it off the main thread so a modal menu loop cannot starve it).
BOOL vp_inject_event(CGEventRef event, int64_t tag);

// The event's own location in AppKit screen coordinates (not the driver-synced cursor).
NSPoint vp_event_screen_point(NSEvent *event);

#endif
