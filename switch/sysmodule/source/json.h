/* Tiny JSON reader (for the core's replies) and string builder (for save_json). */
#ifndef SS_JSON_H
#define SS_JSON_H

#include <stddef.h>

enum { J_NULL, J_BOOL, J_NUM, J_STR, J_ARR, J_OBJ };

typedef struct JVal {
    int type;
    double num;         /* J_NUM, J_BOOL (0/1) */
    char *str;          /* J_STR, decoded UTF-8 */
    struct JVal *items; /* J_ARR / J_OBJ children */
    char **keys;        /* J_OBJ keys */
    int count;
} JVal;

JVal *json_parse(const char *text);         /* NULL on syntax error; free with json_free */
void json_free(JVal *v);
const JVal *json_get(const JVal *obj, const char *key); /* NULL if missing / not an object */
const JVal *json_at(const JVal *arr, int i);
const char *json_str(const JVal *v, const char *def);
double json_num(const JVal *v, double def);
int json_bool(const JVal *v, int def);
const char *json_gets(const JVal *obj, const char *key, const char *def);

typedef struct {
    char *p;
    size_t len, cap;
} SB;

void sb_init(SB *b);
void sb_free(SB *b);
void sb_puts(SB *b, const char *s);
void sb_printf(SB *b, const char *fmt, ...) __attribute__((format(printf, 2, 3)));
void sb_json_str(SB *b, const char *s); /* appends a quoted, escaped JSON string */
char *sb_take(SB *b);                   /* returns the buffer (malloc), resets b */

#endif
