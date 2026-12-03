#ifndef HT_ALLOC_H
#define HT_ALLOC_H
#include <stdio.h>
#include <stddef.h>
void *ht_malloc(size_t n);
void *ht_calloc(size_t a, size_t b);
void *ht_realloc(void *p, size_t n);
void ht_free(void *p);
char *ht_strdup(const char *s);
char *ht_strndup(const char *s, size_t n);
int ht_posix_memalign(void **out, size_t align, size_t n);
void ht_mem_set_cap(size_t cap);
size_t ht_mem_live(void);
size_t ht_mem_peak(void);
size_t ht_mem_nlive(void);
size_t ht_mem_nfail(void);
size_t ht_mem_total_allocs(void);
void ht_mem_first_fail(size_t *req, size_t *live);
void ht_mem_reset_peak(void);
void ht_mem_dump_live(FILE *f, int max);
#endif
