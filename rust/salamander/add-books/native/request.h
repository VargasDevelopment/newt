// SPDX-License-Identifier: MIT
#pragma once

#include <cstddef>
#include <cstring>
#include <http_parser.h>
#include <strings.h>

namespace newt::add_books {

// One complete, bounded head per connection. The SDK parser is shared with
// Update's HTTP client. This port only retains headers needed by Add books.
struct Request {
    static constexpr size_t kUri = 512;
    static constexpr size_t kHeaders = 1024;
    static constexpr const char *kFields[] = {
        "Host", "Origin", "X-Newt-Session", "X-Newt-Size", "X-Newt-Position", "Content-Length",
    };
    static constexpr size_t kFieldCount = sizeof(kFields) / sizeof(*kFields);
    struct Field {
        const char *value;
        size_t length;
    };

    char bytes[kUri + kHeaders + 32];
    int socket = -1;
    char *uri;
    size_t remaining;
    size_t body_at;
    size_t buffered;
    bool post;

    bool parse(size_t head, size_t received) {
        // The parser accepts folded value lines. Reject them and bare LF so
        // each accepted field has a single unambiguous byte span.
        if (std::memchr(bytes, 0, head)) return false;
        for (size_t i = 0; i < head; ++i) {
            if (bytes[i] != '\n') continue;
            if (i == 0 || bytes[i - 1] != '\r') return false;
            if (i + 1 < head && (bytes[i + 1] == ' ' || bytes[i + 1] == '\t')) return false;
        }
        const char *line_end = static_cast<const char *>(std::memchr(bytes, '\n', head));
        if (!line_end || head - (line_end + 1 - bytes) > kHeaders) return false;

        http_parser parser{};
        http_parser_init(&parser, HTTP_REQUEST);
        parser.data = this;
        http_parser_settings hooks{};
        hooks.on_url = url;
        hooks.on_header_field = field;
        hooks.on_header_value = value;
        hooks.on_headers_complete = headers_complete;
        seen = 0;
        selected = kFieldCount;
        uri = nullptr;
        complete = false;
        if (http_parser_execute(&parser, &hooks, bytes, head) != head
            || HTTP_PARSER_ERRNO(&parser) != HPE_OK || !complete || !uri
            || parser.upgrade || (parser.flags & F_CHUNKED)
            || parser.http_major != 1 || parser.http_minor > 1
            || (parser.method != HTTP_GET && parser.method != HTTP_POST)) return false;
        const uint64_t length = parser.flags & F_CONTENTLENGTH ? parser.content_length : 0;
        post = parser.method == HTTP_POST;
        if (length > SIZE_MAX || (!post && length)) return false;
        uri[uri_length] = 0;
        remaining = static_cast<size_t>(length);
        body_at = head;
        buffered = received;
        return true;
    }

    bool header(const char *name, char *out, size_t capacity) const {
        const size_t i = field_index(name, std::strlen(name));
        if (i == kFieldCount || !(seen & (1u << i))) return false;
        const Field &field = fields[i];
        if (field.length >= capacity) return false;
        if (field.length) std::memcpy(out, field.value, field.length);
        out[field.length] = 0;
        return true;
    }

private:
    unsigned seen;
    size_t selected, uri_length;
    bool complete;
    Field fields[kFieldCount];

    static size_t field_index(const char *name, size_t length) {
        for (size_t i = 0; i < kFieldCount; ++i) {
            if (named(name, length, kFields[i])) return i;
        }
        return kFieldCount;
    }
    static bool named(const char *name, size_t length, const char *key) {
        return length == std::strlen(key) && strncasecmp(name, key, length) == 0;
    }
    static int url(http_parser *parser, const char *data, size_t length) {
        auto &req = *static_cast<Request *>(parser->data);
        if (req.uri || length == 0 || length > kUri || data[0] != '/') return -1;
        req.uri = req.bytes + (data - req.bytes);
        req.uri_length = length;
        return 0;
    }
    static int field(http_parser *parser, const char *data, size_t length) {
        auto &req = *static_cast<Request *>(parser->data);
        if (named(data, length, "Transfer-Encoding")) return -1;
        req.selected = field_index(data, length);
        if (req.selected == kFieldCount) return 0;
        const unsigned bit = 1u << req.selected;
        if (req.seen & bit) return -1;
        req.seen |= bit;
        req.fields[req.selected] = {nullptr, 0};
        return 0;
    }
    static int value(http_parser *parser, const char *data, size_t length) {
        auto &req = *static_cast<Request *>(parser->data);
        if (req.selected != kFieldCount) req.fields[req.selected] = {data, length};
        return 0;
    }
    static int headers_complete(http_parser *parser) {
        static_cast<Request *>(parser->data)->complete = true;
        return 0;
    }
};
}
