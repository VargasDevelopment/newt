// SPDX-License-Identifier: MIT
#pragma once

// Shared by the device HTTP port (network.cpp) and the host browser-test
// transport (add_books_http.c) so browser tests enforce the exact device CSP.
// Only img-src permits data: (for the embedded SVG wordmark in page.css);
// scripts, styles and fetches stay restricted by default-src 'self'.
#define NEWT_ADD_BOOKS_CSP \
    "default-src 'self'; img-src 'self' data:; frame-ancestors 'none'"

#define NEWT_ADD_BOOKS_REPLY_HEADER_FMT \
    "HTTP/1.1 %s\r\nContent-Type: %s\r\nContent-Length: %zu\r\n" \
    "Cache-Control: no-store\r\nContent-Security-Policy: " NEWT_ADD_BOOKS_CSP "\r\n" \
    "Connection: close\r\n%s\r\n"

#define NEWT_ADD_BOOKS_REPLY_HEADER_CAP 320
