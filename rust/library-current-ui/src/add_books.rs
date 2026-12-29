// SPDX-License-Identifier: MIT
use crate::{AddBooksPage, Frame, SystemBar, SystemButtons, SystemPage};
use newt_system_ui::{PAGE_BODY_TOP, PAGE_LEFT, PAGE_WIDTH};

pub fn render_add_books(page: AddBooksPage, frame: &mut Frame, bar: &SystemBar) {
    render_add_books_to(page, frame, bar, &mut ());
}

pub fn render_add_books_to(page: AddBooksPage, frame: &mut Frame, bar: &SystemBar,
    targets: &mut impl newt_system_ui::HitTargetSink,
) {
    let confirm = match page {
        AddBooksPage::Ready | AddBooksPage::SaveUnconfirmed => b"Start".as_slice(),
        AddBooksPage::Paused | AddBooksPage::Charge => b"Try again".as_slice(),
    };
    let buttons = SystemButtons::back_confirm(b"Back", Some(confirm));
    let mut page_ui = SystemPage::primary(Some(frame), bar, buttons, Some(b"Add books"), targets);
    draw_add_books_body(page, page_ui.canvas());
    page_ui.confirm_row(confirm, || PAGE_BODY_TOP + 510);
}

/// The same guidance appears before entry and during a timed return to Books.
pub fn draw_add_books_body(page: AddBooksPage, c: &mut newt_system_ui::UiCanvas<'_>) {
    match page {
        AddBooksPage::Ready | AddBooksPage::SaveUnconfirmed => {
            c.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 2, Some(b"Send books from a phone or computer. Newt opens its own Wi-Fi network for them to join."), 24, PAGE_WIDTH, PAGE_BODY_TOP + 138);
            c.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 160, Some(newt_core::settings_contract::NETWORK_HELP.add_books_start), 24, PAGE_WIDTH, PAGE_BODY_TOP + 271);
            if page == AddBooksPage::SaveUnconfirmed {
                c.text(PAGE_LEFT, PAGE_BODY_TOP + 328, Some(b"Save unconfirmed. Add books not started."), 18, true, PAGE_WIDTH, true);
                c.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 372, Some(b"Open your book and go back to save again."), 21, PAGE_WIDTH, PAGE_BODY_TOP + 484);
            } else {
                c.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 330, Some(b"You can also copy EPUB books anywhere on the card."), 21, PAGE_WIDTH, PAGE_BODY_TOP + 484);
            }
        }
        AddBooksPage::Paused => {
            c.text(PAGE_LEFT, PAGE_BODY_TOP + 2, Some(b"Paused"), 28, true, PAGE_WIDTH, true);
            c.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 59, Some(b"Newt couldn't read part of the card, so Add books didn't start."), 24, PAGE_WIDTH, PAGE_BODY_TOP + 279);
            c.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 303, Some(b"Check the SD card and try again."), 21, PAGE_WIDTH, PAGE_BODY_TOP + 494);
        }
        AddBooksPage::Charge => {
            c.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 2, Some(b"Charge your Newt to at least 15% and try again."), 24, PAGE_WIDTH, PAGE_BODY_TOP + 179);
            c.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 169, Some(b"If the battery level is blank, restart your Newt and try again."), 21, PAGE_WIDTH, PAGE_BODY_TOP + 344);
        }
    }
}
