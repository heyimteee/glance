// Virtual focus: the app behaves as active with a key window; WindowServer focus never moves.
// Cooperative activation is modelled faithfully (macOS 14+): -activate is declined unless another
// application yielded activation to us; -activateIgnoringOtherApps:YES is the measured escape hatch.
#ifndef VP_FOCUS_H
#define VP_FOCUS_H

#import <AppKit/AppKit.h>

void vp_focus_install(void);
void vp_focus_set_active(BOOL active);   // oracle/driver: force the virtual active state
void vp_focus_grant_activation(void);    // model a cooperative yield from the frontmost app
BOOL vp_focus_is_active(void);
NSWindow *vp_focus_key_window(void);

#endif
