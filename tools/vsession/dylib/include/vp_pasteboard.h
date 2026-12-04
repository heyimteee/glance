// Private pasteboard for the virtual session.
//
// The production Shelf paste reads +[NSPasteboard generalPasteboard]. The hidden harness must
// never read or write the user's clipboard. After `private-paste <text>`, the dylib returns a
// private named pasteboard from +generalPasteboard for this test process only; the user's
// general pasteboard is untouched. The app's normal pasteboard code path still runs.
#ifndef VP_PASTEBOARD_H
#define VP_PASTEBOARD_H

#import <Foundation/Foundation.h>

void vp_pasteboard_install(void);
void vp_pasteboard_set_text(NSString *text);

#endif
