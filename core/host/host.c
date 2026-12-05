/* SaveSquirrel host ABI, POSIX implementation (macOS/Linux and devkitA64 + libnx). */
#include "host.h"

#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#ifdef __SWITCH__
#include <malloc.h>
#endif
#include <netdb.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>
#include <netinet/in.h>
#include <netinet/tcp.h>

/* Optional log sink: the Switch shell or a test may set SAVESYNC_LOG_FILE; stderr otherwise. */

int ssh_open(const char *path, int mode) {
    int flags;
    switch (mode) {
    case SSH_O_READ: flags = O_RDONLY; break;
    case SSH_O_WRITE: flags = O_RDWR | O_CREAT | O_TRUNC; break;
    case SSH_O_APPEND: flags = O_WRONLY | O_CREAT | O_APPEND; break;
    default: return SSH_ERR;
    }
    int fd = open(path, flags, 0644);
    return fd < 0 ? SSH_ERR : fd;
}

int64_t ssh_read(int fd, void *buf, size_t n) {
    for (;;) {
        ssize_t r = read(fd, buf, n);
        if (r < 0 && errno == EINTR) continue;
        return r < 0 ? SSH_ERR : (int64_t)r;
    }
}

int64_t ssh_write(int fd, const void *buf, size_t n) {
    const char *p = (const char *)buf;
    size_t left = n;
    while (left > 0) {
        ssize_t w = write(fd, p, left);
        if (w < 0) {
            if (errno == EINTR) continue;
            return SSH_ERR;
        }
        if (w == 0) return SSH_ERR;
        p += w;
        left -= (size_t)w;
    }
    return (int64_t)n;
}

int64_t ssh_seek(int fd, int64_t off, int whence) {
    int w = whence == SSH_SEEK_SET ? SEEK_SET : whence == SSH_SEEK_CUR ? SEEK_CUR : SEEK_END;
    off_t r = lseek(fd, (off_t)off, w);
    return r < 0 ? SSH_ERR : (int64_t)r;
}

int ssh_fsync(int fd) {
#if defined(__SWITCH__)
    (void)fd;
    return 0;
#else
    return fsync(fd) == 0 ? 0 : SSH_ERR;
#endif
}

int ssh_close(int fd) { return close(fd) == 0 ? 0 : SSH_ERR; }

int ssh_stat(const char *path, int64_t *size, int *is_dir, int64_t *mtime) {
    struct stat st;
    if (stat(path, &st) != 0) return SSH_ERR;
    if (size) *size = (int64_t)st.st_size;
    if (is_dir) *is_dir = S_ISDIR(st.st_mode) ? 1 : 0;
    if (mtime) *mtime = (int64_t)st.st_mtime;
    return 0;
}

int ssh_list_dir(const char *path, ssh_dir_cb cb, void *ctx) {
    DIR *d = opendir(path);
    if (!d) return SSH_ERR;
    size_t plen = strlen(path);
    struct dirent *e;
    while ((e = readdir(d)) != NULL) {
        if (strcmp(e->d_name, ".") == 0 || strcmp(e->d_name, "..") == 0) continue;
        size_t nlen = strlen(e->d_name);
        char *full = (char *)malloc(plen + nlen + 2);
        if (!full) continue;
        memcpy(full, path, plen);
        size_t pos = plen;
        if (pos > 0 && full[pos - 1] != '/') full[pos++] = '/';
        memcpy(full + pos, e->d_name, nlen + 1);
        int64_t size = 0;
        int is_dir = 0;
        if (ssh_stat(full, &size, &is_dir, NULL) == 0) cb(ctx, e->d_name, is_dir, is_dir ? 0 : size);
        free(full);
    }
    closedir(d);
    return 0;
}

int ssh_mkdir(const char *path) {
    if (mkdir(path, 0755) == 0) return 0;
    if (errno == EEXIST) {
        int is_dir = 0;
        if (ssh_stat(path, NULL, &is_dir, NULL) == 0 && is_dir) return 0;
    }
    return SSH_ERR;
}

int ssh_remove(const char *path) { return unlink(path) == 0 ? 0 : SSH_ERR; }
int ssh_rmdir(const char *path) { return rmdir(path) == 0 ? 0 : SSH_ERR; }

int ssh_rename(const char *from, const char *to) {
    if (rename(from, to) == 0) return 0;
    /* FAT-style filesystems (SD card) refuse to replace an existing file. */
    if (errno == EEXIST || errno == EACCES || errno == EPERM) {
        unlink(to);
        if (rename(from, to) == 0) return 0;
    }
    return SSH_ERR;
}

/* ---- sockets ---- */

static int wait_fd(int fd, short events, int timeout_ms) {
    struct pollfd p;
    p.fd = fd;
    p.events = events;
    p.revents = 0;
    for (;;) {
        int r = poll(&p, 1, timeout_ms);
        if (r < 0 && errno == EINTR) continue;
        if (r < 0) return SSH_ERR;
        if (r == 0) return SSH_TIMEOUT;
        return 0;
    }
}

int ssh_tcp_connect(const char *host, int port, int timeout_ms) {
    struct addrinfo hints, *res = NULL, *ai;
    char portstr[16];
    memset(&hints, 0, sizeof hints);
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    snprintf(portstr, sizeof portstr, "%d", port);
    int gai = getaddrinfo(host, portstr, &hints, &res);
    if (gai != 0 || !res) {
        char l[160];
        snprintf(l, sizeof l, "getaddrinfo %s:%d failed: %d", host, port, gai);
        ssh_log(2, l);
        return SSH_ERR;
    }
    int result = SSH_ERR;
    for (ai = res; ai; ai = ai->ai_next) {
        int fd = socket(ai->ai_family, ai->ai_socktype, ai->ai_protocol);
        if (fd < 0) {
            char l[128];
            snprintf(l, sizeof l, "socket() failed: errno=%d", errno);
            ssh_log(2, l);
            continue;
        }
        int fl = fcntl(fd, F_GETFL, 0);
        fcntl(fd, F_SETFL, fl | O_NONBLOCK);
#ifdef SO_NOSIGPIPE
        int one = 1;
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof one);
#endif
        int rc = connect(fd, ai->ai_addr, ai->ai_addrlen);
        if (rc != 0 && (errno == EINPROGRESS || errno == EWOULDBLOCK || errno == EAGAIN)) {
            int w = wait_fd(fd, POLLOUT, timeout_ms);
            if (w == 0) {
                int err = 0;
                socklen_t el = sizeof err;
                if (getsockopt(fd, SOL_SOCKET, SO_ERROR, &err, &el) == 0 && err == 0) rc = 0;
            }
        }
        if (rc == 0) {
            result = fd;
            break;
        }
        {
            char l[160];
            snprintf(l, sizeof l, "connect %s:%d failed: rc=%d errno=%d", host, port, rc, errno);
            ssh_log(2, l);
        }
        close(fd);
    }
    freeaddrinfo(res);
    return result;
}

int64_t ssh_send(int fd, const void *buf, size_t n, int timeout_ms) {
    const char *p = (const char *)buf;
    size_t left = n;
    int flags = 0;
#ifdef MSG_NOSIGNAL
    flags |= MSG_NOSIGNAL;
#endif
    while (left > 0) {
        int w = wait_fd(fd, POLLOUT, timeout_ms);
        if (w != 0) return w;
        ssize_t s = send(fd, p, left, flags);
        if (s < 0) {
            if (errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK) continue;
            return SSH_ERR;
        }
        p += s;
        left -= (size_t)s;
    }
    return (int64_t)n;
}

int64_t ssh_recv(int fd, void *buf, size_t n, int timeout_ms) {
    for (;;) {
        int w = wait_fd(fd, POLLIN, timeout_ms);
        if (w != 0) return w;
        ssize_t r = recv(fd, buf, n, 0);
        if (r < 0) {
            if (errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK) continue;
            return SSH_ERR;
        }
        return (int64_t)r;
    }
}

void ssh_sock_close(int fd) { close(fd); }

/* ---- TLS ---- */

#ifdef __SWITCH__
#include <switch.h>

#define SSH_TLS_MAX 3 /* keep in step with num_bsd_sessions' worth of concurrent requests (one at a time in practice) */

typedef struct {
    int used;
    SslConnection conn;
} TlsSlot;

static TlsSlot g_tls[SSH_TLS_MAX];
static SslContext g_ssl_ctx;
static int g_ssl_state; /* 0 = not tried, 1 = ready, -1 = failed */
static Mutex g_tls_lock;

static void tls_log_rc(const char *what, Result rc) {
    char l[160];
    snprintf(l, sizeof l, "%s failed: 2%03u-%04u (0x%x)", what, R_MODULE(rc), R_DESCRIPTION(rc), (unsigned)rc);
    ssh_log(2, l);
}

/* Called with g_tls_lock held. */
static int tls_init(void) {
    if (g_ssl_state != 0) return g_ssl_state > 0 ? 0 : SSH_ERR;
    Result rc = sslInitialize(SSH_TLS_MAX);
    if (R_FAILED(rc)) {
        tls_log_rc("sslInitialize", rc);
        g_ssl_state = -1;
        return SSH_ERR;
    }
    rc = sslCreateContext(&g_ssl_ctx, SslVersion_Auto);
    if (R_FAILED(rc)) {
        tls_log_rc("sslCreateContext", rc);
        sslExit();
        g_ssl_state = -1;
        return SSH_ERR;
    }
    g_ssl_state = 1;
    return 0;
}

int ssh_tls_open(int fd, const char *host, int timeout_ms) {
    int h = SSH_ERR;
    mutexLock(&g_tls_lock);
    if (tls_init() == 0) {
        for (int i = 0; i < SSH_TLS_MAX; i++) {
            if (!g_tls[i].used) {
                g_tls[i].used = 1;
                h = i;
                break;
            }
        }
        if (h < 0) ssh_log(2, "tls: no free session slot");
    }
    mutexUnlock(&g_tls_lock);
    if (h < 0) return SSH_ERR;

    TlsSlot *s = &g_tls[h];
    Result rc;
    /* The ssl service does its own blocking I/O on the descriptor: hand it a blocking socket with timeouts. */
    int fl = fcntl(fd, F_GETFL, 0);
    fcntl(fd, F_SETFL, fl & ~O_NONBLOCK);
    struct timeval tv;
    tv.tv_sec = timeout_ms / 1000;
    tv.tv_usec = (timeout_ms % 1000) * 1000;
    setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
    setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);

    rc = sslContextCreateConnection(&g_ssl_ctx, &s->conn);
    if (R_FAILED(rc)) {
        tls_log_rc("sslContextCreateConnection", rc);
        goto fail_slot;
    }
    rc = sslConnectionSetSocketDescriptor(&s->conn, fd);
    if (R_FAILED(rc)) {
        tls_log_rc("sslConnectionSetSocketDescriptor", rc);
        goto fail_conn;
    }
    rc = sslConnectionSetHostName(&s->conn, host, strlen(host));
    if (R_FAILED(rc)) {
        tls_log_rc("sslConnectionSetHostName", rc);
        goto fail_conn;
    }
    rc = sslConnectionSetVerifyOption(&s->conn, SslVerifyOption_PeerCa | SslVerifyOption_HostName | SslVerifyOption_DateCheck);
    if (R_FAILED(rc)) {
        tls_log_rc("sslConnectionSetVerifyOption", rc);
        goto fail_conn;
    }
    rc = sslConnectionSetIoMode(&s->conn, SslIoMode_Blocking);
    if (R_FAILED(rc)) {
        tls_log_rc("sslConnectionSetIoMode", rc);
        goto fail_conn;
    }
    rc = sslConnectionDoHandshake(&s->conn, NULL, NULL, NULL, 0);
    if (R_FAILED(rc)) {
        tls_log_rc("TLS handshake", rc);
        goto fail_conn;
    }
    return h;

fail_conn:
    sslConnectionClose(&s->conn);
fail_slot:
    mutexLock(&g_tls_lock);
    s->used = 0;
    mutexUnlock(&g_tls_lock);
    return SSH_ERR;
}

int64_t ssh_tls_send(int h, const void *buf, size_t n, int timeout_ms) {
    (void)timeout_ms; /* SO_SNDTIMEO was set on the socket */
    if (h < 0 || h >= SSH_TLS_MAX || !g_tls[h].used) return SSH_ERR;
    const char *p = (const char *)buf;
    size_t left = n;
    while (left > 0) {
        u32 out = 0;
        Result rc = sslConnectionWrite(&g_tls[h].conn, p, left, &out);
        if (R_FAILED(rc)) {
            tls_log_rc("sslConnectionWrite", rc);
            return SSH_ERR;
        }
        if (out == 0) return SSH_ERR;
        p += out;
        left -= out;
    }
    return (int64_t)n;
}

int64_t ssh_tls_recv(int h, void *buf, size_t n, int timeout_ms) {
    (void)timeout_ms; /* SO_RCVTIMEO was set on the socket */
    if (h < 0 || h >= SSH_TLS_MAX || !g_tls[h].used) return SSH_ERR;
    u32 out = 0;
    Result rc = sslConnectionRead(&g_tls[h].conn, buf, n, &out);
    if (R_FAILED(rc)) {
        tls_log_rc("sslConnectionRead", rc);
        return SSH_ERR;
    }
    return (int64_t)out; /* 0 = the peer closed the session */
}

void ssh_tls_close(int h) {
    if (h < 0 || h >= SSH_TLS_MAX || !g_tls[h].used) return;
    sslConnectionClose(&g_tls[h].conn);
    mutexLock(&g_tls_lock);
    g_tls[h].used = 0;
    mutexUnlock(&g_tls_lock);
}

#else /* host builds (tests, CLI): no TLS stack, http:// only */

int ssh_tls_open(int fd, const char *host, int timeout_ms) {
    (void)fd; (void)host; (void)timeout_ms;
    ssh_log(2, "https is not available in this build (Switch only)");
    return SSH_ERR;
}
int64_t ssh_tls_send(int h, const void *buf, size_t n, int timeout_ms) { (void)h; (void)buf; (void)n; (void)timeout_ms; return SSH_ERR; }
int64_t ssh_tls_recv(int h, void *buf, size_t n, int timeout_ms) { (void)h; (void)buf; (void)n; (void)timeout_ms; return SSH_ERR; }
void ssh_tls_close(int h) { (void)h; }

#endif

/* ---- misc ---- */

int64_t ssh_unix_time(void) { return (int64_t)time(NULL); }

uint64_t ssh_monotonic_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000u + (uint64_t)ts.tv_nsec / 1000000u;
}

/* The log file is opened, appended and closed per line so other processes (e.g. sys-ftpd) can read it
 * while we run; rotated to <path>.1 at 256 KB. */
static char g_log_path[256];

void ssh_set_log_file(const char *path) {
    g_log_path[0] = 0;
    if (path) snprintf(g_log_path, sizeof g_log_path, "%s", path);
}

void ssh_log(int level, const char *line) {
    static const char *names[] = {"D", "I", "W", "E"};
    const char *lv = names[level < 0 ? 0 : level > 3 ? 3 : level];
    if (!g_log_path[0]) {
        const char *env = getenv("SAVESYNC_LOG_FILE");
        if (env) snprintf(g_log_path, sizeof g_log_path, "%s", env);
    }
    FILE *f = g_log_path[0] ? fopen(g_log_path, "a") : NULL;
    if (!f) {
        fprintf(stderr, "[%s] %s\n", lv, line);
        return;
    }
    fprintf(f, "%lld [%s] %s\n", (long long)time(NULL), lv, line);
    long size = ftell(f);
    fclose(f);
    if (size > 256 * 1024) {
        char old[264];
        snprintf(old, sizeof old, "%s.1", g_log_path);
        remove(old);
        rename(g_log_path, old);
    }
}

void *ssh_aligned_alloc(size_t align, size_t size) {
#if defined(__SWITCH__)
    return memalign(align < sizeof(void *) ? sizeof(void *) : align, size); /* newlib has no posix_memalign */
#else
    void *p = NULL;
    if (posix_memalign(&p, align < sizeof(void *) ? sizeof(void *) : align, size) != 0) return NULL;
    return p;
#endif
}
