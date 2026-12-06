// SPDX-License-Identifier: MIT
use crate::{AddBooksPage, Frame, SystemBar, SystemButtons, SystemPage};

pub fn render_add_books(page: AddBooksPage, frame: &mut Frame, bar: &SystemBar) {
    let confirm = match page {
        AddBooksPage::Ready | AddBooksPage::SaveUnconfirmed => Some(b"Start".as_slice()),
        AddBooksPage::Paused | AddBooksPage::Charge => Some(b"Try again".as_slice()),
    };
    let buttons = SystemButtons { back: Some(b"Back"), confirm, ..SystemButtons::default() };
    let mut page_ui = SystemPage::new(Some(frame), bar, buttons, Some(b"Add books"));
    let c = page_ui.canvas();
    match page {
        AddBooksPage::Ready | AddBooksPage::SaveUnconfirmed => {
            c.paragraph(50, 148, Some(b"Send books from a phone or computer. Newt opens its own Wi-Fi network for them to join."), 24, 428, 284);
            c.paragraph(50, 306, Some(b"Newt saves your place and restarts first."), 24, 428, 417);
            if page == AddBooksPage::SaveUnconfirmed {
                c.text(50, 474, Some(b"Save unconfirmed. Add books not started."), 18, true, 428, true);
                c.paragraph(50, 518, Some(b"Open your book and go back to save again."), 21, 428, 630);
            } else {
                c.paragraph(50, 476, Some(b"You can also copy EPUB books anywhere on the card."), 21, 428, 630);
            }
        }
        AddBooksPage::Paused => {
            c.text(50, 148, Some(b"Paused"), 28, true, 428, true);
            c.paragraph(50, 205, Some(b"Newt couldn't read part of the card, so Add books didn't start."), 24, 428, 425);
            c.paragraph(50, 449, Some(b"Check the SD card and try again."), 21, 428, 640);
        }
        AddBooksPage::Charge => {
            c.paragraph(50, 148, Some(b"Charge your Newt to at least 15% and try again."), 24, 428, 325);
            c.paragraph(50, 315, Some(b"If the battery level is blank, restart your Newt and try again."), 21, 428, 490);
        }
    }
}
