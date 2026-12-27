// SPDX-License-Identifier: MIT
#include <a4_sweep_gate.h>
#include <Arduino.h>
#include <a4_hub_attach.h>
#include <arch/sys_arch.h>
#include <esp_crt_bundle.h>
#include <esp_http_client.h>
#include <esp_timer.h>
#include <mbedtls/platform.h>
#include <freertos/FreeRTOS.h>
#include <freertos/semphr.h>
#include <freertos/task.h>
#include <lwip/sockets.h>

#include <atomic>
#include <cassert>
#include <condition_variable>
#include <cstdio>
#include <cstring>
#include <initializer_list>
#include <mutex>
#include <pthread.h>
#include <thread>

extern "C" {
void* nh_http_init(const char*, std::uint32_t);
bool nh_http_open(void*);
std::int64_t nh_http_headers(void*);
void nh_http_close(void*);
void nh_http_cleanup(void*);
void* nh_timer_create(esp_timer_cb_t callback, void* deadline);
bool nh_timer_start(void* timer, std::uint64_t interval);
void nh_timer_stop(void* timer);
void nh_timer_delete(void* timer);
void newt_https_note_header(void*, const char*, const char*) {}
}

struct esp_timer {
    esp_timer_cb_t callback = nullptr;
    void* arg = nullptr;
    bool running = false;
    bool deleted = false;
};

struct FakeTask {
    std::mutex mutex;
    std::condition_variable cv;
    bool pending = false;
    bool hold_delivery = false;
    bool shutdown = false;
    std::uint32_t value = 0;
    std::thread thread;
};

namespace {

struct StdSweepLock {
    std::mutex mutex;
    void acquire() { mutex.lock(); }
    void release() { mutex.unlock(); }
};

struct RequestSocket {
    std::atomic<int> sweeps{0};
};

// Deterministic latch: releases an in-flight sweep ONLY when cancellation
// actually contends on the held lock. Zero sleep/scheduler timing dependence.
struct DrainControl {
    std::mutex cv_mutex;
    std::condition_variable cv;
    bool entered = false;
    bool allow_finish = false;
    std::atomic<bool> held{false};
    std::atomic<bool> finished{false};
    std::atomic<int> sweeps{0};

    void signal_entered() {
        {
            std::lock_guard<std::mutex> guard(cv_mutex);
            entered = true;
        }
        cv.notify_all();
    }

    void wait_entered() {
        std::unique_lock<std::mutex> guard(cv_mutex);
        cv.wait(guard, [&] { return entered; });
    }

    void release_sweep() {
        {
            std::lock_guard<std::mutex> guard(cv_mutex);
            allow_finish = true;
        }
        cv.notify_all();
    }

    void wait_allow_finish() {
        std::unique_lock<std::mutex> guard(cv_mutex);
        cv.wait(guard, [&] { return allow_finish; });
    }
};

DrainControl* g_unit_drain = nullptr;
DrainControl* g_prod_drain = nullptr;
thread_local bool g_in_timer_callback = false;

struct ObservedSweepLock {
    std::mutex mutex;
    void acquire() {
        if (g_unit_drain && g_unit_drain->held.load(std::memory_order_acquire)) {
            g_unit_drain->release_sweep();
        }
        mutex.lock();
        if (g_unit_drain) g_unit_drain->held.store(true, std::memory_order_release);
    }
    void release() {
        if (g_unit_drain) g_unit_drain->held.store(false, std::memory_order_release);
        mutex.unlock();
    }
};

std::mutex g_prod_mutex;
FakeTask g_worker;
bool g_worker_started = false;
bool g_fail_task_create = false;
bool g_fail_timer_create = false;
bool g_fail_timer_start = false;
int g_timer_stops = 0;
int g_timer_deletes = 0;
esp_timer g_timers[8];
size_t g_timer_next = 0;

void fire_timer_callback(esp_timer* timer) {
    assert(timer && timer->callback);
    g_in_timer_callback = true;
    timer->callback(timer->arg);
    g_in_timer_callback = false;
}

void shutdown_worker() {
    if (!g_worker_started) return;
    {
        std::lock_guard<std::mutex> guard(g_worker.mutex);
        g_worker.hold_delivery = false;
        g_worker.shutdown = true;
    }
    g_worker.cv.notify_all();
    g_worker.thread.join();
    g_worker_started = false;
}

// 1. Unit latch test on SweepGate::cancel_and_drain.
void test_in_flight_drain() {
    DrainControl drain;
    g_unit_drain = &drain;

    newt::a4::SweepGate<ObservedSweepLock> gate;
    const auto gen = gate.arm(
        [](void* ctx) {
            auto* d = static_cast<DrainControl*>(ctx);
            d->signal_entered();
            d->wait_allow_finish();
            d->sweeps.fetch_add(1, std::memory_order_relaxed);
            d->finished.store(true, std::memory_order_release);
        },
        &drain);
    assert(gen != 0);

    std::thread timer_task([&] { gate.dispatch(gen); });
    drain.wait_entered();
    gate.cancel_and_drain();
    const bool done_on_return = drain.finished.load(std::memory_order_acquire);
    if (!done_on_return) {
        drain.release_sweep();
        timer_task.join();
        g_unit_drain = nullptr;
        assert(done_on_return && "cancel_and_drain returned while sweep was in flight");
    }
    assert(drain.sweeps.load(std::memory_order_relaxed) == 1);
    timer_task.join();
    g_unit_drain = nullptr;
}

// 2. Unit stale-generation test on SweepGate::dispatch.
void test_stale_generation_after_rearm() {
    newt::a4::SweepGate<StdSweepLock> gate;
    RequestSocket first{};
    RequestSocket second{};
    const auto sweep = [](void* ctx) {
        static_cast<RequestSocket*>(ctx)->sweeps.fetch_add(1, std::memory_order_relaxed);
    };

    const auto gen1 = gate.arm(sweep, &first);
    gate.cancel_and_drain();
    const auto gen2 = gate.arm(sweep, &second);
    assert(gen1 != 0 && gen2 != 0 && gen1 != gen2);

    gate.dispatch(gen1);
    assert(first.sweeps.load() == 0 && "cancelled generation swept first socket");
    assert(second.sweeps.load() == 0 && "stale generation swept the next request's socket");

    gate.dispatch(gen2);
    assert(second.sweeps.load() == 1 && "active generation did not sweep");

    gate.dispatch(0);
    assert(second.sweeps.load() == 1 && "zero token swept active socket");
    gate.cancel_and_drain();
}

// 3. Concurrent cancel/re-arm stress on SweepGate.
void test_concurrent_rearm_stress() {
    struct Shared {
        std::atomic<bool> in_sweep{false};
        std::atomic<std::uint32_t> active_request{0};
        std::atomic<int> stale_hits{0};
    } shared;
    struct RequestContext {
        Shared* shared;
        std::uint32_t request_id;
    };

    newt::a4::SweepGate<StdSweepLock> gate;
    for (std::uint32_t round = 1; round <= 400; ++round) {
        RequestContext ctx{&shared, round};
        shared.active_request.store(round, std::memory_order_release);
        const auto gen = gate.arm(
            [](void* raw) {
                auto* c = static_cast<RequestContext*>(raw);
                c->shared->in_sweep.store(true, std::memory_order_release);
                if (c->shared->active_request.load(std::memory_order_acquire) != c->request_id) {
                    c->shared->stale_hits.fetch_add(1, std::memory_order_relaxed);
                }
                c->shared->in_sweep.store(false, std::memory_order_release);
            },
            &ctx);
        std::thread timer_task([&] { gate.dispatch(gen); });
        gate.cancel_and_drain();
        assert(!shared.in_sweep.load(std::memory_order_acquire) &&
               "cancel_and_drain returned while sweep was in flight");
        shared.active_request.store(round + 1000000u, std::memory_order_release);
        timer_task.join();
    }
    assert(shared.stale_hits.load(std::memory_order_relaxed) == 0 &&
           "stale generation swept the next request's socket");
}

// 4. Production update_https.cpp timer wiring: failure paths, non-blocking
//    esp_timer trampoline -> sweepWorkerTask, stale notification across re-arm,
//    and deterministic in-flight drain in BOTH nh_timer_stop and nh_timer_delete.
void test_production_timer_wiring() {
    const auto noop = [](void*) {};

    // 4a. Failed worker task spawn refuses timer creation cleanly.
    g_fail_task_create = true;
    assert(nh_timer_create(noop, nullptr) == nullptr);
    g_fail_task_create = false;

    // 4b. Failed esp_timer_create returns nullptr and leaves gate cancelled.
    g_fail_timer_create = true;
    assert(nh_timer_create(noop, nullptr) == nullptr);
    g_fail_timer_create = false;
    assert(g_worker_started && "worker task not created");

    // 4c. Failed esp_timer_start_periodic reports false and cleans up via stop/delete.
    g_fail_timer_start = true;
    void* failed_start = nh_timer_create(noop, nullptr);
    assert(failed_start != nullptr);
    assert(!nh_timer_start(failed_start, 250000));
    g_fail_timer_start = false;
    nh_timer_stop(failed_start);
    nh_timer_delete(failed_start);

    // 4d. Production nh_timer_stop drains an in-flight worker sweep deterministically.
    {
        DrainControl drain;
        g_prod_drain = &drain;
        void* raw = nh_timer_create(
            [](void* ctx) {
                auto* d = static_cast<DrainControl*>(ctx);
                d->signal_entered();
                d->wait_allow_finish();
                d->sweeps.fetch_add(1, std::memory_order_relaxed);
                d->finished.store(true, std::memory_order_release);
            },
            &drain);
        assert(raw && nh_timer_start(raw, 250000));
        fire_timer_callback(static_cast<esp_timer*>(raw));
        drain.wait_entered();
        nh_timer_stop(raw);
        const bool done = drain.finished.load(std::memory_order_acquire);
        if (!done) {
            drain.release_sweep();
            shutdown_worker();
            g_prod_drain = nullptr;
            assert(done && "nh_timer_stop returned while sweep was in flight");
        }
        assert(drain.sweeps.load(std::memory_order_relaxed) == 1);
        nh_timer_delete(raw);
        g_prod_drain = nullptr;
    }

    // 4e. Direct nh_timer_delete (without prior nh_timer_stop) stops timer and drains sweep.
    {
        DrainControl drain;
        g_prod_drain = &drain;
        void* raw = nh_timer_create(
            [](void* ctx) {
                auto* d = static_cast<DrainControl*>(ctx);
                d->signal_entered();
                d->wait_allow_finish();
                d->sweeps.fetch_add(1, std::memory_order_relaxed);
                d->finished.store(true, std::memory_order_release);
            },
            &drain);
        assert(raw && nh_timer_start(raw, 250000));
        fire_timer_callback(static_cast<esp_timer*>(raw));
        drain.wait_entered();
        nh_timer_delete(raw);
        const bool done = drain.finished.load(std::memory_order_acquire);
        if (!done) {
            drain.release_sweep();
            shutdown_worker();
            g_prod_drain = nullptr;
            assert(done && "nh_timer_delete returned while sweep was in flight");
        }
        assert(drain.sweeps.load(std::memory_order_relaxed) == 1);
        g_prod_drain = nullptr;
    }

    // 4f. Stale notification queued before nh_timer_stop never sweeps next request.
    {
        RequestSocket first{};
        RequestSocket second{};
        std::mutex done_mutex;
        std::condition_variable done_cv;
        bool second_fired = false;

        struct SecondCtx {
            RequestSocket* sock;
            std::mutex* m;
            std::condition_variable* cv;
            bool* flag;
        } second_ctx{&second, &done_mutex, &done_cv, &second_fired};

        void* t1 = nh_timer_create(
            [](void* ctx) { static_cast<RequestSocket*>(ctx)->sweeps.fetch_add(1); }, &first);
        assert(t1 && nh_timer_start(t1, 250000));
        {
            std::lock_guard<std::mutex> guard(g_worker.mutex);
            g_worker.hold_delivery = true;
        }
        // esp_timer queues notification for t1 just before stop + re-arm.
        fire_timer_callback(static_cast<esp_timer*>(t1));
        nh_timer_stop(t1);
        nh_timer_delete(t1);

        void* t2 = nh_timer_create(
            [](void* ctx) {
                auto* s = static_cast<SecondCtx*>(ctx);
                s->sock->sweeps.fetch_add(1);
                {
                    std::lock_guard<std::mutex> guard(*s->m);
                    *s->flag = true;
                }
                s->cv->notify_all();
            },
            &second_ctx);
        assert(t2 && nh_timer_start(t2, 250000));
        // Let worker consume the stale t1 notification before firing t2.
        {
            std::lock_guard<std::mutex> guard(g_worker.mutex);
            g_worker.hold_delivery = false;
        }
        g_worker.cv.notify_all();
        // Wait until worker drains the pending t1 notification.
        {
            std::unique_lock<std::mutex> guard(g_worker.mutex);
            g_worker.cv.wait(guard, [] { return !g_worker.pending; });
        }
        // Synchronize with worker completing dispatch(stale_gen1) by taking the gate mutex via fire t2.
        assert(first.sweeps.load() == 0 && "stale production notification swept first socket");
        assert(second.sweeps.load() == 0 && "stale production notification swept next request");

        fire_timer_callback(static_cast<esp_timer*>(t2));
        {
            std::unique_lock<std::mutex> guard(done_mutex);
            done_cv.wait(guard, [&] { return second_fired; });
        }
        assert(first.sweeps.load() == 0);
        assert(second.sweeps.load() == 1 && "active production timer did not sweep");
        nh_timer_stop(t2);
        nh_timer_delete(t2);
    }

    assert(g_timer_stops >= 4 && g_timer_deletes >= 4);
}

}  // namespace

// Minimal SDK fakes for compiling production rust/firmware/native/update_https.cpp.
struct esp_http_client {
    esp_err_t (*attach)(void*);
    esp_err_t error;
    bool closed;
};
static esp_http_client client;
static mbedtls_x509_crt root;
static bool allocated, initialized, parsed, fail_alloc, fail_parse;

void* mbedtls_calloc(std::size_t count, std::size_t size) {
    assert(!allocated && count == 1 && size == sizeof(root));
    if (fail_alloc) return nullptr;
    allocated = true;
    return &root;
}
void mbedtls_x509_crt_init(mbedtls_x509_crt* cert) {
    assert(allocated && cert == &root);
    initialized = true;
}
void mbedtls_x509_crt_free(mbedtls_x509_crt* cert) {
    assert(initialized && cert == &root);
    initialized = parsed = false;
}
void mbedtls_free(void* cert) {
    assert(allocated && !initialized && cert == &root);
    allocated = false;
}
int mbedtls_x509_crt_parse_der_nocopy(mbedtls_x509_crt* cert, const unsigned char* der, std::size_t size) {
    assert(initialized && cert == &root && size > 0 && der[0] == 0x30);
    if (fail_parse) return -1;
    parsed = true;
    return 0;
}
esp_err_t esp_crt_bundle_attach(void* context) {
    auto* config = static_cast<mbedtls_ssl_config*>(context);
    config->bundle = true;
    config->root = nullptr;  // IDF installs a dummy trust chain.
    return ESP_OK;
}
void mbedtls_ssl_conf_ca_chain(mbedtls_ssl_config* config, mbedtls_x509_crt* cert, void*) {
    config->root = cert;
}
esp_http_client_handle_t esp_http_client_init(const esp_http_client_config_t* config) {
    client = {config->crt_bundle_attach, ESP_OK, false};
    return &client;
}
esp_err_t esp_http_client_open(esp_http_client_handle_t http, int) {
    mbedtls_ssl_config config;
    assert(http->attach(&config) == ESP_OK && config.bundle);
    assert(parsed && config.root == &root && "trusted R4 parent missing");
    return http->error;
}
esp_err_t esp_http_client_get_and_clear_last_tls_error(esp_http_client_handle_t http, int* code, int* flags) {
    assert(!http->closed);
    *code = -9984;
    *flags = 8;
    return 42;
}
esp_err_t esp_http_client_set_user_data(esp_http_client_handle_t, void*) { return ESP_OK; }
std::int64_t esp_http_client_fetch_headers(esp_http_client_handle_t http) { return http->error; }
int esp_http_client_get_status_code(esp_http_client_handle_t) { return 200; }
int esp_http_client_read(esp_http_client_handle_t, char*, int) { return 0; }
bool esp_http_client_is_complete_data_received(esp_http_client_handle_t) { return true; }
esp_err_t esp_http_client_close(esp_http_client_handle_t http) { http->closed = true; return ESP_OK; }
esp_err_t esp_http_client_cleanup(esp_http_client_handle_t http) {
    assert(http->closed && (fail_alloc || allocated));
    return ESP_OK;
}

static void test_https_client() {
    enum Failure { None, Allocation, Parse, Open, Headers };
    for (auto failure : {None, Allocation, Parse, Open, Headers}) {
        Serial.line[0] = 0;
        auto* http = nh_http_init("https://example.com/private", 10000);
        fail_alloc = failure == Allocation;
        fail_parse = failure == Parse;
        client.error = failure == Open ? 17 : ESP_OK;
        assert(nh_http_open(http) == (failure == None || failure == Headers));
        if (failure == Headers) {
            client.error = -1;
            assert(nh_http_headers(http) == -1);
            assert(std::strstr(Serial.line, "headers err=-1"));
        }
        if (failure == Open) {
            assert(std::strstr(Serial.line, "open err=17 tls=42 code=-9984 flags=8") && "TLS error codes missing");
        }
        assert(!std::strstr(Serial.line, "private"));
        nh_http_close(http);
        nh_http_cleanup(http);
        assert(!allocated);
    }
}
int lwip_shutdown(int, int) { return 0; }
void sys_thread_sem_deinit(void) {}

esp_err_t esp_timer_create(const esp_timer_create_args_t* args, esp_timer_handle_t* out) {
    if (g_fail_timer_create) return ESP_FAIL;
    assert(g_timer_next < sizeof(g_timers) / sizeof(g_timers[0]));
    auto& slot = g_timers[g_timer_next++];
    slot = esp_timer{args->callback, args->arg, false, false};
    *out = &slot;
    return ESP_OK;
}
esp_err_t esp_timer_start_periodic(esp_timer_handle_t timer, std::uint64_t) {
    if (g_fail_timer_start) return ESP_FAIL;
    timer->running = true;
    return ESP_OK;
}
esp_err_t esp_timer_stop(esp_timer_handle_t timer) {
    ++g_timer_stops;
    timer->running = false;
    return ESP_OK;
}
esp_err_t esp_timer_delete(esp_timer_handle_t timer) {
    ++g_timer_deletes;
    timer->deleted = true;
    return ESP_OK;
}

SemaphoreHandle_t xSemaphoreCreateMutexStatic(StaticSemaphore_t* storage) {
    storage->impl = &g_prod_mutex;
    return storage;
}
BaseType_t xSemaphoreTake(SemaphoreHandle_t handle, TickType_t) {
    assert(!g_in_timer_callback && "esp_timer callback blocked on mutex");
    if (g_prod_drain && g_prod_drain->held.load(std::memory_order_acquire)) {
        g_prod_drain->release_sweep();
    }
    static_cast<std::mutex*>(handle->impl)->lock();
    if (g_prod_drain) g_prod_drain->held.store(true, std::memory_order_release);
    return pdTRUE;
}
BaseType_t xSemaphoreGive(SemaphoreHandle_t handle) {
    if (g_prod_drain) g_prod_drain->held.store(false, std::memory_order_release);
    static_cast<std::mutex*>(handle->impl)->unlock();
    return pdTRUE;
}

BaseType_t xTaskCreatePinnedToCore(TaskFunction_t fn, const char* name, std::uint32_t stack,
                                   void* param, UBaseType_t, TaskHandle_t* out, BaseType_t core) {
    assert(name && stack >= 2048 && core == 0);
    if (g_fail_task_create) return pdFAIL;
    assert(!g_worker_started);
    g_worker_started = true;
    *out = &g_worker;
    g_worker.thread = std::thread([fn, param] { fn(param); });
    return pdPASS;
}
BaseType_t xTaskNotify(TaskHandle_t task, std::uint32_t value, eNotifyAction action) {
    assert(task == &g_worker && action == eSetValueWithOverwrite);
    {
        std::lock_guard<std::mutex> guard(task->mutex);
        task->value = value;
        task->pending = true;
    }
    task->cv.notify_all();
    return pdPASS;
}
BaseType_t xTaskNotifyWait(std::uint32_t, std::uint32_t, std::uint32_t* value, TickType_t) {
    std::unique_lock<std::mutex> guard(g_worker.mutex);
    g_worker.cv.wait(guard, [] { return g_worker.shutdown || (g_worker.pending && !g_worker.hold_delivery); });
    if (g_worker.shutdown) {
        guard.unlock();
        pthread_exit(nullptr);
    }
    *value = g_worker.value;
    g_worker.pending = false;
    g_worker.cv.notify_all();
    return pdTRUE;
}

TaskHandle_t xTaskGetCurrentTaskHandle() {
    static thread_local FakeTask self;
    return &self;
}

void test_hub_attach_owner() {
    newt::a4::HubAttach slot;
    int first, second;
    {
        newt::a4::HubAttach::Lease active(slot, &first);
        assert(active.bound() && slot.current() == &first);
        std::thread rival([&] {
            assert(slot.current() == nullptr && "foreign task saw Hub attach context");
            newt::a4::HubAttach::Lease collision(slot, &second);
            assert(!collision.bound() && "foreign task replaced the live Hub attach context");
        });
        rival.join();
        assert(slot.current() == &first);
    }
    assert(slot.current() == nullptr && "released Hub attach context remained visible");
    newt::a4::HubAttach::Lease next(slot, &second);
    assert(next.bound() && slot.current() == &second);
}

int main() {
    test_https_client();
    test_hub_attach_owner();
    test_in_flight_drain();
    test_stale_generation_after_rearm();
    test_concurrent_rearm_stress();
    test_production_timer_wiring();
    shutdown_worker();
    std::puts("PASS A4 Hub attach ownership and HTTPS sweep timer wiring");
    return 0;
}
