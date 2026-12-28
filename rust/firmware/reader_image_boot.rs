// SPDX-License-Identifier: MIT
//! Boot arbitration over the actual durable router, before input starts.
use super::*;
use core::fmt::Write;
use crate::{app_image::{Application, Home}, home_startup::CardPort,
    nvs::NvsBlobBackend, reader_restore_policy::{DurableCheckpoint, boot_restore_policy},
    reading_state_medium::MountedStateMedium,
    retained_runtime::{record::{self, BootSnapshot, SleepRecord, Status}, wake::{Attempt, UNAVAILABLE}}};
use newt_c3_board::Error;
use newt_core::{app::Screen, durable::{Codec, Load}, progress::Locator,
    selected_book::{SelectedBookCodec, SelectedBookStore},
    selection_authority::{flag, CardObservation, WarmCheck}};
use newt_native_io::OsNative;
use newt_native_storage::{Authority, Native, reading_state::ReadingStateRouter};

type Store<'s, 'io> = ReadingStateRouter<'s, NvsBlobBackend<'s, crate::sdk::Sdk552>,
    OsNative<'io>, MountedStateMedium<'s, 's, 's, 'io, OsNative<'io>>>;

/// The mounted card's answer whether this book's file is on it; `None` when
/// it gives none.
pub(super) fn book_on_card(store: &mut Store<'_, '_>, name: &[u8]) -> Option<bool> {
    let mut buf = [0; BOOK_PATH_BYTES];
    store.file_at(book_path(name, &mut buf)?)
}

pub(super) struct NoCancel;
impl Authority for NoCancel { fn cancelled(&self) -> bool { false } }

impl Runtime {
    pub(super) fn with_store<R>(&mut self, home: &mut Home<'_>,
        work: impl for<'s, 'io> FnOnce(&mut Self, &mut Store<'s, 'io>) -> R,
    ) -> Result<R, Error> {
        self.with_store_io(home, |this, store, _io, _log, _board| work(this, store))
    }

    pub(super) fn with_store_io<R>(&mut self, home: &mut Home<'_>,
        work: impl for<'s, 'io> FnOnce(&mut Self, &mut Store<'s, 'io>, &'io newt_native_io::UiIo,
            &crate::serial_console::SerialConsole, &newt_c3_board::Board<'_>) -> R,
    ) -> Result<R, Error> {
        home.with_storage_io(|home, io| {
            let mut native = home.card.port(io);
            if let Some(session) = self.session.as_mut() {
                session.release_pages(&mut native, &NoCancel, millis).map_err(|_| Error::Io)?;
            }
            let mut medium = MountedStateMedium::<OsNative<'_>>::new(io, None);
            let mut store = ReadingStateRouter::new(NvsBlobBackend::new(&mut home.nvs),
                &mut home.facts, &mut medium, &mut native);
            Ok(work(self, &mut store, io, &home.bus.log, &home.bus.board))
        })?
    }

    // Retry after seeding and before book open. Add Books can remount
    // a different card without rebooting, and boot can precede card insertion.
    #[cfg(feature = "hub")]
    #[inline(never)]
    pub(super) fn mount_stats(home: &mut Home<'_>, ui: &mut Application<'_>) {
        let _ = home.with_sync_stats(|native, facts, _, creator, scratch| {
            newt_native_storage::hub_stats::mount_in(native, facts, creator, scratch, |prior| {
                let mut bytes = [0; 16];
                for word in bytes.chunks_exact_mut(4) {
                    word.copy_from_slice(&ui.hardware.random_word().ok()?.to_le_bytes());
                }
                newt_native_storage::hub_stats::origin(creator, prior, bytes)
            })
        });
    }

    // Boot-only restore records must leave the stack before the UI loop starts.
    #[inline(never)]
    pub(super) fn boot_restore(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        snapshot: &BootSnapshot, trace: crate::reader_action::Trace<'_>,
    ) -> bool {
        let mut boot = *snapshot;
        let power_on = boot.reset == newt_c3_board::Boot::POWER_ON_RESET;
        // Back from a Hub pass: the saved page reopens as after a power-on.
        #[cfg(feature = "hub")]
        let power_on = power_on || boot.hub_return;
        #[cfg(feature = "hub")]
        if boot.hub_return {
            let _ = writeln!(home.bus.log, "Newt Hub timing: return_boot {}", home.bus.board.millis());
            ui.home_unseen = true;
        }
        #[cfg(feature = "hub")]
        Self::mount_stats(home, ui);
        self.settings = home.preferences.settings();
        self.reader_ui.draft = self.settings;
        self.reader_ui.preferences_writable = home.preferences.writable();
        let mut target = home.load_boot_resume(power_on, &mut self.saves);
        let mut durable = false;
        let mut retained = home.retained_sd_identity().ok()
            .filter(|identity| record::retained_selection(&boot, identity));
        // The card's own selection, when it replaced the warm copy.
        let mut card_selection = None;
        if let Some(identity) = retained.as_ref() {
            self.restore_boot_identity(identity);
            let pending = boot.record.selection_pending();
            // Unverified, and a commit owed before sleep is owed after it.
            *self.selection.flags_mut() |= flag::UNCONFIRMED | if pending { flag::COMMIT_OWED } else { 0 };
            let restored = self.with_store_io(home, |this, store, io, _log, _board| {
                // A card without the chosen book is not the card that owes it.
                let pending = pending && book_on_card(store, &this.selection.identity().filename) != Some(false);
                let generation = &mut this.cover_generation;
                let mut card = CardObservation {
                    reading_state_unavailable: &mut |store| newt_core::reading_stats_store::StatsBackend::reading_state_unavailable(store),
                    card_absent: &mut |_| matches!(io.port().stat("/newt-sd/Newt/Books", false),
                        Err(newt_native_storage::Error::Unavailable)),
                    // Boot precedes construction of the optional session.
                    count_denied_if_session: &mut |_| {},
                    home_cover_changed: &mut |_| *generation = generation.wrapping_add(1),
                };
                match this.selection.check_warm_selection(store, pending, &mut card,
                    &mut |store| store.absent(SelectedBookCodec::NAMESPACE)) {
                    WarmCheck::Kept => Ok(this.load_progress(store, trace, None)),
                    WarmCheck::Replaced(selected) => Err(selected),
                }
            });
            match restored {
                Ok(Ok(loaded)) => self.projection.defer(self.selection.book_id(), self.saved.locator, loaded == Load::Loaded(())),
                Ok(Err(selected)) => card_selection = Some(selected),
                Err(_) => *self.selection.flags_mut() |= flag::CARD_MISSING,
            }
        }
        if card_selection.is_some() {
            // A card that replaced the warm selection (a swap while asleep)
            // owns this wake: none of the sleep record's route, notices or
            // page may describe its books, so boot restores as a deep wake
            // with no RTC copy.
            retained = None;
            self.selection.reset(&mut || {}, &mut || self.projection.clear_title());
            boot.record = SleepRecord::default();
            let _ = writeln!(home.bus.log, "Newt wake: the card's selection replaced the warm copy");
        }
        #[cfg(feature = "embedded-sample")]
        let retained_sample = record::classify_boot(boot.deep_wake, boot.software_reset, &boot.record)
                != record::Boot::OtherReset
            && record::join_words(boot.record.book_low, boot.record.book_high) == crate::sample_epub::IDENTITY
            && record::validate(&boot.record, crate::sample_epub::IDENTITY, false) == Status::Valid;
        if retained.is_none() {
            // The router can load the sample's NVS record with no mounted SD.
            // A cold missing card is Empty plus its actual unavailable fact,
            // rather than a synthetic failed mounted-I/O capability.
            home.with_state_store(|_, store| {
                let selected = card_selection.unwrap_or_else(|| if power_on && target.committed_book() != 0 {
                    SelectedBookStore::new(store).load_book(target.committed_book())
                } else { SelectedBookStore::new(store).load() });
                if selected == Load::Empty && newt_core::reading_stats_store::StatsBackend::reading_state_unavailable(store) {
                    *self.selection.flags_mut() |= flag::CARD_MISSING;
                }
                #[cfg(feature = "embedded-sample")]
                if retained_sample {
                    *self.selection.flags_mut() |= flag::SAMPLE_CHOSEN;
                    return;
                }
                match selected {
                    Load::Loaded(identity) => {
                        self.restore_boot_identity(&identity);
                        let mut peer = None;
                        let loaded = self.load_progress(store, trace,
                            target.committed_checkpoint().map(|checkpoint| (checkpoint, &mut peer)));
                        self.projection.defer(self.selection.book_id(), self.saved.locator, loaded == Load::Loaded(()));
                        let ready = matches!(loaded, Load::Loaded(()) | Load::Empty);
                        let selection = &mut self.selection;
                        // Frozen sourceVerified() is true before an optional
                        // session exists; the later actual open still checks bytes.
                        let verified = selection.selection_verified(&mut || self.session.is_none());
                        durable = target.load_committed(store, power_on, selection.active(),
                            &mut self.saved, ready, verified,
                            |_, saved, _| {
                                let Some(peer) = peer else { return Load::Empty; };
                                *saved = peer;
                                Load::Loaded(())
                            }).is_some();
                        // Both kinds of resume use the slot linked by NWBR.
                        if durable {
                            self.checkpoint.remember_loaded(selection.digest(), self.saved);
                        }
                    }
                    Load::Empty => {}
                    _ => *self.selection.flags_mut() |= flag::UNAVAILABLE,
                }
            });
        }
        #[cfg(feature = "embedded-sample")]
        let sample_loaded = !self.selection.active() && !self.selection.selection_blocked()
            && self.load_sample_home(home);
        #[cfg(not(feature = "embedded-sample"))]
        let sample_loaded = false;
        if self.selection.selection_blocked() {
            self.projection.clear_position();
            self.saves.set_progress_unavailable(true);
        }
        let expected = record::RestoreExpectation {
            book: if self.selection.active() { self.selection.book_id() } else { self.unselected_book_id() },
            sd_source: self.selection.active(),
            durable_present: if self.selection.active() {
                self.selection.saved_progress_present()
            } else {
                sample_loaded
            },
        };
        // Compare before restore can replace the durable checkpoint with RTC.
        #[cfg(feature = "a4")]
        let wake_frame = {
            let record = &boot.record;
            home.bus.board.take_sleep_frame(record.checksum).filter(|_| {
                boot.deep_wake && boot.gpio_wake && !boot.software_reset
                    && record.rejected_sleep == 0 && record.checkpoint_saved == 1
                    // The live selection check below gates the frame, not the sleep-time bit.
                    && record.recovery & !SleepRecord::SELECTION_PENDING == 0
                    && expected.durable_present && self.saved.same_checkpoint(&record.progress())
                    && record.reader_view() == Some(self.settings) && home.preferences.view_restored
                    && retained.is_some() && self.selection.selection_verified(&mut || self.session.is_none())
                    && self.selection.flags() & flag::CARD_MISSING == 0
            })
        };
        let mut consumed = SleepRecord::default();
        let report = home.restore_retained_boot(&boot, &mut consumed, &mut ui.app,
            Some(&mut self.saved), expected);
        if durable && !report.restored {
            ui.app.screen = Screen::EpubReading;
            ui.app.resume_screen = Screen::EpubReading;
        }
        let recovery_bits = if report.restored {
            if report.durable_progress { boot.record.recovery & !4 } else { boot.record.recovery }
        } else { 0 };
        let retained_book = report.restored && boot.record.retains_book();
        self.saves.restore(recovery_bits,
            report.restored && ui.app.screen != Screen::EpubReading,
            retained_book && self.saved.book != 0 && !report.checkpoint_saved);
        self.checkpoint.restore_uncertainty(self.saves.page_unconfirmed(), self.saves.destination_unconfirmed());
        let checkpoint_saved = durable || report.checkpoint_saved;
        let durable_position = durable || report.durable_progress;
        let restored_attempted = if retained_book && !durable_position && !checkpoint_saved {
            boot.record.attempted_sequence()
        } else {
            self.saved.sequence
        };
        if retained_book || durable {
            if durable_position || checkpoint_saved {
                self.checkpoint.reset_attempted(self.saved.book, restored_attempted);
            } else {
                self.checkpoint.restore_attempted(self.saved.book, restored_attempted);
            }
        }
        if (report.restored || durable) && (ui.app.screen == Screen::EpubReading
            || (retained_book && !report.durable_progress)) {
            self.saves.set_checkpoint_saved(checkpoint_saved);
            let durable_checkpoint = if durable {
                Some(DurableCheckpoint::of(&target))
            } else if report.durable_progress {
                Some(DurableCheckpoint::PageStart)
            } else { None };
            let mut progress = self.saved;
            if report.restored && !report.checkpoint_saved && !durable && retained.is_some() {
                // This is a live page from the interrupted session, not an
                // unbound saved SD place. Cold boots never take this branch.
                progress.counting_model = newt_core::progress::COUNTING_MODEL;
            }
            self.recovery = Some(crate::reader_book::PendingRecovery {
                progress,
                attempted_sequence: restored_attempted,
                settings: self.settings,
                policy: boot_restore_policy(durable_checkpoint,
                    report.restored.then_some(&boot.record), self.settings),
                reflow_fallback: None,
                home_exit_owed: false,
            });
        }
        self.wake.available = true;
        self.wake.reset = report.reset;
        self.wake.cause = report.cause;
        self.wake.eligible = record::classify_boot(boot.deep_wake, boot.software_reset,
            &boot.record) != record::Boot::OtherReset;
        self.wake.record = report.status as u8;
        self.wake.restored = report.restored || durable;
        self.wake.durable_resume = durable;
        self.wake.restored_screen = ui.app.screen as u8;
        if durable || report.status == Status::Valid {
            self.wake.requested = if durable { Screen::EpubReading as u8 } else { boot.record.resume_screen as u8 };
            self.wake.rejected_entry = if durable { UNAVAILABLE } else { boot.record.rejected_sleep as u8 };
            self.wake.checkpoint_saved = checkpoint_saved;
            self.wake.book = if durable_position { self.saved.book } else { record::join_words(boot.record.book_low, boot.record.book_high) };
            self.wake.spine = if durable_position { self.saved.locator.spine } else { boot.record.spine };
            self.wake.character = if durable_position { self.saved.locator.character } else { boot.record.character };
            if self.wake.book != 0 {
                self.wake.saved_orientation = boot.record.wake_orientation(durable_position.then_some(self.settings))
                    .map_or(UNAVAILABLE, |orientation| orientation as u8);
            }
        }
        // Frozen reportNvsStorage: the guard's issue and the restored save
        // notice reach Device at boot, which may land on Home with no reader event.
        let issue = home.nvs.storage_issue();
        self.saves.set_nvs_raw(issue);
        self.publish_notice_image(ui);
        let _ = match newt_core::save_notice::NvsIssue::text_raw(issue).and_then(|text| text.to_str().ok()) {
            Some(text) => writeln!(home.bus.log, "Newt preserves shared NVS: {text}"),
            None => writeln!(home.bus.log, "Newt shared NVS ready / preservation guard active"),
        };
        let reopen = (report.restored || durable) && ui.app.screen == Screen::EpubReading;
        #[cfg(feature = "a4")]
        if reopen && report.restored && report.status == Status::Valid && let Some(crc) = wake_frame {
            ui.displayed.reading_frame = crate::app_runtime::display::ReadingFrame::Wake(crc);
        }
        if reopen { self.wake.attempt = Attempt::Pending; }
        else { self.resolve_home(home); }
        #[cfg(feature = "hub")]
        if boot.hub_return && reopen && self.selection.active() {
            self.hub.returning(boot.hub_result);
        }
        // W1 consumes BOTH native magics once after this method returns.
        reopen
    }
}

// A generation must finish and close before trying the other name. I/O
// uncertainty stays degraded even when an older record might be readable.
fn home_record<S: crate::reader_metadata::IdentityStorage, T>(
    pages: &mut S, lookup: &newt_native_storage::HomeMetadata<'_>, attempts: u32,
    mut load: impl FnMut(&mut S) -> Result<T, newt_core::durable::RecordReadError>,
) -> Result<T, newt_core::durable::RecordReadError> {
    use newt_core::durable::RecordReadError::{MissingOrInvalid, Unreadable};
    let mut read = || {
        let result = if pages.begin_metadata_read(attempts) {
            let loaded = load(pages);
            if pages.finish_metadata_read() { loaded } else { Err(Unreadable) }
        } else { Err(Unreadable) };
        pages.close_checkpoint_storage();
        result
    };
    match read() {
        Err(MissingOrInvalid) => lookup.with_legacy(read),
        result => result,
    }
}

/// Frozen loadSdHomeProgress without its cancel hook: Home, sleep or a card's
/// return draws straight after it and needs its answer. Missing or corrupt
/// records leave the fallback that load_progress set.
/// Tries current-policy records first (exact counts when complete, else exit
/// chapter weights), then falls back to pre-picture policy records as estimates.
pub(super) fn load_sd_home<S: crate::reader_metadata::IdentityStorage>(pages: &mut S,
    lookup: &newt_native_storage::HomeMetadata<'_>,
    at: Locator, present: bool, title: &mut [u8; 256], home: &mut HomeData<'_>,
) -> bool {
    use crate::reader_metadata::identity::IdentityLoad;
    use newt_core::{book_semantic_index::{POLICY_VERSION, PRE_PICTURE_POLICY_VERSION},
        durable::RecordReadError};
    use newt_phased_reader::semantic_metadata::{PositionProjection, READ_ATTEMPTS, ReaderSemanticMetadata};
    let mut label = [0; newt_reader_navigation::TITLE_BYTES];
    let mut degraded = false;
    // Empty peer slots are normal. Check the whole short-name snapshot
    // before probing any legacy slot so a current label always wins.
    let digest = lookup.digest;
    let mut read = || crate::reader_metadata::load_identity(pages, digest, at, &mut label);
    let identity = match read() {
        IdentityLoad::Missing => lookup.with_legacy(read),
        result => result,
    };
    let identified = match identity {
        IdentityLoad::Found => home.set_chapter(Some(&label)),
        IdentityLoad::Missing => false,
        IdentityLoad::Degraded => { degraded = true; false }
    };
    if !identified && present {
        home.set_generic_chapter(at.spine);
        degraded = true;
    }
    let mut needs_percent = present;
    for policy in [POLICY_VERSION, PRE_PICTURE_POLICY_VERSION] {
        let had_title = title[0] != 0;
        let mut position = PositionProjection::default();
        let counted = home_record(pages, lookup, READ_ATTEMPTS, |pages|
            ReaderSemanticMetadata::load_display_position(
                pages, digest, 0, at.spine, title, &mut position, policy));
        if matches!(counted, Err(RecordReadError::Unreadable)) {
            degraded = true;
            if !had_title { title.fill(0); }
        }
        if needs_percent {
            let percent = if counted.is_ok() && position.total != 0 && at.character <= position.chapter_chars {
                let percent = 100 * (position.prefix + u64::from(at.character)) / position.total;
                Some((percent as i32, policy != POLICY_VERSION))
            } else {
                let estimate = home_record(pages, lookup,
                    newt_native_storage::chapter_cache::CACHE_READ_ATTEMPTS, |pages|
                    crate::reader_metadata::estimate::load_for_home(
                        pages, digest, at.spine, at.character, policy));
                if matches!(estimate, Err(RecordReadError::Unreadable)) { degraded = true; }
                estimate.ok().and_then(|estimate| estimate.percent(at.character)).map(|p| (i32::from(p), true))
            };
            if let Some((percent, estimated)) = percent {
                needs_percent = !home.set_percent(percent, estimated);
            }
        }
        if title[0] != 0 && !needs_percent { break; }
    }
    title[0] != 0 && !needs_percent && !degraded
}
