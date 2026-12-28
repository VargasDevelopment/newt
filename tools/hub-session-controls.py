#!/usr/bin/env python3
"""Private Hub session test: compiles the real update_https.cpp for the host
against a stub SDK, then each control with one check removed, which must fail
the named case. Run this command under the build lock."""
import argparse
from pathlib import Path
import re
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "rust/firmware/native/update_https.cpp"

# Just the SDK surface update_https.cpp names. The test drives the callbacks
# that the real file registers.
SDK = r"""
#pragma once
#include <cerrno>
#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <sys/select.h>
#include <sys/types.h>
using esp_err_t = int;
enum { ESP_OK = 0, ESP_FAIL = -1, ESP_ERR_NO_MEM = 0x101 };
using TaskHandle_t = void*;
struct portMUX_TYPE { std::uint32_t owner, count; };
#define portMUX_INITIALIZE(lock) (*(lock) = portMUX_TYPE{})
TaskHandle_t xTaskGetCurrentTaskHandle();
#define MBEDTLS_PRIVATE(name) name
enum { MBEDTLS_X509_BADCERT_EXPIRED = 0x01, MBEDTLS_X509_BADCERT_CN_MISMATCH = 0x04,
       MBEDTLS_X509_BADCERT_NOT_TRUSTED = 0x08, MBEDTLS_X509_BADCERT_FUTURE = 0x0200,
       MBEDTLS_ERR_X509_CERT_VERIFY_FAILED = -0x2700, MBEDTLS_ERR_X509_FATAL_ERROR = -0x3000 };
struct mbedtls_x509_time { int year, mon, day, hour, min, sec; };
struct mbedtls_x509_crt {
  struct { unsigned char* p; std::size_t len; } subject_raw, pk_raw;
  mbedtls_x509_time valid_from, valid_to;
};
using Verify = int (*)(void*, mbedtls_x509_crt*, int, std::uint32_t*);
struct mbedtls_ssl_config { Verify f_vrfy; void* p_vrfy; int renegotiation; };
inline void* mbedtls_calloc(std::size_t count, std::size_t size) { return std::calloc(count, size); }
inline void mbedtls_free(void* ptr) { std::free(ptr); }
inline void mbedtls_x509_crt_init(mbedtls_x509_crt*) {}
inline void mbedtls_x509_crt_free(mbedtls_x509_crt*) {}
inline int mbedtls_x509_crt_parse_der_nocopy(mbedtls_x509_crt*, const unsigned char* bytes, std::size_t size) {
  return size == 2 && std::memcmp(bytes, "r4", 2) == 0 ? 0 : -1;
}
void mbedtls_ssl_conf_ca_chain(mbedtls_ssl_config*, mbedtls_x509_crt*, void*);
#define MBEDTLS_SSL_RENEGOTIATION
enum { MBEDTLS_SSL_RENEGOTIATION_DISABLED = 7 };
inline void mbedtls_ssl_conf_verify(mbedtls_ssl_config* c, Verify f, void* p) { c->f_vrfy = f; c->p_vrfy = p; }
inline void mbedtls_ssl_conf_renegotiation(mbedtls_ssl_config* c, int value) { c->renegotiation = value; }
int mbedtls_platform_set_calloc_free(void* (*)(std::size_t, std::size_t), void (*)(void*));
esp_err_t esp_crt_bundle_attach(void*);
enum { HTTP_EVENT_ON_HEADER = 3 };
struct esp_http_client_event_t { int event_id; void* user_data; char* header_key; char* header_value; };
using esp_http_client_handle_t = void*;
struct esp_http_client_config_t {
  const char *url, *user_agent; int timeout_ms, buffer_size, buffer_size_tx; bool disable_auto_redirect;
  esp_err_t (*event_handler)(esp_http_client_event_t*); esp_err_t (*crt_bundle_attach)(void*); };
void* esp_http_client_init(const esp_http_client_config_t*);
esp_err_t esp_http_client_set_header(void*, const char*, const char*);
esp_err_t esp_http_client_open(void*, int);
esp_err_t esp_http_client_set_user_data(void*, void*);
std::int64_t esp_http_client_fetch_headers(void*);
int esp_http_client_get_status_code(void*);
int esp_http_client_read(void*, char*, int);
bool esp_http_client_is_complete_data_received(void*);
esp_err_t esp_http_client_close(void*);
esp_err_t esp_http_client_cleanup(void*);
using esp_timer_cb_t = void (*)(void*);
using esp_timer_handle_t = void*;
struct esp_timer_create_args_t { esp_timer_cb_t callback; void* arg; const char* name; };
int esp_timer_create(const esp_timer_create_args_t*, void**);
int esp_timer_start_periodic(void*, std::uint64_t);
int esp_timer_stop(void*);
int esp_timer_delete(void*);
enum { LWIP_SOCKET_OFFSET = 0, CONFIG_LWIP_MAX_SOCKETS = 1, SHUT_RDWR = 2 };
int lwip_shutdown(int, int);
void sys_thread_sem_deinit();
using multi_heap_handle_t = void*;
struct multi_heap_info_t { std::size_t allocated_blocks, minimum_free_bytes; };
struct esp_tls_t;
enum { ESP_TLS_VER_TLS_1_2 = 1 };
struct esp_tls_cfg_t { int tls_version; const char* common_name; bool non_block, skip_common_name, is_plain_tcp; int timeout_ms;
  esp_err_t (*crt_bundle_attach)(void*); };
enum { ESP_TLS_ERR_SSL_WANT_READ = -0x6900, ESP_TLS_ERR_SSL_WANT_WRITE = -0x6880 };
esp_tls_t* esp_tls_init();
int esp_tls_conn_new_async(const char*, int, int, const esp_tls_cfg_t*, esp_tls_t*);
int esp_tls_conn_destroy(esp_tls_t*);
ssize_t esp_tls_conn_write(esp_tls_t*, const void*, std::size_t);
ssize_t esp_tls_conn_read(esp_tls_t*, void*, std::size_t);
ssize_t esp_tls_get_bytes_avail(esp_tls_t*);
esp_err_t esp_tls_get_conn_sockfd(esp_tls_t*, int*);
struct esp_tls_last_error_t;
using esp_tls_error_handle_t = esp_tls_last_error_t*;
esp_err_t esp_tls_get_error_handle(esp_tls_t*, esp_tls_error_handle_t*);
esp_err_t esp_tls_get_and_clear_last_error(esp_tls_error_handle_t, int*, int*);
enum { MBEDTLS_ERR_NET_SOCKET_FAILED = -0x42, MBEDTLS_ERR_NET_UNKNOWN_HOST = -0x52,
       MBEDTLS_ERR_SSL_CONN_EOF = -0x7280, MBEDTLS_ERR_SSL_PEER_CLOSE_NOTIFY = -0x7880,
       MBEDTLS_ERR_MPI_ALLOC_FAILED = -0x10, MBEDTLS_ERR_ASN1_ALLOC_FAILED = -0x6a, MBEDTLS_ERR_X509_ALLOC_FAILED = -0x2880,
       MBEDTLS_ERR_DHM_ALLOC_FAILED = -0x3400, MBEDTLS_ERR_PK_ALLOC_FAILED = -0x3f80, MBEDTLS_ERR_ECP_ALLOC_FAILED = -0x4d80,
       MBEDTLS_ERR_MD_ALLOC_FAILED = -0x5180, MBEDTLS_ERR_CIPHER_ALLOC_FAILED = -0x6180, MBEDTLS_ERR_SSL_ALLOC_FAILED = -0x7f00 };
enum { ESP_ERR_MBEDTLS_SSL_SETUP_FAILED = 0x8017, ESP_ERR_MBEDTLS_SSL_HANDSHAKE_FAILED = 0x801a };
using err_t = signed char;
enum { ERR_OK = 0, ERR_INPROGRESS = -5, ERR_VAL = -6, IPADDR_STRLEN_MAX = 46, LWIP_DNS_ADDRTYPE_DEFAULT = 2 };
enum { MSG_PEEK = 1, MSG_DONTWAIT = 8, IPPROTO_TCP = 6, TCP_NODELAY = 1 };
struct ip_addr_t { int value; };
using dns_found_callback = void (*)(const char*, const ip_addr_t*, void*);
err_t dns_gethostbyname_addrtype(const char*, ip_addr_t*, dns_found_callback, void*, int);
char* ipaddr_ntoa_r(const ip_addr_t*, char*, int);
void LOCK_TCPIP_CORE();
void UNLOCK_TCPIP_CORE();
ssize_t lwip_recv(int, void*, std::size_t, int);
int lwip_setsockopt(int, int, int, const void*, std::size_t);
int lwip_select(int, fd_set*, fd_set*, fd_set*, timeval*);
void delay(std::uint32_t);
void* multi_heap_register(void*, std::size_t);
void multi_heap_set_lock(void*, void*);
void* multi_heap_malloc(void*, std::size_t);
void multi_heap_free(void*, void*);
void multi_heap_get_info(void*, multi_heap_info_t*);
"""
HEADERS = ("Arduino.h", "esp_crt_bundle.h", "esp_http_client.h", "esp_timer.h", "mbedtls/platform.h", "mbedtls/ssl.h",
           "mbedtls/x509_crt.h", "multi_heap.h", "lwip/sockets.h", "arch/sys_arch.h", "esp_tls.h", "mbedtls/net_sockets.h", "mbedtls/dhm.h", "lwip/dns.h", "lwip/tcpip.h")

TEST = r"""
#include "sdk.h"
#include <initializer_list>
#include <new>
extern "C" {
void* nh_http_init(const char*, std::uint32_t);
bool nh_http_open(void*);
void nh_http_cleanup(void*);
bool nh_tls_register(void*, void*, std::size_t);
void* nhub_open(const char*, std::size_t, std::uint16_t, void*);
int nhub_connect(void*, int);
int nhub_write(void*, const std::uint8_t*, std::size_t);
int nhub_read(void*, std::uint8_t*, std::size_t);
bool nhub_quiet(void*);
void nhub_wait(void*, bool, std::uint32_t);
void nhub_close(void*);
void nhub_leaf_dates(const mbedtls_x509_crt*, int (*)[2][6]);
void nh_tls_construct(void*);
void nh_tls_bind_task_lock(void*);
std::size_t nh_tls_header_bytes();
}
alignas(16) static unsigned char frame[256];
static int taskA, taskB, hookA, hookB, caHook, context;
static void *task = &taskA;
static int inits, asked, tls_live, names_live, lock;
static int bundleCalls, bundleCode;
static bool skipBundle;
static bool tls_null, name_null, register_fails;
static esp_err_t bundleResult;
enum State { INIT, CONNECTING, HANDSHAKE };
static struct { const esp_tls_cfg_t* config; char address[64]; int port, result, calls; State state;
                bool watched; int now, tcp_at, code, error = ESP_ERR_MBEDTLS_SSL_HANDSHAKE_FAILED; } conn;
static struct { err_t result; dns_found_callback done; void* at; ip_addr_t* out; char host[300]; } dns;
static struct { int fd, nodelay; ssize_t moved, available, peeked; int error; } io;
static struct { int calls, reads, writes, delayed; long us; } waits;
static Verify bundleVerify;
static void need(bool ok, const char* what);
static void* seen;

TaskHandle_t xTaskGetCurrentTaskHandle() { return task; }
int mbedtls_platform_set_calloc_free(void* (*)(std::size_t, std::size_t), void (*)(void*)) { return 0; }
esp_err_t esp_crt_bundle_attach(void* conf) {
  mbedtls_ssl_conf_verify(static_cast<mbedtls_ssl_config*>(conf), bundleVerify, &context);
  return bundleResult;
}
static esp_err_t (*updateAttach)(void*);
static mbedtls_x509_crt* updateRoot;
void mbedtls_ssl_conf_ca_chain(mbedtls_ssl_config*, mbedtls_x509_crt* root, void*) { updateRoot = root; }
void* esp_http_client_init(const esp_http_client_config_t* config) {
  updateAttach = config->crt_bundle_attach;
  return &context;
}
esp_err_t esp_http_client_set_header(void*, const char*, const char*) { return 0; }
esp_err_t esp_http_client_open(void*, int) {
  mbedtls_ssl_config config{};
  need(updateAttach && updateAttach(&config) == ESP_OK, "updater did not attach roots");
  need(config.f_vrfy == bundleVerify && config.p_vrfy == &context && updateRoot, "updater lost bundle or R4");
  return ESP_OK;
}
esp_err_t esp_http_client_set_user_data(void*, void*) { return 0; }
std::int64_t esp_http_client_fetch_headers(void*) { return 0; }
int esp_http_client_get_status_code(void*) { return 200; }
int esp_http_client_read(void*, char*, int) { return 0; }
bool esp_http_client_is_complete_data_received(void*) { return true; }
esp_err_t esp_http_client_close(void*) { return 0; }
esp_err_t esp_http_client_cleanup(void*) { return 0; }
int esp_timer_create(const esp_timer_create_args_t*, void**) { return 0; }
int esp_timer_start_periodic(void*, std::uint64_t) { return 0; }
int esp_timer_stop(void*) { return 0; }
int esp_timer_delete(void*) { return 0; }
int lwip_shutdown(int, int) { return 0; }
void sys_thread_sem_deinit() {}
struct esp_tls_t { int x; };
static esp_tls_t tls;
esp_tls_t* esp_tls_init() { ++inits; if (tls_null) return nullptr; ++tls_live; return &tls; }
int esp_tls_conn_destroy(esp_tls_t*) { --tls_live; return 0; }
int esp_tls_conn_new_async(const char* at, int length, int port, const esp_tls_cfg_t* c, esp_tls_t*) {
  ++conn.calls; conn.config = c; conn.port = port;
  std::snprintf(conn.address, sizeof(conn.address), "%.*s", length, at);
  // As the pinned esp-tls: one select on its own descriptor sets, which a
  // timeout clears and no later call restores.
  if (conn.state == INIT) { conn.state = CONNECTING; conn.watched = true; }
  if (conn.state == CONNECTING && c->non_block) {
    need(c->timeout_ms > 0, "a TCP wait without end");
    const int late = conn.tcp_at > conn.now ? conn.tcp_at - conn.now : 0;
    if (!conn.watched || late > c->timeout_ms) { conn.now += c->timeout_ms; conn.watched = false; return 0; }
    conn.now += late;
  }
  conn.state = HANDSHAKE;
  return conn.result;
}
ssize_t esp_tls_conn_write(esp_tls_t*, const void*, std::size_t) { return io.moved; }
ssize_t esp_tls_conn_read(esp_tls_t*, void*, std::size_t) { return io.moved; }
ssize_t esp_tls_get_bytes_avail(esp_tls_t*) { return io.available; }
esp_err_t esp_tls_get_conn_sockfd(esp_tls_t*, int* fd) { *fd = io.fd; return ESP_OK; }
esp_err_t esp_tls_get_error_handle(esp_tls_t*, esp_tls_error_handle_t* h) { *h = nullptr; return ESP_OK; }
// A failed handshake always leaves its code.
esp_err_t esp_tls_get_and_clear_last_error(esp_tls_error_handle_t, int* code, int*) {
  *code = conn.code; return conn.code ? conn.error : ESP_FAIL; }
err_t dns_gethostbyname_addrtype(const char* host, ip_addr_t* out, dns_found_callback done, void* at, int) {
  need(lock == 1, "a lookup without the TCP/IP core lock");
  std::snprintf(dns.host, sizeof(dns.host), "%s", host);
  dns.done = done; dns.at = at; dns.out = out;
  if (dns.result == ERR_OK) out->value = 7;
  return dns.result;
}
char* ipaddr_ntoa_r(const ip_addr_t* at, char* out, int size) { std::snprintf(out, size, "192.0.2.%d", at->value); return out; }
void LOCK_TCPIP_CORE() { ++lock; }
void UNLOCK_TCPIP_CORE() { --lock; }
ssize_t lwip_recv(int, void*, std::size_t, int flags) {
  need(flags == (MSG_PEEK | MSG_DONTWAIT), "quiet takes bytes or blocks");
  errno = io.error; return io.peeked;
}
int lwip_setsockopt(int fd, int, int option, const void*, std::size_t) { io.nodelay += fd == 3 && option == TCP_NODELAY; return 0; }
int lwip_select(int, fd_set* read, fd_set* write, fd_set*, timeval* limit) {
  ++waits.calls; waits.reads += read != nullptr; waits.writes += write != nullptr;
  waits.us = limit->tv_sec * 1000000L + limit->tv_usec; return 0;
}
void delay(std::uint32_t ms) { waits.delayed = static_cast<int>(ms); }
// The file's own small allocations, to fail one and count the rest.
void* operator new(std::size_t bytes, const std::nothrow_t&) noexcept {
  if (bytes < 64 && name_null) return nullptr;
  ++names_live; return std::malloc(bytes);
}
void operator delete(void* at) noexcept { if (at) --names_live; std::free(at); }
void operator delete(void* at, std::size_t) noexcept { if (at) --names_live; std::free(at); }
void* multi_heap_register(void* at, std::size_t) { return register_fails ? nullptr : at; }
void multi_heap_set_lock(void*, void*) {}
void* multi_heap_malloc(void*, std::size_t) { return nullptr; }
void multi_heap_free(void*, void*) {}
void multi_heap_get_info(void*, multi_heap_info_t*) {}
void* defaultCalloc(std::size_t, std::size_t) asm("esp_mbedtls_mem_calloc");
void* defaultCalloc(std::size_t, std::size_t) { return nullptr; }
void defaultFree(void*) asm("esp_mbedtls_mem_free");
void defaultFree(void*) {}
extern "C" void newt_https_note_header(void*, const char*, const char*) {}
extern "C" void* newt_hub_loan() { return frame; }
extern "C" bool newt_hub_uses_ca(const void* hook) { return hook == &caHook; }
extern "C" int newt_hub_certificate(void* hook, Verify bundle, void* at, mbedtls_x509_crt* certificate, int depth,
                                    std::uint32_t* flags, const std::uint8_t*, std::size_t) {
  int dates[2][6]{};
  nhub_leaf_dates(certificate, &dates);
  need(dates[0][0] == 2026 && dates[1][0] == 2027, "wrong certificate dates");
  need(bundleVerify, "no bundle callback, yet decided");
  ++asked; seen = hook;
  return skipBundle ? 0 : bundle(at, certificate, depth, flags);
}

static const char* name;
static void need(bool ok, const char* what) {
  if (ok) return;
  std::printf("FAIL %s: %s\n", name, what);
  std::exit(1);
}
static int bundleCallback(void* at, mbedtls_x509_crt*, int, std::uint32_t*) {
  need(at == &context, "wrong SDK bundle context");
  ++bundleCalls;
  return bundleCode;
}
static void lend() {
  std::memset(frame, 0xa5, sizeof(frame));
  nh_tls_construct(frame);
  const std::size_t header = nh_tls_header_bytes();
  if (nh_tls_register(frame, frame + header, sizeof(frame) - header)) nh_tls_bind_task_lock(frame);
}
static void fresh(const char* test) {
  tls_null = name_null = register_fails = false;
  name = test; task = &taskA; inits = asked = tls_live = names_live = lock = 0; seen = {};
  bundleCalls = bundleCode = 0;
  skipBundle = false;
  conn = {}; conn.result = 1; dns = {}; io = {}; io.fd = 3; io.peeked = -1; io.error = EWOULDBLOCK; waits = {};
  bundleResult = ESP_OK; bundleVerify = bundleCallback;
  lend();
}
static void* begin(void* hook) { return nhub_open("hub.example.com", 15, 8443, hook); }
static mbedtls_ssl_config conf;
static esp_err_t attach(void* link) {
  need(nhub_connect(link, 1000) == 0, "not open");
  conf = {};
  return conn.config->crt_bundle_attach(&conf);
}
static int handshake(mbedtls_x509_crt certificate = {}, int depth = 0, std::uint32_t* input = nullptr) {
  certificate.valid_from.year = 2026;
  certificate.valid_to.year = 2027;
  std::uint32_t flags = 0;
  return conf.f_vrfy(conf.p_vrfy, &certificate, depth, input ? input : &flags);
}
static void refuses(const char* what) {
  const int before = asked;
  need(handshake() == MBEDTLS_ERR_X509_FATAL_ERROR && asked == before, what);
}
static void clean(const char* what) { need(tls_live == 0 && names_live == 0 && lock == 0, what); }

int main() {
  fresh("updater");
  void* client = nh_http_init("https://github.com", 1000);
  need(client == &context && nh_http_open(client), "no updater client");
  nh_http_cleanup(client);

  fresh("pass");
  void* link = begin(&hookA);
  need(link && attach(link) == ESP_OK, "no session");
  need(handshake() == 0 && asked == 1 && seen == &hookA && bundleCalls == 1, "wrong decision inputs");
  need(conf.renegotiation == MBEDTLS_SSL_RENEGOTIATION_DISABLED, "renegotiation stayed on");
  need(io.nodelay == 1, "short writes wait");
  nhub_close(link);
  clean("a closed connection left something live");

  fresh("config");
  link = begin(&hookA); attach(link);
  need(conn.config->non_block, "a blocking connection");
  need(conn.config->tls_version == 0, "a pin session changed its TLS version settings");
  need(conn.config->common_name && !std::strcmp(conn.config->common_name, "hub.example.com"), "not the origin's name");
  need(!conn.config->skip_common_name && !conn.config->is_plain_tcp, "TLS or the name check is off");
  need(!std::strcmp(dns.host, "hub.example.com") && !std::strcmp(conn.address, "192.0.2.7") && conn.port == 8443,
       "wrong address");
  nhub_close(link);

  fresh("official version");
  link = nhub_open("hub.example.com", 15, 443, &caHook);
  need(link && attach(link) == ESP_OK, "no official session");
  need(conn.config->tls_version == ESP_TLS_VER_TLS_1_2, "official session is not TLS 1.2");
  nhub_close(link);

  constexpr std::uint32_t untrusted=MBEDTLS_X509_BADCERT_NOT_TRUSTED;
  constexpr int refused=MBEDTLS_ERR_X509_CERT_VERIFY_FAILED;
  unsigned char rootName[]={0x30,1,7}, rootKey[]={0x30,1,9}, other[]={0x30,1,8};
  auto checkAnchor = [&](const char* test, void* hook, unsigned char* subject, unsigned char* key,
                         int depth, std::uint32_t flags, int sdk, bool expected, bool previous = false) {
    fresh(test);
    void* candidate=begin(hook);
    need(candidate && attach(candidate)==ESP_OK, "no session");
    if (previous) {
      skipBundle=true;
      need(handshake({}, depth+1)==0, "no previous certificate callback");
      skipBundle=false;
    }
    bundleCode=sdk;
    mbedtls_x509_crt certificate{};
    certificate.subject_raw={subject, sizeof(rootName)};
    certificate.pk_raw={key, sizeof(rootKey)};
    const int result=handshake(certificate, depth, &flags);
    need(expected ? result==0 && flags==0 : result==sdk && flags!=0, "wrong anchor decision");
    nhub_close(candidate);
  };
#ifdef NEWT_TEST_TRUNCATED_BUNDLE
  checkAnchor("truncated bundle entry", &caHook, rootName, rootKey, 2, untrusted, refused, false);
  std::puts("PASS Hub session: truncated bundle entry refused");
  return 0;
#endif
  checkAnchor("same root identity", &caHook, rootName, rootKey, 2, untrusted, refused, true);
  checkAnchor("same name different key", &caHook, rootName, other, 2, untrusted, refused, false);
  checkAnchor("same key different name", &caHook, other, rootKey, 2, untrusted, refused, false);
  checkAnchor("untrusted leaf", &caHook, rootName, rootKey, 0, untrusted, refused, false);
  checkAnchor("untrusted lower link", &caHook, rootName, rootKey, 1, untrusted, refused, false, true);
  checkAnchor("pin uses SDK only", &hookA, rootName, rootKey, 2, untrusted, refused, false);
  checkAnchor("other verification flag", &caHook, rootName, rootKey, 2, untrusted | 0x10000, refused, false);
  checkAnchor("fatal SDK error", &caHook, rootName, rootKey, 2, untrusted, MBEDTLS_ERR_X509_FATAL_ERROR, false);

  fresh("new verify callback");
  link=begin(&caHook);
  need(link && attach(link)==ESP_OK && handshake({}, 5)==0, "no old top");
  need(attach(link)==ESP_OK, "no new verify callback");
  bundleCode=refused;
  mbedtls_x509_crt newTop{};
  newTop.subject_raw={rootName, sizeof(rootName)};
  newTop.pk_raw={rootKey, sizeof(rootKey)};
  std::uint32_t anchorFlags=untrusted;
  need(handshake(newTop, 2, &anchorFlags)==0 && anchorFlags==0, "old depth outlived the callback");
  nhub_close(link);

  fresh("host");
  char host[300];
  std::memset(host, 'h', sizeof(host));
  need(!nhub_open(host, 0, 443, &hookA) && !nhub_open(host, 256, 443, &hookA) && inits == 0, "an unfit host");
  link = nhub_open(host, 255, 443, &hookA);
  need(link && std::strlen(dns.host) == 255, "the host is not terminated");
  nhub_close(link);

  fresh("lookup");
  dns.result = ERR_INPROGRESS;
  link = begin(&hookA);
  need(nhub_connect(link, 1000) == -1 && conn.calls == 0, "connected without an address");
  ip_addr_t found{9};
  dns.done("", &found, dns.at);
  need(nhub_connect(link, 1000) == 0 && !std::strcmp(conn.address, "192.0.2.9"), "the found address was not used");
  nhub_close(link);
  clean("a finished lookup leaked");

  fresh("no name");
  for (const err_t result : {ERR_INPROGRESS, ERR_VAL}) {
    dns.result = result;
    link = begin(&hookA);
    need(link, "the last close left its session live");
    if (result == ERR_INPROGRESS) dns.done("", nullptr, dns.at);
    need(nhub_connect(link, 1000) == -3 && conn.calls == 0, "connected without a name");
    nhub_close(link);
    clean("a failed lookup leaked");
  }

  fresh("late lookup");
  dns.result = ERR_INPROGRESS;
  link = begin(&hookA);
  nhub_close(link);
  need(names_live == 1 && tls_live == 0, "the pending lookup lost its memory");
  dns.done("", &found, dns.at);
  clean("an abandoned lookup leaked");

  fresh("steps");
  link = begin(&hookA);
  conn.result = 0;
  need(nhub_connect(link, 1000) == -1, "the handshake does not wait to read");
  need(nhub_connect(link, 1000) == -1 && io.nodelay == 0, "an unfinished handshake was open");
  conn.result = -1;
  need(nhub_connect(link, 1000) == -3, "a failed handshake continued");
  nhub_close(link);

  // TCP opens whenever it answers within the pass, and the pass ends on time.
  fresh("slow TCP");
  for (const int at : {0, 9, 25, 1500, 9999, 60000}) {
    conn = {}; conn.result = 1; conn.tcp_at = at;
    link = begin(&hookA);
    int step = -1;
    while (step == -1 && conn.now < 10000) step = nhub_connect(link, 10000 - conn.now);
    need(at < 10000 ? step == 0 && conn.now == at : step == -1 && conn.now == 10000, "a wrong TCP wait");
    nhub_close(link);
  }
  for (const int left : {300, 0, -1}) {
    conn = {}; conn.result = 1; conn.tcp_at = 60000;
    link = begin(&hookA);
    need(nhub_connect(link, left) == -1 && conn.now == (left > 0 ? left : 1), "a wait past the limit");
    nhub_close(link);
  }

  // A refused TCP connection fails inside TLS, as a failed send.
  fresh("unopened");
  const struct { int code, to; } unopened[] = {
    {0, -3}, {0x42, -3}, {0x4c, -3}, {0x4e, -3}, {-0x4e, -3}, {0x50, -3}, {0x52, -3}, {0x7280, -3}, {0x7880, -3},
    {0x41, -4}, {0x53, -4}, {0x2700, -4}, {0x3000, -4}, {-0x3000, -4}, {0x7780, -4}, {0x2180 + 0x60, -4},
    // Out of memory, alone or inside another module's failure.
    {0x7f00, -3}, {0x2880, -3}, {0x3400, -3}, {0x3f80, -3}, {0x4d80, -3}, {0x5180, -3}, {0x6180, -3}, {-0x7f00, -3},
    {0x10, -3}, {0x6a, -3}, {0x2180 + 0x6a, -3}, {0x4e00 + 0x10, -3}, {0x7f00 + 0x2a, -3}};
  for (const auto& end : unopened) {
    conn = {}; conn.result = -1; conn.code = end.code;
    link = begin(&hookA);
    need(nhub_connect(link, 1000) == end.to, "a lost connection and a refused endpoint are confused");
    nhub_close(link);
  }

  // A handshake that never began says nothing, whatever mbedTLS's code.
  for (const int code : {0x2700, 0x34, 0x7780}) {
    conn = {}; conn.result = -1; conn.code = code; conn.error = ESP_ERR_MBEDTLS_SSL_SETUP_FAILED;
    link = begin(&hookA);
    need(nhub_connect(link, 1000) == -3, "a setup failure and a refused endpoint are confused");
    nhub_close(link);
  }

  fresh("results");
  link = begin(&hookA);
  unsigned char byte = 0;
  const struct { ssize_t from; int to; } results[] = {{5, 5}, {0, 0}, {ESP_TLS_ERR_SSL_WANT_READ, -1},
                                                      {ESP_TLS_ERR_SSL_WANT_WRITE, -2}, {-1, -3}, {-2, -3}};
  for (const auto& result : results) {
    io.moved = result.from;
    need(nhub_read(link, &byte, 1) == result.to && nhub_write(link, &byte, 1) == result.to, "a wrong result");
  }
  nhub_close(link);

  fresh("quiet");
  link = begin(&hookA);
  need(nhub_quiet(link), "an idle connection was not quiet");
  io.available = 1;
  need(!nhub_quiet(link), "decrypted bytes were quiet");
  io.available = 0; io.peeked = 0; io.error = 0;
  need(!nhub_quiet(link), "a close was quiet");
  io.error = EWOULDBLOCK;
  need(!nhub_quiet(link), "a close after an old error was quiet");
  io.peeked = -1; io.error = ECONNRESET;
  need(!nhub_quiet(link), "a reset was quiet");
  nhub_close(link);

  fresh("wait");
  link = begin(&hookA);
  nhub_wait(link, false, 5000);
  need(waits.reads == 1 && waits.writes == 0 && waits.us == 100000, "a long read wait");
  nhub_wait(link, true, 7);
  need(waits.reads == 1 && waits.writes == 1 && waits.us == 7000, "a wait past the limit");
  io.fd = -1;
  nhub_wait(link, false, 5000);
  need(waits.calls == 2 && waits.delayed == 10, "selected without a socket");
  nhub_wait(link, false, 4);
  need(waits.delayed == 4, "slept past the limit");
  nhub_close(link);

  fresh("no memory");
  for (const bool no_tls : {true, false}) {
    tls_null = no_tls; name_null = !no_tls;
    need(begin(&hookA) == nullptr, "a half-made connection");
    clean("a half-made connection leaked");
  }
  tls_null = name_null = false;
  link = begin(&hookB);
  need(link && attach(link) == ESP_OK && handshake() == 0 && seen == &hookB, "no memory left its session live");
  nhub_close(link);

  fresh("clear");
  link = begin(&hookA); attach(link); need(handshake() == 0, "no session");
  const auto attachLate = conn.config->crt_bundle_attach;
  nhub_close(link);
  refuses("a handshake after the close was decided");
  need(attachLate(&conf) != ESP_OK, "attached without a session");
  refuses("decided without a session");
  link = begin(&hookB);
  need(link && attach(link) == ESP_OK, "the close left the session live");
  need(handshake() == 0 && seen == &hookB, "the old hook was asked");
  nhub_close(link);

  fresh("second");
  link = begin(&hookA); attach(link);
  need(begin(&hookB) == nullptr && inits == 1, "a second live session began");
  need(handshake() == 0 && seen == &hookA, "the first session changed");
  nhub_close(link);

  fresh("null hook");
  need(begin(nullptr) == nullptr && inits == 0, "a session without a hook");

  fresh("no bundle");
  bundleVerify = nullptr;
  link = begin(&hookA); attach(link);
  need(handshake() == MBEDTLS_ERR_X509_FATAL_ERROR && asked == 0, "no bundle callback, yet decided");
  nhub_close(link);

  fresh("failed attach");
  bundleResult = ESP_FAIL;
  link = begin(&hookA);
  need(attach(link) != ESP_OK, "a failed attach succeeded");
  need(conf.f_vrfy && conf.f_vrfy != bundleCallback, "a failed attach left no refusing callback");
  need(conf.renegotiation == MBEDTLS_SSL_RENEGOTIATION_DISABLED, "renegotiation stayed on");
  need(handshake() == MBEDTLS_ERR_X509_FATAL_ERROR && asked == 0, "a failed attach was decided");
  nhub_close(link);

  fresh("before attach");
  link = begin(&hookA); attach(link);
  Verify installed = conf.f_vrfy;
  nhub_close(link); link = begin(&hookB);
  conf.f_vrfy = installed;
  need(handshake() == MBEDTLS_ERR_X509_FATAL_ERROR && asked == 0, "a new session kept the old bundle");
  nhub_close(link);

  fresh("other task");
  link = begin(&hookA); attach(link);
  task = &taskB;
  refuses("another task was decided");
  need(conn.config->crt_bundle_attach(&conf) != ESP_OK, "another task attached");
  need(begin(&hookB) == nullptr, "another task began a session");
  task = &taskA;
  need(attach(link) == ESP_OK && handshake() == 0, "another task changed the session");
  nhub_close(link);

  fresh("failed lend");
  register_fails = true;
  std::memset(frame, 0xa5, sizeof(frame));
  nh_tls_construct(frame);
  need(!nh_tls_register(frame, frame + 64, 64), "a failed heap registered");
  need(begin(&hookA) == nullptr && inits == 0, "a session without a lent frame");

  // Reclaim zeroes the frame. Drawn pixels are not covered here: hub_pass
  // opens no connection then.
  fresh("reclaimed");
  link = begin(&hookA); attach(link);
  std::memset(frame, 0, sizeof(frame));
  refuses("decided after the loan was wiped");
  need(conn.config->crt_bundle_attach(&conf) != ESP_OK, "attached without a session");

  fresh("new loan");
  void* old = begin(&hookA); attach(old);
  lend();
  refuses("a session outlived its loan");
  link = begin(&hookB);
  need(link && attach(link) == ESP_OK, "a new loan refused a session");
  nhub_close(old);
  need(handshake() == 0 && seen == &hookB, "another connection's close ended this session");
  nhub_close(link);
  std::puts("PASS Hub session: 32 cases");
}
"""

# Remove one check; the named case must fail.
CONTROLS = [
    ("config.crt_bundle_attach=attachRoots;", "config.crt_bundle_attach=esp_crt_bundle_attach; (void)attachRoots;", "updater"),
    ("bundleIdentity(*certificate)) {", "(bundleIdentity(*certificate) && false)) {", "same root identity"),
    ("std::memcmp(entry+4,name.p,nameBytes)==0 &&", "", "same key different name"),
    ("std::memcmp(entry+4+nameBytes,key.p,keyBytes)==0", "true", "same name different key"),
    ("depth==session->topDepth &&", "true &&", "untrusted lower link"),
    ("depth>0 &&", "depth>=0 &&", "untrusted leaf"),
    ("if (session->topDepth<0) session->topDepth=depth;", "", "same root identity"),
    ("session->topDepth=-1;", "", "new verify callback"),
    (" && newt_hub_uses_ca(session->hook)", "", "pin uses SDK only"),
    ("*flags==MBEDTLS_X509_BADCERT_NOT_TRUSTED &&", "(*flags&MBEDTLS_X509_BADCERT_NOT_TRUSTED) &&", "other verification flag"),
    ("result==MBEDTLS_ERR_X509_CERT_VERIFY_FAILED &&", "result!=0 &&", "fatal SDK error"),
    ("  if (newt_hub_uses_ca(hook)) link->config.tls_version=ESP_TLS_VER_TLS_1_2;\n", "", "official version"),
    ("return loan->owner==xTaskGetCurrentTaskHandle() ? &loan->hub : nullptr;", "return &loan->hub;", "other task"),
    ("return session && session->hook ? session : nullptr;", "return session;", "clear"),
    ("if (!session || !session->bundle) return MBEDTLS", "if (!session) return MBEDTLS", "no bundle"),
    ("if (!session || !session->bundle) return MBEDTLS", "if (!session->bundle) return MBEDTLS", None),
    ("attached==ESP_OK ? ssl->MBEDTLS_PRIVATE(f_vrfy) : nullptr", "ssl->MBEDTLS_PRIVATE(f_vrfy)", "failed attach"),
    ("  mbedtls_ssl_conf_verify(ssl,hubVerify,nullptr);", "  if (attached==ESP_OK) mbedtls_ssl_conf_verify(ssl,hubVerify,nullptr);",
     "failed attach"),
    ("session ? ESP_OK : ESP_FAIL", "ESP_OK", "clear"),
    ("if (!slot || slot->hook)", "if (!slot)", "second"),
    ("if (!hook || !length ||", "if (!length ||", "null hook"),
    ("if (!slot || slot->hook)", "if (slot->hook)", None),
    ("!length || length>=", "length>=", "host"),
    ("length>=sizeof(HubLink::host)", "length>sizeof(HubLink::host)", "host"),
    ("if (session && session->hook==link->hook) *session=HubSession{};", "(void)session;", "no name"),
    ("if (session && session->hook==link->hook) *session=HubSession{};", "if (session) *session=HubSession{};", "new loan"),
    ("  mbedtls_ssl_conf_renegotiation(ssl,MBEDTLS_SSL_RENEGOTIATION_DISABLED);", "", "pass"),
    ("  if (!link->tls || !link->name) { nhub_close(link); return nullptr; }\n", "  if (!link->name) { nhub_close(link); return nullptr; }\n", "no memory"),
    ("  if (!link->tls || !link->name) { nhub_close(link); return nullptr; }\n", "  if (!link->tls || !link->name) return nullptr;\n", "no memory"),
    ("  if (link->tls) esp_tls_conn_destroy", "  if (false) esp_tls_conn_destroy", "pass"),
    ("if (!pending) delete link->name;", "", "pass"),
    ("if (!pending) delete link->name;", "delete link->name;", "late lookup"),
    ("if (name->state==HubName::ABANDONED) { delete name; return; }", "", "late lookup"),
    ("if (state==HubName::PENDING) return HUB_WANT_READ;", "", "lookup"),
    ("if (state!=HubName::FOUND || !ipaddr", "if (!ipaddr", "no name"),
    ("name->state=found ? HubName::FOUND : HubName::FAILED;", "name->state=HubName::FOUND;", "no name"),
    ("asked==ERR_INPROGRESS ? HubName::PENDING : HubName::FAILED", "HubName::PENDING", "no name"),
    ("  if (found) name->address=*found;", "", "lookup"),
    ("  link->config.non_block=true;\n", "", "config"),
    ("  link->config.common_name=link->host;\n", "", "config"),
    ("if (opened<0) return hubUnopened(link);", "if (opened<0) hubUnopened(link);", "steps"),
    ("if (!opened) return HUB_WANT_READ;", "", "steps"),
    ("  lwip_setsockopt(hubSocket(link)", "  if (false) lwip_setsockopt(hubSocket(link)", "pass"),
    ("link->config.timeout_ms=left>0 ? left : 1;", "link->config.timeout_ms=10;", "slow TCP"),
    ("link->config.timeout_ms=left>0 ? left : 1;", "link->config.timeout_ms=10000;", "slow TCP"),
    ("link->config.timeout_ms=left>0 ? left : 1;", "link->config.timeout_ms=left;", "slow TCP"),
    ("code>0 ? -code : code", "-code", "unopened"),
    ("!=ESP_ERR_MBEDTLS_SSL_HANDSHAKE_FAILED) return HUB_FAILED;", "==ESP_FAIL) return HUB_FAILED;", "unopened"),
    ("-(-error&~0x7f)", "error", "unopened"),
    ("-(-error&0x7f)", "error", "unopened"),
    *((f"case {name}:", "", "unopened") for name in (
        "MBEDTLS_ERR_SSL_ALLOC_FAILED", "MBEDTLS_ERR_X509_ALLOC_FAILED", "MBEDTLS_ERR_PK_ALLOC_FAILED",
        "MBEDTLS_ERR_ECP_ALLOC_FAILED", "MBEDTLS_ERR_MD_ALLOC_FAILED", "MBEDTLS_ERR_CIPHER_ALLOC_FAILED",
        "MBEDTLS_ERR_DHM_ALLOC_FAILED", "MBEDTLS_ERR_MPI_ALLOC_FAILED", "MBEDTLS_ERR_ASN1_ALLOC_FAILED")),
    ("error<=MBEDTLS_ERR_NET_SOCKET_FAILED && ", "", "unopened"),
    (" && error>=MBEDTLS_ERR_NET_UNKNOWN_HOST", "", "unopened"),
    ("    error==MBEDTLS_ERR_SSL_CONN_EOF || ", "    ", "unopened"),
    (" || error==MBEDTLS_ERR_SSL_PEER_CLOSE_NOTIFY;", ";", "unopened"),
    ("return lost ? HUB_FAILED : HUB_UNVERIFIED;", "return lost ? HUB_FAILED : HUB_FAILED;", "unopened"),
    ("result==ESP_TLS_ERR_SSL_WANT_READ ? HUB_WANT_READ\n    : result", "result", "results"),
    ("esp_tls_get_bytes_avail(link->tls)==0 &&", "", "quiet"),
    ("<0 && errno==EWOULDBLOCK", "<0", "quiet"),
    ("<0 && errno==EWOULDBLOCK", ">=-1 && errno==EWOULDBLOCK", "quiet"),
    ("milliseconds<100 ? milliseconds : 100", "milliseconds", "wait"),
    ("milliseconds<100 ? milliseconds : 100", "100", "wait"),
    ("  if (fd<0) { delay(milliseconds<10 ? milliseconds : 10); return; }\n", "  if (fd<0) return;\n", "wait"),
    ("return loan->heap!=nullptr;", "return true;", "failed lend"),
]


def build_and_run(directory, source, defines=("-DNEWT_HUB_ENABLED=1",)):
    (directory / "update_https.cpp").write_text(source)
    binary = directory / "test"
    subprocess.run([ROOT / ".toolchain/llvm/bin/clang++", "--no-default-config", "-std=c++17", "-Wall", "-Wextra", "-Werror",
                    "-Wno-unused-parameter", "-fsanitize=undefined", "-fno-sanitize-recover=all", *defines,
                    f'-DNEWT_CRT_BUNDLE_PATH="{directory}/bundle"', f"-I{directory}", directory / "update_https.cpp",
                    directory / "test.cpp", "--ld-path=/usr/bin/x86_64-linux-gnu-ld.bfd", "-o", binary], check=True)
    return subprocess.run([binary], capture_output=True, text=True)


def header_bytes(directory, defines):
    """The real compiler's answer: nh_tls_header_bytes, and any Hub symbol."""
    listing = subprocess.run([ROOT / ".toolchain/platformio/packages/toolchain-riscv32-esp/bin/riscv32-esp-elf-g++",
                              "-std=gnu++17", "-O2", "-Wall", "-Wextra", "-Werror", "-Wno-unused-parameter", *defines,
                              f'-DNEWT_CRT_BUNDLE_PATH="{directory}/bundle"', f"-I{directory}", "-S", "-o", "-",
                              directory / "update_https.cpp"], check=True, capture_output=True, text=True).stdout
    body = re.search(r"^nh_tls_header_bytes:(.*?)^\s*ret$", listing, re.M | re.S)
    assert body, "nh_tls_header_bytes has no body"
    value = re.search(r"li\s+a0,(\d+)", body[1])
    assert value, body[1]
    return int(value[1]), bool(re.search(r"nhub_|newt_hub_|hubVerify|HubSession", listing))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scratch_root", type=Path)
    args = parser.parse_args()
    good = SOURCE.read_text()
    with tempfile.TemporaryDirectory(prefix="hub-session-controls-", dir=args.scratch_root) as name:
        directory = Path(name)
        (directory / "sdk.h").write_text(SDK)
        (directory / "test.cpp").write_text(TEST)
        pairs = [(bytes([0x30,1,7]), bytes([0x30,1,n])) for n in (4,9)]
        entries = [struct.pack("<HH", len(name), len(key)) + name + key for name, key in pairs]
        table = struct.pack("<II", 8, 8+len(entries[0]))
        (directory / "bundle").write_bytes(table + b"".join(entries))
        (directory / "bundle.r4").write_bytes(b"r4")
        for header in HEADERS:
            path = directory / header
            path.parent.mkdir(exist_ok=True)
            path.write_text('#include "sdk.h"\n')
        result = build_and_run(directory, good)
        assert result.returncode == 0, result.stdout + result.stderr
        print(result.stdout, end="")
        bundle = directory / "bundle"
        uncut = bundle.read_bytes()
        bundle.write_bytes(uncut[:-1])
        result = build_and_run(directory, good, ("-DNEWT_HUB_ENABLED=1", "-DNEWT_TEST_TRUNCATED_BUNDLE=1"))
        assert result.returncode == 0, result.stdout + result.stderr
        print(result.stdout, end="")
        bundle.write_bytes(uncut)
        shipping, private = header_bytes(directory, ()), header_bytes(directory, ("-DNEWT_HUB_ENABLED=1",))
        assert shipping == (16, False) and private == (32, True), (shipping, private)
        print("PASS loan header: 16 B without the Hub and no Hub symbol; 32 B with it")
        for before, after, case in CONTROLS:
            assert good.count(before) == 1, f"control text moved: {before}"
            result = build_and_run(directory, good.replace(before, after))
            # No case: the removed check is a null dereference.
            caught = f"FAIL {case}: " in result.stdout if case else result.returncode < 0 or "null pointer" in result.stderr
            assert result.returncode != 0 and caught, (before, result.returncode, result.stdout, result.stderr)
            print(f"PASS control {(after.strip() or 'without ' + before.strip())[:60]!r}: {result.stdout.strip() or 'null dereference'}")


if __name__ == "__main__":
    main()
