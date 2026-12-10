// SPDX-License-Identifier: MIT
//! The one frozen readDeviceInfo body, shared by the selected boot mode.
#![forbid(unsafe_code)]
use newt_c3_board::{MonotonicClock, Probe, hardware::{HardwareError, HardwareReader}};
use newt_device_ui::DeviceInfo;
#[cfg(not(feature = "a4"))]
use newt_device_ui::device_copy::*;

/// The Diagnostics panel line for this boot's display-controller probe.
#[cfg(feature = "a4")]
pub fn panel_label(_: &Probe) -> &'static [u8] { b"A4 / UC8279C" }

#[cfg(not(feature = "a4"))]
pub fn panel_label(probe: &Probe) -> &'static [u8] {
    if probe.verdict == 2 { named_copy!(PANEL_INCONCLUSIVE, DEVICE_SHORT_NAME) }
    else if probe.promoted != 0 { named_copy!(PANEL_UC8279, DEVICE_SHORT_NAME) }
    else { named_copy!(PANEL_UC8253, DEVICE_SHORT_NAME) }.as_bytes()
}

pub fn read_device_info(info: &mut DeviceInfo<'_>, hardware: &mut HardwareReader<'_>, clock: &MonotonicClock) -> Result<u32, HardwareError> {
    let status = hardware.battery_status()?;
    info.battery_known = status.percentage_known && status.percentage <= 100;
    info.battery_percent = if info.battery_known { status.percentage } else { 0 };
    info.millivolts_known = status.millivolts_known;
    info.millivolts = status.millivolts;
    info.charging_known = status.charging_known;
    info.charging = status.charging;
    info.free_heap = hardware.free_heap_bytes()?;
    Ok(clock.millis())
}
