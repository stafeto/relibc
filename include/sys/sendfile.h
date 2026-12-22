#ifndef _RELIBC_SYS_SENDFILE_H
#define _RELIBC_SYS_SENDFILE_H

#include <sys/types.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Linux calls that stafeto lacks: they fail with ENOSYS, so that a program (Rust's std among
 * them) falls back to reading and writing. */
ssize_t sendfile(int out_fd, int in_fd, off_t *offset, size_t count);
ssize_t splice(int fd_in, off_t *off_in, int fd_out, off_t *off_out, size_t len, unsigned flags);
ssize_t copy_file_range(int fd_in, off_t *off_in, int fd_out, off_t *off_out, size_t len,
                        unsigned flags);

#ifdef __cplusplus
}
#endif

#endif
