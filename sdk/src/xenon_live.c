/* clock_gettime, also in a strict C11: neither Android before 10 nor the Switch has C11's timespec_get. */
#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif

#include "xenon_live.h"

#include <stdlib.h>
#include <string.h>
#include <time.h>

/* ---- texts being built ---- */

typedef struct text {
    char *data; /* zero-terminated once anything was put */
    size_t size;
    size_t room;
    bool failed;
} text;

static bool make_room(text *out, size_t more) {
    if (out->failed) {
        return false;
    }
    if (out->room - out->size <= more) {
        size_t room = (out->size + more + 1) * 2;
        char *data = realloc(out->data, room);
        if (data == NULL) {
            out->failed = true;
            return false;
        }
        out->data = data;
        out->room = room;
    }
    return true;
}

static void put_bytes(text *out, const char *data, size_t size) {
    if (make_room(out, size)) {
        memcpy(out->data + out->size, data, size);
        out->size += size;
        out->data[out->size] = 0;
    }
}

static void put(text *out, const char *data) {
    put_bytes(out, data, strlen(data));
}

static void put_int(text *out, int64_t value) {
    char digits[21];
    size_t at = sizeof digits;
    uint64_t rest = value < 0 ? 0 - (uint64_t)value : (uint64_t)value;
    do {
        digits[--at] = (char)('0' + rest % 10);
        rest /= 10;
    } while (rest != 0);
    if (value < 0) {
        digits[--at] = '-';
    }
    put_bytes(out, digits + at, sizeof digits - at);
}

static const char HEX[] = "0123456789abcdef";

static void put_hex(text *out, const void *data, size_t size) {
    const uint8_t *bytes = data;
    if (make_room(out, size * 2)) {
        xl_hex(bytes, size, out->data + out->size);
        out->size += size * 2;
    }
}

static void put_title(text *out, uint32_t title_id) {
    uint8_t bytes[4] = {(uint8_t)(title_id >> 24), (uint8_t)(title_id >> 16), (uint8_t)(title_id >> 8),
                        (uint8_t)title_id};
    put_hex(out, bytes, sizeof bytes);
}

static void put_xuid(text *out, uint64_t xuid) {
    char hex[XL_XUID_TEXT];
    xl_xuid_text(xuid, hex);
    put(out, hex);
}

/* As a part of a path or of a query. */
static void put_url(text *out, const char *part) {
    for (; *part != 0; part++) {
        unsigned char c = (unsigned char)*part;
        bool plain = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') ||
                     (c != 0 && strchr("-._~", c) != NULL);
        char escaped[3] = {'%', HEX[c >> 4], HEX[c & 15]};
        put_bytes(out, plain ? part : escaped, plain ? 1 : 3);
    }
}

static void put_quoted(text *out, const char *value) {
    put(out, "\"");
    for (; *value != 0; value++) {
        unsigned char c = (unsigned char)*value;
        if (c == '"' || c == '\\') {
            put(out, "\\");
        }
        if (c < 0x20) {
            char escaped[6] = {'\\', 'u', '0', '0', HEX[c >> 4], HEX[c & 15]};
            put_bytes(out, escaped, sizeof escaped);
        } else {
            put_bytes(out, value, 1);
        }
    }
    put(out, "\"");
}

/* A comma unless this is the first thing in its object or array. */
static void put_comma(text *out) {
    if (out->size != 0 && strchr("{[", out->data[out->size - 1]) == NULL) {
        put(out, ",");
    }
}

static void name(text *out, const char *field) {
    put_comma(out);
    put_quoted(out, field);
    put(out, ":");
}

static void text_field(text *out, const char *field, const char *value) {
    if (value != NULL) {
        name(out, field);
        put_quoted(out, value);
    }
}

static void int_field(text *out, const char *field, int64_t value) {
    name(out, field);
    put_int(out, value);
}

static void bool_field(text *out, const char *field, bool value) {
    name(out, field);
    put(out, value ? "true" : "false");
}

static void hex_field(text *out, const char *field, const void *data, size_t size) {
    name(out, field);
    put(out, "\"");
    put_hex(out, data, size);
    put(out, "\"");
}

static void title_field(text *out, const char *field, uint32_t title_id) {
    name(out, field);
    put(out, "\"");
    put_title(out, title_id);
    put(out, "\"");
}

static void xuid_field(text *out, const char *field, uint64_t xuid) {
    char hex[XL_XUID_TEXT];
    xl_xuid_text(xuid, hex);
    text_field(out, field, hex);
}

static void xuids_field(text *out, const char *field, const uint64_t *xuids, size_t count) {
    name(out, field);
    put(out, "[");
    for (size_t i = 0; i < count; i++) {
        put_comma(out);
        put(out, "\"");
        put_xuid(out, xuids[i]);
        put(out, "\"");
    }
    put(out, "]");
}

static const char BASE64[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

static void put_base64(text *out, const uint8_t *data, size_t size) {
    if (!make_room(out, (size + 2) / 3 * 4)) {
        return;
    }
    char *to = out->data + out->size;
    for (size_t i = 0; i < size; i += 3) {
        size_t left = size - i;
        uint32_t bits = (uint32_t)data[i] << 16 | (left > 1 ? (uint32_t)data[i + 1] << 8 : 0) |
                        (left > 2 ? data[i + 2] : 0u);
        *to++ = BASE64[bits >> 18];
        *to++ = BASE64[bits >> 12 & 63];
        *to++ = left > 1 ? BASE64[bits >> 6 & 63] : '=';
        *to++ = left > 2 ? BASE64[bits & 63] : '=';
    }
    *to = 0;
    out->size = (size_t)(to - out->data);
}

/* ---- JSON ---- */

#define JSON_DEPTH_MAX 32

static const char *skip_space(const char *at, const char *end) {
    while (at < end && (*at == ' ' || *at == '\t' || *at == '\n' || *at == '\r')) {
        at++;
    }
    return at;
}

static int hex_digit(char c) {
    if (c >= '0' && c <= '9') {
        return c - '0';
    }
    c |= 0x20;
    return c >= 'a' && c <= 'f' ? c - 'a' + 10 : -1;
}

static const char *skip_string(const char *at, const char *end) {
    if (at == end || *at != '"') {
        return NULL;
    }
    for (at++; at < end; at++) {
        if (*at == '"') {
            return at + 1;
        }
        if ((unsigned char)*at < 0x20) {
            return NULL;
        }
        if (*at != '\\') {
            continue;
        }
        if (++at == end || *at == 0 || strchr("\"\\/bfnrtu", *at) == NULL) {
            return NULL;
        }
        if (*at == 'u') {
            for (int i = 0; i < 4; i++) {
                if (++at == end || hex_digit(*at) < 0) {
                    return NULL;
                }
            }
        }
    }
    return NULL;
}

static const char *skip_digits(const char *at, const char *end) {
    const char *start = at;
    while (at < end && *at >= '0' && *at <= '9') {
        at++;
    }
    return at == start ? NULL : at;
}

static const char *skip_number(const char *at, const char *end) {
    if (*at == '-') {
        at++;
    }
    if (at < end && *at == '0') {
        at++;
    } else if ((at = skip_digits(at, end)) == NULL) {
        return NULL;
    }
    if (at < end && *at == '.' && (at = skip_digits(at + 1, end)) == NULL) {
        return NULL;
    }
    if (at < end && (*at == 'e' || *at == 'E')) {
        at++;
        if (at < end && (*at == '+' || *at == '-')) {
            at++;
        }
        return skip_digits(at, end);
    }
    return at;
}

/* The end of the value that starts at `at`, or NULL if there is none. */
static const char *skip_value(const char *at, const char *end, int depth) {
    static const char *const words[] = {"true", "false", "null"};
    if (at == end || depth > JSON_DEPTH_MAX) {
        return NULL;
    }
    if (*at == '"') {
        return skip_string(at, end);
    }
    if (*at == '-' || (*at >= '0' && *at <= '9')) {
        return skip_number(at, end);
    }
    if (*at != '{' && *at != '[') {
        for (size_t i = 0; i < 3; i++) {
            size_t size = strlen(words[i]);
            if ((size_t)(end - at) >= size && memcmp(at, words[i], size) == 0) {
                return at + size;
            }
        }
        return NULL;
    }
    bool object = *at == '{';
    char close = object ? '}' : ']';
    at = skip_space(at + 1, end);
    if (at < end && *at == close) {
        return at + 1;
    }
    for (;;) {
        if (object) {
            if ((at = skip_string(at, end)) == NULL) {
                return NULL;
            }
            at = skip_space(at, end);
            if (at == end || *at != ':') {
                return NULL;
            }
            at = skip_space(at + 1, end);
        }
        if ((at = skip_value(at, end, depth + 1)) == NULL) {
            return NULL;
        }
        at = skip_space(at, end);
        if (at == end) {
            return NULL;
        }
        if (*at == close) {
            return at + 1;
        }
        if (*at != ',') {
            return NULL;
        }
        at = skip_space(at + 1, end);
    }
}

static const xl_json NOTHING = {NULL, 0};

xl_json xl_json_check(const char *source, size_t size) {
    if (source == NULL) {
        return NOTHING;
    }
    const char *end = source + size;
    const char *start = skip_space(source, end);
    const char *stop = skip_value(start, end, 0);
    if (stop == NULL || skip_space(stop, end) != end) {
        return NOTHING;
    }
    xl_json json = {start, (size_t)(stop - start)};
    return json;
}

xl_json xl_json_get(xl_json object, const char *field) {
    if (object.data == NULL || *object.data != '{') {
        return NOTHING;
    }
    const char *end = object.data + object.size;
    const char *at = skip_space(object.data + 1, end);
    while (at < end && *at == '"') {
        const char *stop = skip_string(at, end);
        if (stop == NULL) {
            return NOTHING;
        }
        xl_json key = {at, (size_t)(stop - at)};
        at = skip_space(skip_space(stop, end) + 1, end);
        if ((stop = skip_value(at, end, 0)) == NULL) {
            return NOTHING;
        }
        if (xl_json_is(key, field)) {
            xl_json value = {at, (size_t)(stop - at)};
            return value;
        }
        at = skip_space(skip_space(stop, end) + 1, end);
    }
    return NOTHING;
}

bool xl_json_next(xl_json array, size_t *at, xl_json *element) {
    if (array.data == NULL || *array.data != '[' || *at >= array.size) {
        return false;
    }
    const char *end = array.data + array.size;
    /* Over the bracket, or over the comma. */
    const char *start = skip_space(array.data + *at + 1, end);
    const char *stop = start < end && *start != ']' ? skip_value(start, end, 0) : NULL;
    if (stop == NULL) {
        *at = array.size;
        return false;
    }
    element->data = start;
    element->size = (size_t)(stop - start);
    *at = (size_t)(skip_space(stop, end) - array.data);
    return true;
}

bool xl_json_is_null(xl_json value) {
    return value.data == NULL || *value.data == 'n';
}

bool xl_json_bool(xl_json value, bool otherwise) {
    if (value.data == NULL || (*value.data != 't' && *value.data != 'f')) {
        return otherwise;
    }
    return *value.data == 't';
}

static bool is_number(xl_json value) {
    return value.data != NULL && (*value.data == '-' || (*value.data >= '0' && *value.data <= '9'));
}

int64_t xl_json_int(xl_json value, int64_t otherwise) {
    if (!is_number(value)) {
        return otherwise;
    }
    bool negative = *value.data == '-';
    int64_t number = 0; /* below zero, where INT64_MIN fits too */
    for (size_t i = negative; i < value.size; i++) {
        int digit = value.data[i] - '0';
        if (digit < 0 || digit > 9 || number < (INT64_MIN + digit) / 10) {
            return otherwise;
        }
        number = number * 10 - digit;
    }
    if (negative) {
        return number;
    }
    return number == INT64_MIN ? otherwise : -number;
}

/* Not strtod, which reads what the locale says. */
double xl_json_number(xl_json value, double otherwise) {
    if (!is_number(value)) {
        return otherwise;
    }
    const char *at = value.data;
    const char *end = at + value.size;
    bool negative = *at == '-';
    double number = 0;
    int exponent = 0;
    bool fraction = false;
    for (at += negative; at < end && *at != 'e' && *at != 'E'; at++) {
        if (*at == '.') {
            fraction = true;
        } else {
            number = number * 10 + (*at - '0');
            exponent -= fraction;
        }
    }
    if (at < end) {
        bool down = *++at == '-';
        int written = 0;
        for (at += *at == '-' || *at == '+'; at < end; at++) {
            written = written < 1000 ? written * 10 + (*at - '0') : written;
        }
        exponent += down ? -written : written;
    }
    for (; exponent > 0 && number != 0 && number <= 1e300; exponent--) {
        number *= 10;
    }
    double divisor = 1;
    for (; exponent < 0 && divisor < 1e300; exponent++) {
        divisor *= 10;
    }
    number /= divisor;
    return negative ? -number : number;
}

static uint32_t hex4(const char *at) {
    uint32_t value = 0;
    for (int i = 0; i < 4; i++) {
        value = value << 4 | (uint32_t)hex_digit(at[i]);
    }
    return value;
}

/* Reads one character of a checked string as UTF-8. */
static size_t next_character(const char **from, const char *end, char out[4]) {
    const char *at = *from;
    if (*at != '\\') {
        unsigned char first = (unsigned char)*at;
        size_t size = first >= 0xf0 ? 4 : first >= 0xe0 ? 3 : first >= 0xc0 ? 2 : 1;
        size_t have = 0;
        do {
            out[have++] = *at++;
        } while (have < size && at < end && ((unsigned char)*at & 0xc0) == 0x80);
        *from = at;
        return have;
    }
    char kind = at[1];
    *from = at + 2;
    if (kind != 'u') {
        static const char names[] = "bfnrt";
        static const char values[] = "\b\f\n\r\t";
        const char *named = strchr(names, kind);
        out[0] = named != NULL ? values[named - names] : kind;
        return 1;
    }
    uint32_t c = hex4(at + 2);
    *from = at + 6;
    if (c >= 0xd800 && c < 0xe000) {
        bool pair = c < 0xdc00 && end - *from >= 6 && at[6] == '\\' && at[7] == 'u';
        uint32_t low = pair ? hex4(at + 8) : 0;
        if (low >= 0xdc00 && low < 0xe000) {
            c = 0x10000 + ((c - 0xd800) << 10) + (low - 0xdc00);
            *from = at + 12;
        } else {
            c = 0xfffd;
        }
    }
    if (c < 0x80) {
        out[0] = (char)c;
        return 1;
    }
    size_t size = c < 0x800 ? 2 : c < 0x10000 ? 3 : 4;
    for (size_t i = size - 1; i > 0; i--) {
        out[i] = (char)(0x80 | (c & 0x3f));
        c >>= 6;
    }
    out[0] = (char)((size == 2 ? 0xc0 : size == 3 ? 0xe0 : 0xf0) | c);
    return size;
}

bool xl_json_text(xl_json value, char *out, size_t capacity) {
    if (capacity == 0) {
        return false;
    }
    out[0] = 0;
    if (value.data == NULL || *value.data != '"') {
        return false;
    }
    const char *at = value.data + 1;
    const char *end = value.data + value.size - 1;
    size_t used = 0;
    while (at < end) {
        char character[4];
        size_t size = next_character(&at, end, character);
        /* A zero would end the text early. */
        if (used + size >= capacity || character[0] == 0) {
            return false;
        }
        memcpy(out + used, character, size);
        used += size;
        out[used] = 0;
    }
    return true;
}

bool xl_json_is(xl_json value, const char *expected) {
    if (value.data == NULL || *value.data != '"') {
        return false;
    }
    const char *at = value.data + 1;
    const char *end = value.data + value.size - 1;
    size_t left = strlen(expected);
    while (at < end) {
        char character[4];
        size_t size = next_character(&at, end, character);
        if (size > left || memcmp(character, expected, size) != 0) {
            return false;
        }
        expected += size;
        left -= size;
    }
    return left == 0;
}

/* ---- SHA-256 ---- */

typedef struct sha256 {
    uint32_t state[8];
    uint8_t block[64];
    uint64_t size;
} sha256;

static uint32_t rotate(uint32_t value, int by) {
    return value >> by | value << (32 - by);
}

static void sha256_block(uint32_t state[8], const uint8_t *block) {
    static const uint32_t K[64] = {
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2};
    uint32_t w[64];
    uint32_t v[8];
    for (int i = 0; i < 16; i++) {
        w[i] = (uint32_t)block[i * 4] << 24 | (uint32_t)block[i * 4 + 1] << 16 | (uint32_t)block[i * 4 + 2] << 8 |
               block[i * 4 + 3];
    }
    for (int i = 16; i < 64; i++) {
        uint32_t a = w[i - 15];
        uint32_t b = w[i - 2];
        w[i] = w[i - 16] + (rotate(a, 7) ^ rotate(a, 18) ^ a >> 3) + w[i - 7] +
               (rotate(b, 17) ^ rotate(b, 19) ^ b >> 10);
    }
    memcpy(v, state, sizeof v);
    for (int i = 0; i < 64; i++) {
        uint32_t t1 = v[7] + (rotate(v[4], 6) ^ rotate(v[4], 11) ^ rotate(v[4], 25)) +
                      ((v[4] & v[5]) ^ (~v[4] & v[6])) + K[i] + w[i];
        uint32_t t2 = (rotate(v[0], 2) ^ rotate(v[0], 13) ^ rotate(v[0], 22)) +
                      ((v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]));
        memmove(v + 1, v, 7 * sizeof v[0]);
        v[4] += t1;
        v[0] = t1 + t2;
    }
    for (int i = 0; i < 8; i++) {
        state[i] += v[i];
    }
}

static void sha256_start(sha256 *hash) {
    static const uint32_t start[8] = {0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                                      0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19};
    memcpy(hash->state, start, sizeof start);
    hash->size = 0;
}

static void sha256_add(sha256 *hash, const void *data, size_t size) {
    const uint8_t *from = data;
    while (size > 0) {
        size_t used = (size_t)(hash->size % 64);
        size_t part = 64 - used < size ? 64 - used : size;
        if (part == 64) {
            sha256_block(hash->state, from);
        } else {
            memcpy(hash->block + used, from, part);
            if (used + part == 64) {
                sha256_block(hash->state, hash->block);
            }
        }
        hash->size += part;
        from += part;
        size -= part;
    }
}

static void sha256_end(sha256 *hash, uint8_t out[32]) {
    static const uint8_t padding[64] = {0x80};
    uint64_t bits = hash->size * 8;
    uint8_t length[8];
    for (int i = 0; i < 8; i++) {
        length[i] = (uint8_t)(bits >> (56 - 8 * i));
    }
    sha256_add(hash, padding, (size_t)((119 - hash->size % 64) % 64 + 1));
    sha256_add(hash, length, sizeof length);
    for (int i = 0; i < 32; i++) {
        out[i] = (uint8_t)(hash->state[i / 4] >> (24 - 8 * (i % 4)));
    }
}

void xl_sha256(const void *data, size_t size, uint8_t out[32]) {
    sha256 hash;
    sha256_start(&hash);
    sha256_add(&hash, data, size);
    sha256_end(&hash, out);
}

/* ---- identifiers ---- */

#define XUID_PREFIX 0x0009u

void xl_hex(const void *data, size_t size, char *out) {
    const uint8_t *bytes = data;
    for (size_t i = 0; i < size; i++) {
        *out++ = HEX[bytes[i] >> 4];
        *out++ = HEX[bytes[i] & 15];
    }
    *out = 0;
}

bool xl_unhex(const char *digits, void *out, size_t size) {
    uint8_t *bytes = out;
    if (digits == NULL || strlen(digits) != size * 2) {
        return false;
    }
    for (size_t i = 0; i < size; i++) {
        int high = hex_digit(digits[i * 2]);
        int low = hex_digit(digits[i * 2 + 1]);
        if (high < 0 || low < 0) {
            return false;
        }
        bytes[i] = (uint8_t)(high << 4 | low);
    }
    return true;
}

void xl_xuid_text(uint64_t xuid, char out[XL_XUID_TEXT]) {
    for (int i = 0; i < 16; i++) {
        out[i] = HEX[xuid >> (60 - 4 * i) & 15];
    }
    out[16] = 0;
}

bool xl_xuid_parse(const char *digits, uint64_t *xuid) {
    uint8_t bytes[8];
    if (!xl_unhex(digits, bytes, sizeof bytes)) {
        return false;
    }
    uint64_t value = 0;
    for (int i = 0; i < 8; i++) {
        value = value << 8 | bytes[i];
    }
    if (value >> 48 != XUID_PREFIX) {
        return false;
    }
    *xuid = value;
    return true;
}

uint64_t xl_xuid_of_key(const uint8_t public_key[XL_PUBLIC_KEY_SIZE]) {
    uint8_t hash[32];
    xl_sha256(public_key, XL_PUBLIC_KEY_SIZE, hash);
    uint64_t xuid = XUID_PREFIX;
    for (int i = 0; i < 6; i++) {
        xuid = xuid << 8 | hash[i];
    }
    return xuid;
}

static const char CROCKFORD[] = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

void xl_friend_code_of_key(const uint8_t public_key[XL_PUBLIC_KEY_SIZE], uint32_t attempt, char out[XL_CODE_TEXT]) {
    static const char domain[] = "xenon-live-friend-code-v1";
    uint8_t number[4] = {(uint8_t)(attempt >> 24), (uint8_t)(attempt >> 16), (uint8_t)(attempt >> 8),
                         (uint8_t)attempt};
    uint8_t hash[32];
    sha256 state;
    sha256_start(&state);
    sha256_add(&state, domain, sizeof domain - 1);
    sha256_add(&state, number, sizeof number);
    sha256_add(&state, public_key, XL_PUBLIC_KEY_SIZE);
    sha256_end(&state, hash);
    uint64_t bits = 0;
    for (int i = 0; i < 5; i++) {
        bits = bits << 8 | hash[i];
    }
    for (int i = 0; i < 8; i++) {
        out[i + (i > 3)] = CROCKFORD[bits >> (35 - 5 * i) & 31];
    }
    out[4] = '-';
    out[9] = 0;
}

bool xl_code_normalize(const char *typed, char out[XL_CODE_TEXT]) {
    size_t used = 0;
    for (; *typed != 0; typed++) {
        char c = *typed;
        if (c == '-' || c == ' ') {
            continue;
        }
        if (c >= 'a' && c <= 'z') {
            c = (char)(c - 'a' + 'A');
        }
        c = c == 'O' ? '0' : c == 'I' || c == 'L' ? '1' : c;
        if (used == 8 || strchr(CROCKFORD, c) == NULL) {
            return false;
        }
        out[used + (used > 3)] = c;
        used++;
    }
    out[4] = '-';
    out[9] = 0;
    return used == 8;
}

const char *xl_result_name(xl_result result) {
    static const char *const names[] = {"ok",      "bad argument", "out of memory", "busy",    "no answer",
                                        "refused", "bad answer",   "cannot sign",   "canceled"};
    return (size_t)result < sizeof names / sizeof *names ? names[result] : "unknown";
}

/* ---- the client ---- */

#define HEARTBEAT_MS 15000u
#define RETRY_MAX_MS 60000u
/* Before this no Xbox 360 was sold: the device's clock is not set. */
#define EARLIEST_UNLOCK 1132617600
/* For what the client itself asks: one each of sign-in, unlocks and heartbeat. */
#define OWN_SLOTS 3
#define SLOTS (XL_PENDING_MAX + OWN_SLOTS)

typedef enum kind {
    KIND_USER,
    KIND_CHALLENGE,
    KIND_VERIFY,
    KIND_CLAIM_CHALLENGE,
    KIND_CLAIM,
    KIND_UNLOCKS,
    KIND_LOBBY_OPEN,
    KIND_HEARTBEAT
} kind;

typedef enum slot_state {
    SLOT_FREE,
    SLOT_WAITING, /* for a token */
    SLOT_SENT,
    SLOT_ORPHAN /* canceled, but the transport still reads its texts */
} slot_state;

typedef struct slot {
    slot_state state;
    kind kind;
    bool retried;
    uint32_t id;
    uint64_t order;
    const char *method;
    char *path;
    char *body;
    size_t body_size;
    char *sent; /* the URL, and after its zero the authorization */
    xl_callback callback;
    void *user;
} slot;

typedef struct unlock {
    uint32_t title_id;
    uint32_t id;
    uint32_t gamerscore;
    int64_t at;
} unlock;

typedef struct timer {
    uint64_t at;
    uint32_t delay; /* 0 before the first failure */
} timer;

typedef enum socket_state { SOCKET_CLOSED, SOCKET_OPENING, SOCKET_OPEN } socket_state;

struct xl_client {
    xl_transport transport;
    void (*on_event)(void *user, const xl_event *event);
    void *event_user;
    char *url;
    char *audience;
    uint8_t public_key[XL_PUBLIC_KEY_SIZE];
    uint64_t key_xuid;

    bool started;
    bool signing_in;
    char token[XL_TOKEN_TEXT];
    uint64_t token_ends;
    uint64_t token_renews;
    bool ending;
    timer sign_in;
    uint64_t xuid;
    char gamertag[XL_GAMERTAG_TEXT];
    char friend_code[XL_CODE_TEXT];
    char claim_code[XL_CODE_TEXT];
    char *claim_label;

    slot slots[SLOTS];
    uint32_t last_id;
    uint64_t last_order;

    socket_state socket;
    timer reconnect;
    char *presence;

    unlock unlocks[XL_UNLOCK_QUEUE_MAX];
    size_t unlock_count;
    size_t unlocks_sent; /* the first so many are in a request */
    timer deliver;

    bool lobby_opening;
    char lobby[XL_ID_TEXT];
    uint64_t heartbeat_at;

    uint32_t random;
};

static uint64_t now_ms(const xl_client *client) {
    if (client->transport.now_ms != NULL) {
        return client->transport.now_ms(client->transport.user);
    }
    struct timespec now;
#ifdef _WIN32
    timespec_get(&now, TIME_UTC);
#else
    clock_gettime(CLOCK_REALTIME, &now);
#endif
    return (uint64_t)now.tv_sec * 1000 + (uint64_t)now.tv_nsec / 1000000;
}

/* Also when the clock was set back: nothing here waits for longer than `most`. */
static bool is_due(uint64_t now, uint64_t at, uint64_t most) {
    return now >= at || at - now > most;
}

static void retry_later(xl_client *client, timer *timer) {
    timer->delay = timer->delay == 0 ? 1000 : timer->delay < RETRY_MAX_MS / 2 ? timer->delay * 2 : RETRY_MAX_MS;
    client->random ^= client->random << 13;
    client->random ^= client->random >> 17;
    client->random ^= client->random << 5;
    /* Up to a quarter more, so that not all come back at once after an outage. */
    timer->at = now_ms(client) + timer->delay + client->random % (timer->delay / 4);
}

static void retry_now(timer *timer) {
    timer->at = 0;
    timer->delay = 0;
}

static bool retry_due(const xl_client *client, const timer *timer) {
    return is_due(now_ms(client), timer->at, RETRY_MAX_MS * 2);
}

static xl_response response_of(xl_result result) {
    xl_response response = {result, 0, "", "", {NULL, 0}};
    return response;
}

static void emit(xl_client *client, xl_event_type type, xl_json json) {
    if (client->on_event != NULL) {
        xl_event event = {type, json, XL_OK, "", false};
        client->on_event(client->event_user, &event);
    }
}

static void emit_failure(xl_client *client, xl_event_type type, const xl_response *response, bool final) {
    if (client->on_event != NULL) {
        xl_event event = {type, {NULL, 0}, response->result, response->code, final};
        client->on_event(client->event_user, &event);
    }
}

/* ---- requests ---- */

static void free_slot(slot *slot) {
    free(slot->path);
    free(slot->body);
    free(slot->sent);
    memset(slot, 0, sizeof *slot);
}

/* Frees the slot first: the callback may want it. */
static void finish(slot *done, const xl_response *response) {
    slot copy = *done;
    memset(done, 0, sizeof *done);
    if (copy.callback != NULL) {
        copy.callback(copy.user, response);
    }
    free_slot(&copy);
}

static void send_slot(xl_client *client, slot *slot) {
    bool signing = slot->kind == KIND_CHALLENGE || slot->kind == KIND_VERIFY || slot->kind == KIND_CLAIM_CHALLENGE ||
                   slot->kind == KIND_CLAIM;
    text sent = {0};
    put(&sent, client->url);
    put(&sent, slot->path);
    size_t authorization = sent.size + 1;
    if (!signing) {
        put_bytes(&sent, "", 1);
        put(&sent, "Bearer ");
        put(&sent, client->token);
    }
    free(slot->sent);
    slot->sent = sent.data;
    slot->state = SLOT_SENT;
    uint32_t id = slot->id;
    bool sending = false;
    if (!sent.failed) {
        xl_http_request request = {slot->method, sent.data, signing ? NULL : sent.data + authorization, slot->body,
                                   slot->body_size};
        sending = client->transport.http_send(client->transport.user, client, id, &request);
    }
    if (!sending) {
        xl_http_complete(client, id, 0, NULL, 0);
    }
}

/* Takes both texts, whatever comes of it. */
static xl_result submit(xl_client *client, kind kind, const char *method, text path, text body, xl_callback callback,
                        void *user) {
    bool own = kind != KIND_USER && kind != KIND_LOBBY_OPEN;
    size_t end = own ? SLOTS : XL_PENDING_MAX;
    slot *free_one = NULL;
    for (size_t i = own ? XL_PENDING_MAX : 0; i < end && free_one == NULL; i++) {
        if (client->slots[i].state == SLOT_FREE) {
            free_one = &client->slots[i];
        }
    }
    if (client->ending) {
        free(path.data);
        free(body.data);
        return XL_ERR_CANCELED;
    }
    if (path.failed || body.failed || free_one == NULL) {
        bool memory = path.failed || body.failed;
        free(path.data);
        free(body.data);
        return memory ? XL_ERR_MEMORY : XL_ERR_BUSY;
    }
    client->last_id = client->last_id == UINT32_MAX ? 1 : client->last_id + 1;
    free_one->kind = kind;
    free_one->id = client->last_id;
    free_one->order = ++client->last_order;
    free_one->method = method;
    free_one->path = path.data;
    free_one->body = body.data;
    free_one->body_size = body.size;
    free_one->callback = callback;
    free_one->user = user;
    bool signing = kind == KIND_CHALLENGE || kind == KIND_VERIFY || kind == KIND_CLAIM_CHALLENGE || kind == KIND_CLAIM;
    free_one->state = SLOT_WAITING;
    if (signing || client->token[0] != 0) {
        send_slot(client, free_one);
    }
    return XL_OK;
}

static slot *oldest_waiting(xl_client *client) {
    slot *oldest = NULL;
    for (size_t i = 0; i < SLOTS; i++) {
        slot *slot = &client->slots[i];
        if (slot->state == SLOT_WAITING && (oldest == NULL || slot->order < oldest->order)) {
            oldest = slot;
        }
    }
    return oldest;
}

static void answer(xl_client *client, slot *slot, const xl_response *response);

/* Not those that the callbacks make meanwhile. */
static void fail_waiting(xl_client *client, const xl_response *response) {
    uint64_t last = client->last_order;
    slot *slot;
    while ((slot = oldest_waiting(client)) != NULL && slot->order <= last) {
        answer(client, slot, response);
    }
}

/* ---- signing in ---- */

static void begin_sign_in(xl_client *client);

static void sign_in_failed(xl_client *client, const xl_response *response) {
    client->signing_in = false;
    int status = response->status;
    bool final = response->result == XL_ERR_REFUSED && (status == 400 || status == 403 || status == 404 || status == 409);
    if (final) {
        client->started = false;
    } else {
        retry_later(client, &client->sign_in);
    }
    if (client->token[0] == 0) {
        fail_waiting(client, response);
    }
    emit_failure(client, XL_EVENT_SIGN_IN_FAILED, response, final);
}

/* The body of a verify or claim request. */
static xl_result signed_body(xl_client *client, xl_json challenge, bool claim, text *body) {
    char nonce[129];
    if (!xl_json_text(xl_json_get(challenge, "nonce"), nonce, sizeof nonce)) {
        return XL_ERR_PROTOCOL;
    }
    text message = {0};
    put(&message, claim ? "xenon-live-link-v1\n" : "xenon-live-auth-v1\n");
    put(&message, client->audience);
    put(&message, "\n");
    put(&message, nonce);
    put(&message, "\n");
    put_xuid(&message, client->key_xuid);
    if (claim) {
        put(&message, "\n");
        put(&message, client->claim_code);
    }
    uint8_t signature[XL_SIGNATURE_MAX];
    size_t size = 0;
    bool signed_it = !message.failed && client->transport.sign(client->transport.user, message.data, message.size,
                                                               signature, &size);
    bool failed = message.failed;
    free(message.data);
    if (failed) {
        return XL_ERR_MEMORY;
    }
    if (!signed_it || size > sizeof signature) {
        return XL_ERR_SIGN;
    }
    put(body, "{");
    text_field(body, "nonce", nonce);
    hex_field(body, "public_key", client->public_key, sizeof client->public_key);
    hex_field(body, "signature", signature, size);
    if (claim) {
        text_field(body, "code", client->claim_code);
        text_field(body, "device_label", client->claim_label);
    }
    put(body, "}");
    return XL_OK;
}

static bool take_session(xl_client *client, xl_json json) {
    char token[XL_TOKEN_TEXT];
    char xuid[XL_XUID_TEXT];
    int64_t lasts = xl_json_int(xl_json_get(json, "expires_in_s"), 0);
    if (!xl_json_text(xl_json_get(json, "token"), token, sizeof token) || token[0] == 0 ||
        strpbrk(token, "\r\n") != NULL || !xl_json_text(xl_json_get(json, "xuid"), xuid, sizeof xuid) ||
        !xl_xuid_parse(xuid, &client->xuid) || lasts <= 0 || lasts > INT32_MAX) {
        return false;
    }
    memcpy(client->token, token, sizeof token);
    uint64_t now = now_ms(client);
    client->token_ends = now + (uint64_t)lasts * 1000;
    client->token_renews = now + (uint64_t)lasts * 900;
    xl_json_text(xl_json_get(json, "gamertag"), client->gamertag, sizeof client->gamertag);
    xl_json_text(xl_json_get(json, "friend_code"), client->friend_code, sizeof client->friend_code);
    client->signing_in = false;
    client->started = true;
    retry_now(&client->sign_in);
    retry_now(&client->deliver);
    return true;
}

static void signed_in(xl_client *client, xl_json json) {
    emit(client, XL_EVENT_SIGNED_IN, json);
    slot *slot;
    while (client->token[0] != 0 && (slot = oldest_waiting(client)) != NULL) {
        send_slot(client, slot);
    }
    xl_client_poll(client);
}

static void begin_sign_in(xl_client *client) {
    if (!client->started || client->signing_in || !retry_due(client, &client->sign_in)) {
        return;
    }
    client->signing_in = true;
    text path = {0};
    text body = {0};
    put(&path, "/v1/auth/challenge");
    xl_result result = submit(client, KIND_CHALLENGE, "POST", path, body, NULL, NULL);
    if (result != XL_OK) {
        xl_response response = response_of(result);
        sign_in_failed(client, &response);
    }
}

static void got_challenge(xl_client *client, slot *slot, const xl_response *response) {
    bool claim = slot->kind == KIND_CLAIM_CHALLENGE;
    xl_callback callback = slot->callback;
    void *user = slot->user;
    slot->callback = NULL;
    xl_result result = response->result;
    text path = {0};
    text body = {0};
    if (result == XL_OK) {
        result = signed_body(client, response->json, claim, &body);
    }
    finish(slot, response);
    if (result == XL_OK) {
        put(&path, claim ? "/v1/devices/claim" : "/v1/auth/verify");
        result = submit(client, claim ? KIND_CLAIM : KIND_VERIFY, "POST", path, body, callback, user);
        if (result == XL_OK) {
            return;
        }
    } else {
        free(body.data);
    }
    xl_response failure = response->result == XL_OK ? response_of(result) : *response;
    if (claim) {
        client->signing_in = false;
        callback(user, &failure);
    } else {
        sign_in_failed(client, &failure);
    }
}

/* ---- unlocks ---- */

#define UNLOCK_SIZE 20
#define QUEUE_HEAD 16
#define QUEUE_CHECK 8
#define QUEUE_SIZE_MAX (QUEUE_HEAD + XL_UNLOCK_QUEUE_MAX * UNLOCK_SIZE + QUEUE_CHECK)

static void put_le(uint8_t *out, uint64_t value, int size) {
    for (int i = 0; i < size; i++) {
        out[i] = (uint8_t)(value >> (8 * i));
    }
}

static uint64_t get_le(const uint8_t *from, int size) {
    uint64_t value = 0;
    for (int i = size - 1; i >= 0; i--) {
        value = value << 8 | from[i];
    }
    return value;
}

/* "XLQ1", the key's XUID, a count, the unlocks, and the start of the hash of all that. */
static void save_unlocks(xl_client *client) {
    if (client->transport.queue_save == NULL) {
        return;
    }
    uint8_t data[QUEUE_SIZE_MAX];
    uint8_t hash[32];
    memcpy(data, "XLQ1", 4);
    put_le(data + 4, client->key_xuid, 8);
    put_le(data + 12, client->unlock_count, 4);
    size_t size = QUEUE_HEAD;
    for (size_t i = 0; i < client->unlock_count; i++, size += UNLOCK_SIZE) {
        put_le(data + size, client->unlocks[i].title_id, 4);
        put_le(data + size + 4, client->unlocks[i].id, 4);
        put_le(data + size + 8, client->unlocks[i].gamerscore, 4);
        put_le(data + size + 12, (uint64_t)client->unlocks[i].at, 8);
    }
    xl_sha256(data, size, hash);
    memcpy(data + size, hash, QUEUE_CHECK);
    client->transport.queue_save(client->transport.user, data, size + QUEUE_CHECK);
}

static void load_unlocks(xl_client *client) {
    if (client->transport.queue_load == NULL) {
        return;
    }
    uint8_t data[QUEUE_SIZE_MAX];
    uint8_t hash[32];
    size_t size = client->transport.queue_load(client->transport.user, data, sizeof data);
    if (size < QUEUE_HEAD + QUEUE_CHECK || size > sizeof data || memcmp(data, "XLQ1", 4) != 0 ||
        get_le(data + 4, 8) != client->key_xuid) {
        return;
    }
    size_t count = (size_t)get_le(data + 12, 4);
    size -= QUEUE_CHECK;
    xl_sha256(data, size, hash);
    if (count > XL_UNLOCK_QUEUE_MAX || size != QUEUE_HEAD + count * UNLOCK_SIZE ||
        memcmp(data + size, hash, QUEUE_CHECK) != 0) {
        return;
    }
    for (size_t i = 0; i < count; i++) {
        const uint8_t *from = data + QUEUE_HEAD + i * UNLOCK_SIZE;
        client->unlocks[i].title_id = (uint32_t)get_le(from, 4);
        client->unlocks[i].id = (uint32_t)get_le(from + 4, 4);
        client->unlocks[i].gamerscore = (uint32_t)get_le(from + 8, 4);
        client->unlocks[i].at = (int64_t)get_le(from + 12, 8);
    }
    client->unlock_count = count;
}

/* The server tells a toast's name and gamerscore over the WebSocket: while one is on its way, the unlocks wait for it. */
static bool socket_expected(const xl_client *client) {
    return client->socket == SOCKET_OPENING ||
           (client->transport.ws_open != NULL && client->socket == SOCKET_CLOSED && retry_due(client, &client->reconnect));
}

static void deliver_unlocks(xl_client *client) {
    if (client->token[0] == 0 || client->unlocks_sent != 0 || client->unlock_count == 0 || socket_expected(client) ||
        !retry_due(client, &client->deliver)) {
        return;
    }
    size_t count = client->unlock_count < XL_BATCH_MAX ? client->unlock_count : XL_BATCH_MAX;
    text path = {0};
    text body = {0};
    put(&path, "/v1/achievements/unlock");
    put(&body, "[");
    for (size_t i = 0; i < count; i++) {
        const unlock *unlock = &client->unlocks[i];
        put_comma(&body);
        put(&body, "{");
        title_field(&body, "title_id", unlock->title_id);
        int_field(&body, "id", unlock->id);
        int_field(&body, "gamerscore", unlock->gamerscore);
        if (unlock->at >= EARLIEST_UNLOCK) {
            int_field(&body, "unlocked_at", unlock->at);
        }
        put(&body, "}");
    }
    put(&body, "]");
    client->unlocks_sent = count;
    if (submit(client, KIND_UNLOCKS, "POST", path, body, NULL, NULL) != XL_OK) {
        client->unlocks_sent = 0;
        retry_later(client, &client->deliver);
    }
}

static void got_unlocks(xl_client *client, const xl_response *response) {
    size_t count = client->unlocks_sent;
    int status = response->status;
    client->unlocks_sent = 0;
    bool refused = response->result == XL_ERR_REFUSED && status >= 400 && status < 500 && status != 401 &&
                   status != 408 && status != 429;
    if (response->result != XL_OK && !refused) {
        retry_later(client, &client->deliver);
        return;
    }
    client->unlock_count -= count;
    memmove(client->unlocks, client->unlocks + count, client->unlock_count * sizeof client->unlocks[0]);
    retry_now(&client->deliver);
    save_unlocks(client);
    if (refused) {
        emit_failure(client, XL_EVENT_UNLOCKS_REFUSED, response, true);
    } else {
        emit(client, XL_EVENT_UNLOCKS_DELIVERED, response->json);
    }
    deliver_unlocks(client);
}

xl_result xl_unlock(xl_client *client, uint32_t title_id, uint32_t achievement_id, uint32_t gamerscore) {
    if (title_id == 0 || achievement_id > UINT16_MAX) {
        return XL_ERR_ARGUMENT;
    }
    for (size_t i = 0; i < client->unlock_count; i++) {
        if (client->unlocks[i].title_id == title_id && client->unlocks[i].id == achievement_id) {
            return XL_OK;
        }
    }
    if (client->unlock_count == XL_UNLOCK_QUEUE_MAX) {
        return XL_ERR_BUSY;
    }
    unlock added = {title_id, achievement_id, gamerscore, (int64_t)(now_ms(client) / 1000)};
    client->unlocks[client->unlock_count++] = added;
    save_unlocks(client);
    deliver_unlocks(client);
    return XL_OK;
}

size_t xl_unlocks_waiting(const xl_client *client) {
    return client->unlock_count;
}

/* ---- answers ---- */

static void answer(xl_client *client, slot *slot, const xl_response *response) {
    switch (slot->kind) {
    case KIND_USER:
        finish(slot, response);
        break;
    case KIND_CHALLENGE:
    case KIND_CLAIM_CHALLENGE:
        got_challenge(client, slot, response);
        break;
    case KIND_VERIFY:
    case KIND_CLAIM: {
        bool claim = slot->kind == KIND_CLAIM;
        xl_response taken = *response;
        if (taken.result == XL_OK && !take_session(client, taken.json)) {
            taken = response_of(XL_ERR_PROTOCOL);
        }
        if (claim) {
            client->signing_in = false;
        }
        finish(slot, &taken);
        if (taken.result == XL_OK) {
            signed_in(client, taken.json);
        } else if (!claim) {
            sign_in_failed(client, &taken);
        }
        break;
    }
    case KIND_UNLOCKS:
        finish(slot, response);
        got_unlocks(client, response);
        break;
    case KIND_LOBBY_OPEN:
        client->lobby_opening = false;
        if (response->result == XL_OK) {
            xl_json_text(xl_json_get(response->json, "lobby_id"), client->lobby, sizeof client->lobby);
            client->heartbeat_at = now_ms(client) + HEARTBEAT_MS;
        }
        finish(slot, response);
        break;
    case KIND_HEARTBEAT: {
        bool current = client->lobby[0] != 0 && strstr(slot->path, client->lobby) != NULL;
        finish(slot, response);
        if (current && response->status == 404) {
            client->lobby[0] = 0;
            emit(client, XL_EVENT_LOBBY_LOST, NOTHING);
        }
        break;
    }
    }
}

void xl_http_complete(xl_client *client, uint32_t id, int status, const char *body, size_t body_size) {
    slot *slot = NULL;
    for (size_t i = 0; i < SLOTS && slot == NULL; i++) {
        if (client->slots[i].id == id && client->slots[i].state >= SLOT_SENT) {
            slot = &client->slots[i];
        }
    }
    if (slot == NULL) {
        return;
    }
    if (slot->state == SLOT_ORPHAN) {
        free_slot(slot);
        return;
    }
    char code[33] = "";
    char message[257] = "";
    xl_response response = response_of(XL_OK);
    response.status = status;
    xl_json json = xl_json_check(body, body_size);
    if (status == 0) {
        response.result = XL_ERR_TRANSPORT;
    } else if (status < 200 || status > 299) {
        xl_json error = xl_json_get(json, "error");
        xl_json_text(xl_json_get(error, "code"), code, sizeof code);
        xl_json_text(xl_json_get(error, "message"), message, sizeof message);
        response.result = XL_ERR_REFUSED;
        response.code = code;
        response.message = message;
    } else if (json.data == NULL && body_size != 0) {
        response.result = XL_ERR_PROTOCOL;
    } else {
        response.json = json;
    }
    bool signing = slot->kind >= KIND_CHALLENGE && slot->kind <= KIND_CLAIM;
    if (status == 401 && !signing && !slot->retried && client->started) {
        /* The token ran out, or the server has a new secret: the request goes out again with a new one. */
        const char *used = slot->sent + strlen(slot->sent) + 1 + strlen("Bearer ");
        slot->retried = true;
        if (client->token[0] != 0 && strcmp(used, client->token) != 0) {
            send_slot(client, slot);
            return;
        }
        client->token[0] = 0;
        slot->state = SLOT_WAITING;
        begin_sign_in(client);
        return;
    }
    answer(client, slot, &response);
}

/* ---- the WebSocket ---- */

static void connect_socket(xl_client *client) {
    if (client->transport.ws_open == NULL || client->socket != SOCKET_CLOSED || client->token[0] == 0 ||
        !retry_due(client, &client->reconnect)) {
        return;
    }
    text url = {0};
    text authorization = {0};
    put(&url, "ws");
    put(&url, client->url + strlen("http")); /* https becomes wss */
    put(&url, "/v1/ws");
    put(&authorization, "Bearer ");
    put(&authorization, client->token);
    client->socket = SOCKET_OPENING;
    if (url.failed || authorization.failed ||
        !client->transport.ws_open(client->transport.user, client, url.data, authorization.data)) {
        xl_ws_closed(client, 0);
    }
    free(url.data);
    free(authorization.data);
}

static void close_socket(xl_client *client) {
    if (client->socket != SOCKET_CLOSED) {
        client->socket = SOCKET_CLOSED;
        client->transport.ws_close(client->transport.user);
    }
}

void xl_ws_closed(xl_client *client, int http_status) {
    if (client->socket == SOCKET_CLOSED) {
        return;
    }
    bool was_open = client->socket == SOCKET_OPEN;
    client->socket = SOCKET_CLOSED;
    retry_later(client, &client->reconnect);
    if (http_status == 401) {
        client->token[0] = 0;
    }
    if (was_open) {
        emit(client, XL_EVENT_DISCONNECTED, NOTHING);
    }
    deliver_unlocks(client);
}

static void send_presence(xl_client *client) {
    if (client->socket == SOCKET_OPEN && client->presence != NULL) {
        client->transport.ws_send(client->transport.user, client->presence, strlen(client->presence));
    }
}

void xl_ws_message(xl_client *client, const char *frame, size_t size) {
    static const struct {
        const char *name;
        xl_event_type type;
    } pushes[] = {
        {"hello", XL_EVENT_CONNECTED},
        {"presence", XL_EVENT_PRESENCE},
        {"friend_request", XL_EVENT_FRIEND_REQUEST},
        {"friend_added", XL_EVENT_FRIEND_ADDED},
        {"friend_removed", XL_EVENT_FRIEND_REMOVED},
        {"invite", XL_EVENT_INVITE},
        {"party", XL_EVENT_PARTY},
        {"party_left", XL_EVENT_PARTY_LEFT},
        {"achievement", XL_EVENT_ACHIEVEMENT},
        {"message", XL_EVENT_MESSAGE},
        {"error", XL_EVENT_SERVER_ERROR},
    };
    xl_json json = xl_json_check(frame, size);
    if (client->socket == SOCKET_CLOSED || json.data == NULL || *json.data != '{') {
        return;
    }
    xl_json kind = xl_json_get(json, "type");
    xl_event_type type = XL_EVENT_OTHER;
    for (size_t i = 0; i < sizeof pushes / sizeof *pushes; i++) {
        if (xl_json_is(kind, pushes[i].name)) {
            type = pushes[i].type;
        }
    }
    if (type == XL_EVENT_CONNECTED) {
        client->socket = SOCKET_OPEN;
        retry_now(&client->reconnect);
        send_presence(client);
    }
    emit(client, type, json);
    if (type == XL_EVENT_CONNECTED) {
        deliver_unlocks(client);
    }
}

xl_result xl_set_presence(xl_client *client, const xl_presence *presence) {
    if (presence->state == NULL || (presence->joinable && presence->session == NULL)) {
        return XL_ERR_ARGUMENT;
    }
    text frame = {0};
    put(&frame, "{");
    text_field(&frame, "type", "presence");
    title_field(&frame, "title_id", presence->title_id);
    int_field(&frame, "network_version", presence->network_version);
    text_field(&frame, "state", presence->state);
    text_field(&frame, "rich_presence", presence->rich_presence);
    bool_field(&frame, "joinable", presence->joinable);
    if (presence->session != NULL) {
        hex_field(&frame, "xsession_info", presence->session, XL_SESSION_SIZE);
    }
    put(&frame, "}");
    if (frame.failed) {
        free(frame.data);
        return XL_ERR_MEMORY;
    }
    free(client->presence);
    client->presence = frame.data;
    send_presence(client);
    return XL_OK;
}

/* ---- the client's life ---- */

static char *copy_text(const char *source, size_t size) {
    char *copy = malloc(size + 1);
    if (copy != NULL) {
        memcpy(copy, source, size);
        copy[size] = 0;
    }
    return copy;
}

xl_result xl_client_create(const xl_config *config, const xl_transport *transport, xl_client **out) {
    *out = NULL;
    if (config->url == NULL || config->audience == NULL || config->public_key[0] != 4 || transport->http_send == NULL ||
        transport->sign == NULL ||
        (transport->ws_open != NULL && (transport->ws_send == NULL || transport->ws_close == NULL)) ||
        (strncmp(config->url, "http://", 7) != 0 && strncmp(config->url, "https://", 8) != 0)) {
        return XL_ERR_ARGUMENT;
    }
    size_t url_size = strlen(config->url);
    while (config->url[url_size - 1] == '/') {
        url_size--;
    }
    xl_client *client = calloc(1, sizeof *client);
    if (client == NULL) {
        return XL_ERR_MEMORY;
    }
    client->transport = *transport;
    client->on_event = config->on_event;
    client->event_user = config->event_user;
    client->url = copy_text(config->url, url_size);
    client->audience = copy_text(config->audience, strlen(config->audience));
    if (client->url == NULL || client->audience == NULL) {
        xl_client_destroy(client);
        return XL_ERR_MEMORY;
    }
    memcpy(client->public_key, config->public_key, sizeof client->public_key);
    client->key_xuid = xl_xuid_of_key(client->public_key);
    client->random = (uint32_t)(client->key_xuid ^ now_ms(client)) | 1;
    load_unlocks(client);
    *out = client;
    return XL_OK;
}

static void cancel_all(xl_client *client, bool destroying) {
    uint64_t last = client->last_order;
    xl_response canceled = response_of(XL_ERR_CANCELED);
    for (size_t i = 0; i < SLOTS; i++) {
        slot *slot = &client->slots[i];
        if ((slot->state != SLOT_WAITING && slot->state != SLOT_SENT) || slot->order > last) {
            continue;
        }
        xl_callback callback = slot->callback;
        void *user = slot->user;
        if (slot->state == SLOT_SENT && !destroying) {
            slot->state = SLOT_ORPHAN;
        } else {
            free_slot(slot);
        }
        if (callback != NULL) {
            callback(user, &canceled);
        }
    }
}

static void sign_out(xl_client *client, bool destroying) {
    client->started = false;
    client->signing_in = false;
    client->token[0] = 0;
    client->unlocks_sent = 0;
    client->lobby[0] = 0;
    client->lobby_opening = false;
    close_socket(client);
    cancel_all(client, destroying);
    retry_now(&client->sign_in);
    retry_now(&client->reconnect);
    retry_now(&client->deliver);
}

void xl_client_destroy(xl_client *client) {
    if (client == NULL) {
        return;
    }
    client->on_event = NULL;
    client->ending = true;
    sign_out(client, true);
    /* What an earlier stop left. */
    for (size_t i = 0; i < SLOTS; i++) {
        free_slot(&client->slots[i]);
    }
    free(client->url);
    free(client->audience);
    free(client->claim_label);
    free(client->presence);
    free(client);
}

void xl_client_start(xl_client *client) {
    client->started = true;
    xl_client_poll(client);
}

void xl_client_stop(xl_client *client) {
    sign_out(client, false);
}

void xl_client_poll(xl_client *client) {
    if (!client->started) {
        return;
    }
    uint64_t now = now_ms(client);
    if (client->token[0] != 0 && now >= client->token_ends) {
        client->token[0] = 0;
    }
    if (client->token[0] == 0 || now >= client->token_renews) {
        begin_sign_in(client);
    }
    connect_socket(client);
    deliver_unlocks(client);
    if (client->token[0] != 0 && client->lobby[0] != 0 && is_due(now, client->heartbeat_at, HEARTBEAT_MS)) {
        text path = {0};
        text body = {0};
        client->heartbeat_at = now + HEARTBEAT_MS;
        put(&path, "/v1/lobbies/");
        put_url(&path, client->lobby);
        put(&body, "{}");
        /* Busy: the one before has no answer yet, and the next is not far. */
        (void)submit(client, KIND_HEARTBEAT, "PATCH", path, body, NULL, NULL);
    }
}

bool xl_client_signed_in(const xl_client *client) {
    return client->token[0] != 0;
}

bool xl_client_connected(const xl_client *client) {
    return client->socket == SOCKET_OPEN;
}

uint64_t xl_client_xuid(const xl_client *client) {
    return client->xuid;
}

const char *xl_client_gamertag(const xl_client *client) {
    return client->gamertag;
}

const char *xl_client_friend_code(const xl_client *client) {
    return client->friend_code;
}

const char *xl_client_lobby(const xl_client *client) {
    return client->lobby;
}

/* ---- what can be asked ---- */

static text path_of(const char *start) {
    text path = {0};
    put(&path, start);
    return path;
}

static text path_with(const char *start, const char *part, const char *rest) {
    text path = path_of(start);
    put_url(&path, part);
    put(&path, rest);
    return path;
}

static text title_path(const char *start, uint32_t title_id) {
    text path = path_of(start);
    put_title(&path, title_id);
    return path;
}

static text no_body(void) {
    text body = {0};
    return body;
}

static text object(void) {
    return path_of("{");
}

static text xuid_body(uint64_t xuid) {
    text body = object();
    xuid_field(&body, "xuid", xuid);
    put(&body, "}");
    return body;
}

static xl_result ask(xl_client *client, const char *method, text path, text body, xl_callback callback, void *user) {
    return submit(client, KIND_USER, method, path, body, callback, user);
}

static bool good_batch(const uint64_t *xuids, size_t count) {
    return xuids != NULL && count >= 1 && count <= XL_BATCH_MAX;
}

xl_result xl_request(xl_client *client, const char *method, const char *path, const char *body, xl_callback callback,
                     void *user) {
    /* `method` is kept as it is given, so it has to be one of these. */
    static const char *const methods[] = {"GET", "POST", "PATCH", "PUT", "DELETE"};
    for (size_t i = 0; i < sizeof methods / sizeof *methods; i++) {
        if (strcmp(method, methods[i]) == 0 && strncmp(path, "/v1/", 4) == 0) {
            return ask(client, methods[i], path_of(path), body == NULL ? no_body() : path_of(body), callback, user);
        }
    }
    return XL_ERR_ARGUMENT;
}

xl_result xl_get_profile(xl_client *client, const char *who, xl_callback callback, void *user) {
    text path = who == NULL ? path_of("/v1/profile") : path_with("/v1/profiles/", who, "");
    return ask(client, "GET", path, no_body(), callback, user);
}

xl_result xl_change_profile(xl_client *client, const xl_profile_change *change, xl_callback callback, void *user) {
    if (change->avatar_id < -1 || change->avatar_id > 255) {
        return XL_ERR_ARGUMENT;
    }
    text body = object();
    text_field(&body, "gamertag", change->gamertag);
    text_field(&body, "motto", change->motto);
    text_field(&body, "bio", change->bio);
    text_field(&body, "zone", change->zone);
    text_field(&body, "appearance", change->appearance);
    if (change->avatar_id >= 0) {
        int_field(&body, "avatar_id", change->avatar_id);
    }
    put(&body, "}");
    return ask(client, "PATCH", path_of("/v1/profile"), body, callback, user);
}

xl_result xl_get_friends(xl_client *client, xl_callback callback, void *user) {
    return ask(client, "GET", path_of("/v1/friends"), no_body(), callback, user);
}

xl_result xl_request_friend(xl_client *client, const char *who, xl_callback callback, void *user) {
    uint64_t xuid;
    char code[XL_CODE_TEXT];
    bool by_xuid = xl_xuid_parse(who, &xuid);
    if (!by_xuid && !xl_code_normalize(who, code)) {
        return XL_ERR_ARGUMENT;
    }
    text body = object();
    text_field(&body, by_xuid ? "xuid" : "code", by_xuid ? who : code);
    put(&body, "}");
    return ask(client, "POST", path_of("/v1/friends/request"), body, callback, user);
}

xl_result xl_accept_friend(xl_client *client, uint64_t xuid, xl_callback callback, void *user) {
    return ask(client, "POST", path_of("/v1/friends/accept"), xuid_body(xuid), callback, user);
}

xl_result xl_decline_friend(xl_client *client, uint64_t xuid, xl_callback callback, void *user) {
    return ask(client, "POST", path_of("/v1/friends/decline"), xuid_body(xuid), callback, user);
}

xl_result xl_remove_friend(xl_client *client, uint64_t xuid, xl_callback callback, void *user) {
    text path = path_of("/v1/friends/");
    put_xuid(&path, xuid);
    return ask(client, "DELETE", path, no_body(), callback, user);
}

xl_result xl_block(xl_client *client, uint64_t xuid, xl_callback callback, void *user) {
    return ask(client, "POST", path_of("/v1/friends/block"), xuid_body(xuid), callback, user);
}

xl_result xl_unblock(xl_client *client, uint64_t xuid, xl_callback callback, void *user) {
    return ask(client, "POST", path_of("/v1/friends/unblock"), xuid_body(xuid), callback, user);
}

static void session_fields(text *body, uint32_t title_id, uint32_t network_version, const uint8_t *session) {
    title_field(body, "title_id", title_id);
    int_field(body, "network_version", network_version);
    hex_field(body, "xsession_info", session, XL_SESSION_SIZE);
}

xl_result xl_invite_to_game(xl_client *client, const uint64_t *xuids, size_t count, uint32_t title_id,
                            uint32_t network_version, const uint8_t session[XL_SESSION_SIZE], xl_callback callback,
                            void *user) {
    if (!good_batch(xuids, count) || session == NULL) {
        return XL_ERR_ARGUMENT;
    }
    text body = object();
    text_field(&body, "kind", "game");
    xuids_field(&body, "to", xuids, count);
    session_fields(&body, title_id, network_version, session);
    put(&body, "}");
    return ask(client, "POST", path_of("/v1/invites"), body, callback, user);
}

xl_result xl_invite_to_party(xl_client *client, const uint64_t *xuids, size_t count, xl_callback callback, void *user) {
    if (!good_batch(xuids, count)) {
        return XL_ERR_ARGUMENT;
    }
    text body = object();
    text_field(&body, "kind", "party");
    xuids_field(&body, "to", xuids, count);
    put(&body, "}");
    return ask(client, "POST", path_of("/v1/invites"), body, callback, user);
}

xl_result xl_dismiss_invite(xl_client *client, const char *invite_id, xl_callback callback, void *user) {
    return ask(client, "DELETE", path_with("/v1/invites/", invite_id, ""), no_body(), callback, user);
}

static text open_body(bool open) {
    text body = object();
    bool_field(&body, "open", open);
    put(&body, "}");
    return body;
}

xl_result xl_create_party(xl_client *client, bool open, xl_callback callback, void *user) {
    return ask(client, "POST", path_of("/v1/parties"), open_body(open), callback, user);
}

xl_result xl_get_party(xl_client *client, const char *party_id, xl_callback callback, void *user) {
    return ask(client, "GET", path_with("/v1/parties/", party_id, ""), no_body(), callback, user);
}

xl_result xl_open_party(xl_client *client, const char *party_id, bool open, xl_callback callback, void *user) {
    return ask(client, "PATCH", path_with("/v1/parties/", party_id, ""), open_body(open), callback, user);
}

xl_result xl_join_party(xl_client *client, const char *party_id, xl_callback callback, void *user) {
    return ask(client, "POST", path_with("/v1/parties/", party_id, "/join"), no_body(), callback, user);
}

xl_result xl_leave_party(xl_client *client, const char *party_id, xl_callback callback, void *user) {
    return ask(client, "POST", path_with("/v1/parties/", party_id, "/leave"), no_body(), callback, user);
}

xl_result xl_kick_from_party(xl_client *client, const char *party_id, uint64_t xuid, xl_callback callback, void *user) {
    return ask(client, "POST", path_with("/v1/parties/", party_id, "/kick"), xuid_body(xuid), callback, user);
}

xl_result xl_promote_in_party(xl_client *client, const char *party_id, uint64_t xuid, xl_callback callback,
                              void *user) {
    return ask(client, "POST", path_with("/v1/parties/", party_id, "/promote"), xuid_body(xuid), callback, user);
}

xl_result xl_set_party_session(xl_client *client, const char *party_id, uint32_t title_id, uint32_t network_version,
                               bool find_game, const uint8_t *session, xl_callback callback, void *user) {
    text body = object();
    name(&body, "session");
    if (session == NULL) {
        put(&body, "null");
    } else {
        put(&body, "{");
        text_field(&body, "kind", find_game ? "find_game" : "private_match");
        session_fields(&body, title_id, network_version, session);
        put(&body, "}");
    }
    put(&body, "}");
    return ask(client, "POST", path_with("/v1/parties/", party_id, "/session"), body, callback, user);
}

xl_result xl_get_achievements(xl_client *client, uint32_t title_id, const char *who, xl_callback callback, void *user) {
    text path = who == NULL ? path_of("/v1/achievements/") : path_with("/v1/profiles/", who, "/achievements/");
    put_title(&path, title_id);
    return ask(client, "GET", path, no_body(), callback, user);
}

xl_result xl_compare_achievements(xl_client *client, uint32_t title_id, const char *who, xl_callback callback,
                                  void *user) {
    if (who == NULL) {
        return XL_ERR_ARGUMENT;
    }
    text path = title_path("/v1/achievements/", title_id);
    put(&path, "/compare/");
    put_url(&path, who);
    return ask(client, "GET", path, no_body(), callback, user);
}

static text board_path(uint32_t title_id, const char *board) {
    text path = title_path("/v1/leaderboards/", title_id);
    put(&path, "/");
    put_url(&path, board);
    return path;
}

xl_result xl_submit_score(xl_client *client, uint32_t title_id, const char *board, int64_t score, const char *mode,
                          const char *stats, xl_callback callback, void *user) {
    if (board == NULL || (stats != NULL && xl_json_check(stats, strlen(stats)).data == NULL)) {
        return XL_ERR_ARGUMENT;
    }
    text body = object();
    int_field(&body, "score", score);
    text_field(&body, "mode", mode);
    if (stats != NULL) {
        name(&body, "stats");
        put(&body, stats);
    }
    put(&body, "}");
    return ask(client, "POST", board_path(title_id, board), body, callback, user);
}

xl_result xl_get_leaderboard(xl_client *client, uint32_t title_id, const char *board, const char *scope,
                             uint32_t limit, uint32_t offset, xl_callback callback, void *user) {
    if (board == NULL || scope == NULL) {
        return XL_ERR_ARGUMENT;
    }
    text path = board_path(title_id, board);
    put(&path, "?scope=");
    put_url(&path, scope);
    put(&path, "&limit=");
    put_int(&path, limit);
    put(&path, "&offset=");
    put_int(&path, offset);
    return ask(client, "GET", path, no_body(), callback, user);
}

xl_result xl_get_standings(xl_client *client, uint32_t title_id, const char *board, const uint64_t *xuids,
                           size_t count, xl_callback callback, void *user) {
    if (board == NULL || !good_batch(xuids, count)) {
        return XL_ERR_ARGUMENT;
    }
    text path = board_path(title_id, board);
    put(&path, "?scope=players&xuids=");
    for (size_t i = 0; i < count; i++) {
        put(&path, i == 0 ? "" : ",");
        put_xuid(&path, xuids[i]);
    }
    return ask(client, "GET", path, no_body(), callback, user);
}

static bool good_lobby(const xl_lobby_options *options) {
    return (options->session == NULL) != (options->join_token == NULL) && options->max_players >= 1 &&
           options->max_players <= 64 && options->players <= options->max_players;
}

static text lobby_body(const xl_lobby_options *options, bool update) {
    text body = object();
    if (!update) {
        title_field(&body, "title_id", options->title_id);
        int_field(&body, "network_version", options->network_version);
    }
    text_field(&body, "mode", options->mode);
    text_field(&body, "map", options->map);
    text_field(&body, "region", options->region);
    text_field(&body, "label", options->label);
    int_field(&body, "players", options->players);
    int_field(&body, "max_players", options->max_players);
    bool_field(&body, "joinable", !options->closed);
    bool_field(&body, "private", options->unlisted);
    text_field(&body, "join_token", options->join_token);
    if (options->session != NULL) {
        hex_field(&body, "xsession_info", options->session, XL_SESSION_SIZE);
    }
    put(&body, "}");
    return body;
}

xl_result xl_open_lobby(xl_client *client, const xl_lobby_options *options, xl_callback callback, void *user) {
    if (!good_lobby(options)) {
        return XL_ERR_ARGUMENT;
    }
    if (client->lobby_opening) {
        return XL_ERR_BUSY;
    }
    client->lobby_opening = true;
    client->lobby[0] = 0;
    xl_result result = submit(client, KIND_LOBBY_OPEN, "POST", path_of("/v1/lobbies"), lobby_body(options, false),
                              callback, user);
    if (result != XL_OK) {
        client->lobby_opening = false;
    }
    return result;
}

static xl_result no_lobby(const xl_client *client) {
    return client->lobby_opening ? XL_ERR_BUSY : client->lobby[0] == 0 ? XL_ERR_ARGUMENT : XL_OK;
}

xl_result xl_update_lobby(xl_client *client, const xl_lobby_options *options, xl_callback callback, void *user) {
    if (!good_lobby(options)) {
        return XL_ERR_ARGUMENT;
    }
    xl_result result = no_lobby(client);
    if (result != XL_OK) {
        return result;
    }
    return ask(client, "PATCH", path_with("/v1/lobbies/", client->lobby, ""), lobby_body(options, true), callback,
               user);
}

xl_result xl_close_lobby(xl_client *client, xl_callback callback, void *user) {
    xl_result result = no_lobby(client);
    if (result != XL_OK) {
        return result;
    }
    text path = path_with("/v1/lobbies/", client->lobby, "");
    client->lobby[0] = 0; /* no more signs of life: should the request fail, the server closes it after 45 s */
    return ask(client, "DELETE", path, no_body(), callback, user);
}

xl_result xl_find_lobbies(xl_client *client, const xl_lobby_filter *filter, xl_callback callback, void *user) {
    text path = path_of(filter->joinable ? "/v1/lobbies?joinable=1" : "/v1/lobbies?");
    if (filter->title_id != 0) {
        put(&path, "&title_id=");
        put_title(&path, filter->title_id);
    }
    if (filter->network_version >= 0) {
        put(&path, "&network_version=");
        put_int(&path, filter->network_version);
    }
    if (filter->mode != NULL) {
        put(&path, "&mode=");
        put_url(&path, filter->mode);
    }
    if (filter->region != NULL) {
        put(&path, "&region=");
        put_url(&path, filter->region);
    }
    return ask(client, "GET", path, no_body(), callback, user);
}

xl_result xl_get_lobby(xl_client *client, const char *lobby_code, xl_callback callback, void *user) {
    char code[XL_CODE_TEXT];
    if (!xl_code_normalize(lobby_code, code)) {
        return XL_ERR_ARGUMENT;
    }
    return ask(client, "GET", path_with("/v1/lobbies/code/", code, ""), no_body(), callback, user);
}

xl_result xl_report_met(xl_client *client, uint32_t title_id, const uint64_t *xuids, size_t count,
                        xl_callback callback, void *user) {
    if (!good_batch(xuids, count)) {
        return XL_ERR_ARGUMENT;
    }
    text body = object();
    title_field(&body, "title_id", title_id);
    xuids_field(&body, "xuids", xuids, count);
    put(&body, "}");
    return ask(client, "POST", path_of("/v1/recent-players"), body, callback, user);
}

xl_result xl_get_recent_players(xl_client *client, xl_callback callback, void *user) {
    return ask(client, "GET", path_of("/v1/recent-players"), no_body(), callback, user);
}

xl_result xl_send_message(xl_client *client, uint64_t to, const char *message, xl_callback callback, void *user) {
    text body = object();
    xuid_field(&body, "to", to);
    text_field(&body, "text", message);
    put(&body, "}");
    return ask(client, "POST", path_of("/v1/messages"), body, callback, user);
}

xl_result xl_get_messages(xl_client *client, xl_callback callback, void *user) {
    return ask(client, "GET", path_of("/v1/messages"), no_body(), callback, user);
}

xl_result xl_read_message(xl_client *client, const char *message_id, xl_callback callback, void *user) {
    return ask(client, "POST", path_with("/v1/messages/", message_id, "/read"), no_body(), callback, user);
}

xl_result xl_delete_message(xl_client *client, const char *message_id, xl_callback callback, void *user) {
    return ask(client, "DELETE", path_with("/v1/messages/", message_id, ""), no_body(), callback, user);
}

xl_result xl_get_link_code(xl_client *client, xl_callback callback, void *user) {
    return ask(client, "POST", path_of("/v1/devices/link-code"), no_body(), callback, user);
}

xl_result xl_claim_device(xl_client *client, const char *code, const char *label, xl_callback callback, void *user) {
    if (callback == NULL || code == NULL || label == NULL || !xl_code_normalize(code, client->claim_code)) {
        return XL_ERR_ARGUMENT;
    }
    if (client->signing_in) {
        return XL_ERR_BUSY;
    }
    free(client->claim_label);
    client->claim_label = copy_text(label, strlen(label));
    if (client->claim_label == NULL) {
        return XL_ERR_MEMORY;
    }
    client->signing_in = true;
    xl_result result = submit(client, KIND_CLAIM_CHALLENGE, "POST", path_of("/v1/auth/challenge"), no_body(), callback,
                              user);
    if (result != XL_OK) {
        client->signing_in = false;
    }
    return result;
}

xl_result xl_get_devices(xl_client *client, xl_callback callback, void *user) {
    return ask(client, "GET", path_of("/v1/devices"), no_body(), callback, user);
}

xl_result xl_revoke_device(xl_client *client, int64_t key_id, bool even_the_last, xl_callback callback, void *user) {
    text path = path_of("/v1/devices/");
    put_int(&path, key_id);
    put(&path, even_the_last ? "?confirm=1" : "");
    return ask(client, "DELETE", path, no_body(), callback, user);
}

static text save_path(uint32_t title_id, const char *slot_name) {
    text path = title_path("/v1/saves/", title_id);
    put(&path, "/");
    put_url(&path, slot_name);
    return path;
}

xl_result xl_put_save(xl_client *client, uint32_t title_id, const char *slot_name, const void *data, size_t size,
                      const uint8_t *nonce, size_t nonce_size, int64_t if_version, xl_callback callback, void *user) {
    if (slot_name == NULL || data == NULL || size == 0 || size > XL_SAVE_MAX || nonce == NULL || nonce_size < 12 ||
        nonce_size > 24) {
        return XL_ERR_ARGUMENT;
    }
    uint8_t hash[32];
    xl_sha256(data, size, hash);
    text body = object();
    hex_field(&body, "nonce", nonce, nonce_size);
    hex_field(&body, "sha256", hash, sizeof hash);
    if (if_version >= 0) {
        int_field(&body, "if_version", if_version);
    }
    name(&body, "data");
    put(&body, "\"");
    put_base64(&body, data, size);
    put(&body, "\"}");
    return ask(client, "PUT", save_path(title_id, slot_name), body, callback, user);
}

xl_result xl_get_save(xl_client *client, uint32_t title_id, const char *slot_name, xl_callback callback, void *user) {
    if (slot_name == NULL) {
        return XL_ERR_ARGUMENT;
    }
    return ask(client, "GET", save_path(title_id, slot_name), no_body(), callback, user);
}

xl_result xl_get_saves(xl_client *client, xl_callback callback, void *user) {
    return ask(client, "GET", path_of("/v1/saves"), no_body(), callback, user);
}

xl_result xl_delete_save(xl_client *client, uint32_t title_id, const char *slot_name, xl_callback callback,
                         void *user) {
    if (slot_name == NULL) {
        return XL_ERR_ARGUMENT;
    }
    return ask(client, "DELETE", save_path(title_id, slot_name), no_body(), callback, user);
}

/* ---- typed answers ---- */

static uint32_t get_u32(xl_json json, const char *field) {
    int64_t value = xl_json_int(xl_json_get(json, field), 0);
    return value < 0 || value > UINT32_MAX ? 0 : (uint32_t)value;
}

static int64_t get_int(xl_json json, const char *field) {
    return xl_json_int(xl_json_get(json, field), 0);
}

static bool get_bool(xl_json json, const char *field) {
    return xl_json_bool(xl_json_get(json, field), false);
}

static void get_text(xl_json json, const char *field, char *out, size_t capacity) {
    (void)xl_json_text(xl_json_get(json, field), out, capacity);
}

static bool get_xuid(xl_json json, const char *field, uint64_t *xuid) {
    char digits[XL_XUID_TEXT];
    return xl_json_text(xl_json_get(json, field), digits, sizeof digits) && xl_xuid_parse(digits, xuid);
}

static bool get_title(xl_json json, const char *field, uint32_t *title_id) {
    char digits[9];
    uint8_t bytes[4];
    if (!xl_json_text(xl_json_get(json, field), digits, sizeof digits) || !xl_unhex(digits, bytes, sizeof bytes)) {
        return false;
    }
    *title_id = (uint32_t)bytes[0] << 24 | (uint32_t)bytes[1] << 16 | (uint32_t)bytes[2] << 8 | bytes[3];
    return true;
}

static bool get_session(xl_json json, uint8_t session[XL_SESSION_SIZE]) {
    char digits[XL_SESSION_SIZE * 2 + 1];
    return xl_json_text(xl_json_get(json, "xsession_info"), digits, sizeof digits) &&
           xl_unhex(digits, session, XL_SESSION_SIZE);
}

bool xl_read_player(xl_json json, xl_player *player) {
    memset(player, 0, sizeof *player);
    if (!get_xuid(json, "xuid", &player->xuid)) {
        return false;
    }
    get_text(json, "gamertag", player->gamertag, sizeof player->gamertag);
    get_text(json, "friend_code", player->friend_code, sizeof player->friend_code);
    get_text(json, "status", player->status, sizeof player->status);
    player->online = get_bool(json, "online");
    player->avatar_id = get_u32(json, "avatar_id");
    xl_json presence = xl_json_get(json, "presence");
    if (get_title(presence, "title_id", &player->title_id)) {
        player->playing = true;
        player->network_version = get_u32(presence, "network_version");
        get_text(presence, "state", player->state, sizeof player->state);
        get_text(presence, "rich_presence", player->rich_presence, sizeof player->rich_presence);
        player->joinable = get_bool(presence, "joinable") && get_session(presence, player->session);
    }
    return true;
}

bool xl_read_profile(xl_json json, xl_profile *profile) {
    memset(profile, 0, sizeof *profile);
    if (!xl_read_player(json, &profile->player)) {
        return false;
    }
    get_text(json, "motto", profile->motto, sizeof profile->motto);
    get_text(json, "bio", profile->bio, sizeof profile->bio);
    get_text(json, "zone", profile->zone, sizeof profile->zone);
    get_text(json, "appearance", profile->appearance, sizeof profile->appearance);
    profile->created_at = get_int(json, "created_at");
    profile->gamerscore = get_int(json, "gamerscore");
    profile->is_friend = get_bool(json, "is_friend");
    xl_json game;
    for (size_t at = 0; xl_json_next(xl_json_get(json, "recent_games"), &at, &game);) {
        profile->games++;
    }
    return true;
}

bool xl_read_recent_game(xl_json json, xl_recent_game *game) {
    memset(game, 0, sizeof *game);
    get_text(json, "title_name", game->title_name, sizeof game->title_name);
    game->last_played_at = get_int(json, "last_played_at");
    game->unlocked = get_u32(json, "unlocked_count");
    game->gamerscore = get_int(json, "gamerscore");
    return get_title(json, "title_id", &game->title_id);
}

bool xl_read_achievement(xl_json json, xl_achievement *achievement) {
    memset(achievement, 0, sizeof *achievement);
    achievement->id = get_u32(json, "id");
    get_text(json, "name", achievement->name, sizeof achievement->name);
    get_text(json, "description", achievement->description, sizeof achievement->description);
    achievement->gamerscore = get_u32(json, "gamerscore");
    achievement->secret = get_bool(json, "secret");
    achievement->rarity = xl_json_number(xl_json_get(json, "rarity_pct"), 0);
    achievement->unlocked_at = get_int(json, "unlocked_at");
    return is_number(xl_json_get(json, "id"));
}

bool xl_read_score(xl_json json, xl_score *score) {
    memset(score, 0, sizeof *score);
    score->rank = get_int(json, "rank");
    get_text(json, "gamertag", score->gamertag, sizeof score->gamertag);
    get_text(json, "friend_code", score->friend_code, sizeof score->friend_code);
    score->avatar_id = get_u32(json, "avatar_id");
    score->score = get_int(json, "score");
    score->updated_at = get_int(json, "updated_at");
    xl_json stats = xl_json_get(json, "stats");
    if (!xl_json_is_null(stats) && stats.size < sizeof score->stats) {
        memcpy(score->stats, stats.data, stats.size);
    }
    return get_xuid(json, "xuid", &score->xuid) && is_number(xl_json_get(json, "score"));
}

bool xl_read_lobby(xl_json json, xl_lobby *lobby) {
    memset(lobby, 0, sizeof *lobby);
    xl_json host = xl_json_get(json, "host");
    get_text(json, "lobby_code", lobby->code, sizeof lobby->code);
    get_text(host, "gamertag", lobby->host_gamertag, sizeof lobby->host_gamertag);
    get_text(json, "title_name", lobby->title_name, sizeof lobby->title_name);
    lobby->network_version = get_u32(json, "network_version");
    get_text(json, "mode", lobby->mode, sizeof lobby->mode);
    get_text(json, "map", lobby->map, sizeof lobby->map);
    get_text(json, "region", lobby->region, sizeof lobby->region);
    get_text(json, "label", lobby->label, sizeof lobby->label);
    lobby->players = get_u32(json, "players");
    lobby->max_players = get_u32(json, "max_players");
    lobby->joinable = get_bool(json, "joinable");
    lobby->unlisted = get_bool(json, "private");
    lobby->has_session = get_session(json, lobby->session);
    get_text(json, "join_token", lobby->join_token, sizeof lobby->join_token);
    return xl_json_text(xl_json_get(json, "lobby_id"), lobby->id, sizeof lobby->id) &&
           get_xuid(host, "xuid", &lobby->host) && get_title(json, "title_id", &lobby->title_id);
}

bool xl_read_invite(xl_json json, xl_invite *invite) {
    memset(invite, 0, sizeof *invite);
    xl_json from = xl_json_get(json, "from");
    get_text(from, "gamertag", invite->from_gamertag, sizeof invite->from_gamertag);
    invite->network_version = get_u32(json, "network_version");
    invite->to_game = xl_json_is(xl_json_get(json, "kind"), "game");
    bool whole = invite->to_game
                     ? get_title(json, "title_id", &invite->title_id) && get_session(json, invite->session)
                     : xl_json_text(xl_json_get(json, "party_id"), invite->party_id, sizeof invite->party_id);
    return whole && xl_json_text(xl_json_get(json, "id"), invite->id, sizeof invite->id) &&
           get_xuid(from, "xuid", &invite->from);
}

bool xl_read_message_view(xl_json json, xl_message *message) {
    memset(message, 0, sizeof *message);
    xl_json from = xl_json_get(json, "from");
    get_text(from, "gamertag", message->from_gamertag, sizeof message->from_gamertag);
    get_text(json, "text", message->text, sizeof message->text);
    message->sent_at = get_int(json, "sent_at");
    message->read = get_bool(json, "read");
    return xl_json_text(xl_json_get(json, "id"), message->id, sizeof message->id) &&
           get_xuid(from, "xuid", &message->from);
}

bool xl_read_save(xl_json json, xl_save *save) {
    char nonce[sizeof save->nonce * 2 + 1];
    char hash[sizeof save->sha256 * 2 + 1];
    memset(save, 0, sizeof *save);
    save->version = get_int(json, "version");
    save->size = get_u32(json, "size");
    save->updated_at = get_int(json, "updated_at");
    if (!xl_json_text(xl_json_get(json, "nonce"), nonce, sizeof nonce)) {
        return false;
    }
    save->nonce_size = strlen(nonce) / 2;
    return xl_unhex(nonce, save->nonce, save->nonce_size) &&
           xl_json_text(xl_json_get(json, "sha256"), hash, sizeof hash) &&
           xl_unhex(hash, save->sha256, sizeof save->sha256) &&
           xl_json_text(xl_json_get(json, "slot"), save->slot, sizeof save->slot) &&
           get_title(json, "title_id", &save->title_id);
}

bool xl_read_save_data(xl_json json, void *out, size_t *size) {
    xl_save save;
    xl_json data = xl_json_get(json, "data");
    uint8_t *to = out;
    size_t written = 0;
    uint32_t bits = 0;
    int have = 0;
    if (!xl_read_save(json, &save) || data.data == NULL || *data.data != '"') {
        return false;
    }
    for (size_t i = 1; i + 1 < data.size && data.data[i] != '='; i++) {
        const char *digit = data.data[i] == 0 ? NULL : strchr(BASE64, data.data[i]);
        if (digit == NULL) {
            return false;
        }
        bits = bits << 6 | (uint32_t)(digit - BASE64);
        have += 6;
        if (have >= 8) {
            have -= 8;
            if (written == *size) {
                return false;
            }
            to[written++] = (uint8_t)(bits >> have);
        }
    }
    uint8_t hash[32];
    xl_sha256(out, written, hash);
    *size = written;
    return memcmp(hash, save.sha256, sizeof hash) == 0;
}
