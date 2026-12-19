// Capture the app's NSStatusItem so the harness can invoke its menu action without popping up a
// visible system menu (which is not a test window and must never appear while the user is present).
#ifndef VP_STATUS_H
#define VP_STATUS_H

#import <AppKit/AppKit.h>

void vp_status_install(void);
BOOL vp_status_invoke_menu_item(NSString *needle);

// Presses the captured status item's button in-process, asynchronously (the menu it opens runs a
// modal tracking loop on the main thread; the command must return first so later commands, e.g.
// tagged keys, can arrive). The in-process equivalent of an AX press on the menu extra: it opens
// the real menu and invokes no item. Stage sessions only (GLANCE_VINJECT=inproc); refused on the
// console, where the menu would appear on the user's screen. Returns whether it pressed.
BOOL vp_status_press(void);

#endif
