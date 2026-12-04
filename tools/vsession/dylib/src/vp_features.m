#import "vp_features.h"
#import <stdio.h>
#import <stdlib.h>
#import <string.h>

BOOL vp_feature_enabled(const char *name) {
    char key[128];
    snprintf(key, sizeof key, "GLANCE_%s", name);
    const char *value = getenv(key);
    return value == NULL || strcmp(value, "0") != 0;
}
