// SPDX-License-Identifier: MIT
//! Apply a drawn focus index immediately before the ordinary Activate dispatch.
use crate::app_image::{Application, Reader};
use newt_core::app::{self, AboutView, DevicePage, Screen};

pub(super) fn select(ui: &mut Application<'_>, reader: &mut impl Reader, index: u8) -> bool {
    match ui.app.screen {
        Screen::Home if index < 3 => ui.app.selected = u32::from(index),
        Screen::Stats => {
            let days = newt_core::reading_history::system_history_days(newt_core::frame::INPUT_CAPS.touch_first());
            return ui.visit.with_history(|h| h.select_tap(index, days));
        }
        Screen::Library => {
            let count = ui.catalog.as_ref().map_or(0, |catalog| catalog.size());
            return ui.library.select_slot(count, index);
        }
        Screen::EpubReading => return reader.select_touch_row(index),
        Screen::Device => {
            match app::device_page(&ui.app) {
                DevicePage::Settings if ui.app.zone_list_open && u32::from(index) < newt_core::time_zone::TIME_ZONE_COUNT => ui.app.list_focus = index,
                DevicePage::Settings if !ui.app.zone_list_open => {
                    let Some(row) = ui.app.settings_rows().get(usize::from(index)) else { return false; };
                    ui.app.settings_row = *row;
                }
                DevicePage::SleepScreen if index < 4 => ui.app.list_focus = index,
                DevicePage::HolidayOutfits if index < 3 => ui.app.list_focus = index,
                DevicePage::Developer if index == 0 => {}
                DevicePage::About if index < 2 => {
                    let shown = if index == 0 { AboutView::Version } else { AboutView::WhatsNewRow };
                    if shown != ui.app.about { ui.app.about_presses = 0; }
                    ui.app.about = shown;
                }
                _ => return false,
            }
        }
        Screen::QuickStart if ui.visit.setup_phase() == crate::computer_setup::Phase::Consent => {
            return ui.visit.setup_active_mut().is_some_and(|s| s.select_consent_row(index));
        }
        Screen::QuickStart => return ui.quick_start.select_visible_row(index),
        Screen::TinyApp if ui.prompt.page().is_none()
            && ui.installed.running().is_some_and(newt_tiny_app::pause::is_pocket_pause) => {
            return ui.pause.select_row(index);
        }
        _ => return false,
    }
    true
}
