// SPDX-License-Identifier: MIT
//! Existing loading, absent-card and unavailable shelf compositions.
use crate::*;
use newt_system_ui::{SYSTEM_BODY_TOP, SYSTEM_CONTENT_LEFT, SYSTEM_CONTENT_WIDTH};
pub(crate) fn render_status(catalog: Option<&Catalog>, state: &LibraryUiState<'_>,
    frame: &mut Frame, bar: &SystemBar, targets: &mut impl HitTargetSink,
) -> bool {
    let count = catalog.map_or(0, Catalog::size);
    if !state.loading && !state.no_card && catalog.is_some_and(|c| c.status() == LibraryStatus::Ok) && (count != 0 || state.add_books_available) {
        return false;
    }
    drop(SystemPage::new_with_targets(frame, bar, buttons(catalog, state), Some(b"Books"), targets));
    if state.loading {
        let c = &mut shelf_canvas(frame);
        c.text(SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 24, Some(b"Loading your library"), 28, true, SYSTEM_CONTENT_WIDTH, true);
        c.paragraph(
            SYSTEM_CONTENT_LEFT,
            SYSTEM_BODY_TOP + 78,
            Some(b"Looking for books on your card."),
            24,
            SYSTEM_CONTENT_WIDTH,
            SYSTEM_BODY_TOP + 224,
        );
    } else if state.no_card {
        let c = &mut shelf_canvas(frame);
        c.text(SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 24, Some(b"No SD card"), 28, true, SYSTEM_CONTENT_WIDTH, true);
        c.paragraph(
            SYSTEM_CONTENT_LEFT,
            SYSTEM_BODY_TOP + 78,
            Some(b"Insert the card to see your books."),
            24,
            SYSTEM_CONTENT_WIDTH,
            SYSTEM_BODY_TOP + 224,
        );
        c.paragraph(
            SYSTEM_CONTENT_LEFT,
            SYSTEM_BODY_TOP + 271,
            Some(b"Open reads the built-in sample instead."),
            21,
            SYSTEM_CONTENT_WIDTH,
            SYSTEM_BODY_TOP + 424,
        );
    } else if catalog.is_none_or(|c| c.status() != LibraryStatus::Ok) || count == 0 {
        let c = &mut shelf_canvas(frame);
        let empty = catalog.is_some_and(|c| c.status() == LibraryStatus::Ok);
        c.text(
            SYSTEM_CONTENT_LEFT,
            SYSTEM_BODY_TOP + 24,
            Some(if empty {
                b"Your shelf is empty"
            } else {
                b"Books are unavailable"
            }),
            28,
            true,
            SYSTEM_CONTENT_WIDTH,
            true,
        );
        c.paragraph(
            SYSTEM_CONTENT_LEFT,
            SYSTEM_BODY_TOP + 78,
            Some(if empty {
                b"Add EPUB books anywhere on your card."
            } else {
                b"The card could not be read."
            }),
            24,
            SYSTEM_CONTENT_WIDTH,
            SYSTEM_BODY_TOP + 224,
        );
        c.paragraph(
            SYSTEM_CONTENT_LEFT,
            SYSTEM_BODY_TOP + 271,
            Some(if empty {
                b"Back returns to Home."
            } else {
                b"Original books have not been changed."
            }),
            21,
            SYSTEM_CONTENT_WIDTH,
            SYSTEM_BODY_TOP + 424,
        );
    }
    if let Some(note) = note(catalog, state) {
        shelf_canvas(frame).text(SHELF.left, SHELF.note_top, Some(note), 18, false, SHELF.width, true);
    }
    true
}
