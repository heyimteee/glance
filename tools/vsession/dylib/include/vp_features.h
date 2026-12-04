// Independent feature switches for bisecting behaviour changes. Default: every feature on.
// A value of "0" disables the feature; absent or any other value enables it.
#ifndef VP_FEATURES_H
#define VP_FEATURES_H

#import <Foundation/Foundation.h>

BOOL vp_feature_enabled(const char *name);

#endif
