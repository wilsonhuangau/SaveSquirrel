/* Force-included (-include) into the sysmodule C sources and host.c: routes the heap through the
 * capped, counting allocator in alloc.c so INNER_HEAP_SIZE is enforced like on the console. */
#ifndef HT_HTMEM_H
#define HT_HTMEM_H
#include <stddef.h>
void *ht_malloc(size_t n);
void *ht_calloc(size_t a, size_t b);
void *ht_realloc(void *p, size_t n);
void ht_free(void *p);
char *ht_strdup(const char *s);
char *ht_strndup(const char *s, size_t n);
int ht_posix_memalign(void **out, size_t align, size_t n);
#define malloc ht_malloc
#define calloc ht_calloc
#define realloc ht_realloc
#define free ht_free
#define strdup ht_strdup
#define strndup ht_strndup
#define posix_memalign ht_posix_memalign
#endif
