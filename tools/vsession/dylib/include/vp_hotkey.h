// In-process Carbon hotkey emulation for the virtual session.
//
// Rune registers the hover-scoped Shelf paste chord with Carbon RegisterEventHotKey. A hidden
// run must never claim the user's real chord. We interpose registration (record it, return a
// fake ref, never call Carbon), and when a tagged key event matches an active registration we
// send kEventHotKeyPressed/Released to the recorded EventTarget exactly as the system would.
// Real (untagged) keys are already dropped by vp_events before this module sees them.
#ifndef VP_HOTKEY_H
#define VP_HOTKEY_H

#import <Foundation/Foundation.h>
#import <AppKit/AppKit.h>

void vp_hotkey_install(void);
BOOL vp_hotkey_handle_key(NSEvent *event);
NSArray<NSDictionary *> *vp_hotkey_state(void);

#endif
