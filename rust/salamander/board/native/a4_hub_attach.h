// SPDX-License-Identifier: MIT
#pragma once

#include <freertos/FreeRTOS.h>
#include <freertos/task.h>

namespace newt::a4 {
// esp-tls's bundle attach callback receives the SSL config alone. Lend it one
// connection context for the synchronous connect step and only on that task.
class HubAttach {
 public:
  class Lease {
   public:
    Lease(HubAttach& slot, void* session) : slot_(slot) {
      const auto task = xTaskGetCurrentTaskHandle();
      portENTER_CRITICAL(&slot_.lock_);
      if (!slot_.session_) {
        slot_.owner_ = task;
        slot_.session_ = session;
        active_ = true;
      }
      portEXIT_CRITICAL(&slot_.lock_);
    }

    ~Lease() {
      if (!active_) return;
      portENTER_CRITICAL(&slot_.lock_);
      slot_.session_ = nullptr;
      slot_.owner_ = nullptr;
      portEXIT_CRITICAL(&slot_.lock_);
    }

    Lease(const Lease&) = delete;
    Lease& operator=(const Lease&) = delete;
    bool bound() const { return active_; }

   private:
    HubAttach& slot_;
    bool active_ = false;
  };

  void* current() {
    const auto task = xTaskGetCurrentTaskHandle();
    portENTER_CRITICAL(&lock_);
    auto* session = owner_ == task ? session_ : nullptr;
    portEXIT_CRITICAL(&lock_);
    return session;
  }

 private:
  portMUX_TYPE lock_ = portMUX_INITIALIZER_UNLOCKED;
  TaskHandle_t owner_ = nullptr;
  void* session_ = nullptr;
};
}  // namespace newt::a4
