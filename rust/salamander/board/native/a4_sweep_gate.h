// SPDX-License-Identifier: MIT
#pragma once
#include <cstdint>

namespace newt::a4 {

// Serializes the dual-core HTTPS deadline sweep worker against cancellation so
// a stopped or deleted timer cannot shut down a later request's socket or race
// Wi-Fi/lwIP teardown, while the shared esp_timer callback stays non-blocking.
// Kept in static storage (never freed) so a stale generation notification
// safely observes a mismatched generation token and returns untouched.
template <typename Lock>
class SweepGate {
 public:
  using Callback = void (*)(void*);

  std::uint32_t arm(Callback callback, void* deadline) {
    lock_.acquire();
    std::uint32_t generation = ++next_generation_;
    if (generation == 0) generation = ++next_generation_;
    callback_ = callback;
    deadline_ = deadline;
    active_generation_ = generation;
    lock_.release();
    return generation;
  }

  // Cancel the active deadline and block until any in-flight sweep completes.
  void cancel_and_drain() {
    lock_.acquire();
    active_generation_ = 0;
    callback_ = nullptr;
    deadline_ = nullptr;
    lock_.release();
  }

  // Run on the Update-owned sweep worker task (Core 0 on ESP32-S3). Holds the
  // lock across the sweep so cancel_and_drain waits for any in-flight lwip_shutdown.
  void dispatch(std::uint32_t generation) {
    if (generation == 0) return;
    lock_.acquire();
    if (active_generation_ == generation && callback_) {
      callback_(deadline_);
    }
    lock_.release();
  }

 private:
  Lock lock_{};
  Callback callback_ = nullptr;
  void* deadline_ = nullptr;
  std::uint32_t active_generation_ = 0;
  std::uint32_t next_generation_ = 0;
};

}  // namespace newt::a4
