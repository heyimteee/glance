// Capture the app's NSStatusItem so the harness can invoke its menu action without popping up a
// visible system menu (which is not a test window and must never appear while the user is present).
#ifndef VP_STATUS_H
#define VP_STATUS_H

#import <AppKit/AppKit.h>

void vp_status_install(void);
BOOL vp_status_invoke_menu_item(NSString *needle);

#endif
