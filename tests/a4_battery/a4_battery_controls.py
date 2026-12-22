"""Negative controls for a4_battery_test.py: (name, unique source anchor,
mutation, text the failing check reports when it catches the mutation)."""

CORE_CONTROLS = (
    (
        "zero-soc-rejected",
        "|| soc_q8 > GAUGE_MAX_SOC_Q8 {",
        "|| soc_q8 > GAUGE_MAX_SOC_Q8 || soc_q8 == 0 {",
        "zero state of charge rejected",
    ),
    (
        "charging-deadband-bypassed",
        "            prev.percentage.max(lower).min(upper)",
        "            if charging { raw } else { prev.percentage.max(lower).min(upper) }",
        "charging=true",
    ),
    (
        "vcell-rounding-ceiling",
        "    let millivolts = (vcell * 305 + 500) / 1000;",
        "    let millivolts = (vcell * 305).div_ceil(1000);",
        "gauge decode differs from stock",
    ),
    (
        "hysteresis-removed",
        "pub const HYSTERESIS_MV: u16 = 25;",
        "pub const HYSTERESIS_MV: u16 = 0;",
        "hysteresis failed to hold 100% inside deadband",
    ),
    (
        "median-removed",
        "    samples[SAMPLE_COUNT / 2]",
        "    samples[0]",
        "median failed to reject",
    ),
    (
        "rtc-restore-removed",
        "        decode_rtc(rtc_words)",
        "        None::<SettledEstimate>",
        "retained RTC anchor did not prevent 100% -> 90% bounce",
    ),
    (
        "rtc-checksum-removed",
        "    if words[3] != rtc_checksum([words[0], words[1], words[2]]) {\n        return None;\n    }",
        "    let _ = rtc_checksum([words[0], words[1], words[2]]);",
        "corrupt RTC accepted after bit flip",
    ),
    (
        "reserved-bits-guard-removed",
        "    if (words[2] >> (RTC_GAUGE_BIT + 1)) != 0 {\n        return None;\n    }",
        "",
        "forged reserved bits accepted",
    ),
    (
        "gauge-failure-reanchor-removed",
        "        Measurement::Unknown => previous.is_some_and(|prev| prev.source == Source::Gauge),",
        "        Measurement::Unknown => false,",
        "failed gauge read did not leave the level awaiting re-anchor",
    ),
    (
        "adc-failure-reanchors",
        "        Measurement::Unknown => previous.is_some_and(|prev| prev.source == Source::Gauge),",
        "        Measurement::Unknown => previous.is_some(),",
        "transient warm 0 mV read clobbered valid RTC",
    ),
    (
        "stat-glitch-qualification-removed",
        "    } else if let Some(prev) = previous {\n        prev.charging\n    } else {",
        "    } else {\n        let _ = previous;",
        "mixed STAT burst",
    ),
    (
        "zero-mv-stat-transition-lost",
        "    if let Some(prev) = previous\n"
        "        && (charging != prev.charging || unconfirmed)\n"
        "        && let Some(encoded) = encode_rtc(SettledEstimate {\n"
        "            charging,\n"
        "            reanchor: true,\n"
        "            ..prev\n"
        "        })\n"
        "    {\n"
        "        *rtc_words = encoded;\n"
        "    }",
        "    let _ = unconfirmed;",
        "failed ADC burst undid qualified unplug",
    ),
    (
        "rtc-version-unchecked",
        "    if words[0] != RTC_MAGIC || words[1] != RTC_VERSION {",
        "    if words[0] != RTC_MAGIC || words[1] == 0 {",
        "forged version 1 accepted",
    ),
    (
        "rtc-source-bit-dropped",
        "        | (u32::from(u8::from(estimate.source == Source::Gauge)) << RTC_GAUGE_BIT);",
        "        | (u32::from(u8::from(estimate.source == Source::Gauge)) << RTC_GAUGE_BIT) * 0;",
        "gauge source bit missing",
    ),
    (
        "gauge-deadband-removed",
        "pub const GAUGE_DEADBAND_Q8: u16 = 64;",
        "pub const GAUGE_DEADBAND_Q8: u16 = 0;",
        "gauge deadband failed to hold 88% inside deadband",
    ),
    (
        "gauge-prompt-drop-removed",
        "pub const GAUGE_PROMPT_DROP_PERCENT: u16 = 20;",
        "pub const GAUGE_PROMPT_DROP_PERCENT: u16 = 0;",
        "low-battery drop delayed",
    ),
    (
        "gauge-rounding-truncated",
        "    let rounded = (u32::from(soc_q8) + 0x80) / 256 + 1;",
        "    let rounded = u32::from(soc_q8) / 256 + 1;",
        "gauge rounding differs from stock",
    ),
    (
        "gauge-percent-cap-removed",
        "    rounded.min(100) as u16",
        "    rounded.min(u32::from(u16::MAX)) as u16",
        "gauge rounding differs from stock",
    ),
    (
        "gauge-sleep-check-removed",
        "    if mode & GAUGE_MODE_SLEEP == GAUGE_MODE_SLEEP {\n        return None;\n    }",
        "    if mode & GAUGE_MODE_SLEEP == GAUGE_MODE_SLEEP && registers[0] == 0xff {\n        return None;\n    }",
        "gauge decode differs from stock",
    ),
    (
        "gauge-voltage-floor-removed",
        "const GAUGE_MIN_MV: u32 = 2500;",
        "const GAUGE_MIN_MV: u32 = 1;",
        "gauge decode differs from stock",
    ),
    (
        "gauge-voltage-ceiling-removed",
        "const GAUGE_MAX_MV: u32 = 4500;",
        "const GAUGE_MAX_MV: u32 = 4999;",
        "gauge decode differs from stock",
    ),
    (
        "gauge-soc-ceiling-removed",
        "const GAUGE_MAX_SOC_Q8: u16 = 0x6400;",
        "const GAUGE_MAX_SOC_Q8: u16 = 0xfffe;",
        "gauge decode differs from stock",
    ),
    (
        "gauge-failure-not-unknown",
        "        GaugeRead::Failed => (Some(Source::Gauge), Measurement::Unknown),",
        "        GaugeRead::Failed => (Some(Source::Gauge), Measurement::Held),",
        "failed gauge read published a level",
    ),
    (
        "gauge-record-zero-percent-allowed",
        "(GAUGE_MIN_MV..=GAUGE_MAX_MV).contains(&u32::from(millivolts)) && (1..=100).contains(&percentage)",
        "(GAUGE_MIN_MV..=GAUGE_MAX_MV).contains(&u32::from(millivolts)) && percentage <= 100",
        "gauge 0% encoded",
    ),
    (
        "gauge-record-mv-bounds-removed",
        "(GAUGE_MIN_MV..=GAUGE_MAX_MV).contains(&u32::from(millivolts)) && (1..=100).contains(&percentage)",
        "millivolts != 0 && (1..=100).contains(&percentage)",
        "forged gauge record at",
    ),
    (
        "unidentified-ignores-adc-slot",
        "        GaugeRead::Unidentified => (None, Measurement::Unknown),",
        "        GaugeRead::Unidentified => (Some(Source::Gauge), Measurement::Unknown),",
        "probe fault lost a qualified unplug on an ADC slot",
    ),
    (
        "deferred-level-dropped",
        "            Some(prev) if !prev.reanchor && prev.charging == charging => return known(prev),\n",
        "",
        "deferred read lost the settled level",
    ),
    (
        "deferred-across-unplug",
        " if !prev.reanchor && prev.charging == charging => return known(prev),",
        " if !prev.reanchor => return known(prev),",
        "deferred read kept a level across unplug",
    ),
    (
        "deferred-across-reanchor",
        " if !prev.reanchor && prev.charging == charging => return known(prev),",
        " if prev.charging == charging => return known(prev),",
        "deferred read republished a level after a failed read",
    ),
    (
        "source-filter-removed",
        "    .filter(|prev| source.is_none_or(|source| prev.source == source));",
        "    .filter(|_| { let _ = source; true });",
        "gauge read took over an ADC slot without a sample",
    ),
    (
        "step-source-guard-removed",
        "                && prev.source == sample.source()\n",
        "",
        "step crossed sources",
    ),
)

CPP_CONTROLS = (
    (
        "cold-boot-discard-removed",
        "    const bool discard_retained = !a4BatteryBootChecked && !a4_reset_preserves_battery();",
        "    const bool discard_retained = false; (void)a4_reset_preserves_battery;",
        "cold power-on kept stale RTC estimate",
    ),
    (
        "boot-checked-latch-removed",
        "    a4BatteryBootChecked = true;",
        "    // latch removed",
        "same-boot read lost hysteresis on cold boot",
    ),
    (
        "adc-fallback-on-gauge-fault",
        "    if (salamander::a4::gauge_presence() == salamander::a4::GaugePresence::Absent) {",
        "    if (salamander::a4::gauge_presence() != salamander::a4::GaugePresence::Present) {",
        "GPIO10 read on a gauged or unidentified unit",
    ),
)

GAUGE_CONTROLS = (
    (
        "probe-fault-taken-as-absent",
        "             : probe == ESP_ERR_NOT_FOUND ? GaugePresence::Absent",
        "             : probe != ESP_OK ? GaugePresence::Absent",
        "probe fault taken as an answer",
    ),
    (
        "sleep-wake-removed",
        "    if (read(ModeRegister, &mode, 1) && (mode & ModeSleep) == ModeSleep) write(ModeRegister, 0x00);",
        "    if (read(ModeRegister, &mode, 1) && (mode & ModeSleep) == ModeSleep && probe != ESP_OK) write(ModeRegister, 0x00);",
        "sleeping gauge was not woken",
    ),
    (
        "sleep-mask-narrowed",
        "constexpr uint8_t ModeSleep = 0xc0;",
        "constexpr uint8_t ModeSleep = 0x80;",
        "awake gauge was woken",
    ),
    (
        "setup-stops-after-wake",
        "(mode & ModeSleep) == ModeSleep) write(ModeRegister, 0x00);",
        "(mode & ModeSleep) == ModeSleep) {\n        write(ModeRegister, 0x00);\n        return;\n    }",
        "sleeping gauge was not woken",
    ),
    (
        "profile-read-gate-removed",
        "    if (!read_profile(resident)) return;",
        "    (void)read_profile(resident);",
        "uploaded after a failed profile read",
    ),
    (
        "profile-compare-removed",
        "    if (std::memcmp(resident, Profile, sizeof(Profile)) != 0) upload_profile();",
        "    upload_profile();",
        "matching profile re-uploaded",
    ),
    (
        "por-release-changed",
        "    if (!write(ModeRegister, mode & 0xf0)) return;",
        "    if (!write(ModeRegister, mode)) return;",
        "profile upload differs from stock",
    ),
    (
        "por-wait-removed",
        "    delay(20);",
        "    delay(0);",
        "profile upload differs from stock",
    ),
    (
        "profile-compare-shortened",
        "    if (std::memcmp(resident, Profile, sizeof(Profile)) != 0) upload_profile();",
        "    if (std::memcmp(resident, Profile, sizeof(Profile) - 1) != 0) upload_profile();",
        "last profile byte difference not uploaded",
    ),
    (
        "por-wait-after-release",
        "    delay(20);  // Stock waits two RTOS ticks; FreeInk uses the longer 100 Hz reading.\n"
        "    if (!write(ModeRegister, mode & 0xf0)) return;\n",
        "    if (!write(ModeRegister, mode & 0xf0)) return;\n    delay(20);\n",
        "profile upload differs from stock",
    ),
    (
        "readback-config-skipped",
        "    if (read_profile(stored)) read(ConfigRegister, &config, 1);",
        "    if (read_profile(stored)) read(ModeRegister, &config, 1);",
        "profile upload differs from stock",
    ),
    (
        "upload-continues-after-failure",
        "        if (!write(uint8_t(ProfileRegister + i), Profile[i])) return;",
        "        (void)write(uint8_t(ProfileRegister + i), Profile[i]);",
        "upload continued after a failed write",
    ),
    (
        "upload-config-read-failure-ignored",
        "    if (!read(ConfigRegister, &config, 1) || !read(ModeRegister, &mode, 1)) return;",
        "    (void)read(ConfigRegister, &config, 1);\n    if (!read(ModeRegister, &mode, 1)) return;",
        "upload continued after a failed read",
    ),
    (
        "config-write-failure-ignored",
        "    if (!write(ConfigRegister, config | ConfigUpdateFlag) || !write(ModeRegister, mode | ModePowerOnReset)) return;",
        "    (void)write(ConfigRegister, config | ConfigUpdateFlag);\n    if (!write(ModeRegister, mode | ModePowerOnReset)) return;",
        "upload continued after a failed write",
    ),
    (
        "release-failure-ignored",
        "    if (!write(ModeRegister, mode & 0xf0)) return;",
        "    (void)write(ModeRegister, mode & 0xf0);",
        "upload continued after a failed write",
    ),
    (
        "lease-check-removed",
        "    if (a4_i2c::leased_away(Gauge)) return GaugeRead::Deferred;\n",
        "",
        "gauge read waited out the touch lease",
    ),
    (
        "mode-read-removed",
        "    if (read(VcellRegister, registers, SampleBytes) && read(ModeRegister, registers + SampleBytes, 1)) {",
        "    if (read(VcellRegister, registers, SampleBytes)) {",
        "gauge read skipped MODE",
    ),
    (
        "failed-read-bytes-kept",
        "        return GaugeRead::Registers;\n    }\n    std::memset(registers, 0, sizeof(registers));",
        "        return GaugeRead::Registers;\n    }",
        "failed gauge read kept stale bytes",
    ),
)
