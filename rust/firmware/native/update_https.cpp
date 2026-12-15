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
static bool openWith(esp_http_client_handle_t http, int length) {
  // Route the parsed root through the same allocator as TLS (X3's frame).
  s_root = static_cast<mbedtls_x509_crt*>(mbedtls_calloc(1, sizeof(*s_root)));
  if (!s_root) return checkResult("root", ESP_ERR_NO_MEM);
  mbedtls_x509_crt_init(s_root);
  return checkResult("root", mbedtls_x509_crt_parse_der_nocopy(s_root, newt_r4_start, newt_r4_end - newt_r4_start))
      && checkResult("open", esp_http_client_open(http, length), http);
}
extern "C" bool nh_http_open(void* client) {
  return openWith(static_cast<esp_http_client_handle_t>(client), 0);
}
// One JSON body, written whole before the caller fetches headers.
extern "C" bool nh_http_post(void* client,const std::uint8_t* body,int length) {
  auto* http = static_cast<esp_http_client_handle_t>(client);
  return checkResult("post", esp_http_client_set_method(http, HTTP_METHOD_POST), http)
      && checkResult("type", esp_http_client_set_header(http, "Content-Type", "application/json"), http)
      && openWith(http, length)
      && esp_http_client_write(http, reinterpret_cast<const char*>(body), length) == length;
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

#if !FREEINK_DEVICE_EEGO_A4
struct alignas(16) TlsFrameLoan {
  multi_heap_handle_t heap;
  TaskHandle_t owner;
  portMUX_TYPE lock;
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
