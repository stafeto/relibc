#ifndef _RELIBC_SYS_SYSINFO_H
#define _RELIBC_SYS_SYSINFO_H

#ifdef __cplusplus
extern "C" {
#endif

struct sysinfo {
    long uptime;
    unsigned long loads[3];
    unsigned long totalram;
    unsigned long freeram;
    unsigned long sharedram;
    unsigned long bufferram;
    unsigned long totalswap;
    unsigned long freeswap;
    unsigned short procs;
    unsigned short pad;
    unsigned long totalhigh;
    unsigned long freehigh;
    unsigned int mem_unit;
    /* The room of musl 1.2.5 (368 bytes in all). */
    char __reserved[256];
};

/* Fills in the time since boot; the system keeps no other figures here. */
int sysinfo(struct sysinfo *info);

#ifdef __cplusplus
}
#endif

#endif
