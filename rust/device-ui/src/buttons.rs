// SPDX-License-Identifier: MIT
//! Single-source button definitions and interaction contracts for Device pages.
use crate::{DeviceInfo, FirmwareSwitch, stats::stats_graph_buttons};
use newt_core::{
    app::{AboutView, Action, AppState, DevicePage, SettingsRow, device_page, stats_graph_position},
    time_zone::TIME_ZONE_COUNT,
};
use newt_system_ui::{ActionSet, ButtonContract, SystemButtons, clamped_list_buttons};

pub(crate) const SETTINGS_ROW_COUNT: u32 = 10;

pub(crate) fn settings_buttons(row: SettingsRow, slot: FirmwareSwitch) -> SystemButtons<'static> {
    let missing = row == SettingsRow::FirmwareSwitch && slot == FirmwareSwitch::Missing;
    let action = match row {
        SettingsRow::TimeZone => b"Edit".as_slice(),
        SettingsRow::TimeFormat => b"Switch",
        _ => b"Open",
    };
    clamped_list_buttons(Some(b"Back"), (!missing).then_some(action), row as u32, SETTINGS_ROW_COUNT)
}

pub(crate) fn about_buttons(view: AboutView) -> SystemButtons<'static> {
    let selected = view == AboutView::WhatsNewRow;
    clamped_list_buttons(
        Some(b"Back"),
        selected.then_some(b"Open".as_slice()),
        u32::from(selected),
        2,
    )
}

pub(crate) fn firmware_switch_buttons(slot: FirmwareSwitch) -> SystemButtons<'static> {
    match slot {
        FirmwareSwitch::Switching => SystemButtons::none(),
        FirmwareSwitch::Missing => SystemButtons::back_only(b"Back"),
        _ => SystemButtons::back_confirm(b"Back", Some(b"Restart")),
    }
}

pub(crate) const fn diagnostics_buttons() -> SystemButtons<'static> {
    SystemButtons::back_confirm(b"Back", Some(b"About"))
}

pub(crate) const fn whats_new_buttons() -> SystemButtons<'static> {
    SystemButtons::back_only(b"Back")
}

pub(crate) const fn first_newt_buttons() -> SystemButtons<'static> {
    SystemButtons::back_only(b"Back")
}

pub(crate) fn developer_buttons() -> SystemButtons<'static> {
    clamped_list_buttons(Some(b"Back"), Some(b"Switch"), 0, 1)
}

pub(crate) fn sleep_screen_buttons(focus: u32) -> SystemButtons<'static> {
    let pos = focus.min(3);
    let confirm = if pos == 3 { b"Open".as_slice() } else { b"Switch" };
    clamped_list_buttons(Some(b"Back"), Some(confirm), pos, 4)
}

pub(crate) fn holiday_outfits_buttons(focus: u32) -> SystemButtons<'static> {
    clamped_list_buttons(Some(b"Back"), Some(b"Switch"), focus.min(2), 3)
}

pub fn device_page_buttons(state: &AppState, info: &DeviceInfo<'_>) -> SystemButtons<'static> {
    match device_page(state) {
        DevicePage::Settings if state.zone_list_open => clamped_list_buttons(
            Some(b"Cancel"),
            Some(b"Save"),
            u32::from(state.list_focus).min(TIME_ZONE_COUNT - 1),
            TIME_ZONE_COUNT,
        ),
        DevicePage::Settings => settings_buttons(state.settings_row, info.firmware_switch),
        DevicePage::FirmwareSwitch => firmware_switch_buttons(info.firmware_switch),
        DevicePage::SleepScreen => sleep_screen_buttons(state.list_focus.into()),
        DevicePage::About => about_buttons(state.about),
        DevicePage::WhatsNew => whats_new_buttons(),
        DevicePage::ReadingStats => stats_graph_buttons(stats_graph_position(state.list_focus).view),
        DevicePage::FirstNewt => first_newt_buttons(),
        DevicePage::Developer => developer_buttons(),
        DevicePage::HolidayOutfits => holiday_outfits_buttons(state.list_focus.into()),
        DevicePage::Diagnostics => diagnostics_buttons(),
    }
}

pub fn device_page_contract(state: &AppState, info: &DeviceInfo<'_>) -> ButtonContract<'static> {
    let buttons = device_page_buttons(state, info);
    let unlabeled = match device_page(state) {
        DevicePage::FirmwareSwitch if info.firmware_switch == FirmwareSwitch::Switching => {
            ActionSet::EMPTY
        }
        // Five Activate presses on About's Version row open the hidden FirstNewt page.
        DevicePage::About if state.about == AboutView::Version => {
            ActionSet::SYSTEM_SLEEP.with(Action::Activate)
        }
        // Previous/Next sequence on FirstNewt unlocks the hidden Developer page.
        DevicePage::FirstNewt => ActionSet::SYSTEM_SLEEP
            .with(Action::Previous)
            .with(Action::Next),
        _ => ActionSet::SYSTEM_SLEEP,
    };
    ButtonContract::from_buttons(buttons, unlabeled)
}
