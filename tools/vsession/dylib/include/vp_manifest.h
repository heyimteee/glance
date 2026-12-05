// Private API manifest and preflight. Every private symbol, selector, encoding, ivar and layout
// assumption used by the session is listed here; preflight verifies all of them AND runs a live
// self-test. A mismatch fails the run; it never silently degrades.
#ifndef VP_MANIFEST_H
#define VP_MANIFEST_H

#import <Foundation/Foundation.h>

NSArray<NSDictionary *> *vp_manifest_entries(void);
BOOL vp_manifest_check(void);   // false if any static entry does not match this OS

#endif
