// SPDX-License-Identifier: MIT
//! Loading, absent-card and unavailable shelf compositions.
use crate::*;
use newt_system_ui::{PAGE_BODY_TOP, PAGE_LEFT, PAGE_WIDTH};

/// Compose the common page first. Only a live shelf needs further painting.
pub(crate) fn render_page(
    catalog: Option<&Catalog>, state: &LibraryUiState<'_>,
    frame: &mut Frame, bar: &SystemBar, targets: &mut impl HitTargetSink,
) -> bool {
    let buttons = buttons(catalog, state);
    let mut page = SystemPage::primary(Some(frame), bar, buttons, Some(b"Books"), targets);
    let (heading, body, hint): (&[u8], &[u8], Option<&[u8]>) = if state.loading {
        (b"Loading your library", b"Looking for books on your card.", None)
    } else if state.no_card {
        (b"No SD card", b"Insert the card to see your books.", Some(b"Open reads the built-in sample instead."))
    } else if catalog.is_none_or(|c| c.status() != LibraryStatus::Ok) {
        (b"Books are unavailable", b"The card could not be read.", state.message.is_none().then_some(b"Original books have not been changed."))
    } else if catalog.is_some_and(|c| c.size() == 0) && !state.add_books_available {
        (b"Your shelf is empty", b"Add EPUB books anywhere on your card.", Some(b"Back returns to Home."))
    } else {
        return false;
    };
    let c = page.canvas();
    c.text(PAGE_LEFT, PAGE_BODY_TOP + 24, Some(heading), 28, true, PAGE_WIDTH, true);
    c.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 78, Some(body), 24, PAGE_WIDTH, PAGE_BODY_TOP + 224);
    c.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 271, hint, 21, PAGE_WIDTH, PAGE_BODY_TOP + 424);
    if let Some(note) = note(catalog, state) {
        c.text(PAGE_LEFT, SHELF.note_top, Some(note), 18, false, PAGE_WIDTH, true);
    }
    if let Some(label) = buttons.confirm {
        page.confirm_row(label, || PAGE_BODY_TOP + 440);
    }
    true
}
