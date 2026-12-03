// Command channel: a FIFO at $GLANCE_VPOINTER_CMD, one command per line, executed on the main
// thread. Every command is answered with a {"event":"cmd_done","id":...} JSON line.
#ifndef VP_COMMANDS_H
#define VP_COMMANDS_H

#import <Foundation/Foundation.h>

void vp_commands_install(void);

// Preflight is both a command and a startup gate: the driver aborts the session if it fails.
NSDictionary *vp_preflight_run(void);

#endif
