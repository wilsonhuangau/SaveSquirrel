#include "json.h"

#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* ---------------- reader ---------------- */

typedef struct {
    const char *s;
    int depth;
} P;

static void ws(P *p) {
    while (*p->s == ' ' || *p->s == '\t' || *p->s == '\n' || *p->s == '\r') p->s++;
}

static int hex4(const char *s, unsigned *out) {
    unsigned v = 0;
    for (int i = 0; i < 4; i++) {
        char c = s[i];
        v <<= 4;
        if (c >= '0' && c <= '9') v |= (unsigned)(c - '0');
        else if (c >= 'a' && c <= 'f') v |= (unsigned)(c - 'a' + 10);
        else if (c >= 'A' && c <= 'F') v |= (unsigned)(c - 'A' + 10);
        else return 0;
    }
    *out = v;
    return 1;
}

static int put_utf8(char *o, unsigned cp) {
    if (cp < 0x80) { o[0] = (char)cp; return 1; }
    if (cp < 0x800) { o[0] = (char)(0xC0 | (cp >> 6)); o[1] = (char)(0x80 | (cp & 0x3F)); return 2; }
    if (cp < 0x10000) {
        o[0] = (char)(0xE0 | (cp >> 12)); o[1] = (char)(0x80 | ((cp >> 6) & 0x3F)); o[2] = (char)(0x80 | (cp & 0x3F));
        return 3;
    }
    o[0] = (char)(0xF0 | (cp >> 18)); o[1] = (char)(0x80 | ((cp >> 12) & 0x3F));
    o[2] = (char)(0x80 | ((cp >> 6) & 0x3F)); o[3] = (char)(0x80 | (cp & 0x3F));
    return 4;
}

static char *parse_string(P *p) { /* p->s at opening quote */
    p->s++;
    size_t cap = 32, n = 0;
    char *o = malloc(cap);
    if (!o) return NULL;
    while (*p->s && *p->s != '"') {
        if (n + 8 > cap) {
            cap *= 2;
            char *t = realloc(o, cap);
            if (!t) { free(o); return NULL; }
            o = t;
        }
        if (*p->s != '\\') { o[n++] = *p->s++; continue; }
        p->s++;
        switch (*p->s) {
        case 'n': o[n++] = '\n'; p->s++; break;
        case 't': o[n++] = '\t'; p->s++; break;
        case 'r': o[n++] = '\r'; p->s++; break;
        case 'b': o[n++] = '\b'; p->s++; break;
        case 'f': o[n++] = '\f'; p->s++; break;
        case 'u': {
            unsigned cp;
            if (!hex4(p->s + 1, &cp)) { free(o); return NULL; }
            p->s += 5;
            if (cp >= 0xD800 && cp < 0xDC00 && p->s[0] == '\\' && p->s[1] == 'u') {
                unsigned lo;
                if (hex4(p->s + 2, &lo) && lo >= 0xDC00 && lo < 0xE000) {
                    cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                    p->s += 6;
                }
            }
            n += (size_t)put_utf8(o + n, cp);
            break;
        }
        case 0: free(o); return NULL;
        default: o[n++] = *p->s++; break; /* \" \\ \/ */
        }
    }
    if (*p->s != '"') { free(o); return NULL; }
    p->s++;
    o[n] = 0;
    return o;
}

static int parse_value(P *p, JVal *v);
static void free_children(JVal *v);

static int push(JVal *v, JVal *child, char *key) {
    JVal *ni = realloc(v->items, sizeof(JVal) * (size_t)(v->count + 1));
    if (!ni) return 0;
    v->items = ni;
    if (v->type == J_OBJ) {
        char **nk = realloc(v->keys, sizeof(char *) * (size_t)(v->count + 1));
        if (!nk) return 0;
        v->keys = nk;
        v->keys[v->count] = key;
    }
    v->items[v->count++] = *child;
    return 1;
}

static int parse_value(P *p, JVal *v) {
    memset(v, 0, sizeof *v);
    if (++p->depth > 32) return 0;
    ws(p);
    int ok = 0;
    char c = *p->s;
    if (c == '"') {
        v->type = J_STR;
        v->str = parse_string(p);
        ok = v->str != NULL;
    } else if (c == '{' || c == '[') {
        char close = c == '{' ? '}' : ']';
        v->type = c == '{' ? J_OBJ : J_ARR;
        p->s++;
        ws(p);
        ok = 1;
        if (*p->s == close) p->s++;
        else for (;;) {
            char *key = NULL;
            ws(p);
            if (v->type == J_OBJ) {
                if (*p->s != '"' || !(key = parse_string(p))) { ok = 0; break; }
                ws(p);
                if (*p->s++ != ':') { free(key); ok = 0; break; }
            }
            JVal child;
            if (!parse_value(p, &child)) { free(key); ok = 0; break; }
            if (!push(v, &child, key)) { free_children(&child); free(key); ok = 0; break; }
            ws(p);
            if (*p->s == ',') { p->s++; continue; }
            if (*p->s == close) { p->s++; break; }
            ok = 0;
            break;
        }
    } else if (!strncmp(p->s, "true", 4)) { v->type = J_BOOL; v->num = 1; p->s += 4; ok = 1; }
    else if (!strncmp(p->s, "false", 5)) { v->type = J_BOOL; p->s += 5; ok = 1; }
    else if (!strncmp(p->s, "null", 4)) { v->type = J_NULL; p->s += 4; ok = 1; }
    else {
        char *end;
        v->num = strtod(p->s, &end);
        if (end != p->s) { v->type = J_NUM; p->s = end; ok = 1; }
    }
    p->depth--;
    if (!ok) { free_children(v); memset(v, 0, sizeof *v); }
    return ok;
}

static void free_children(JVal *v) {
    free(v->str);
    for (int i = 0; i < v->count; i++) {
        free_children(&v->items[i]);
        if (v->keys) free(v->keys[i]);
    }
    free(v->items);
    free(v->keys);
}

JVal *json_parse(const char *text) {
    if (!text) return NULL;
    JVal *v = malloc(sizeof *v);
    if (!v) return NULL;
    P p = {text, 0};
    if (!parse_value(&p, v)) { free(v); return NULL; }
    return v;
}

void json_free(JVal *v) {
    if (!v) return;
    free_children(v);
    free(v);
}

const JVal *json_get(const JVal *o, const char *key) {
    if (!o || o->type != J_OBJ) return NULL;
    for (int i = 0; i < o->count; i++)
        if (!strcmp(o->keys[i], key)) return &o->items[i];
    return NULL;
}

const JVal *json_at(const JVal *a, int i) { return (a && a->type == J_ARR && i >= 0 && i < a->count) ? &a->items[i] : NULL; }
const char *json_str(const JVal *v, const char *def) { return (v && v->type == J_STR) ? v->str : def; }
double json_num(const JVal *v, double def) { return (v && (v->type == J_NUM || v->type == J_BOOL)) ? v->num : def; }
int json_bool(const JVal *v, int def) { return (v && (v->type == J_BOOL || v->type == J_NUM)) ? v->num != 0 : def; }
const char *json_gets(const JVal *o, const char *key, const char *def) { return json_str(json_get(o, key), def); }

/* ---------------- builder ---------------- */

void sb_init(SB *b) { memset(b, 0, sizeof *b); }
void sb_free(SB *b) { free(b->p); memset(b, 0, sizeof *b); }

static int sb_grow(SB *b, size_t extra) {
    if (b->len + extra + 1 <= b->cap) return 1;
    size_t nc = b->cap ? b->cap : 64;
    while (nc < b->len + extra + 1) nc *= 2;
    char *np = realloc(b->p, nc);
    if (!np) return 0;
    b->p = np;
    b->cap = nc;
    return 1;
}

void sb_puts(SB *b, const char *s) {
    size_t n = strlen(s);
    if (!sb_grow(b, n)) return;
    memcpy(b->p + b->len, s, n + 1);
    b->len += n;
}

void sb_printf(SB *b, const char *fmt, ...) {
    char tmp[256];
    va_list ap;
    va_start(ap, fmt);
    int n = vsnprintf(tmp, sizeof tmp, fmt, ap);
    va_end(ap);
    if (n < 0) return;
    if ((size_t)n < sizeof tmp) { sb_puts(b, tmp); return; }
    char *big = malloc((size_t)n + 1);
    if (!big) return;
    va_start(ap, fmt);
    vsnprintf(big, (size_t)n + 1, fmt, ap);
    va_end(ap);
    sb_puts(b, big);
    free(big);
}

void sb_json_str(SB *b, const char *s) {
    sb_puts(b, "\"");
    for (; s && *s; s++) {
        unsigned char c = (unsigned char)*s;
        char t[8];
        switch (c) {
        case '"': sb_puts(b, "\\\""); break;
        case '\\': sb_puts(b, "\\\\"); break;
        case '\n': sb_puts(b, "\\n"); break;
        case '\r': sb_puts(b, "\\r"); break;
        case '\t': sb_puts(b, "\\t"); break;
        default:
            if (c < 0x20) { snprintf(t, sizeof t, "\\u%04x", c); sb_puts(b, t); }
            else { t[0] = (char)c; t[1] = 0; sb_puts(b, t); } /* UTF-8 bytes pass through */
        }
    }
    sb_puts(b, "\"");
}

char *sb_take(SB *b) {
    if (!b->p) sb_puts(b, "");
    char *p = b->p;
    memset(b, 0, sizeof *b);
    return p;
}
