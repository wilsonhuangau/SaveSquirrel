/* SaveSquirrel host ABI: everything the Rust core needs from the OS.
 * Plain POSIX; the same host.c builds on macOS/Linux and with devkitA64 + libnx (newlib + BSD sockets).
 * All strings are NUL-terminated UTF-8. Functions return a negative value on error unless noted. */
#ifndef SAVESYNC_HOST_H
#define SAVESYNC_HOST_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define SSH_ERR (-1)
#define SSH_TIMEOUT (-2)

/* ---- files ---- */
#define SSH_O_READ 0   /* existing file, read only */
#define SSH_O_WRITE 1  /* create/truncate, read+write */
#define SSH_O_APPEND 2 /* create, append */
#define SSH_SEEK_SET 0
#define SSH_SEEK_CUR 1
#define SSH_SEEK_END 2

int ssh_open(const char *path, int mode);                 /* fd >= 0 */
int64_t ssh_read(int fd, void *buf, size_t n);            /* bytes read, 0 = EOF */
int64_t ssh_write(int fd, const void *buf, size_t n);     /* writes everything or fails */
int64_t ssh_seek(int fd, int64_t off, int whence);        /* new offset */
int ssh_fsync(int fd);
int ssh_close(int fd);

/* size/is_dir/mtime may be NULL. Returns 0 if the path exists. */
int ssh_stat(const char *path, int64_t *size, int *is_dir, int64_t *mtime);

typedef void (*ssh_dir_cb)(void *ctx, const char *name, int is_dir, int64_t size);
int ssh_list_dir(const char *path, ssh_dir_cb cb, void *ctx); /* skips . and .. */

int ssh_mkdir(const char *path);   /* 0 also if it already exists */
int ssh_remove(const char *path);  /* unlink a file */
int ssh_rmdir(const char *path);
int ssh_rename(const char *from, const char *to); /* replaces an existing file */

/* ---- sockets (TCP, IPv4/IPv6 through getaddrinfo) ---- */
int ssh_tcp_connect(const char *host, int port, int timeout_ms); /* fd >= 0 */
int64_t ssh_send(int fd, const void *buf, size_t n, int timeout_ms); /* sends everything */
int64_t ssh_recv(int fd, void *buf, size_t n, int timeout_ms);       /* >0 bytes, 0 EOF, SSH_TIMEOUT, SSH_ERR */
void ssh_sock_close(int fd);

/* ---- TLS over a connected socket (Switch: the system `ssl` service; other builds: not available) ----
 * ssh_tls_open verifies the chain against the system CA store, the host name and the dates, and returns a
 * handle >= 0 (or SSH_ERR). The socket stays owned by the caller: close the handle first, then the fd. */
int ssh_tls_open(int fd, const char *host, int timeout_ms);
int64_t ssh_tls_send(int h, const void *buf, size_t n, int timeout_ms); /* sends everything */
int64_t ssh_tls_recv(int h, void *buf, size_t n, int timeout_ms);       /* >0 bytes, 0 EOF, SSH_TIMEOUT, SSH_ERR */
void ssh_tls_close(int h);

/* ---- misc ---- */
int64_t ssh_unix_time(void);
uint64_t ssh_monotonic_ms(void);
void ssh_log(int level, const char *line); /* 0 debug, 1 info, 2 warn, 3 error */
void ssh_set_log_file(const char *path);   /* append log lines to this file (NULL/failure: stderr) */
void *ssh_aligned_alloc(size_t align, size_t size);

#ifdef __cplusplus
}
#endif
#endif
