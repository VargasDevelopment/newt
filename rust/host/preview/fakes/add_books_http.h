// SPDX-License-Identifier: MIT
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

struct Request {
    const char *uri;
    const uint8_t *body;
    size_t size, read;
    bool post;
};

void preview_http_open(void);
void preview_http_close(void);
bool preview_http_next(struct Request *request);
bool preview_http_header(const char *name, char *out, size_t capacity, const char *device_value);
int32_t preview_http_read(uint8_t *bytes, size_t length);
void preview_http_reply(const char *status, const char *mime, const uint8_t *body, size_t length);
void preview_http_complete(void);
