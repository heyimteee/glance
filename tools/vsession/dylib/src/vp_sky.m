#import "vp_sky.h"
#import "vp_log.h"

#import <dlfcn.h>

vp_sky_api gSky;
vp_fn_set_window_location gCGSetWindowLocation;

BOOL vp_sky_load(void) {
    if (gSky.loaded) return gSky.main_cid && gSky.find_window && gSky.conn_pid && gSky.get_tags &&
                               gSky.set_level && gSky.get_level;
    gSky.handle = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight",
                         RTLD_NOW);
    if (!gSky.handle) {
        const char *error = dlerror();
        vp_log_event(@"manifest_fail", @{ @"entry": @"SkyLight.framework",
                                          @"error": error ? [NSString stringWithUTF8String:error]
                                                          : @"dlopen failed" });
        return NO;
    }
    gSky.main_cid = (vp_fn_main_cid)dlsym(gSky.handle, "SLSMainConnectionID");
    gSky.find_window = (vp_fn_find_window)dlsym(gSky.handle, "SLSFindWindowAndOwner");
    gSky.conn_pid = (vp_fn_conn_pid)dlsym(gSky.handle, "SLSConnectionGetPID");
    gSky.get_tags = (vp_fn_get_tags)dlsym(gSky.handle, "SLSGetWindowTags");
    gSky.set_level = (vp_fn_set_level)dlsym(gSky.handle, "SLSSetWindowLevel");
    gSky.get_level = (vp_fn_get_level)dlsym(gSky.handle, "SLSGetWindowLevel");
    gSky.loaded = 1;
    BOOL ok = gSky.main_cid && gSky.find_window && gSky.conn_pid && gSky.get_tags &&
              gSky.set_level && gSky.get_level;
    if (!ok) {
        vp_log_event(@"manifest_fail", @{ @"entry": @"SkyLight symbols",
                                          @"missing": @{
                                              @"SLSMainConnectionID": @(gSky.main_cid != NULL),
                                              @"SLSFindWindowAndOwner": @(gSky.find_window != NULL),
                                              @"SLSConnectionGetPID": @(gSky.conn_pid != NULL),
                                              @"SLSGetWindowTags": @(gSky.get_tags != NULL),
                                              @"SLSSetWindowLevel": @(gSky.set_level != NULL),
                                              @"SLSGetWindowLevel": @(gSky.get_level != NULL),
                                          } });
    }
    return ok;
}

BOOL vp_cg_load(void) {
    if (gCGSetWindowLocation) return YES;
    void *handle = dlopen("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics",
                          RTLD_NOW);
    if (!handle) return NO;
    gCGSetWindowLocation = (vp_fn_set_window_location)dlsym(handle, "CGEventSetWindowLocation");
    if (!gCGSetWindowLocation) {
        vp_log_event(@"manifest_fail", @{ @"entry": @"CGEventSetWindowLocation" });
    }
    return gCGSetWindowLocation != NULL;
}
