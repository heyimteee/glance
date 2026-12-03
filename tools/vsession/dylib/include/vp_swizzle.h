// Swizzling helpers that only install a hook when the measured signature matches.
#ifndef VP_SWIZZLE_H
#define VP_SWIZZLE_H

#import <Foundation/Foundation.h>
#import <objc/runtime.h>

BOOL vp_swizzle_instance(Class cls, SEL sel, IMP imp, IMP *orig, const char *expectedEncoding,
                         NSString *tag);
BOOL vp_swizzle_class(Class cls, SEL sel, IMP imp, IMP *orig, const char *expectedEncoding,
                      NSString *tag);

#endif
