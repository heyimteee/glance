#import "vp_log.h"
#import "vp_state.h"

#import <Foundation/Foundation.h>

static NSLock *gLogLock;

void vp_log_open(NSString *path, pid_t pid) {
    gVP.pid = pid;
    gVP.seq = 0;
    if (!path) return;
    gVP.log = fopen(path.fileSystemRepresentation, "a");
    if (!gVP.log) return;
    gLogLock = [NSLock new];
    vp_log_event(@"install_begin", @{ @"dylib": @"vpointer", @"pid": @(pid) });
}

void vp_log_close(void) {
    if (gVP.log) {
        fflush(gVP.log);
        fclose(gVP.log);
        gVP.log = NULL;
    }
}

void vp_log_event(NSString *event, NSDictionary *fields) {
    if (!gVP.log) return;
    const char *level = getenv("GLANCE_VLOG");
    if (level && strcmp(level, "0") == 0) {
        // Quiet mode for fidelity bisects: keep only lifecycle/command evidence.
        BOOL keep = [event hasPrefix:@"install"] || [event hasPrefix:@"preflight"] ||
                    [event hasPrefix:@"cmd_"] || [event hasPrefix:@"manifest_fail"] ||
                    [event isEqualToString:@"installed"];
        if (!keep) return;
    }
    NSMutableDictionary *object = [NSMutableDictionary dictionary];
    object[@"ts"] = @([NSDate timeIntervalSinceReferenceDate]);
    object[@"seq"] = @(++gVP.seq);
    object[@"pid"] = @(gVP.pid);
    object[@"event"] = event ?: @"?";
    if (fields) [object addEntriesFromDictionary:fields];
    NSError *error = nil;
    NSData *data = [NSJSONSerialization dataWithJSONObject:object
                                                   options:NSJSONWritingSortedKeys
                                                     error:&error];
    if (!data) {
        fprintf(gVP.log, "{\"event\":\"log_encode_failed\",\"target\":\"%s\"}\n",
                event.UTF8String ?: "?");
        fflush(gVP.log);
        return;
    }
    if (gLogLock) [gLogLock lock];
    fwrite(data.bytes, 1, data.length, gVP.log);
    fputc('\n', gVP.log);
    fflush(gVP.log);
    if (gLogLock) [gLogLock unlock];
}
