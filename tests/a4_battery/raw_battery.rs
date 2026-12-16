// SPDX-License-Identifier: MIT
//! Shared test view of `rust/salamander/board/hardware.rs::RawBattery`, checked mechanically
//! against the production source by `tests/a4_battery_test.py`.
use core::mem::{align_of, offset_of, size_of};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RawBattery {
    pub(crate) percentage: u16,
    pub(crate) millivolts: u16,
    pub(crate) percentage_known: u8,
    pub(crate) millivolts_known: u8,
    pub(crate) charging_known: u8,
    pub(crate) charging: u8,
}

const _: () = {
    assert!(size_of::<RawBattery>() == 8 && align_of::<RawBattery>() == 2);
    assert!(offset_of!(RawBattery, percentage) == 0);
    assert!(offset_of!(RawBattery, millivolts) == 2);
    assert!(offset_of!(RawBattery, percentage_known) == 4);
    assert!(offset_of!(RawBattery, millivolts_known) == 5);
    assert!(offset_of!(RawBattery, charging_known) == 6);
    assert!(offset_of!(RawBattery, charging) == 7);
};
