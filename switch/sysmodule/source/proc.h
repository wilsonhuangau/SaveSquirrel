/* Application process control (pm services). */
#ifndef SS_PROC_H
#define SS_PROC_H

#include <switch.h>

int proc_app(u64 *pid, u64 *tid);  /* 1 if an application process exists */
int proc_terminate(u64 tid);       /* pmshellTerminateProgram + wait up to 10 s; 0 = gone */
int proc_relaunch(u64 tid);        /* 0 = launched */
void sleep_ms(int ms);

#endif
