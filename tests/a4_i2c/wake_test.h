// SPDX-License-Identifier: MIT
#pragma once
#include <cstdint>

enum class PanelCase { NoTask, Sample, NoFrame, NoCard, Update, Loan, Idle, Sleep, Gray, Paint };
enum class ClockCase { Reuse, Minute, Invalid, Expired, Write, Refused, Sleep, Raw, Update };

void display_scenario(PanelCase scenario);
void clock_scenario(ClockCase scenario, uint8_t* registers);
void join_display_worker();
void reading_wake(bool gray);
void restart_wake(bool paint);
