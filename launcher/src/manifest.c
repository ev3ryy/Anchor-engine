#include "manifest.h"

#include <stdio.h>
#include <string.h>

#include "jobs/jobs.h"
#include "launcher.h"

static b32 utf8_text(Str text) {
    for (usize i = 0; i < text.len; ++i) {
        u8 lead = (u8)text.ptr[i];
        if (lead == 0) return 0;
        if (lead < 0x80) continue;
        if (lead < 0xc2 || lead > 0xf4) return 0;
        u32 tail = lead < 0xe0 ? 1 : lead < 0xf0 ? 2 : 3;
        if (tail >= text.len - i) return 0;
        u8 first = (u8)text.ptr[i + 1];
        if ((lead == 0xe0 && first < 0xa0) || (lead == 0xed && first > 0x9f) ||
            (lead == 0xf0 && first < 0x90) || (lead == 0xf4 && first > 0x8f)) return 0;
        while (tail--) {
            if (((u8)text.ptr[++i] & 0xc0) != 0x80) return 0;
        }
    }
    return 1;
}

static b32 space(char ch) { return ch == ' ' || ch == '\t' || ch == '\r'; }

static Str trim(Str text) {
    while (text.len && space(*text.ptr)) { ++text.ptr; --text.len; }
    while (text.len && space(text.ptr[text.len - 1])) --text.len;
    return text;
}

static Str next_word(Str* text) {
    usize end = 0;
    while (end < text->len && !space(text->ptr[end])) ++end;
    Str word = {text->ptr, end};
    *text = trim((Str){text->ptr + end, text->len - end});
    return word;
}

static b32 same(Str word, const char* value) {
    return word.len == strlen(value) && memcmp(word.ptr, value, word.len) == 0;
}

static b32 name_copy(char* out, Str word) {
    if (!word.len || word.len >= PLUGIN_NAME_MAX) return 0;
    for (usize i = 0; i < word.len; ++i) {
        char ch = word.ptr[i];
        if (!(ch >= 'a' && ch <= 'z') && !(ch >= 'A' && ch <= 'Z') &&
            !(ch >= '0' && ch <= '9') && ch != '.' && ch != '-' && ch != '_') return 0;
    }
    memcpy(out, word.ptr, word.len);
    out[word.len] = '\0';
    return 1;
}

static b32 number(Str text, u32* out) {
    if (!text.len) return 0;
    u32 result = 0;
    for (usize i = 0; i < text.len; ++i) {
        char ch = text.ptr[i];
        if (ch < '0' || ch > '9') return 0;
        u32 digit = (u32)(ch - '0');
        if (result > (UINT32_MAX - digit) / 10) return 0;
        result = result * 10 + digit;
    }
    *out = result;
    return 1;
}

static const char* parse_line(Manifest* out, Str key, Str rest) {
    if (same(key, "module")) {
        if (out->module_count == ARRAY_COUNT(out->modules)) return "too many modules";
        ModuleSpec* module = &out->modules[out->module_count];
        if (!name_copy(module->name, next_word(&rest)) || !rest.len) return "expected module NAME PATH";
        for (u32 i = 0; i < out->module_count; ++i) {
            if (strcmp(module->name, out->modules[i].name) == 0) return "duplicate module";
        }
        module->path = rest;
        ++out->module_count;
    } else if (same(key, "require")) {
        if (out->role_count == ARRAY_COUNT(out->roles)) return "too many required services";
        RoleSpec* role = &out->roles[out->role_count];
        if (!name_copy(role->role, next_word(&rest)) || !name_copy(role->service, next_word(&rest)) ||
            !number(next_word(&rest), &role->version) || !role->version ||
            !name_copy(role->provider, rest)) return "expected require ROLE SERVICE VERSION PROVIDER";
        if (strcmp(role->role, LAUNCHER_JOBS) == 0 || strcmp(role->service, LAUNCHER_JOBS) == 0) {
            return "launcher.jobs is reserved";
        }
        for (u32 i = 0; i < out->role_count; ++i) {
            const RoleSpec* other = &out->roles[i];
            if (strcmp(role->role, other->role) == 0) return "duplicate role";
            if (role->version == other->version && strcmp(role->service, other->service) == 0) {
                return "duplicate service version";
            }
        }
        ++out->role_count;
    } else if (same(key, "entry")) {
        if (*out->entry || !name_copy(out->entry, rest)) return "expected one entry ROLE";
    } else if (same(key, "platform")) {
        if (*out->platform || !name_copy(out->platform, rest)) return "expected one platform ROLE|headless";
    } else if (same(key, "background")) {
        if (out->background_workers || !number(rest, &out->background_workers) ||
            !out->background_workers || out->background_workers > JOBS_MAX_WORKERS) {
            return "expected one background WORKERS (1..32)";
        }
    } else if (same(key, "args")) {
        if (out->args.ptr) return "duplicate args";
        out->args = rest;
    } else {
        return "unknown directive";
    }
    return NULL;
}

b32 manifest_parse(Str path, Span data, Manifest* out) {
    Str file = {data.ptr, data.len};
    const char* error = NULL;
    u32 line_number = 0;
    b32 header = 0;
    if (!utf8_text(file)) error = "expected UTF-8 without embedded NUL";
    if (file.len >= 3 && memcmp(file.ptr, "\xef\xbb\xbf", 3) == 0) {
        file.ptr += 3;
        file.len -= 3;
    }
    while (!error && file.len) {
        ++line_number;
        const char* newline = memchr(file.ptr, '\n', file.len);
        usize length = newline ? (usize)(newline - file.ptr) : file.len;
        Str line = trim((Str){file.ptr, length});
        usize consumed = length + (newline != NULL);
        file.ptr += consumed;
        file.len -= consumed;
        if (!line.len || *line.ptr == '#') continue;
        Str key = next_word(&line);
        if (!header) {
            if (!same(key, "launcher") || !same(line, "1")) error = "expected launcher 1";
            header = 1;
        } else {
            error = parse_line(out, key, line);
        }
    }
    if (!error && (!out->module_count || !*out->entry || !*out->platform)) {
        error = "module, entry and platform are required";
    }
    if (error) fprintf(stderr, "%.*s:%u: %s\n", (int)path.len, path.ptr, line_number, error);
    return error == NULL;
}
