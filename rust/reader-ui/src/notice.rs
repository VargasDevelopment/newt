// SPDX-License-Identifier: MIT
use crate::{Frame, ReaderPanel, ReaderUiNotice, ReaderUiState, SavedPlaceFallback, UiCanvas, ViewSettings};

#[cfg(feature = "hub-demo")]
use crate::chrome::hub_sync_notice_text;

const DISMISS_MS: u32 = 3_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PageNoticePaint(Option<(ReaderUiNotice, u32)>);

pub enum PageNoticeAction {
    Inactive,
    Waiting,
    Repaint(Option<[u8; 32]>),
}

impl ReaderUiNotice {
    pub(crate) fn page_text(self) -> Option<&'static [u8]> {
        Some(match self {
            Self::BookChanged => b"Book changed. Reopened.",
            Self::VerificationTimedOut => b"Book check timed out. Press again.",
            Self::SavedPlaceChapter =>
                b"Couldn't find your saved place. Opened at the start of the chapter. Your saved place is kept.",
            Self::SavedPlaceBook =>
                b"Couldn't find your saved place. Opened at the start of the book. Your saved place is kept.",
            Self::SavedPlaceApproximate => b"Opened near your saved place.",
            _ => return None,
        })
    }
}

impl ReaderUiState {
    pub fn note_saved_place_open(&mut self, fallback: Option<SavedPlaceFallback>) {
        self.notice_paint = PageNoticePaint::default();
        self.restoration_ack = None;
        if self.notice != ReaderUiNotice::None { return; }
        self.notice = match fallback {
            Some(SavedPlaceFallback::Chapter) => ReaderUiNotice::SavedPlaceChapter,
            Some(SavedPlaceFallback::Book) => ReaderUiNotice::SavedPlaceBook,
            Some(SavedPlaceFallback::Approximate) => ReaderUiNotice::SavedPlaceApproximate,
            _ => ReaderUiNotice::None,
        };
    }

    fn visible_page_notice(&self, ready: bool) -> Option<&'static [u8]> {
        if ready && self.panel == ReaderPanel::Page { self.notice.page_text() } else { None }
    }

    /// Count from the completed refresh, even if the same page repaints.
    pub fn note_page_painted(&mut self, ready: bool, now: u32) {
        if self.visible_page_notice(ready).is_none() {
            self.notice_paint.0 = None;
        } else if !self.notice_paint.0.is_some_and(|(notice, _)| notice == self.notice) {
            self.notice_paint.0 = Some((self.notice, now));
        }
    }

    pub fn take_restoration_ack(&mut self) -> Option<[u8; 32]> {
        if self.notice_paint.0.is_some_and(|(notice, _)| notice == ReaderUiNotice::SavedPlaceApproximate) {
            self.restoration_ack.take()
        } else {
            None
        }
    }

    pub fn page_notice_action(&mut self, now: u32) -> PageNoticeAction {
        let Some((notice, shown)) = self.notice_paint.0 else { return PageNoticeAction::Inactive };
        if self.panel != ReaderPanel::Page {
            self.notice_paint.0 = None;
            return PageNoticeAction::Inactive;
        }
        // A press at the end of a book can clear a notice without turning the page.
        if notice == self.notice {
            if now.wrapping_sub(shown) < DISMISS_MS { return PageNoticeAction::Waiting; }
            self.notice = ReaderUiNotice::None;
        }
        let acknowledgement = self.take_restoration_ack();
        self.notice_paint.0 = None;
        PageNoticeAction::Repaint(acknowledgement)
    }
}

pub fn render_page_notice(
    ui: &ReaderUiState, settings: ViewSettings, ready: bool, frame: &mut Frame,
) {
    let geometry = newt_core::preferences::geometry(settings);
    let (w, h, m, bottom) = (i32::from(geometry.width), i32::from(geometry.height),
        i32::from(geometry.margin), i32::from(geometry.content_bottom));

    let line = ui.visible_page_notice(ready);
    #[cfg(feature = "hub-demo")]
    let hub_line = if ready && ui.panel == ReaderPanel::Page { hub_sync_notice_text(ui.notice) } else { None };
    #[cfg(feature = "hub-demo")]
    let line = line.or(hub_line);
    if let Some(line) = line {
        let card_x = (m - 4).max(12);
        let card_w = w - 2 * card_x;
        let text_w = card_w - 28;
        let rows = newt_ui_canvas::paragraph_rows(Some(line), 21, text_w);
        #[cfg(feature = "hub-demo")]
        let rows = if hub_line.is_some() { rows.clamp(1, 4) } else { rows };
        let card_h = 16 + rows * 30;
        let card_y = bottom - card_h - 4;
        let mut canvas = UiCanvas::new(Some(frame), w, h);
        canvas.panel(card_x, card_y, card_w, card_h);
        canvas.clip(card_x, card_y, card_w, card_h);
        canvas.fixed_complete_paragraph(
            card_x + 14, card_y + 10, Some(line), 21, text_w, card_y + card_h - 4,
        );
    } else if !ready && ui.notice == ReaderUiNotice::VerificationFailed {
        let mut canvas = UiCanvas::new(Some(frame), w, h);
        canvas.fixed_complete_paragraph(
            m, bottom - 64, Some(b"Could not check book. Press Back to reopen."),
            21, w - 2 * m, bottom,
        );
    }
}
