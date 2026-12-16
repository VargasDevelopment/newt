// SPDX-License-Identifier: MIT
#pragma once
#define RTC_NOINIT_ATTR __attribute__((section("newt_test_rtc"), used, no_sanitize("address")))
