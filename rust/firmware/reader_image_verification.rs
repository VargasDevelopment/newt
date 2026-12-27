// SPDX-License-Identifier: MIT
//! Bounded foreground/idle verification over the session's shared hash region.
use super::*;
use crate::{app_image::{Application, Events, Home}, home_startup::CardPort,
    reader_duty::ReaderDuty, reader_verification::Verification};
use newt_core::{frame::{self, Frame}, durable::Load,
    producer_visit::{Admission, Position, ProducerVisit}, selection_authority::{flag, CardObservation},
    save_notice::{ReadingCommitResult, ResumeIssue, SaveOutcome}, sleep_intent::SleepResumeStore};
use newt_native_storage::{Authority, Error as IoError, Native};
use newt_phased_reader::{imported_revision::RevisionHasher, phase_storage::BuildLoan};
use newt_reader_ui::ReaderUiNotice;

struct Cancel<'a>(&'a dyn Fn() -> bool);
impl Authority for Cancel<'_> { fn cancelled(&self) -> bool { !(self.0)() } }

#[derive(Clone, Copy, PartialEq, Eq)]
enum VerifyPass {
    Idle,
    ExitSlice,
    Foreground,
}

impl Runtime {
    pub(super) fn acknowledge_exit_verification_image(&mut self, home: &mut Home<'_>,
        ui: &mut Application<'_>, logical: &mut Frame, events: &Events<'_, '_>,
    ) {
        let state = |this: &Self| this.session.as_ref().map(|s| s.verification.state());
        if state(self) != Some(Verification::Pending) { return; }
        // Back already owns the action deadline. Pause between reads so a slow
        // source can show Saving and resume the same digest under that deadline.
        self.verify_source_pass(home, logical, events, VerifyPass::ExitSlice, false, false);
        if state(self) != Some(Verification::Verified) {
            self.acknowledge_work_image(home, ui, logical, newt_reader_ui::SlowWork::Saving,
                events.control, events.action);
        }
    }

    pub(super) fn finish_verification_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>, queue_turns: bool,
    ) -> bool {
        self.finish_verification_core(home, ui, logical, events, queue_turns, true)
    }

    pub(super) fn finish_verification_core(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>, queue_turns: bool,
        record_checkpoint_failure: bool,
    ) -> bool {
        if !self.selection.active() { return !self.selection.selection_blocked(); }
        let Events { queue, control, task, action: trace } = events;
        control.with_open(millis(), |control, _owned| {
            let mut events = Events { queue, control, action: *trace, task: task.reborrow() };
            let sleeping = ui.app.screen == newt_core::app::Screen::Sleeping;
            #[cfg(feature = "hub")]
            let sleeping = sleeping || self.reader_ui.panel == newt_reader_ui::ReaderPanel::Syncing;
            self.verify_source_pass(home, logical, &events, VerifyPass::Foreground, queue_turns, sleeping);
            let mut state = self.session.as_ref().map_or(Verification::Verified, |s| s.verification.state());
            if state == Verification::Changed {
                self.reopen_changed_image(home, ui, logical, &mut events);
                state = self.session.as_ref().map_or(Verification::Verified, |s| s.verification.state());
                if !self.book().is_some_and(|book| book.owner.state.opened()) {
                    if record_checkpoint_failure {
                        self.apply_checkpoint(true, ReadingCommitResult { progress: SaveOutcome::Unconfirmed,
                            destination: SaveOutcome::Unchanged });
                    }
                    return false;
                }
            }
            if state != Verification::Verified {
                self.reader_ui.notice = if events.control.timed_out() && queue_turns {
                    ReaderUiNotice::VerificationTimedOut
                } else if state == Verification::Changed { ReaderUiNotice::BookChanged }
                else if state == Verification::Failed { ReaderUiNotice::VerificationFailed }
                else { self.reader_ui.notice };
                if record_checkpoint_failure {
                    self.apply_checkpoint(true, ReadingCommitResult { progress: SaveOutcome::Unconfirmed,
                        destination: SaveOutcome::Unchanged });
                }
                return false;
            }
            self.commit_verified_image(home, events.action)
        })
    }

    pub(super) fn verify_idle_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &Frame, events: &Events<'_, '_>,
        delay: &mut u32, due: bool,
    ) -> bool {
        if !self.session.as_ref().is_some_and(|s| s.verification.state() == Verification::Pending) {
            self.invalidate_failed_index(home);
            return false;
        }
        // A due checkpoint needs verification even on low battery, when
        // sudden power loss is most likely.
        let optional = ui.displayed.valid
            && ((ui.info.charging_known && ui.info.charging)
                || (ui.info.battery_known && ui.info.battery_percent >= 20));
        if !due && !optional { return false; }
        self.verify_source_pass(home, logical, events, VerifyPass::Idle, false, false);
        let pending = events.queue.pending() || {
            #[cfg(feature = "dev-usb")]
            { home.bus.log.available() > 0 }
            #[cfg(not(feature = "dev-usb"))]
            { false }
        };
        *delay = if pending { 0 } else { 1 };
        match self.session.as_ref().map(|s| s.verification.state()) {
            Some(Verification::Changed) => {
                self.reader_ui.notice = ReaderUiNotice::BookChanged;
                true
            }
            Some(Verification::Failed) => {
                self.reader_ui.notice = ReaderUiNotice::VerificationFailed;
                true
            }
            _ => false,
        }
    }

    pub(super) fn verify_picture_source_image(&mut self, home: &mut Home<'_>, logical: &Frame,
        events: &Events<'_, '_>,
    ) -> bool {
        let Some((state, reused)) = self.session.as_ref().map(|s| (s.verification.state(), s.reused_verified())) else {
            return false;
        };
        if state == Verification::Verified && !reused {
            return true;
        }
        if state == Verification::Verified {
            return self.verify_reused_chapter_image(home, logical, events);
        }
        if state != Verification::Pending {
            return false;
        }
        if self.session.as_ref().is_some_and(|s| s.verification.can_finish_quickly()) {
            // The foreground open owns cancellation. Power stays queued while
            // Back and the open deadline can still stop the digest.
            self.verify_source_pass(home, logical, events, VerifyPass::Foreground, false, true);
            return self.session.as_ref().is_some_and(|s| s.verification.state() == Verification::Verified);
        }
        self.verify_picture_chapter_image(home, logical, events).is_ok()
    }

    /// Authenticate the displayed chapter against `.receipt` when an open kept
    /// `Verification::Verified` across Home->Reopen. Must succeed before either
    /// `resume.pic` or cached `.fibp` pages can be shown on a reused session.
    /// Non-mismatch errors demote cleanly to `Pending` (never `Uninitialized`
    /// or `Changed`) so cancellation/I/O errors never fabricate `BookChanged`.
    #[inline(never)]
    pub(super) fn verify_reused_chapter_image(&mut self, home: &mut Home<'_>, logical: &Frame,
        events: &Events<'_, '_>,
    ) -> bool {
        let res = self.verify_picture_chapter_image(home, logical, events);
        let Some(session) = self.session.as_mut() else { return false; };
        match res {
            Ok(()) => {
                session.clear_reused_verified();
                true
            }
            Err(newt_core::zip_container::Status::Stale) => {
                session.verification.mark_changed();
                session.clear_verified();
                false
            }
            Err(_) => {
                let bytes = session.verified_bytes();
                session.clear_verified();
                // SAFETY: pending context is constructed under Home's SDK loan.
                let hash = unsafe { crate::reader_hash::MbedHasher::new(None) };
                if bytes == 0 || !session.verification.begin_with(bytes, hash) {
                    session.verification.mark_failed();
                }
                false
            }
        }
    }

    #[inline(never)]
    fn verify_picture_chapter_image(&mut self, home: &mut Home<'_>, logical: &Frame,
        events: &Events<'_, '_>,
    ) -> Result<(), newt_core::zip_container::Status> {
        use crate::{reader_pages::ReaderPages, sd_revision::SdRevisionStorage};
        use newt_core::zip_container::Status;
        use newt_native_storage::chapter_cache::ChapterCacheStorage;
        use newt_phased_reader::imported_revision::RevisionPorts;
        let Some(binding) = self.picture_binding_image() else { return Err(Status::NotFound); };
        let (Some(source), Some(session)) = (self.source.as_mut(), self.session.as_mut()) else {
            return Err(Status::NotFound);
        };
        let session = &mut **session;
        let clock = home.bus.board.monotonic_clock();
        let duty = ReaderDuty::new(events.control, &self.cadence, &clock, None, events.action);
        let yielded = || duty.yield_now();
        let allowed = || !duty.cancelled();
        let cancel = Cancel(&allowed);
        let mut release_failed = false;
        let verified = home.with_reader_io(|scope| {
            let mut source_native = scope.card.port(scope.io);
            let mut receipt_native = scope.card.port(scope.io);
            let mut pages_native = scope.card.port(scope.io);
            let session::Session { route, receipt, pages, whole, block, scratch,
                source: state, .. } = session;
            let route = route.lend(&cancel, millis);
            let Ok(mut receipt) = SdRevisionStorage::lend(receipt, &mut receipt_native, &route)
                else { return Err(Status::IoError); };
            let Ok(pages) = ChapterCacheStorage::lend(pages, &mut pages_native, &route)
                else { return Err(Status::IoError); };
            let mut pages = ReaderPages(pages);
            let mut whole = whole.borrow_with_yield(&yielded);
            let mut block = block.borrow_with_yield(&yielded);
            let result = source.with_source(&mut source_native, Some(&cancel), |raw| {
                session::with_source(state, RevisionPorts { source: Some(raw),
                    store: &mut receipt, whole: &mut whole, block: Some(&mut block),
                    scratch }, |revision| {
                    scope.bus.panel.with_parse(|parse| {
                        revision.verify_picture_chapter(&mut pages, &binding.book, binding.anchor.spine, parse, &allowed)
                    }).unwrap_or(Err(Status::OutOfMemory))
                }).unwrap_or(Err(Status::IoError))
            }).unwrap_or(Err(Status::IoError));
            if !pages.0.access().release_for_state() {
                release_failed = true;
                return Err(Status::IoError);
            }
            result
        }).unwrap_or(Err(Status::IoError));
        if release_failed {
            session.note_release_failed();
            session.clear_verified();
        } else if let Ok(language) = verified {
            session.note_language(language);
        }
        self.restore_verified_frame(home, logical, newt_core::frame::FRAME_BYTES);
        verified.map(|_| ())
    }

    #[inline(never)]
    fn restore_verified_frame(&self, home: &mut Home<'_>, logical: &Frame, bytes: usize) {
        let Ok(native) = home.bus.board.frame() else { crate::app_power::stop(); };
        let Ok(native) = native.try_into() else { crate::app_power::stop(); };
        if !frame::restore_native_frame_prefix(logical, native, bytes, self.settings.orientation) {
            crate::app_power::stop();
        }
    }

    fn verify_source_pass(&mut self, home: &mut Home<'_>, logical: &Frame,
        events: &Events<'_, '_>, pass: VerifyPass, queue_turns: bool, ignore_queue: bool,
    ) {
        let (Some(source), Some(session)) = (self.source.as_mut(), self.session.as_mut()) else { return; };
        if session.verification.state() != Verification::Pending { return; }
        let digest = *self.selection.digest();
        let clock = home.bus.board.monotonic_clock();
        let duty = ReaderDuty::new(events.control, &self.cadence, &clock, None, events.action);
        let yielded = || duty.yield_now();
        let idle = pass == VerifyPass::Idle;
        let slice_us = match pass {
            VerifyPass::Idle => 20_000,
            VerifyPass::ExitSlice => 100_000,
            VerifyPass::Foreground => 0,
        };
        let result = home.with_reader_io(|scope| {
            let allowed = || {
                if duty.cancelled() { return false; }
                if !ignore_queue && queue_turns {
                    let back = events.control.back_button() as u8;
                    let stop = events.queue.peek_button().is_some_and(|button|
                        button == back
                        || button == newt_input_policy::Button::Power as u8 || button == 0x80);
                    if stop { return false; }
                } else if !ignore_queue && events.queue.pending() { return false; }
                #[cfg(feature = "dev-usb")]
                if !ignore_queue && !queue_turns && scope.bus.log.available() > 0 { return false; }
                true
            };
            let cancel = Cancel(&allowed);
            let mut native = scope.card.port(scope.io);
            source.with_source(&mut native, Some(&cancel), |raw| {
                scope.bus.panel.with_parse(|scratch| {
                    let began = clock.micros();
                    while session.verification.state() == Verification::Pending && allowed()
                        && (slice_us == 0 || clock.micros().wrapping_sub(began) < slice_us) {
                        let bytes = if idle { scratch.len().min(4096) } else { scratch.len() };
                        session.verification.step_with_update(raw, &digest, &mut scratch[..bytes],
                            &mut || allowed(), &mut |hash, bytes| hash.borrow_with_yield(&yielded).update(bytes));
                    }
                })
            })
        });
        if !matches!(result, Ok(Ok(Ok(())))) { session.verification.mark_failed(); }
        self.invalidate_failed_index(home);
        self.restore_verified_frame(home, logical,
            if idle { 4096 } else { newt_core::frame::FRAME_BYTES });
    }

    #[inline(never)]
    pub(super) fn invalidate_failed_index(&mut self,home:&mut Home<'_>) {
        let Some(session)=self.session.as_mut() else { return; };
        if !matches!(session.verification.state(),Verification::Changed|Verification::Failed) { return; }
        let digest=self.selection.digest();
        let _=home.with_reader_io(|scope| {
            let mut native=scope.card.port(scope.io);
            super::index_invalidation::invalidate_failed_index(session,&mut native,digest,&super::boot::NoCancel,millis)
        });
    }

    pub(super) fn commit_verified_image(&mut self, home: &mut Home<'_>, trace: crate::reader_action::Trace<'_>) -> bool {
        self.commit_verified_admitted_image(home, trace, None, &mut false, &mut false)
    }

    pub(super) fn commit_verified_admitted_image(&mut self, home: &mut Home<'_>,
        trace: crate::reader_action::Trace<'_>, pending: Option<&dyn Fn() -> bool>,
        deferred: &mut bool, entered: &mut bool,
    ) -> bool {
        let verified = self.session.as_ref().is_none_or(|session|
            session.verification.state() == Verification::Verified);
        let verification_pending = self.session.as_ref().is_some_and(|session|
            session.verification.state() == Verification::Pending);
        if !verified { return false; }
        self.with_store_io(home, |this, store, io, log, _board| {
            let mut ready = || pending.is_none_or(|pending| !pending())
                && {
                    #[cfg(feature = "dev-usb")]
                    { pending.is_none() || log.available() == 0 }
                    #[cfg(not(feature = "dev-usb"))]
                    { let _ = log; true }
                };
            let mut admission = newt_core::durable::Admission {
                quiet: Some(&mut ready), entered: false, deferred: false,
            };
            if !admission.ready() { *deferred = true; return false; }
            if this.selection.flags() & flag::COMMIT_OWED != 0 {
                // A retry may follow a card swap, even with a session kept
                // from an earlier read: name only a book this card holds.
                let held = super::boot::book_on_card(store, &this.selection.identity().filename) == Some(true);
                let authority = SleepResumeStore::new(store).load();
                if !admission.ready() { *deferred = true; return false; }
                // Unconfirmed, as a refused write: still owed, not verified.
                if !held { *this.selection.flags_mut() |= flag::SAVE_FAILED; }
                let protected = match authority {
                    Load::Loaded(intent) => intent.book,
                    Load::Empty => 0,
                    _ => { this.saves.set_resume(ResumeIssue::Unavailable); return false; }
                };
                this.saves.set_resume(ResumeIssue::None);
                if !held { return false; }
                let committed = {
                    let _commit = trace.scope(crate::reader_action::ActionStage::SelectionCommit);
                    this.selection.commit_selection(store, &mut || verified, protected,
                        pending.map(|_| &mut admission))
                };
                *entered = admission.entered;
                if !committed { *deferred = admission.deferred; return false; }
                // The same transition runs after deferred verification and
                // failed-commit retries, before either can checkpoint this D.
                this.checkpoint.selection_committed(store, this.selection.digest(),
                    this.saves.page_unconfirmed(), this.saves.destination_unconfirmed());
            }
            let source_exists = this.source.is_some();
            let generation = &mut this.cover_generation;
            let memory = &this.memory;
            let session = &mut this.session;
            let mut card = CardObservation {
                reading_state_unavailable: &mut |store| newt_core::reading_stats_store::StatsBackend::reading_state_unavailable(store),
                card_absent: &mut |_| source_exists && matches!(io.port().stat("/newt-sd/Newt/Books", false), Err(IoError::Unavailable)),
                count_denied_if_session: &mut |_| {
                    if let Some(session) = session.as_mut() {
                        let position = memory.external().and_then(|memory| {
                            let view = memory.view();
                            let reader = &view.reader;
                            reader.opened().then(|| Position { spine: reader.info().spine,
                                spines: reader.selection().spines, verified })
                        });
                        session.verification.with_producer_visit(|ledger, view| {
                            let mut visit = ProducerVisit::from_parts(ledger, *view, Admission::Denied, true);
                            visit.deny_admission(position);
                            *view = visit.into_parts().0;
                        });
                    }
                },
                home_cover_changed: &mut |_| *generation = generation.wrapping_add(1),
            };
            let ready = this.selection.reconcile_verified_selection(store, &mut || verified, &mut || verification_pending, &mut card);
            if !admission.ready() { *deferred = true; return false; }
            ready
        }).unwrap_or(false)
    }
}
