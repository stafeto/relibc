#ifndef _RELIBC_UTMPX_H
#define _RELIBC_UTMPX_H

#include <sys/types.h>
#include <sys/time.h>

#ifdef __cplusplus
extern "C" {
#endif

#define EMPTY 0
#define BOOT_TIME 2
#define NEW_TIME 3
#define OLD_TIME 4
#define INIT_PROCESS 5
#define LOGIN_PROCESS 6
#define USER_PROCESS 7
#define DEAD_PROCESS 8

/* The layout of musl 1.2.5 for aarch64 (series 0.10): 400 bytes. */
struct utmpx {
    short ut_type;
    short __ut_pad1;
    pid_t ut_pid;
    char ut_line[32];
    char ut_id[4];
    char ut_user[32];
    char ut_host[256];
    struct {
        short __e_termination;
        short __e_exit;
    } ut_exit;
    int ut_session;
    int __ut_pad2;
    struct timeval ut_tv;
    unsigned ut_addr_v6[4];
    char __unused[20];
};

void endutxent(void);
struct utmpx *getutxent(void);
struct utmpx *getutxid(const struct utmpx *id);
struct utmpx *getutxline(const struct utmpx *line);
struct utmpx *pututxline(const struct utmpx *utmpx);
void setutxent(void);
int utmpxname(const char *file);

#ifdef __cplusplus
}
#endif

#endif
