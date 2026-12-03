/* Capped, counting allocator (heap limit of the console's inner heap). Compiled WITHOUT htmem.h.
 * Every block carries a 32-byte header and is charged like a newlib malloc chunk (rounded to 16 + 16 bytes
 * of overhead). Exceeding the cap returns NULL, as sbrk-exhaustion would on the console. */
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "alloc.h"

typedef struct Hdr {
    struct Hdr *prev, *next;
    void *base;
    size_t size;
} Hdr; /* 32 bytes */

static pthread_mutex_t g_mu = PTHREAD_MUTEX_INITIALIZER;
static Hdr *g_head;
static size_t g_cap = (size_t)-1, g_live, g_peak, g_nlive, g_nfail, g_total_allocs;
static size_t g_first_fail_req, g_first_fail_live;

static size_t charge(size_t n) { return ((n + 15) & ~(size_t)15) + 16; }

void ht_mem_set_cap(size_t cap) { g_cap = cap; }
size_t ht_mem_live(void) { return g_live; }
size_t ht_mem_peak(void) { return g_peak; }
size_t ht_mem_nlive(void) { return g_nlive; }
size_t ht_mem_nfail(void) { return g_nfail; }
size_t ht_mem_total_allocs(void) { return g_total_allocs; }
void ht_mem_first_fail(size_t *req, size_t *live) { *req = g_first_fail_req; *live = g_first_fail_live; }
void ht_mem_reset_peak(void) { g_peak = g_live; }

static void *do_alloc(size_t align, size_t n) {
    if (align < 16) align = 16;
    size_t c = charge(n);
    pthread_mutex_lock(&g_mu);
    if (g_live + c > g_cap) {
        if (!g_nfail++) { g_first_fail_req = n; g_first_fail_live = g_live; }
        pthread_mutex_unlock(&g_mu);
        return NULL;
    }
    pthread_mutex_unlock(&g_mu);
    void *base = malloc(n + align + sizeof(Hdr));
    if (!base) return NULL;
    uintptr_t u = ((uintptr_t)base + sizeof(Hdr) + align - 1) & ~(uintptr_t)(align - 1);
    Hdr *h = (Hdr *)(u - sizeof(Hdr));
    h->base = base;
    h->size = n;
    pthread_mutex_lock(&g_mu);
    h->prev = NULL;
    h->next = g_head;
    if (g_head) g_head->prev = h;
    g_head = h;
    g_live += c;
    g_nlive++;
    g_total_allocs++;
    if (g_live > g_peak) g_peak = g_live;
    pthread_mutex_unlock(&g_mu);
    return (void *)u;
}

void *ht_malloc(size_t n) { return do_alloc(16, n ? n : 1); }
void *ht_calloc(size_t a, size_t b) {
    if (b && a > (size_t)-1 / b) return NULL;
    void *p = do_alloc(16, a * b ? a * b : 1);
    if (p) memset(p, 0, a * b);
    return p;
}
void ht_free(void *p) {
    if (!p) return;
    Hdr *h = (Hdr *)((char *)p - sizeof(Hdr));
    pthread_mutex_lock(&g_mu);
    if (h->prev) h->prev->next = h->next; else g_head = h->next;
    if (h->next) h->next->prev = h->prev;
    g_live -= charge(h->size);
    g_nlive--;
    pthread_mutex_unlock(&g_mu);
    free(h->base);
}
void *ht_realloc(void *p, size_t n) {
    if (!p) return ht_malloc(n);
    if (n == 0) n = 1;
    Hdr *h = (Hdr *)((char *)p - sizeof(Hdr));
    if (n <= h->size) return p; /* shrink: keep the block (accounting unchanged: conservative) */
    void *q = do_alloc(16, n);
    if (!q) return NULL;
    memcpy(q, p, h->size);
    ht_free(p);
    return q;
}
int ht_posix_memalign(void **out, size_t align, size_t n) {
    void *p = do_alloc(align, n ? n : 1);
    if (!p) return 12;
    *out = p;
    return 0;
}
char *ht_strdup(const char *s) {
    size_t n = strlen(s) + 1;
    char *p = ht_malloc(n);
    if (p) memcpy(p, s, n);
    return p;
}
char *ht_strndup(const char *s, size_t n) {
    size_t l = 0;
    while (l < n && s[l]) l++;
    char *p = ht_malloc(l + 1);
    if (p) { memcpy(p, s, l); p[l] = 0; }
    return p;
}

/* leak report: biggest live blocks, with a printable prefix */
void ht_mem_dump_live(FILE *f, int max) {
    for (Hdr *h = g_head; h && max-- > 0; h = h->next) {
        const unsigned char *d = (const unsigned char *)h + sizeof(Hdr);
        char pre[25];
        size_t k = h->size < 24 ? h->size : 24;
        for (size_t i = 0; i < k; i++) pre[i] = d[i] >= 32 && d[i] < 127 ? (char)d[i] : '.';
        pre[k] = 0;
        fprintf(f, "  live block %zu bytes \"%s\"\n", h->size, pre);
    }
}
