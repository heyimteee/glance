// Structured JSON-lines logging. One object per line, flushed immediately.
#ifndef VP_LOG_H
#define VP_LOG_H

#import <Foundation/Foundation.h>

void vp_log_open(NSString *path, pid_t pid);
void vp_log_close(void);
void vp_log_event(NSString *event, NSDictionary *fields);

#endif
