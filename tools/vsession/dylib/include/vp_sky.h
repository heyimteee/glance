// SkyLight private function table, loaded once and verified by preflight.
#ifndef VP_SKY_H
#define VP_SKY_H

#include <stdint.h>
#include <sys/types.h>
#include <CoreGraphics/CoreGraphics.h>

typedef int32_t (*vp_fn_main_cid)(void);
typedef int32_t (*vp_fn_find_window)(int32_t, int32_t, int32_t, int32_t, CGPoint *, CGPoint *,
                                     uint32_t *, int32_t *);
typedef int32_t (*vp_fn_conn_pid)(int32_t, pid_t *);
typedef int32_t (*vp_fn_get_tags)(int32_t, uint32_t, uint64_t *, int32_t);
typedef int32_t (*vp_fn_set_level)(int32_t, uint32_t, int32_t);
typedef int32_t (*vp_fn_get_level)(int32_t, uint32_t, int32_t *);

typedef struct {
    void *handle;
    vp_fn_main_cid main_cid;
    vp_fn_find_window find_window;
    vp_fn_conn_pid conn_pid;
    vp_fn_get_tags get_tags;
    vp_fn_set_level set_level;
    vp_fn_get_level get_level;
    int loaded;
} vp_sky_api;

extern vp_sky_api gSky;

BOOL vp_sky_load(void);

// CoreGraphics private helper: sets the window-local point on a CGEvent.
typedef void (*vp_fn_set_window_location)(CGEventRef, CGPoint);
extern vp_fn_set_window_location gCGSetWindowLocation;
BOOL vp_cg_load(void);

#endif
