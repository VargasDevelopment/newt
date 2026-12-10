// SPDX-License-Identifier: MIT
use crate::{AddBooksPage, Frame, SystemBar, SystemButtons, SystemPage};
use newt_system_ui::{SYSTEM_BODY_TOP, SYSTEM_CONTENT_LEFT, SYSTEM_CONTENT_WIDTH};

pub fn render_add_books(page: AddBooksPage, frame: &mut Frame, bar: &SystemBar) {
    render_add_books_to(page, frame, bar, &mut ());
}

pub fn render_add_books_to(page: AddBooksPage, frame: &mut Frame, bar: &SystemBar,
    targets: &mut impl newt_system_ui::HitTargetSink,
) {
    let confirm = match page {
        AddBooksPage::Ready | AddBooksPage::SaveUnconfirmed => Some(b"Start".as_slice()),
        AddBooksPage::Paused | AddBooksPage::Charge => Some(b"Try again".as_slice()),
    };
    let buttons = SystemButtons::back_confirm(b"Back", confirm);
    let mut page_ui = SystemPage::collect(Some(frame), bar, buttons, Some(b"Add books"), targets);
    let c = page_ui.canvas();
    match page {
        AddBooksPage::Ready | AddBooksPage::SaveUnconfirmed => {
            c.paragraph(SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 2, Some(b"Send books from a phone or computer. Newt opens its own Wi-Fi network for them to join."), 24, SYSTEM_CONTENT_WIDTH, SYSTEM_BODY_TOP + 138);
            c.paragraph(SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 160, Some(b"Newt saves your place and restarts first."), 24, SYSTEM_CONTENT_WIDTH, SYSTEM_BODY_TOP + 271);
            if page == AddBooksPage::SaveUnconfirmed {
                c.text(SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 328, Some(b"Save unconfirmed. Add books not started."), 18, true, SYSTEM_CONTENT_WIDTH, true);
                c.paragraph(SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 372, Some(b"Open your book and go back to save again."), 21, SYSTEM_CONTENT_WIDTH, SYSTEM_BODY_TOP + 484);
            } else {
                c.paragraph(SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 330, Some(b"You can also copy EPUB books anywhere on the card."), 21, SYSTEM_CONTENT_WIDTH, SYSTEM_BODY_TOP + 484);
            }
        }
        AddBooksPage::Paused => {
            c.text(SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 2, Some(b"Paused"), 28, true, SYSTEM_CONTENT_WIDTH, true);
            c.paragraph(SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 59, Some(b"Newt couldn't read part of the card, so Add books didn't start."), 24, SYSTEM_CONTENT_WIDTH, SYSTEM_BODY_TOP + 279);
            c.paragraph(SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 303, Some(b"Check the SD card and try again."), 21, SYSTEM_CONTENT_WIDTH, SYSTEM_BODY_TOP + 494);
        }
        AddBooksPage::Charge => {
            c.paragraph(SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 2, Some(b"Charge your Newt to at least 15% and try again."), 24, SYSTEM_CONTENT_WIDTH, SYSTEM_BODY_TOP + 179);
            c.paragraph(SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 169, Some(b"If the battery level is blank, restart your Newt and try again."), 21, SYSTEM_CONTENT_WIDTH, SYSTEM_BODY_TOP + 344);
        }
    }
}
