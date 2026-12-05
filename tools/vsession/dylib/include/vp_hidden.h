// Hidden mode: keep every window strictly below the lowest full-screen wallpaper layer by swapping
// the private NSWindow `_level` ivar only inside AppKit's own level-push funnels. The app's `level`
// property (what Glance sets and reads) is untouched; the intended level lives in a side table.
#ifndef VP_HIDDEN_H
#define VP_HIDDEN_H

#import <AppKit/AppKit.h>

void vp_hidden_install(void);
void vp_hidden_set_enabled(BOOL enabled);
BOOL vp_hidden_enabled(void);
void vp_hidden_enforce(void);
void vp_hidden_mark_dirty(void);
int vp_intended_level(NSWindow *window);   // AppKit level, un-swapped
BOOL vp_hidden_levels_ok(NSMutableArray *details);  // every visible window below the wallpaper
BOOL vp_hidden_band_fits(int *hidden_base, int *lowest_wallpaper);

#endif
