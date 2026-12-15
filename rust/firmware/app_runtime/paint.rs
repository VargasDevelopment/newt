// SPDX-License-Identifier: MIT
//! Existing screen painters, with only synchronous loans of their real inputs.
//! Root owns refresh, Library preparation and the reader's source-paint fence.
use super::AppRuntime;
use crate::{home_startup::{CardPort, HomeRuntime}, nvs};
use core::fmt::Write;
use newt_core::{activity_reporting::Consent, app::Screen,
    preferences::Orientation, quick_start::Facts, reading_history::HistoryVisit,
    time_zone::TimeZone, update_online::TestBuilds};
use newt_device_ui::{BuildIdentity, DeviceInfo, HolidayOutfits, SleepScreenChoices,
    reading_history::{HistorySource, ReadingHistoryView}};
use newt_library_current_ui::{self as library, Catalog, LibraryCoverSource};
use newt_stage_home::{HeaderInfo, HomeData, HomePlane, HomeStyle, PreparedHomeCover};
use newt_ui_canvas::Frame;
use newt_system_ui::SystemBar;

/// One paint's existing bar and published scalar choices, prepared before
/// lending Board pixels. No Home/Board borrow, frame, statistics or cache.
/// Use immediately without an intervening dispatch or preference publication.
pub struct PreparedSystemPaint {
    pub(crate) bar: SystemBar,
    zone: TimeZone,
    sleep: SleepScreenChoices,
    test_builds: TestBuilds,
    holidays: HolidayOutfits,
    orientation: Orientation,
    wifi_saved: bool,
    share_activity: Option<Consent>,
}

impl AppRuntime<'_, '_> {
    /// Home data/cover are Root's prepared views, including its clock snapshot;
    /// no sample default or synthetic reading-available fact is supplied here.
    pub fn paint_home(
        &self,
        info: &HeaderInfo,
        data: &HomeData<'_>,
        plane: HomePlane,
        frame: Option<&mut Frame>,
        style: &HomeStyle<'_>,
        cover: Option<&PreparedHomeCover<'_>>,
    ) -> bool {
        if self.rest.app.screen != Screen::Home { return false; }
        newt_stage_home::render_home(self.rest.app, info, data, plane, frame, style, cover);
        true
    }

    /// Home's Direct planes from one paint: Msb into portrait `msb`, Lsb into
    /// `native_lsb` in panel order (see `newt_stage_home::render_home_direct`).
    pub fn paint_home_direct(
        &self,
        info: &HeaderInfo,
        data: &HomeData<'_>,
        msb: &mut Frame,
        native_lsb: &mut Frame,
        style: &HomeStyle<'_>,
        cover: Option<&PreparedHomeCover<'_>>,
    ) -> bool {
        if self.rest.app.screen != Screen::Home { return false; }
        newt_stage_home::render_home_direct(self.rest.app, info, data, msb, native_lsb, style, cover);
        true
    }

    /// Root reads the bar before lending its actual catalog/files; no Board
    /// loan coexists with a Home clock read. Preserve the existing focus-only/full-paint result for refresh.
    pub fn paint_library(
        &mut self,
        bar: &SystemBar,
        catalog: Option<&mut Catalog>,
        files: &mut dyn newt_library_current::list::Files,
        frame: Option<&mut Frame>,
        covers: Option<&mut dyn LibraryCoverSource>,
    ) -> Option<bool> {
        if self.rest.app.screen != Screen::Library { return None; }
        Some(library::paint(catalog, files, self.rest.library, frame, bar, covers))
    }

    /// Read the real bar once before any frame/scratch loan; getters only copy
    /// the choices already published by their existing Home owners.
    /// On `Screen::Stats`, one single RTC snapshot supplies both the header
    /// clock text and the visit's reading-history clock so they never disagree.
    pub fn prepare_system<'sdk, L: Write, N: nvs::Native, P: CardPort>(
        &mut self,
        home: &mut HomeRuntime<'sdk, L, N, P>,
        info: &DeviceInfo<'_>,
        radio_on: bool,
        wifi_saved: bool,
    ) -> Option<PreparedSystemPaint> {
        if !matches!(self.rest.app.screen, Screen::Device | Screen::TinyApp | Screen::QuickStart | Screen::Stats) {
            return None;
        }
        let bar = if self.rest.app.screen == Screen::Stats {
            let zone = home.clock.zone();
            let format = home.clock.format();
            let (_, digits) = self.rest.visit.with_history(|visit| {
                visit.observe_clock_with_bar(|text| {
                    crate::board_clock::read_system_and_stats_clock(&mut home.bus, zone, format, text)
                })
            });
            let mut bar = SystemBar::new(None, format, info.battery_known, info.battery_percent);
            bar.radio_on = radio_on;
            if let Some(dst) = bar.clock.first_chunk_mut::<5>() {
                *dst = digits;
            }
            bar
        } else {
            home.clock.read_system_bar(&mut home.bus, info, radio_on)
        };
        Some(PreparedSystemPaint {
            bar,
            zone: home.clock.zone(),
            sleep: home.clock.sleep_screen(),
            test_builds: home.clock.test_builds(),
            holidays: home.clock.holiday_outfits(),
            orientation: home.preferences.settings().orientation,
            wifi_saved,
            // Only Settings shows it; other pages skip the record read.
            share_activity: if self.rest.app.screen == Screen::Device
                && newt_core::app::device_page(self.rest.app) == newt_core::app::DevicePage::Settings
            {
                crate::activity::read_consent(&mut home.nvs)
            } else {
                Some(Consent::default())
            },
        })
    }

    /// Actual firmware preparation preserves paintQuickStart's ordering:
    /// read the bar first, then its sealed network fact only on Wifi/Done.
    pub fn prepare_actual_system<L: Write, N: nvs::Native, P: CardPort>(
        &mut self, home: &mut HomeRuntime<'_, L, N, P>, info: &DeviceInfo<'_>, radio_on: bool,
    ) -> Option<PreparedSystemPaint> {
        let mut prepared = self.prepare_system(home, info, radio_on, false)?;
        if self.rest.app.screen == Screen::QuickStart
            && matches!(self.quick_start.step, newt_core::quick_start::Step::Wifi | newt_core::quick_start::Step::Done) {
            prepared.wifi_saved = home.wifi_network_saved();
        }
        Some(prepared)
    }

    /// Compatibility path for callers lending separate logical storage. The
    /// same renderer gets the actual Home statistics adapter, never a default.
    pub fn paint_system<'sdk, L: Write, N: nvs::Native, P: CardPort>(
        &mut self,
        home: &mut HomeRuntime<'sdk, L, N, P>,
        info: &DeviceInfo<'_>,
        radio_on: bool,
        wifi_saved: bool,
        frame: Option<&mut Frame>,
        scratch: Option<&mut Frame>,
        stats: &mut dyn FnMut(&mut HomeRuntime<'sdk, L, N, P>, &mut HistoryVisit, u8, &mut ReadingHistoryView),
        build: BuildIdentity<'_>,
        app_unavailable: Option<&[u8]>,
    ) -> bool {
        let Some(prepared) = self.prepare_system(home, info, radio_on, wifi_saved) else {
            return false;
        };
        self.paint_system_ready(prepared, info, frame, scratch,
            Some(&mut |visit, days, view| stats(home, visit, days, view)), build, app_unavailable)
    }

    /// Pure composition over prepared scalar inputs; no Home or native read.
    /// Only the Stats screen requires the borrowed real provider.
    /// Its absence is unhandled before any frame/scratch drawing. Root lends
    /// separate logical storage (no SDK scratch) when that callback uses Home.
    pub fn paint_system_ready(
        &mut self,
        prepared: PreparedSystemPaint,
        info: &DeviceInfo<'_>,
        frame: Option<&mut Frame>,
        scratch: Option<&mut Frame>,
        stats: Option<&mut HistorySource<'_>>,
        build: BuildIdentity<'_>,
        app_unavailable: Option<&[u8]>,
    ) -> bool {
        self.paint_system_ready_to(prepared, info, frame, scratch, stats, build, app_unavailable, &mut ())
    }

    pub(crate) fn paint_system_ready_to(
        &mut self,
        prepared: PreparedSystemPaint,
        info: &DeviceInfo<'_>,
        frame: Option<&mut Frame>,
        scratch: Option<&mut Frame>,
        stats: Option<&mut HistorySource<'_>>,
        build: BuildIdentity<'_>,
        app_unavailable: Option<&[u8]>,
        targets: &mut impl newt_system_ui::HitTargetSink,
    ) -> bool {
        let screen = self.rest.app.screen;
        if !matches!(screen, Screen::Device | Screen::TinyApp | Screen::QuickStart | Screen::Stats) {
            return false;
        }
        let PreparedSystemPaint { bar, zone, sleep, test_builds, holidays, orientation, wifi_saved, share_activity } = prepared;
        match screen {
            Screen::Device => {
                if share_activity.is_none() && matches!(
                    self.rest.app.settings_notice,
                    newt_core::app::SettingsNotice::None
                        | newt_core::app::SettingsNotice::Saved
                        | newt_core::app::SettingsNotice::FormatSaved
                ) {
                    self.rest.app.settings_notice = newt_core::app::SettingsNotice::ShareActivityReadFailed;
                }
                newt_device_ui::render_device_ui_to(
                    self.rest.app, info, &bar, frame, zone, scratch,
                    build, sleep, test_builds, holidays, share_activity, targets,
                );
            }
            Screen::Stats => {
                let Some(stats) = stats else { return false };
                self.rest.visit.with_history(|history| {
                    newt_device_ui::render_stats_to(history, &bar, frame, stats, targets);
                });
            }
            Screen::TinyApp => match (self.rest.prompt.page(), self.rest.definition) {
                (Some(page), running) => newt_tiny_app::install::render_to(&page, running, &bar, frame, targets),
                (None, Some(definition)) if newt_tiny_app::pause::is_pocket_pause(definition) => {
                    self.rest.pause.render_to(definition, &bar, frame, targets);
                }
                (None, Some(definition)) => newt_tiny_app::render_to(definition, self.rest.tiny, &bar, frame, targets),
                (None, None) => newt_tiny_app::render_unavailable_to(app_unavailable, &bar, frame, targets),
            },
            Screen::QuickStart => {
                let facts = Facts {
                    orientation,
                    zone,
                    wifi_saved,
                    clock_set: bar.clock != *b"--:--\0",
                    // Only entering the step reads it; the page shows `focus`.
                    activity: Consent::default(),
                    #[cfg(feature = "a4")]
                    frontlight: self.rest.app.frontlight,
                    modality: bar.modality,
                };
                newt_tiny_app::quick_start::render_to(self.quick_start, &facts, &bar, frame, scratch, targets);
            }
            _ => return false,
        }
        true
    }
}
