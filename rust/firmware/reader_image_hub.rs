// SPDX-License-Identifier: MIT
//! The Hub's loan in the reading boot: one sitting over a book's record
//! between two draws, with no key and no network. The shown page is back in
//! the display frame before this returns, so any paint may follow.
use super::*;
use crate::{app_image::Home, app_runtime::display::DisplayReceipt, home_startup::CardPort};
use newt_core::frame::Frame;
use newt_native_io::OsNative;
use newt_native_storage::{hub_loan::{self, ReadingRoom}, reading_state::StateFacts};

impl Runtime {
    /// `displayed` is what the panel shows: only a page that can be painted
    /// back is replaced. A composed page is refused too: the next paint takes
    /// it from the frame.
    pub fn with_hub_room<R>(&mut self, home: &mut Home<'_>, displayed: &DisplayReceipt, logical: &Frame,
        sit: impl FnOnce(&mut OsNative<'_>, &mut StateFacts, ReadingRoom<'_>) -> R,
    ) -> Sat<R> {
        let mut sit = Some(sit);
        let mut out = None;
        match self.with_hub_room_dyn(home, displayed, logical, &mut |native, facts, room| {
            if let Some(sit) = sit.take() {
                out = Some(sit(native, facts, room));
            }
        }) {
            Sat::Done(()) => out.map_or(Sat::Refused, Sat::Done),
            Sat::Lost => Sat::Lost,
            Sat::Refused => Sat::Refused,
        }
    }

    #[inline(never)]
    fn with_hub_room_dyn(&mut self, home: &mut Home<'_>, displayed: &DisplayReceipt, logical: &Frame,
        sit: &mut dyn FnMut(&mut OsNative<'_>, &mut StateFacts, ReadingRoom<'_>),
    ) -> Sat<()> {
        if newt_native_io::close_lost() || !displayed.valid || displayed.grayscale || displayed.composed { return Sat::Refused; }
        let lent = home.with_reader_io(|scope| {
            let mut native = scope.card.port(scope.io);
            // The release may close more than Pages and still say it was clean (a
            // legacy record's copy, chapter_cache's adopt_legacy), so ask again.
            if let Some(session) = self.session.as_mut()
                && (session.release_for_hub(&mut native, &boot::NoCancel, millis) != Ok(true)
                    || newt_native_io::close_lost()) { return None; }
            Some(newt_reader_ui::with_restored_frame(scope.bus.panel, logical, displayed.orientation(),
                |loan| hub_loan::reading(loan, |room| sit(&mut native, scope.facts, room))))
        });
        match lent {
            // The page is not in the frame: nothing may paint over it.
            Ok(Some(Err(_))) => crate::app_power::stop(),
            Ok(Some(Ok(Ok(Some(()))))) if newt_native_io::close_lost() => Sat::Lost,
            Ok(Some(Ok(Ok(Some(()))))) => Sat::Done(()),
            _ => Sat::Refused,
        }
    }
}

/// How a sitting in the Hub's loan ended.
#[derive(Debug)]
pub enum Sat<R> {
    /// It did not run, and nothing was read or written: no card, no file to
    /// spare, a card close lost in this boot, or no frame to lend.
    Refused,
    /// It ran, and a card close was lost in it, the Hub record's own too:
    /// what it did is not confirmed. Each step it saved is on the card for
    /// the next pass.
    Lost,
    Done(R),
}
