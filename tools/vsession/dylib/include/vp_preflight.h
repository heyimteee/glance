// Preflight: verify the manifest, the live hidden-mode invariant and the routing model before a
// scenario is allowed to run. Fails loudly; never silently degrades.
#ifndef VP_PREFLIGHT_H
#define VP_PREFLIGHT_H

#import <Foundation/Foundation.h>

NSDictionary *vp_preflight_run(void);

#endif
