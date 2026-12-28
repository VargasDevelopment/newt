// SPDX-License-Identifier: MIT
// SDK primitives only. Rust owns deadlines, headers, allocator routing and loans.
#include <Arduino.h>
#include <esp_crt_bundle.h>
#include <esp_http_client.h>
#include <esp_timer.h>
#include <mbedtls/platform.h>
#include <lwip/sockets.h>
#include <arch/sys_arch.h>
#include <cstddef>
#include <cstdint>
#if FREEINK_DEVICE_EEGO_A4
#include <freertos/FreeRTOS.h>
#include <freertos/semphr.h>
#include <freertos/task.h>
#include <a4_sweep_gate.h>
#else
#include <multi_heap.h>
#include <new>
#endif
#ifdef NEWT_HUB_ENABLED
#include <cstdio>
#include <cstring>
#include <esp_tls.h>
#include <new>
#include <mbedtls/dhm.h>
#include <mbedtls/net_sockets.h>
#include <mbedtls/ssl.h>
#include <mbedtls/x509_crt.h>
#include <lwip/dns.h>
#include <lwip/tcpip.h>
#if FREEINK_DEVICE_EEGO_A4
#include <a4_hub_attach.h>
#if !CONFIG_LWIP_TCPIP_CORE_LOCKING
#error "A4 Hub DNS requires the pinned lwIP core lock"
#endif
#endif
#endif

#ifndef NEWT_CRT_BUNDLE_PATH
#error "NEWT_CRT_BUNDLE_PATH must name the Root-pinned existing certificate bundle"
#endif
asm(".section .rodata.newt_crt_bundle,\"a\"\n"
    ".balign 4\n"
    ".global _binary_x509_crt_bundle_start\n"
    "_binary_x509_crt_bundle_start:\n"
    ".incbin \"" NEWT_CRT_BUNDLE_PATH "\"\n"
    ".global _binary_x509_crt_bundle_end\n"
    "_binary_x509_crt_bundle_end:\n"
    ".global newt_r4_start, newt_r4_end\n"
    "newt_r4_start:\n"
    ".incbin \"" NEWT_CRT_BUNDLE_PATH ".r4\"\n"
    "newt_r4_end:\n.previous\n");
extern "C" const unsigned char newt_r4_start[], newt_r4_end[];

// Update boots suppress SDK logs. Only fixed stages and numeric codes may
// reach USB, before cleanup discards the transport's last error.
static bool checkResult(const char* stage, int result, esp_http_client_handle_t client = nullptr) {
  if (result == 0) return true;
#if FREEINK_DEVICE_EEGO_A4
  int code = 0, flags = 0;
  const auto tls = client ? esp_http_client_get_and_clear_last_tls_error(client, &code, &flags) : 0;
  Serial.printf("HTTPS %s err=%d tls=%d code=%d flags=%x\n", stage, result, tls, code, unsigned(flags));
#else
  (void)stage;
  (void)client;
#endif
  return false;
}

// The update boot owns one client at a time. The SDK attach callback has
// no user context, so retain the parsed parent until client cleanup.
static mbedtls_x509_crt* s_root = nullptr;

// IDF's bundle checks the issuer of the last untrusted peer certificate.
// A cross-signed R4 would send it looking for the retired GlobalSign root.
// Keep the bundle verifier and let mbedTLS find our trusted R4 before the peer's.
static esp_err_t attachRoots(void* config) {
  const auto result = esp_crt_bundle_attach(config);
  if (result == ESP_OK) {
    mbedtls_ssl_conf_ca_chain(static_cast<mbedtls_ssl_config*>(config), s_root, nullptr);
  }
  return result;
}

extern "C" void newt_https_note_header(void*, const char*, const char*);
static esp_err_t headerEvent(esp_http_client_event_t* event) {
  if (event->event_id==HTTP_EVENT_ON_HEADER && event->user_data && event->header_key && event->header_value)
    newt_https_note_header(event->user_data,event->header_key,event->header_value);
  return ESP_OK;
}
extern "C" void* nh_http_init(const char* url,std::uint32_t timeout) {
  esp_http_client_config_t config{};
  config.url=url;
  config.timeout_ms=static_cast<int>(timeout);
  config.disable_auto_redirect=true;
  config.buffer_size=1024;
  config.buffer_size_tx=2048+512;
#if FREEINK_DEVICE_EEGO_A4
  config.user_agent="Newt A4";
#else
  config.user_agent="Newt X3";
#endif
  config.event_handler=headerEvent;
  config.crt_bundle_attach=attachRoots;
  auto* client = esp_http_client_init(&config);
  if (!client) checkResult("init", ESP_FAIL);
  return client;
}
extern "C" bool nh_http_open(void* client) {
  // Route the parsed root through the same allocator as TLS (X3's frame).
  auto* http = static_cast<esp_http_client_handle_t>(client);
  s_root = static_cast<mbedtls_x509_crt*>(mbedtls_calloc(1, sizeof(*s_root)));
  if (!s_root) return checkResult("root", ESP_ERR_NO_MEM);
  mbedtls_x509_crt_init(s_root);
  return checkResult("root", mbedtls_x509_crt_parse_der_nocopy(s_root, newt_r4_start, newt_r4_end - newt_r4_start))
      && checkResult("open", esp_http_client_open(http, 0), http);
}
extern "C" bool nh_http_set_context(void* client,void* context) {
  return esp_http_client_set_user_data(static_cast<esp_http_client_handle_t>(client),context)==ESP_OK;
}
extern "C" std::int64_t nh_http_headers(void* client) {
  auto* http = static_cast<esp_http_client_handle_t>(client);
  const auto length = esp_http_client_fetch_headers(http);
  if (length < 0) checkResult("headers", static_cast<int>(length), http);
  return length;
}
extern "C" int nh_http_status(void* client) { return esp_http_client_get_status_code(static_cast<esp_http_client_handle_t>(client)); }
extern "C" int nh_http_read(void* client,std::uint8_t* bytes,int count) {
  auto* http = static_cast<esp_http_client_handle_t>(client);
  const auto got = esp_http_client_read(http, reinterpret_cast<char*>(bytes), count);
  if (got < 0) checkResult("read", got, http);
  return got;
}
extern "C" bool nh_http_complete(void* client) {
  return esp_http_client_is_complete_data_received(static_cast<esp_http_client_handle_t>(client));
}
extern "C" void nh_http_close(void* client) { esp_http_client_close(static_cast<esp_http_client_handle_t>(client)); }
extern "C" void nh_http_cleanup(void* client) {
  esp_http_client_cleanup(static_cast<esp_http_client_handle_t>(client));
  if (s_root) {
    mbedtls_x509_crt_free(s_root);
    mbedtls_free(s_root);
    s_root = nullptr;
  }
}
#if FREEINK_DEVICE_EEGO_A4
namespace {
struct FreertosSweepLock {
  StaticSemaphore_t storage{};
  SemaphoreHandle_t handle = nullptr;
  void ensure_init() {
    if (!handle) handle = xSemaphoreCreateMutexStatic(&storage);
  }
  void acquire() {
    ensure_init();
    xSemaphoreTake(handle, portMAX_DELAY);
  }
  void release() { xSemaphoreGive(handle); }
};
newt::a4::SweepGate<FreertosSweepLock> s_sweep_gate;
TaskHandle_t s_sweep_worker = nullptr;
void sweepWorkerTask(void*) {
  for (;;) {
    uint32_t generation = 0;
    if (xTaskNotifyWait(0, 0xffffffffu, &generation, portMAX_DELAY) == pdTRUE) {
      s_sweep_gate.dispatch(generation);
    }
  }
}
bool ensureSweepWorker() {
  if (s_sweep_worker) return true;
  // Spawned lazily on Update mode's first HTTPS request (never on reading boots)
  // so the shared esp_timer dispatcher never blocks on a mutex or lwIP lock.
  return xTaskCreatePinnedToCore(
             sweepWorkerTask, "newt_https_swp", 3072, nullptr, tskIDLE_PRIORITY + 2, &s_sweep_worker, 0) == pdPASS;
}
void sweepTrampoline(void* token) {
  const auto generation = static_cast<std::uint32_t>(reinterpret_cast<std::uintptr_t>(token));
  if (s_sweep_worker) {
    xTaskNotify(s_sweep_worker, generation, eSetValueWithOverwrite);
  }
}
}  // namespace
extern "C" void* nh_timer_create(esp_timer_cb_t callback,void* deadline) {
  if (!ensureSweepWorker()) {
    checkResult("worker", ESP_ERR_NO_MEM);
    return nullptr;
  }
  const auto generation = s_sweep_gate.arm(callback, deadline);
  esp_timer_create_args_t args{};
  args.callback=sweepTrampoline;
  args.arg=reinterpret_cast<void*>(static_cast<std::uintptr_t>(generation));
  args.name="newt_https";
  esp_timer_handle_t timer=nullptr;
  if (!checkResult("timer", esp_timer_create(&args,&timer))) {
    s_sweep_gate.cancel_and_drain();
    return nullptr;
  }
  return timer;
}
extern "C" bool nh_timer_start(void* timer,std::uint64_t interval) {
  return checkResult("start", esp_timer_start_periodic(static_cast<esp_timer_handle_t>(timer),interval));
}
extern "C" void nh_timer_stop(void* timer) {
  esp_timer_stop(static_cast<esp_timer_handle_t>(timer));
  s_sweep_gate.cancel_and_drain();
}
extern "C" void nh_timer_delete(void* timer) {
  auto* handle = static_cast<esp_timer_handle_t>(timer);
  esp_timer_stop(handle);
  s_sweep_gate.cancel_and_drain();
  esp_timer_delete(handle);
}
#else
extern "C" void* nh_timer_create(esp_timer_cb_t callback,void* deadline) {
  esp_timer_create_args_t args{};
  args.callback=callback;
  args.arg=deadline;
  args.name="newt_https";
  esp_timer_handle_t timer=nullptr;
  return esp_timer_create(&args,&timer)==ESP_OK ? timer : nullptr;
}
extern "C" bool nh_timer_start(void* timer,std::uint64_t interval) {
  return esp_timer_start_periodic(static_cast<esp_timer_handle_t>(timer),interval)==ESP_OK;
}
extern "C" void nh_timer_stop(void* timer) { esp_timer_stop(static_cast<esp_timer_handle_t>(timer)); }
extern "C" void nh_timer_delete(void* timer) { esp_timer_delete(static_cast<esp_timer_handle_t>(timer)); }
#endif
extern "C" int nh_socket_first() { return LWIP_SOCKET_OFFSET; }
extern "C" int nh_socket_count() { return CONFIG_LWIP_MAX_SOCKETS; }
extern "C" void nh_socket_shutdown(int fd) { lwip_shutdown(fd,SHUT_RDWR); }
extern "C" void nh_socket_sem_deinit() { sys_thread_sem_deinit(); }

#ifdef NEWT_HUB_ENABLED
using HubBundle=int (*)(void*,mbedtls_x509_crt*,int,std::uint32_t*);
// The Hub's one TLS session. No hook: none.
struct HubSession {
  HubBundle bundle;
  void* bundleContext;
  void* hook;
  int topDepth=-1;
};
#endif
#if !FREEINK_DEVICE_EEGO_A4
struct alignas(16) TlsFrameLoan {
  multi_heap_handle_t heap;
  TaskHandle_t owner;
  portMUX_TYPE lock;
#ifdef NEWT_HUB_ENABLED
  HubSession hub;
#endif
};
static_assert(alignof(TlsFrameLoan)==16);
static_assert(sizeof(TlsFrameLoan)%16==0);
extern "C" std::size_t nh_tls_header_bytes() { return sizeof(TlsFrameLoan); }
extern "C" void nh_tls_construct(void* header) { new(header) TlsFrameLoan{}; }
extern "C" bool nh_tls_register(void* header,void* start,std::size_t bytes) {
  auto* loan=static_cast<TlsFrameLoan*>(header);
  loan->heap=multi_heap_register(start,bytes);
  return loan->heap!=nullptr;
}
extern "C" void nh_tls_bind_task_lock(void* header) {
  auto* loan=static_cast<TlsFrameLoan*>(header);
  portMUX_INITIALIZE(&loan->lock);
  multi_heap_set_lock(loan->heap,&loan->lock);
  loan->owner=xTaskGetCurrentTaskHandle();
}
extern "C" bool nh_tls_owner_is_current(void* header) { return xTaskGetCurrentTaskHandle()==static_cast<TlsFrameLoan*>(header)->owner; }
extern "C" void* nh_tls_malloc(void* header,std::size_t bytes) { return multi_heap_malloc(static_cast<TlsFrameLoan*>(header)->heap,bytes); }
extern "C" void nh_tls_free(void* header,void* bytes) { multi_heap_free(static_cast<TlsFrameLoan*>(header)->heap,bytes); }
extern "C" void nh_tls_info(void* header,std::size_t* allocated,std::size_t* lowest) {
  multi_heap_info_t info{};
  multi_heap_get_info(static_cast<TlsFrameLoan*>(header)->heap,&info);
  *allocated=info.allocated_blocks;
  *lowest=info.minimum_free_bytes;
}
// The pinned mbedTLS header declares these C symbols without a C++ linkage guard.
void* defaultCalloc(std::size_t,std::size_t) asm("esp_mbedtls_mem_calloc");
void defaultFree(void*) asm("esp_mbedtls_mem_free");
extern "C" int nh_tls_install(void* (*callocFn)(std::size_t,std::size_t),void (*freeFn)(void*)) {
  return mbedtls_platform_set_calloc_free(callocFn,freeFn);
}
extern "C" int nh_tls_restore() { return mbedtls_platform_set_calloc_free(defaultCalloc,defaultFree); }
extern "C" void* nh_tls_default_calloc(std::size_t count,std::size_t size) { return defaultCalloc(count,size); }
extern "C" void nh_tls_default_free(void* bytes) { defaultFree(bytes); }
#endif

// Private Hub images only (NEWT_HUB_ENABLED, rust/firmware/native/newt_hub.h). Rust
// decides endpoint trust inside the handshake, before any request byte.
#ifdef NEWT_HUB_ENABLED
// newt_core::hub_chain's constants.
static_assert(MBEDTLS_X509_BADCERT_EXPIRED==0x01 && MBEDTLS_X509_BADCERT_CN_MISMATCH==0x04 &&
              MBEDTLS_X509_BADCERT_NOT_TRUSTED==0x08 && MBEDTLS_X509_BADCERT_FUTURE==0x0200 &&
              MBEDTLS_ERR_X509_CERT_VERIFY_FAILED==-0x2700 && MBEDTLS_ERR_X509_FATAL_ERROR==-0x3000);
extern "C" bool newt_hub_uses_ca(const void* hook);
extern "C" int newt_hub_certificate(void* hook,HubBundle bundle,void* context,mbedtls_x509_crt* certificate,
                                    int depth,std::uint32_t* flags,const std::uint8_t* spki,std::size_t bytes);
extern "C" const std::uint8_t _binary_x509_crt_bundle_start[], _binary_x509_crt_bundle_end[];
namespace {
#if FREEINK_DEVICE_EEGO_A4
newt::a4::HubAttach s_hub_attach;

HubSession* hubSession() {
  return static_cast<HubSession*>(s_hub_attach.current());
}
#else
extern "C" void* newt_hub_loan();
// The session lives in the TLS frame loan, so it costs no memory outside a
// pass. Only a lent frame holds one: hub_pass (Https.lent) opens a connection
// after it lends the frame, and the connection's drop clears the session
// before Http::close reclaims the frame. After that these bytes are pixels.
// The owner check refuses every other task.
HubSession* hubSlot() {
  auto* loan=static_cast<TlsFrameLoan*>(newt_hub_loan());
  return loan->owner==xTaskGetCurrentTaskHandle() ? &loan->hub : nullptr;
}
HubSession* hubSession() {
  auto* session=hubSlot();
  return session && session->hook ? session : nullptr;
}
#endif
std::uint32_t bundleWord(const std::uint8_t* bytes) {
  return std::uint32_t(bytes[0]) | std::uint32_t(bytes[1])<<8 |
         std::uint32_t(bytes[2])<<16 | std::uint32_t(bytes[3])<<24;
}
bool bundleIdentity(const mbedtls_x509_crt& certificate) {
  const auto* bytes=_binary_x509_crt_bundle_start;
  const auto size=reinterpret_cast<std::uintptr_t>(_binary_x509_crt_bundle_end)-
                  reinterpret_cast<std::uintptr_t>(bytes);
  // tools/crt_bundle.py writes the SDK's offset table, then length-prefixed
  // pairs of the exact DER subject Name and SubjectPublicKeyInfo.
  if (size<4) return false;
  const auto first=bundleWord(bytes);
  if (first<4 || first%4 || first>=size) return false;
  const auto& name=certificate.subject_raw;
  const auto& key=certificate.pk_raw;
  for (std::size_t index=0; index<first; index+=4) {
    const auto offset=bundleWord(bytes+index);
    if (offset<first || offset>size-4) return false;
    const auto* entry=bytes+offset;
    const std::size_t nameBytes=entry[0] | std::size_t(entry[1])<<8;
    const std::size_t keyBytes=entry[2] | std::size_t(entry[3])<<8;
    if (!nameBytes || !keyBytes || nameBytes+keyBytes>size-offset-4) return false;
    if (nameBytes==name.len && keyBytes==key.len &&
        std::memcmp(entry+4,name.p,nameBytes)==0 &&
        std::memcmp(entry+4+nameBytes,key.p,keyBytes)==0) return true;
  }
  return false;
}
int hubBundle(void* context,mbedtls_x509_crt* certificate,int depth,std::uint32_t* flags) {
  const auto* session=static_cast<HubSession*>(context);
  const int result=session->bundle(session->bundleContext,certificate,depth,flags);
  // The SDK walks from the top down and looks up an untrusted certificate's
  // issuer. A presented cross-sign can instead name the included root key
  // itself. Only the top CA may use this path. All lower flags still reach Rust.
  if (depth>0 && depth==session->topDepth && result==MBEDTLS_ERR_X509_CERT_VERIFY_FAILED &&
      *flags==MBEDTLS_X509_BADCERT_NOT_TRUSTED && newt_hub_uses_ca(session->hook) &&
      bundleIdentity(*certificate)) {
    *flags=0;
    return 0;
  }
  return result;
}
int hubVerify([[maybe_unused]] void* context,mbedtls_x509_crt* certificate,int depth,std::uint32_t* flags) {
#if FREEINK_DEVICE_EEGO_A4
  auto* session=static_cast<HubSession*>(context);
#else
  auto* session=hubSession();
#endif
  if (!session || !session->bundle) return MBEDTLS_ERR_X509_FATAL_ERROR;
  if (session->topDepth<0) session->topDepth=depth;
  return newt_hub_certificate(session->hook,hubBundle,session,certificate,
                              depth,flags,certificate->pk_raw.p,certificate->pk_raw.len);
}
// The bundle supplies CA verification (and the CA chain mbedTLS requires);
// the Hub callback wraps the verify callback it installed. The pinned esp-tls
// ignores this function's result, so the callback is installed on failure
// too: without a session and the bundle's callback it refuses.
esp_err_t hubAttach(void* conf) {
  auto* ssl=static_cast<mbedtls_ssl_config*>(conf);
  const esp_err_t attached=esp_crt_bundle_attach(conf);
  auto* session=hubSession();
  if (session) {
    session->bundle=attached==ESP_OK ? ssl->MBEDTLS_PRIVATE(f_vrfy) : nullptr;
    session->bundleContext=ssl->MBEDTLS_PRIVATE(p_vrfy);
    session->topDepth=-1;
  }
#if FREEINK_DEVICE_EEGO_A4
  mbedtls_ssl_conf_verify(ssl,hubVerify,session);
#else
  mbedtls_ssl_conf_verify(ssl,hubVerify,nullptr);
#endif
#ifdef MBEDTLS_SSL_RENEGOTIATION
  // esp-tls enables renegotiation before it calls the bundle attach hook.
  mbedtls_ssl_conf_renegotiation(ssl,MBEDTLS_SSL_RENEGOTIATION_DISABLED);
#endif
  return attached!=ESP_OK ? attached : session ? ESP_OK : ESP_FAIL;
}
// hub_https.rs's results: a byte count, or one of these.
enum { HUB_WANT_READ=-1, HUB_WANT_WRITE=-2, HUB_FAILED=-3, HUB_UNVERIFIED=-4 };
// One name lookup. getaddrinfo could block past the pass's deadline, so lwIP
// resolves it and the connection polls. The TCP/IP core lock guards it; the
// side that finishes last frees it.
struct HubName {
  enum { FAILED, PENDING, FOUND, ABANDONED } state;
  ip_addr_t address;
};
void hubNamed(const char*,const ip_addr_t* found,void* at) {
  auto* name=static_cast<HubName*>(at);
  if (name->state==HubName::ABANDONED) { delete name; return; }
  if (found) name->address=*found;
  name->state=found ? HubName::FOUND : HubName::FAILED;
}
// The pass's one connection, on the heap while it lives.
struct HubLink {
  esp_tls_t* tls;
  esp_tls_cfg_t config;
  HubName* name;
#if FREEINK_DEVICE_EEGO_A4
  HubSession session;
#else
  void* hook;
#endif
  int port;
  char address[IPADDR_STRLEN_MAX];
  char host[256];
};
// Inlined: the link check allows only the leaves to call the network stack.
[[gnu::always_inline]] inline int hubSocket(HubLink* link) {
  int fd=-1;
  return esp_tls_get_conn_sockfd(link->tls,&fd)==ESP_OK ? fd : -1;
}
// Why the connection did not open. Only a failed handshake can speak about the
// endpoint, and a lost connection or one refused before TLS (esp-tls ignores
// SO_ERROR, so TLS meets it first), or the reader out of memory, says nothing
// about it; any other code left it unverified.
[[gnu::always_inline]] inline int hubUnopened(HubLink* link) {
  esp_tls_error_handle_t errors=nullptr;
  int code=0;
  if (esp_tls_get_error_handle(link->tls,&errors)!=ESP_OK) return HUB_FAILED;
  if (esp_tls_get_and_clear_last_error(errors,&code,nullptr)!=ESP_ERR_MBEDTLS_SSL_HANDSHAKE_FAILED) return HUB_FAILED;
  const int error=code>0 ? -code : code;
  // mbedTLS adds a low-level code, below 0x80, to a module's own.
  switch (-(-error&~0x7f)) {
    case MBEDTLS_ERR_SSL_ALLOC_FAILED: case MBEDTLS_ERR_X509_ALLOC_FAILED: case MBEDTLS_ERR_PK_ALLOC_FAILED:
    case MBEDTLS_ERR_ECP_ALLOC_FAILED: case MBEDTLS_ERR_MD_ALLOC_FAILED: case MBEDTLS_ERR_CIPHER_ALLOC_FAILED:
    case MBEDTLS_ERR_DHM_ALLOC_FAILED: return HUB_FAILED;
  }
  switch (-(-error&0x7f)) {
    case MBEDTLS_ERR_MPI_ALLOC_FAILED: case MBEDTLS_ERR_ASN1_ALLOC_FAILED: return HUB_FAILED;
  }
  const bool lost=(error<=MBEDTLS_ERR_NET_SOCKET_FAILED && error>=MBEDTLS_ERR_NET_UNKNOWN_HOST) ||
    error==MBEDTLS_ERR_SSL_CONN_EOF || error==MBEDTLS_ERR_SSL_PEER_CLOSE_NOTIFY;
  return lost ? HUB_FAILED : HUB_UNVERIFIED;
}
int hubResult(ssize_t result) {
  return result>=0 ? static_cast<int>(result) : result==ESP_TLS_ERR_SSL_WANT_READ ? HUB_WANT_READ
    : result==ESP_TLS_ERR_SSL_WANT_WRITE ? HUB_WANT_WRITE : HUB_FAILED;
}
}
// Read dates only when the official leaf needs them. Keep the larger date
// buffer out of the SDK's certificate-chain callback frame.
extern "C" void nhub_leaf_dates(const mbedtls_x509_crt* certificate,int (*dates)[2][6]) {
  static_assert(sizeof(mbedtls_x509_time)==6*sizeof(int));
  std::memcpy((*dates)[0],&certificate->valid_from,sizeof(mbedtls_x509_time));
  std::memcpy((*dates)[1],&certificate->valid_to,sizeof(mbedtls_x509_time));
}
// Ends the connection and its verification session. On X3 this frees blocks
// in the frame, so its loan is still active here.
extern "C" void nhub_close(void* connection) {
  auto* link=static_cast<HubLink*>(connection);
  if (link->tls) esp_tls_conn_destroy(link->tls);
  if (link->name) {
    LOCK_TCPIP_CORE();
    const bool pending=link->name->state==HubName::PENDING;
    if (pending) link->name->state=HubName::ABANDONED;
    UNLOCK_TCPIP_CORE();
    if (!pending) delete link->name;
  }
#if !FREEINK_DEVICE_EEGO_A4
  auto* session=hubSession();
  if (session && session->hook==link->hook) *session=HubSession{};
#endif
  delete link;
}
// Starts the name lookup; sends nothing to the origin.
extern "C" void* nhub_open(const char* host,std::size_t length,std::uint16_t port,void* hook) {
  if (!hook || !length || length>=sizeof(HubLink::host)) return nullptr;
#if !FREEINK_DEVICE_EEGO_A4
  auto* slot=hubSlot();
  // A live session refuses a second one.
  if (!slot || slot->hook) return nullptr;
#endif
  auto* link=new(std::nothrow) HubLink{};
  if (!link) return nullptr;
  std::memcpy(link->host,host,length);
  link->port=port;
#if FREEINK_DEVICE_EEGO_A4
  link->session.hook=hook;
#else
  link->hook=hook;
  *slot=HubSession{nullptr,nullptr,hook};
#endif
  link->config.non_block=true;
  if (newt_hub_uses_ca(hook)) link->config.tls_version=ESP_TLS_VER_TLS_1_2;
  link->config.common_name=link->host;
  link->config.crt_bundle_attach=hubAttach;
  link->tls=esp_tls_init();
  link->name=new(std::nothrow) HubName{};
  if (!link->tls || !link->name) { nhub_close(link); return nullptr; }
  const char* dialed=link->host;
#ifdef NEWT_HUB_TEST_DIAL
  // Private bench images only: reach the one synthetic DNS origin at a LAN
  // address, keeping its name for SNI and the certificate's host check.
  if (port==8443 && std::strcmp(link->host,"hub.example.com")==0) dialed=NEWT_HUB_TEST_DIAL;
#endif
  LOCK_TCPIP_CORE();
  const err_t asked=dns_gethostbyname_addrtype(dialed,&link->name->address,hubNamed,link->name,LWIP_DNS_ADDRTYPE_DEFAULT);
  link->name->state=asked==ERR_OK ? HubName::FOUND : asked==ERR_INPROGRESS ? HubName::PENDING : HubName::FAILED;
  UNLOCK_TCPIP_CORE();
  return link;
}
// One step of the lookup, TCP and the handshake, within `left` ms: 0 when open.
extern "C" int nhub_connect(void* connection,int left) {
  auto* link=static_cast<HubLink*>(connection);
  if (!*link->address) {
    LOCK_TCPIP_CORE();
    const auto state=link->name->state;
    UNLOCK_TCPIP_CORE();
    if (state==HubName::PENDING) return HUB_WANT_READ;
    if (state!=HubName::FOUND || !ipaddr_ntoa_r(&link->name->address,link->address,sizeof(link->address))) return HUB_FAILED;
  }
  // The one TCP wait takes all the time left: a timeout clears esp-tls's
  // descriptor sets for good, so no later step could see the connection open.
  // Zero would wait without end.
  link->config.timeout_ms=left>0 ? left : 1;
#if FREEINK_DEVICE_EEGO_A4
  newt::a4::HubAttach::Lease attach(s_hub_attach, &link->session);
  if (!attach.bound()) return HUB_FAILED;
#endif
  const int opened=esp_tls_conn_new_async(link->address,std::strlen(link->address),link->port,&link->config,link->tls);
  if (opened<0) return hubUnopened(link);
  // esp-tls does not say when the handshake wants to write: nhub_wait's cap
  // bounds that rare wait to 100 ms, well within the pass.
  if (!opened) return HUB_WANT_READ;
  // A request's last segment must not wait for the one before it.
  const int now=1;
  lwip_setsockopt(hubSocket(link),IPPROTO_TCP,TCP_NODELAY,&now,sizeof(now));
  return 0;
}
extern "C" int nhub_write(void* connection,const std::uint8_t* bytes,std::size_t count) {
  return hubResult(esp_tls_conn_write(static_cast<HubLink*>(connection)->tls,bytes,count));
}
extern "C" int nhub_read(void* connection,std::uint8_t* bytes,std::size_t count) {
  return hubResult(esp_tls_conn_read(static_cast<HubLink*>(connection)->tls,bytes,count));
}
// Nothing decrypted, received or closed waits on the connection.
extern "C" bool nhub_quiet(void* connection) {
  auto* link=static_cast<HubLink*>(connection);
  std::uint8_t byte;
  return esp_tls_get_bytes_avail(link->tls)==0 &&
    lwip_recv(hubSocket(link),&byte,1,MSG_PEEK|MSG_DONTWAIT)<0 && errno==EWOULDBLOCK;
}
// At most `milliseconds`, or sooner: the caller's loop repeats its step. A
// lookup has no socket to wait on.
extern "C" void nhub_wait(void* connection,bool write,std::uint32_t milliseconds) {
  const int fd=hubSocket(static_cast<HubLink*>(connection));
  if (fd<0) { delay(milliseconds<10 ? milliseconds : 10); return; }
  fd_set set;
  FD_ZERO(&set);
  FD_SET(fd,&set);
  timeval limit{0,static_cast<suseconds_t>((milliseconds<100 ? milliseconds : 100)*1000)};
  lwip_select(fd+1,write ? nullptr : &set,write ? &set : nullptr,nullptr,&limit);
}
#endif
