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
            if let crate::rest_app::VisitState::Details(book) = &mut ui.visit {
                if let Some(stats) = &mut book.stats {
                    return stats.select_tap(index);
                }
                return book.page.select(index);
            }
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
                #[cfg(feature = "hub")]
                DevicePage::Sync if !ui.app.sync_forget => {
                    let Some(row) = ui.app.sync_setup.rows().get(usize::from(index)) else { return false; };
                    if !row.selectable() { return false; }
                    ui.app.list_focus = index;
                }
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

/// What a drawn index means on the page shown, beyond the targets' geometry:
/// Sleep screen's and Holiday outfits' first rows share a rectangle and an
/// index. A press holds the shown frame's targets through its repaint only
/// while this stays the same; an identical repaint keeps the epoch, while a
/// partial-layout repaint preserves only semantically identical, unoccluded
/// targets (with view-scoped controls distinguished by `HitTarget::scope`).
/// Pages whose indices count from a scrolled window, or that change in steps
/// (Books shelves, chapter lists, Quick Start), have no identity and always retire.
#[cfg(feature = "a4")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
    /// The navigation state, less focus, counters and notices.
    Device(DevicePage, app::AppState),
    /// Reading history's chrome (Back, tabs, view links) is view-independent;
    /// view-scoped controls carry their view scope in `HitTarget::scope`.
    /// Counting books turns Back into Cancel, so it has no page identity.
    Stats(newt_core::reading_history::HistoryMode),
    /// Per-book stats inside Book details shares Back and view chrome across views.
    BookStats(bool),
    Reader(newt_reader_ui::ReaderPanel),
    PauseSettings,
    /// The open drawer owns every press, whatever lies under it.
    Drawer(super::frontlight::Controls),
}

#[cfg(feature = "a4")]
pub(super) fn page(ui: &Application<'_>, reader: &impl Reader) -> Option<Page> {
    use newt_reader_ui::ReaderPanel;
    if ui.visit.setup_phase() != crate::computer_setup::Phase::Idle { return None; }
    if let Some(controls) = ui.displayed.frontlight.as_ref().and_then(|drawer| drawer.controls()) {
        return Some(Page::Drawer(controls));
    }
    Some(match ui.app.screen {
        Screen::Device => Page::Device(app::device_page(&ui.app), app::AppState {
            selected: 0, about_presses: 0, unlock_presses: 0, settings_row: app::SettingsRow::default(),
            list_focus: 0, settings_notice: app::SettingsNotice::default(),
            // Which About row has focus.
            about: if ui.app.about == app::AboutView::WhatsNewRow { app::AboutView::Version } else { ui.app.about },
            ..ui.app
        }),
        Screen::Library => match &ui.visit {
            crate::rest_app::VisitState::Details(book) => {
                book.stats.as_ref().map(|stats| Page::BookStats(stats.is_loaded()))?
            }
            _ => return None,
        },
        Screen::Stats => match &ui.visit {
            crate::rest_app::VisitState::History(history) if !history.counting() => Page::Stats(history.mode),
            _ => return None,
        },
        Screen::EpubReading if reader.panel() != ReaderPanel::Chapters => Page::Reader(reader.panel()),
        Screen::TinyApp if ui.prompt.page().is_none()
            && ui.installed.running().is_some_and(newt_tiny_app::pause::is_pocket_pause)
            && ui.pause.state().view == newt_core::pause::View::Settings => Page::PauseSettings,
        _ => return None,
    })
}
