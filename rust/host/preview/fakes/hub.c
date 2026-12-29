/* SPDX-License-Identifier: MIT
 * Host SDK leaves for the Hub isolation fixture. TLS certificate evidence is
 * supplied to Rust's real trust callback. Only loopback can carry requests. */
#include "fixture.h"
#include <arpa/inet.h>
#include <errno.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/time.h>
#include <unistd.h>
#include <openssl/ec.h>
#include <openssl/ecdsa.h>
#include <openssl/obj_mac.h>

extern void preview_advance(uint32_t ms);
extern int newt_hub_certificate(const void *, int (*)(void *, void *, int, uint32_t *),
                                void *, void *, int, uint32_t *, const uint8_t *, size_t);

/* "hub.custom=HOST:PORT" adds a self-hosted Hub, served at "hub.port" with the
 * key in hub-leaf.der. Newt Hub itself is then unreachable. */
static bool local_hub(const uint8_t *host, size_t length, uint16_t port) {
    const char *local = preview_conf("hub.custom");
    char name[300];
    snprintf(name, sizeof name, "%.*s:%u", (int)length, (const char *)host, port);
    return local && !strcmp(local, name);
}

struct link {
    const void *hook;
    int fd;
    const char *reply;
    bool stalled;
    bool local;
};

void *nhub_open(const uint8_t *host, size_t length, uint16_t port, const void *hook) {
    const char *name = "hub.example.com";
    FILE *opened = fopen(preview_path("hub-opened.txt"), "a");
    if (!opened) return NULL;
    fprintf(opened, "%.*s:%u\n", (int)length, (const char *)host, port);
    fclose(opened);
    const bool local = local_hub(host, length, port);
    if (!local && (port != 443 || length != strlen(name) || memcmp(host, name, length))) return NULL;
    if (!preview_conf("hub.port")) return NULL;
    struct link *link = calloc(1, sizeof *link);
    if (link) { link->hook = hook; link->fd = -1; link->local = local; }
    return link;
}

static int bundle(void *context, void *certificate, int depth, uint32_t *flags) {
    (void)context; (void)certificate; (void)depth;
    *flags = 0;
    return 0;
}
void nhub_leaf_dates(const void *certificate, int dates[2][6]) {
    (void)certificate;
    const int validity[2][6] = {{2026, 12, 1, 0, 0, 0}, {2027, 3, 1, 0, 0, 0}};
    memcpy(dates, validity, sizeof validity);
}
static unsigned hub_connects;

int nhub_connect(struct link *link, int left) {
    (void)left;
    hub_connects++;
    long fail_from = preview_conf_long("hub.connect.fail_from", 0);
    long fail_count = preview_conf_long("hub.connect.fail_count", 0);
    if (fail_from > 0 && fail_count > 0 && (long)hub_connects >= fail_from && (long)hub_connects < fail_from + fail_count) {
        return -3;
    }
    if (preview_conf_is("hub.reply", "dns-fail")) return -3;
    uint32_t flags = 0;
    uint8_t spki[256] = "preview leaf";
    size_t spki_length = sizeof "preview leaf";
    if (link->local) {
        FILE *leaf = fopen(preview_path("hub-leaf.der"), "rb");
        if (!leaf) return -3;
        spki_length = fread(spki, 1, sizeof spki, leaf);
        fclose(leaf);
    } else if (preview_conf("hub.custom")) {
        return -3;
    }
    if (newt_hub_certificate(link->hook, bundle, NULL, NULL, 0, &flags, spki, spki_length) || flags)
        return -4;
    if (!preview_conf_is("hub.reply", "accepted")) return 0;
    long port = preview_conf_long("hub.port", 0);
    if (port < 1 || port > 65535) return -3;
    struct sockaddr_in address = {
        .sin_family = AF_INET, .sin_port = htons((uint16_t)port), .sin_addr.s_addr = htonl(INADDR_LOOPBACK),
    };
    link->fd = socket(AF_INET, SOCK_STREAM, 0);
    if (link->fd < 0 || connect(link->fd, (struct sockaddr *)&address, sizeof address)) return -3;
    struct timeval timeout = {2, 0};
    setsockopt(link->fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, sizeof timeout);
    setsockopt(link->fd, SOL_SOCKET, SO_SNDTIMEO, &timeout, sizeof timeout);
    return 0;
}
int nhub_write(struct link *link, const uint8_t *bytes, size_t count) {
    if (count > 5 && !memcmp(bytes, "POST ", 5)) {
        const uint8_t *end = memchr(bytes + 5, ' ', count - 5);
        if (!end) return -3;
        FILE *file = fopen(preview_path("hub-requests.txt"), "a");
        if (!file) return -3;
        fprintf(file, "%.*s\n", (int)(end - bytes - 5), bytes + 5);
        fclose(file);
        const char *stall = preview_conf("hub.stall");
        link->stalled = stall && strlen(stall) == (size_t)(end - bytes - 5)
            && !memcmp(bytes + 5, stall, strlen(stall));
        if (preview_conf_is("hub.reply", "rejected"))
            link->reply = "HTTP/1.1 200 OK\r\nContent-Length: 18\r\n\r\n../Update/newt.bin";
        if (preview_conf_is("hub.reply", "oversized"))
            link->reply = "HTTP/1.1 200 OK\r\nContent-Length: 1048576\r\n\r\n";
    }
    if (link->fd < 0) return (int)count;
    const ssize_t written = send(link->fd, bytes, count, MSG_NOSIGNAL);
    return written > 0 ? (int)written : -3;
}
int nhub_read(struct link *link, uint8_t *output, size_t count) {
    if (link->stalled) return -1;
    if (link->fd >= 0) {
        const ssize_t got = recv(link->fd, output, count, 0);
        return got >= 0 ? (int)got : -3;
    }
    if (!link->reply) return -3;
    size_t got = strlen(link->reply);
    if (got > count) got = count;
    memcpy(output, link->reply, got);
    link->reply += got;
    return (int)got;
}
bool nhub_quiet(struct link *link) {
    uint8_t byte;
    return link->fd < 0 || (recv(link->fd, &byte, 1, MSG_PEEK | MSG_DONTWAIT) < 0 && errno == EAGAIN);
}
void nhub_wait(struct link *link, bool write, uint32_t ms) {
    (void)write;
    if (link->stalled) preview_advance(ms);
}
void nhub_close(struct link *link) {
    if (link->fd >= 0) close(link->fd);
    free(link);
}

/* Real P-256 via the host's OpenSSL. The SDK's hardware blinding and nonce
 * generation are outside this card/update boundary test. */
typedef int (*fill)(void *, uint8_t *, size_t);
static EC_KEY *curve(void) { return EC_KEY_new_by_curve_name(NID_X9_62_prime256v1); }
int nb_p256_point(const uint8_t *encoded) {
    EC_KEY *key = curve();
    const uint8_t *input = encoded;
    int valid = key && o2i_ECPublicKey(&key, &input, 65) && EC_KEY_check_key(key);
    EC_KEY_free(key);
    return valid;
}
int nb_p256_public(const uint8_t *secret, fill blind, void *context, uint8_t *point) {
    uint8_t supplied[32];
    if (blind(context, supplied, sizeof supplied)) return -1;
    OPENSSL_cleanse(supplied, sizeof supplied);
    EC_KEY *key = curve();
    const EC_GROUP *group = EC_KEY_get0_group(key);
    EC_POINT *public = EC_POINT_new(group);
    BIGNUM *scalar = BN_bin2bn(secret, 32, NULL);
    int valid = public && scalar && EC_POINT_mul(group, public, scalar, NULL, NULL, NULL)
        && EC_POINT_point2oct(group, public, POINT_CONVERSION_UNCOMPRESSED, point, 65, NULL) == 65;
    BN_clear_free(scalar);
    EC_POINT_free(public);
    EC_KEY_free(key);
    return valid;
}
bool nb_p256_sign(const uint8_t *secret, const uint8_t *digest, fill draw, void *nonces,
                  fill blind, void *blinding, uint8_t *signature) {
    (void)draw; (void)nonces;
    uint8_t supplied[32];
    if (blind(blinding, supplied, sizeof supplied)) return false;
    OPENSSL_cleanse(supplied, sizeof supplied);
    EC_KEY *key = curve();
    BIGNUM *scalar = BN_bin2bn(secret, 32, NULL);
    ECDSA_SIG *sig = scalar && EC_KEY_set_private_key(key, scalar) ? ECDSA_do_sign(digest, 32, key) : NULL;
    const BIGNUM *r, *s;
    bool ok = false;
    if (sig) {
        ECDSA_SIG_get0(sig, &r, &s);
        ok = BN_bn2binpad(r, signature, 32) == 32
            && BN_bn2binpad(s, signature + 32, 32) == 32;
    }
    ECDSA_SIG_free(sig);
    BN_clear_free(scalar);
    EC_KEY_free(key);
    return ok;
}
int nb_p256_verify(const uint8_t *encoded, const uint8_t *digest, const uint8_t *signature) {
    EC_KEY *key = curve();
    const uint8_t *input = encoded;
    ECDSA_SIG *sig = ECDSA_SIG_new();
    int valid = 0;
    if (sig && key && o2i_ECPublicKey(&key, &input, 65)) {
        BIGNUM *r = BN_bin2bn(signature, 32, NULL);
        BIGNUM *s = BN_bin2bn(signature + 32, 32, NULL);
        if (r && s && ECDSA_SIG_set0(sig, r, s)) valid = ECDSA_do_verify(digest, 32, sig, key) == 1;
        else { BN_free(r); BN_free(s); }
    }
    ECDSA_SIG_free(sig);
    EC_KEY_free(key);
    return valid;
}
void nb_p256_scrub(void) {}
