// SPDX-License-Identifier: MIT
// Loopback HTTP transport for testing with a real browser. Routing, upload
// admission, file writes, response bodies and the UI are the real firmware.
#include "add_books_http.h"
#include "fixture.h"
#include <arpa/inet.h>
#include <errno.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/time.h>
#include <unistd.h>

extern void preview_advance(uint32_t ms);
extern uint8_t np_tail(void *queue, uint8_t button);

static int listener = -1, stream = -1;
static char head[1568], authority[32], origin[40];

void preview_http_open(void) {
    struct sockaddr_in address = {.sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    socklen_t length = sizeof address;
    listener = socket(AF_INET, SOCK_STREAM, 0);
    if (listener < 0 || bind(listener, (struct sockaddr *)&address, length)
        || getsockname(listener, (struct sockaddr *)&address, &length) || listen(listener, 4)) abort();
    unsigned port = ntohs(address.sin_port);
    snprintf(authority, sizeof authority, "127.0.0.1:%u", port);
    snprintf(origin, sizeof origin, "http://%s", authority);
    FILE *ready = fopen(preview_path("add-books-port.txt"), "w");
    if (!ready || fprintf(ready, "%u\n", port) < 0 || fclose(ready)) abort();
}

void preview_http_complete(void) {
    if (stream >= 0) close(stream);
    stream = -1;
}

void preview_http_close(void) {
    preview_http_complete();
    close(listener);
    listener = -1;
}

static char *headers;
bool preview_http_header(const char *name, char *out, size_t capacity) {
    size_t key = strlen(name);
    for (const char *line = headers; *line; ) {
        const char *end = strstr(line, "\r\n");
        if (!end || end == line) break;
        if ((size_t)(end - line) > key && line[key] == ':' && strncasecmp(line, name, key) == 0) {
            const char *value = line + key + 1;
            while (value < end && (*value == ' ' || *value == '\t')) value++;
            size_t size = end - value;
            // The preview accepts its own loopback authority. Firmware sees
            // the normal device values only after matching the actual headers.
            if (!strcmp(name, "Host") && size == strlen(authority) && !memcmp(value, authority, size)) {
                value = "192.168.4.1";
                size = strlen(value);
            } else if (!strcmp(name, "Origin") && size == strlen(origin) && !memcmp(value, origin, size)) {
                value = "http://192.168.4.1";
                size = strlen(value);
            }
            if (size >= capacity) return false;
            memcpy(out, value, size);
            out[size] = 0;
            return true;
        }
        line = end + 2;
    }
    return false;
}

static bool read_request(struct Request *request) {
    struct timeval timeout = {1, 0};
    if (setsockopt(stream, SOL_SOCKET, SO_RCVTIMEO, &timeout, sizeof timeout)
        || setsockopt(stream, SOL_SOCKET, SO_SNDTIMEO, &timeout, sizeof timeout)) return false;
    for (size_t used = 0; used + 1 < sizeof head; used++) {
        if (recv(stream, head + used, 1, 0) != 1 || !head[used]) return false;
        if (used < 3 || memcmp(head + used - 3, "\r\n\r\n", 4)) continue;
        head[used + 1] = 0;
        bool post = !strncmp(head, "POST ", 5);
        if (!post && strncmp(head, "GET ", 4)) return false;
        char *uri = head + (post ? 5 : 4);
        char *end = strchr(uri, ' ');
        headers = strstr(uri, "\r\n");
        if (!end || !headers || end >= headers) return false;
        *end = 0;
        headers += 2;
        char size[24];
        size_t length = 0;
        if (preview_http_header("Content-Length", size, sizeof size)) {
            char *rest;
            length = strtoul(size, &rest, 10);
            if (rest == size || *rest) return false;
        }
        *request = (struct Request){.uri = uri, .size = length, .post = post};
        return true;
    }
    return false;
}

bool preview_http_next(struct Request *request) {
    if (!unlink(preview_path("add-books-done"))) {
        np_tail(NULL, 0); // Done.
        np_tail(NULL, 1); // Books on the result screen.
        return false;
    }
    struct pollfd incoming = {.fd = listener, .events = POLLIN};
    if (poll(&incoming, 1, 50) <= 0) {
        preview_advance(50);
        return false;
    }
    stream = accept(listener, NULL, NULL);
    if (stream >= 0 && read_request(request)) return true;
    preview_http_complete();
    return false;
}

int32_t preview_http_read(uint8_t *bytes, size_t length) {
    ssize_t count = recv(stream, bytes, length, 0);
    if (count < 0 && (errno == EAGAIN || errno == EINTR)) {
        preview_advance(1000);
        return -2;
    }
    return (int32_t)count;
}

static bool write_all(const void *bytes, size_t length) {
    const char *at = bytes;
    while (length) {
        ssize_t count = send(stream, at, length, MSG_NOSIGNAL);
        if (count <= 0) return false;
        at += count;
        length -= count;
    }
    return true;
}

void preview_http_reply(const char *status, const char *mime, const uint8_t *body, size_t length) {
    char response[192];
    int bytes = snprintf(response, sizeof response,
        "HTTP/1.1 %s\r\nContent-Type: %s\r\nContent-Length: %zu\r\n"
        "Cache-Control: no-store\r\nConnection: close\r\n\r\n", status, mime, length);
    if (bytes > 0 && (size_t)bytes < sizeof response && write_all(response, bytes)) write_all(body, length);
}
