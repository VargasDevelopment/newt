// SPDX-License-Identifier: MIT
//! Frozen reading_stats_runtime.h Home duties, before the one cover idle owner.
#![forbid(unsafe_code)]
use super::{Runtime, cover_idle::SETTLE_MS, millis};
use crate::{app_image::{Application, Events, Home}, reader_book::StatsCondition,
    serial_console::SerialConsole};
use newt_core::{
    app::Screen,
    crossink_import::{ImportReport, ImportResult, import_cross_ink},
    crosspoint_import::{Clock, UNIX_2000, import_cross_point},
    reading_stats_service::{StatsKind, StatsReport, StatsResult, refresh_sleep_streak, seed_stats},
};

fn input_pending(events: &Events<'_, '_>, log: &SerialConsole) -> bool {
    if events.queue.pending() { return true; }
    #[cfg(feature = "dev-usb")]
    { log.available() > 0 }
    #[cfg(not(feature = "dev-usb"))]
    { let _ = log; false }
}

impl Runtime {
    fn stats_quiet_image(&self, home: &Home<'_>, events: &Events<'_, '_>) -> bool {
        millis().wrapping_sub(self.idle.quiet_from) >= SETTLE_MS
            && !input_pending(events, &home.bus.log)
    }

    // The first job to claim an idle tick leaves all other work for later.
    #[inline(never)]
    pub(super) fn service_home_reading_stats_image(&mut self, home: &mut Home<'_>,
        ui: &mut Application<'_>, events: &Events<'_, '_>,
    ) -> bool {
        if !matches!(ui.app.screen, Screen::Home | Screen::Device) { return false; }
        let condition = self.statistics.condition;
        if condition == StatsCondition::Seeded {
            return self.service_crossink_import_image(home, events)
                || self.service_crosspoint_import_image(home, events)
                || self.service_sleep_streak_image(home, events);
        }
        if !matches!(condition, StatsCondition::Unknown | StatsCondition::Unseeded)
            || self.saves.page_unconfirmed() || !self.stats_quiet_image(home, events) {
            return false;
        }
        let started = millis();
        let report = self.with_store_io(home, |_this, store, _io, log, _board| {
            let mut cancelled = || input_pending(events, log);
            seed_stats(store, None, Some(&mut cancelled))
        }).unwrap_or(StatsReport { kind: StatsKind::Seed, result: StatsResult::Unavailable,
            ..StatsReport::default() });
        #[cfg(feature = "hub")]
        if report.result == StatsResult::Done { Self::mount_stats(home, ui); }
        if report.result != StatsResult::Cancelled {
            let condition = match report.result {
                StatsResult::Unseeded => StatsCondition::Unseeded,
                StatsResult::Unsupported => StatsCondition::Unsupported,
                StatsResult::Unavailable => StatsCondition::Unavailable,
                _ => StatsCondition::Seeded,
            };
            self.statistics.condition = condition;
        }
        #[cfg(feature = "dev-usb")]
        crate::app_runtime::trace::row(&home.bus.log, 128, format_args!(
            "STATS kind={} result={} seconds={} pages={} age=0 carry=0 ms={}\n",
            newt_core::reading_stats_service::stats_kind_name(report.kind),
            newt_core::reading_stats_service::stats_result_name(report.result),
            report.seconds, report.pages, millis().wrapping_sub(started)));
        #[cfg(not(feature = "dev-usb"))]
        let _ = started;
        self.idle.note_input(millis());
        true
    }

    #[inline(never)]
    fn service_crossink_import_image(&mut self, home: &mut Home<'_>,
        events: &Events<'_, '_>,
    ) -> bool {
        if self.saves.import_settled() || !self.stats_quiet_image(home, events) { return false; }
        let started = millis();
        let report = self.with_store_io(home, |_this, store, io, log, board| {
            let mut files = newt_native_io::CrossInkFiles::new(io);
            let mut cancelled = || input_pending(events, log);
            super::crossink_hash::with_factory(board, |hash| {
                import_cross_ink(store, &mut files, hash, c"/newt-sd", &mut cancelled,
                    &crate::reader_hash::package_hash)
            })
        }).unwrap_or(ImportReport { result: ImportResult::Unavailable, sources: 0, bound: 0 });
        if report.result != ImportResult::Cancelled { self.saves.set_import_settled(true); }
        if matches!(report.result, ImportResult::Done | ImportResult::Nothing) {
            self.saves.set_import_complete(true);
        }
        #[cfg(feature = "dev-usb")]
        crate::app_runtime::trace::row(&home.bus.log, 96, format_args!(
            "CROSSINK result={} sources={} bound={} ms={}\n", report.result.name(),
            report.sources, report.bound, millis().wrapping_sub(started)));
        #[cfg(not(feature = "dev-usb"))]
        let _ = started;
        if report.result == ImportResult::Nothing { return false; }
        self.idle.note_input(millis());
        true
    }

    #[inline(never)]
    fn service_crosspoint_import_image(&mut self, home: &mut Home<'_>, events: &Events<'_, '_>) -> bool {
        // Mounted generations are odd. Zero also leaves the first mount pending.
        let mount = home.bus.board.sd_mount_generation();
        if self.crosspoint_mount == mount || !self.stats_quiet_image(home, events) { return false; }
        let started = millis();
        let mut utc = 0;
        let local = crate::stats_clock::read_stats_session_clock(&mut home.bus.board, home.clock.zone(), Some(&mut utc));
        let now = (utc != 0 && local.trusted()).then(|| Clock {
            unix: utc.saturating_add(UNIX_2000), today: local.day.into(),
        });
        let result = self.with_store_io(home, |_this, store, io, log, board| {
            let mut files = newt_native_io::CrossInkFiles::new(io);
            super::crossink_hash::with_factory(board, |hash| {
                import_cross_point(store, &mut files, hash, c"/newt-sd", now, &mut || input_pending(events, log))
            })
        }).unwrap_or(ImportResult::Unavailable);
        if result != ImportResult::Cancelled { self.crosspoint_mount = mount; }
        // Stats reloads both imports on entry. The sleep cache may have been
        // cleared even if the record write could not be confirmed.
        if matches!(result, ImportResult::Done | ImportResult::Unconfirmed | ImportResult::Unavailable) {
            self.saves.set_streak_settled(false);
        }
        #[cfg(feature = "dev-usb")]
        crate::app_runtime::trace::row(&home.bus.log, 96, format_args!(
            "CROSSPOINT result={} ms={}\n", result.name(), millis().wrapping_sub(started)));
        #[cfg(not(feature = "dev-usb"))]
        let _ = started;
        if result == ImportResult::Nothing { return false; }
        self.idle.note_input(millis());
        true
    }

    #[inline(never)]
    fn service_sleep_streak_image(&mut self, home: &mut Home<'_>, events: &Events<'_, '_>) -> bool {
        if self.saves.streak_settled() || !home.clock.sleep_screen().week
            || !self.stats_quiet_image(home, events) { return false; }
        let today = crate::stats_clock::read_stats_session_clock(&mut home.bus.board, home.clock.zone(), None);
        let result = self.with_store_io(home, |_this, store, _io, log, _board| {
            let mut cancelled = || input_pending(events, log);
            refresh_sleep_streak(store, today, Some(&mut cancelled))
        }).unwrap_or(StatsResult::Unavailable);
        if result != StatsResult::Cancelled { self.saves.set_streak_settled(true); }
        self.idle.note_input(millis());
        true
    }
}
