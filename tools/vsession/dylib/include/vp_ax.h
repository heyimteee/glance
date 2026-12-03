// In-process accessibility observer. The real AX server does not expose a below-wallpaper window
// of a background app (measured: AXWindows is empty), so the harness reads the same AppKit
// accessibility properties directly from the app's view tree. Read-only unless `ax-press` is used.
#ifndef VP_AX_H
#define VP_AX_H

#import <Foundation/Foundation.h>

NSArray<NSDictionary *> *vp_ax_dump(void);
NSArray<NSDictionary *> *vp_scroll_state(void);
NSDictionary *vp_ax_find(NSString *needle);
BOOL vp_ax_press(NSString *needle);
NSDictionary *vp_ax_hit(double x, double y);

#endif
