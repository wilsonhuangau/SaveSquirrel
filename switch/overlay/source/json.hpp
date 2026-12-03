// Minimal JSON parser (read-only), header-only, no exceptions. Public domain / MIT-style: do what you like.
// Supports objects, arrays, strings (with \uXXXX incl. surrogate pairs -> UTF-8), numbers, true/false/null.
#pragma once
#include <cstdint>
#include <cstdlib>
#include <string>
#include <utility>
#include <vector>

namespace json {

struct Value {
    enum Type { Null, Bool, Number, String, Array, Object } type = Null;
    bool b = false;
    double n = 0;
    std::string s;
    std::vector<Value> a;
    std::vector<std::pair<std::string, Value>> o;

    const Value *get(const char *key) const {
        if (type != Object) return nullptr;
        for (const auto &kv : o)
            if (kv.first == key) return &kv.second;
        return nullptr;
    }
    std::string str(const char *key, const std::string &def = "") const {
        const Value *v = get(key);
        return (v && v->type == String) ? v->s : def;
    }
    int64_t num(const char *key, int64_t def = 0) const {
        const Value *v = get(key);
        if (!v || v->type != Number) return def;
        const double d = v->n; // (int64_t)d is undefined for NaN / out-of-range values: saturate instead
        if (!(d == d)) return def;
        if (d >= 9223372036854775808.0) return INT64_MAX;
        if (d <= -9223372036854775808.0) return INT64_MIN;
        return (int64_t)d;
    }
    bool boolean(const char *key, bool def = false) const {
        const Value *v = get(key);
        return (v && v->type == Bool) ? v->b : def;
    }
    const std::vector<Value> &arr(const char *key) const {
        static const std::vector<Value> empty;
        const Value *v = get(key);
        return (v && v->type == Array) ? v->a : empty;
    }
};

class Parser {
public:
    Parser(const char *p, size_t n) : p_(p), e_(p + n) {}

    bool parse(Value &out) {
        ws();
        if (!value(out, 0)) return false;
        ws();
        return p_ == e_;
    }

private:
    const char *p_, *e_;

    void ws() {
        while (p_ < e_ && (*p_ == ' ' || *p_ == '\t' || *p_ == '\n' || *p_ == '\r')) p_++;
    }
    bool lit(const char *w) {
        const char *q = p_;
        while (*w) {
            if (q >= e_ || *q != *w) return false;
            q++, w++;
        }
        p_ = q;
        return true;
    }
    static void utf8(std::string &s, uint32_t c) {
        if (c < 0x80) s += (char)c;
        else if (c < 0x800) { s += (char)(0xC0 | (c >> 6)); s += (char)(0x80 | (c & 0x3F)); }
        else if (c < 0x10000) { s += (char)(0xE0 | (c >> 12)); s += (char)(0x80 | ((c >> 6) & 0x3F)); s += (char)(0x80 | (c & 0x3F)); }
        else { s += (char)(0xF0 | (c >> 18)); s += (char)(0x80 | ((c >> 12) & 0x3F)); s += (char)(0x80 | ((c >> 6) & 0x3F)); s += (char)(0x80 | (c & 0x3F)); }
    }
    bool hex4(uint32_t &v) {
        if (e_ - p_ < 4) return false;
        v = 0;
        for (int i = 0; i < 4; i++) {
            char c = *p_++;
            v <<= 4;
            if (c >= '0' && c <= '9') v |= c - '0';
            else if (c >= 'a' && c <= 'f') v |= c - 'a' + 10;
            else if (c >= 'A' && c <= 'F') v |= c - 'A' + 10;
            else return false;
        }
        return true;
    }
    bool string(std::string &out) {
        if (p_ >= e_ || *p_ != '"') return false;
        p_++;
        while (p_ < e_) {
            char c = *p_++;
            if (c == '"') return true;
            if (c != '\\') { out += c; continue; }
            if (p_ >= e_) return false;
            char x = *p_++;
            switch (x) {
            case '"': out += '"'; break;
            case '\\': out += '\\'; break;
            case '/': out += '/'; break;
            case 'b': out += '\b'; break;
            case 'f': out += '\f'; break;
            case 'n': out += '\n'; break;
            case 'r': out += '\r'; break;
            case 't': out += '\t'; break;
            case 'u': {
                uint32_t u;
                if (!hex4(u)) return false;
                if (u >= 0xD800 && u < 0xDC00) {
                    uint32_t lo;
                    if (e_ - p_ >= 2 && p_[0] == '\\' && p_[1] == 'u') {
                        p_ += 2;
                        if (!hex4(lo) || lo < 0xDC00 || lo > 0xDFFF) return false;
                        u = 0x10000 + ((u - 0xD800) << 10) + (lo - 0xDC00);
                    } else return false;
                }
                utf8(out, u);
                break;
            }
            default: return false;
            }
        }
        return false;
    }
    bool value(Value &v, int depth) {
        if (depth > 32 || p_ >= e_) return false;
        char c = *p_;
        if (c == '{') {
            p_++;
            v.type = Value::Object;
            ws();
            if (p_ < e_ && *p_ == '}') { p_++; return true; }
            for (;;) {
                ws();
                std::string k;
                if (!string(k)) return false;
                ws();
                if (p_ >= e_ || *p_++ != ':') return false;
                ws();
                Value child;
                if (!value(child, depth + 1)) return false;
                v.o.emplace_back(std::move(k), std::move(child));
                ws();
                if (p_ >= e_) return false;
                if (*p_ == ',') { p_++; continue; }
                if (*p_ == '}') { p_++; return true; }
                return false;
            }
        }
        if (c == '[') {
            p_++;
            v.type = Value::Array;
            ws();
            if (p_ < e_ && *p_ == ']') { p_++; return true; }
            for (;;) {
                ws();
                Value child;
                if (!value(child, depth + 1)) return false;
                v.a.push_back(std::move(child));
                ws();
                if (p_ >= e_) return false;
                if (*p_ == ',') { p_++; continue; }
                if (*p_ == ']') { p_++; return true; }
                return false;
            }
        }
        if (c == '"') { v.type = Value::String; return string(v.s); }
        if (c == 't') { v.type = Value::Bool; v.b = true; return lit("true"); }
        if (c == 'f') { v.type = Value::Bool; v.b = false; return lit("false"); }
        if (c == 'n') { v.type = Value::Null; return lit("null"); }
        // number
        const char *q = p_;
        if (q < e_ && *q == '-') q++;
        const char *d = q;
        while (q < e_ && ((*q >= '0' && *q <= '9') || *q == '.' || *q == 'e' || *q == 'E' || *q == '+' || *q == '-')) q++;
        if (q == d) return false;
        std::string tmp(p_, q);
        char *endp = nullptr;
        v.n = strtod(tmp.c_str(), &endp);
        if (!endp || *endp) return false;
        v.type = Value::Number;
        p_ = q;
        return true;
    }
};

inline bool parse(const std::string &text, Value &out) {
    out = Value();
    return Parser(text.data(), text.size()).parse(out);
}

} // namespace json
