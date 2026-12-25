//! Exercise the selected device's real primary page, including touch Back.
use crate::shelf_layout::{COUNTER_HEIGHT, COUNTER_WIDTH, SHELF, TITLE_BAND_BOTTOM};
use newt_core::frame::{FRAME_BYTES, INPUT_CAPS, SCREEN};
use newt_system_ui::{PAGE_BODY_TOP, PAGE_CLIP};

const BACK: usize = INPUT_CAPS.has_touch() as usize;

#[test]
fn shelf_fits_the_primary_page() {
    let origins = [0, 1, 2, 3].map(|slot| SHELF.origin(slot));
    if INPUT_CAPS.has_touch() {
        assert_eq!(origins, [(86, 166), (322, 166), (86, 398), (322, 398)]);
        assert_eq!((SHELF.left, SHELF.right(), SHELF.rule_top, SHELF.title_top, SHELF.text_bottom),
                   (36, 516, 638, 650, 760));
        assert!(SHELF.right() - COUNTER_WIDTH > 128);
    } else {
        assert_eq!(origins, [(74, 138), (310, 138), (74, 370), (310, 370)]);
        assert_eq!((SHELF.left, SHELF.right(), SHELF.rule_top, SHELF.title_top, SHELF.text_bottom),
                   (26, 502, 610, 622, 748));
    }
    assert!(SHELF.counter_top + COUNTER_HEIGHT <= PAGE_BODY_TOP);
    assert!(SHELF.grid_top - 5 >= PAGE_BODY_TOP);
    assert_eq!(origins[3].1 + TITLE_BAND_BOTTOM, SHELF.rule_top - 14);
    assert!(origins[0].0 - 24 >= SHELF.left && origins[1].0 - 24 + 192 <= SHELF.right());
    assert!(SHELF.body_top + 56 <= SHELF.text_bottom);
    assert!(SHELF.noted_title_bottom <= SHELF.note_top && SHELF.note_top + 22 <= SHELF.text_bottom);
    assert_eq!(SHELF.title_top + SHELF.details_clear(), i32::from(SCREEN.footer_top()));
}

#[test]
fn cover_targets_match_the_drawn_tile_bounds() {
    use crate::{Frame, HitTargetSink, draw_cover_panel, shelf_canvas};
    use newt_core::hit_target::{HitTarget, HitTargets};

    let width = usize::from(SCREEN.width);
    let mut targets = HitTargets::<4>::new(SCREEN);
    for slot in 0..4 {
        let mut frame: Frame = [0; FRAME_BYTES];
        let mut canvas = shelf_canvas(&mut frame);
        let tile = SHELF.tile(slot);
        draw_cover_panel(&mut canvas, tile);
        targets.record(PAGE_CLIP, tile, crate::Action::Activate, Some(slot as u8));

        let bounds = targets.as_slice()[slot].rect;
        let ink = (0..SCREEN.height).flat_map(|y| (0..SCREEN.width).map(move |x| (x, y)))
            .filter(|&(x, y)| frame[(usize::from(y) * width + usize::from(x)) / 8] & (0x80 >> (x % 8)) != 0);
        let (left, top, right, bottom) = ink.fold(
            (u16::MAX, u16::MAX, 0, 0),
            |(left, top, right, bottom), (x, y)| (left.min(x), top.min(y), right.max(x + 1), bottom.max(y + 1)),
        );
        assert!(left < right && top < bottom);
        assert_eq!((bounds.left, bounds.top, bounds.right, bounds.bottom), (left, top, right, bottom));
        assert_eq!(targets.as_slice()[slot], HitTarget::new(
            bounds, crate::Action::Activate, Some(slot as u8),
        ));
    }
}

struct NoFiles;

impl crate::Files for NoFiles {
    fn open(&mut self, _: &[u8], _: bool) -> i32 { -1 }
    fn read(&mut self, _: i32, _: u32, _: &mut [u8]) -> bool { false }
    fn write(&mut self, _: i32, _: u32, _: &[u8]) -> bool { false }
    fn size(&mut self, _: i32) -> i64 { -1 }
    fn close(&mut self, _: i32) -> bool { false }
    fn make_folder(&mut self, _: &[u8]) -> bool { false }
    fn remove(&mut self, _: &[u8]) -> bool { false }
}

#[test]
fn render_replaces_targets_for_short_pages_and_statuses() {
    use crate::{
        Catalog, Frame, LibraryStatus, LibraryUiState, SystemBar,
        paint_without_files_with_targets, render_with_targets,
    };
    use newt_core::{
        frame::{FRAME_BYTES, LayoutRect, SCREEN},
        hit_target::{HitTarget, HitTargets},
    };
    use newt_library_current::Added;

    let mut catalog = Catalog::default();
    for name in [b"a.epub\0", b"b.epub\0", b"c.epub\0", b"d.epub\0", b"e.epub\0"] {
        assert_eq!(catalog.add(name, 1024, None, false), Added::Listed);
    }
    assert_eq!(catalog.finish(), LibraryStatus::Ok);
    let mut empty = Catalog::default();
    assert_eq!(empty.finish(), LibraryStatus::Ok);
    let mut frame: Frame = [0; FRAME_BYTES];
    let bar = SystemBar::default();
    let mut targets = HitTargets::<5>::new(SCREEN);
    let expected = [0, 1, 2, 3].map(|slot| {
        let (x, y) = SHELF.origin(usize::from(slot));
        HitTarget::new(
            LayoutRect {
                left: x as u16,
                top: y as u16,
                right: (x + crate::COVER_WIDTH) as u16,
                bottom: (y + crate::COVER_HEIGHT) as u16,
            },
            crate::Action::Activate,
            Some(slot),
        )
    });

    for (generation, selected, add_books_available, count) in [
        (1, 0, false, 4), (2, 4, false, 1), (3, 0, true, 4), (4, 4, true, 2),
    ] {
        let state = LibraryUiState { selected, add_books_available, ..LibraryUiState::default() };
        render_with_targets(
            Some(&mut catalog), &mut NoFiles, &state, Some(&mut frame), &bar, None, &mut targets, generation,
        );
        assert_eq!(targets.generation(), generation);
        if INPUT_CAPS.has_touch() {
            assert_eq!(targets.as_slice()[0], HitTarget::new(
                LayoutRect { left: 0, top: 0, right: 128, bottom: 152 },
                crate::Action::Back, None,
            ));
        }
        assert_eq!(&targets.as_slice()[BACK..], &expected[..count]);
        assert!(!targets.overflowed());
    }

    for (state, has_frame, has_catalog) in [
        (LibraryUiState { no_card: true, ..LibraryUiState::default() }, true, true),
        (LibraryUiState { loading: true, ..LibraryUiState::default() }, true, true),
        (LibraryUiState::default(), false, true),
        (LibraryUiState::default(), true, false),
    ] {
        let generation = targets.generation() + 1;
        render_with_targets(
            Some(&mut catalog), &mut NoFiles, &LibraryUiState::default(), Some(&mut frame),
            &bar, None, &mut targets, generation,
        );
        render_with_targets(
            has_catalog.then_some(&mut catalog), &mut NoFiles, &state, has_frame.then_some(&mut frame),
            &bar, None, &mut targets, generation + 1,
        );
        assert_eq!(targets.generation(), generation + 1);
        assert_eq!(targets.as_slice().len(), if has_frame { BACK * (1 + usize::from(state.no_card)) } else { 0 });
    }

    for add_books_available in [true, false] {
        let generation = targets.generation() + 1;
        let state = LibraryUiState { add_books_available, ..LibraryUiState::default() };
        render_with_targets(
            Some(&mut empty), &mut NoFiles, &state, Some(&mut frame), &bar, None, &mut targets, generation,
        );
        assert_eq!(&targets.as_slice()[BACK..], &expected[..usize::from(add_books_available)]);
    }

    let mut small = HitTargets::<2>::new(SCREEN);
    render_with_targets(
        Some(&mut catalog), &mut NoFiles, &LibraryUiState::default(), Some(&mut frame),
        &bar, None, &mut small, 20,
    );
    assert!(small.overflowed());
    assert_eq!(&small.as_slice()[BACK..], &expected[..2 - BACK]);
    let mut no_card = LibraryUiState { no_card: true, painted_focus: 3, ..LibraryUiState::default() };
    assert!(paint_without_files_with_targets(&mut no_card, Some(&mut frame), &bar, &mut small, 21));
    assert_eq!(small.generation(), 21);
    assert_eq!(small.as_slice().len(), 2 * BACK);
    if INPUT_CAPS.has_touch() {
        assert_eq!(small.as_slice()[1].action, crate::Action::Activate);
        assert_eq!(small.as_slice()[1].index, None);
    }
    assert!(!small.overflowed());
    assert_eq!(no_card.painted_focus, 0);
}

#[test]
fn direct_selection_translates_visible_slots_and_skips_focus_paint() {
    use crate::{Action, Catalog, LibraryIntent, LibraryUiState, LibraryStatus, SystemBar, dispatch, paint_with_targets};
    use newt_core::{frame::{FRAME_BYTES, SCREEN}, hit_target::HitTargets};

    let mut catalog = Catalog::default();
    for name in [b"a.epub\0", b"b.epub\0", b"c.epub\0", b"d.epub\0", b"e.epub\0"] {
        catalog.add(name, 1024, None, false);
    }
    assert_eq!(catalog.finish(), LibraryStatus::Ok);
    let count = catalog.size();
    let mut state = LibraryUiState { add_books_available: true, ..LibraryUiState::default() };
    let mut targets = HitTargets::<16>::new(SCREEN);
    let mut frame = [0; FRAME_BYTES];
    let bar = SystemBar::default();

    assert!(paint_with_targets(Some(&mut catalog), &mut NoFiles, &mut state, Some(&mut frame), &bar, None, &mut targets, 1));
    let frame_before = frame;
    assert!(targets.as_slice()[BACK].index.is_some_and(|slot| state.select_slot(count, slot)));
    assert_eq!(dispatch(&mut state, count, Action::Activate, bar.modality), LibraryIntent::AddBooks);
    assert_eq!(frame, frame_before);
    assert!(!state.focus_pending);

    state.selected = 3;
    state.add_books_focused = false;
    assert!(paint_with_targets(Some(&mut catalog), &mut NoFiles, &mut state, Some(&mut frame), &bar, None, &mut targets, 2));
    assert_eq!(targets.as_slice().len(), 2 + BACK);
    assert!(!state.select_slot(count, 2));
    assert_eq!(dispatch(&mut state, count, Action::Next, bar.modality), LibraryIntent::Repaint);
    assert!(paint_with_targets(Some(&mut catalog), &mut NoFiles, &mut state, Some(&mut frame), &bar, None, &mut targets, 3));
    assert_eq!(targets.generation(), 3);
    let frame_before = frame;
    assert!(targets.as_slice()[BACK].index.is_some_and(|slot| state.select_slot(count, slot)));
    assert_eq!(dispatch(&mut state, count, Action::Activate, bar.modality), LibraryIntent::Open);
    assert_eq!(state.selected, 3);
    assert_eq!(frame, frame_before);

    state.no_card = true;
    assert!(!state.select_slot(count, 0));
}

#[test]
fn touch_pages_whole_shelves_without_wrapping() {
    use crate::{Action, Catalog, Frame, LibraryIntent, LibraryStatus, LibraryUiState, SystemBar,
        dispatch, render_with_targets};
    use crate::{PAGER_BOTTOM, PAGER_TARGET, PAGER_TOP};
    use newt_core::{frame::{InteractionModality, LayoutRect, RuntimeModality}, hit_target::HitTargets};

    let mut catalog = Catalog::default();
    for name in [b"a.epub\0", b"b.epub\0", b"c.epub\0", b"d.epub\0", b"e.epub\0", b"f.epub\0", b"g.epub\0"] {
        catalog.add(name, 1024, None, false);
    }
    assert_eq!(catalog.finish(), LibraryStatus::Ok);
    let count = catalog.size();
    let bar = SystemBar { modality: RuntimeModality::new(InteractionModality::TouchDirect), ..SystemBar::default() };
    let mut frame: Frame = [0; FRAME_BYTES];
    let mut targets = HitTargets::<16>::new(SCREEN);
    // Add Books takes the first slot: shelves of Add + 3 books, then 4 books.
    let mut state = LibraryUiState { add_books_available: true, add_books_focused: true, ..LibraryUiState::default() };
    let pager = |action| {
        let x = if action == Action::Next { PAGE_CLIP.x + PAGE_CLIP.width - PAGER_TARGET } else { PAGE_CLIP.x };
        LayoutRect { left: x as u16, top: PAGER_TOP as u16, right: (x + PAGER_TARGET) as u16, bottom: PAGER_BOTTOM as u16 }
    };
    let mut shown = |state: &LibraryUiState<'_>, generation| {
        render_with_targets(Some(&mut catalog), &mut NoFiles, state, Some(&mut frame), &bar, None, &mut targets, generation);
        assert!(!targets.overflowed());
        let mut sides = [false; 2];
        for target in targets.as_slice().iter().filter(|t| t.index.is_none() && t.action != Action::Back) {
            assert_eq!(target.rect, pager(target.action));
            sides[usize::from(target.action == Action::Next)] = true;
        }
        sides
    };
    // X3's modality cannot be touch: its shelf never draws the pager, and its
    // Previous and Next move the cursor instead.
    if !INPUT_CAPS.touch_first() {
        assert_eq!(shown(&state, 1), [false, false]);
        return;
    }
    let turn = |state: &mut LibraryUiState<'_>, action| dispatch(state, count, action, bar.modality);

    assert_eq!(shown(&state, 1), [false, true]);
    assert_eq!(turn(&mut state, Action::Previous), LibraryIntent::None);
    assert_eq!(turn(&mut state, Action::Next), LibraryIntent::Repaint);
    assert_eq!((state.selected, state.add_books_focused), (3, false));
    assert_eq!(shown(&state, 2), [true, false]);
    assert_eq!(turn(&mut state, Action::Next), LibraryIntent::None);
    assert_eq!(state.selected, 3);
    // A tapped cover on this shelf still opens that book.
    assert!(state.select_slot(count, 1));
    assert_eq!(turn(&mut state, Action::Activate), LibraryIntent::Open);
    assert_eq!(state.selected, 4);
    assert_eq!(turn(&mut state, Action::Previous), LibraryIntent::Repaint);
    assert_eq!(turn(&mut state, Action::Previous), LibraryIntent::None);
    // Add books focus left by a turn, a cancelled tile tap, or a button press
    // before a switch to touch is unseen, so it must not pause the shelf.
    let buttons = RuntimeModality::default();
    assert!(state.add_books_focused && !state.add_books_holds(bar.modality) && state.add_books_holds(buttons));
    state.selected = 5;
    assert!(state.select_slot(count, 0));
    assert_eq!((state.selected, state.add_books_focused), (0, true));
    assert!(!state.add_books_holds(bar.modality));
    state.add_books_page = Some(crate::AddBooksPage::Ready);
    assert!(state.add_books_holds(bar.modality));

    for blocked in [LibraryUiState { loading: true, ..LibraryUiState::default() },
                    LibraryUiState { no_card: true, ..LibraryUiState::default() }] {
        let mut blocked = blocked;
        assert_eq!(turn(&mut blocked, Action::Next), LibraryIntent::None);
    }
}

#[test]
fn touch_pager_sits_between_the_rule_and_the_page_bottom() {
    use crate::{PAGER_BOTTOM, PAGER_TARGET, PAGER_TOP};
    assert!(PAGER_TOP > SHELF.rule_top && PAGER_BOTTOM + 6 + 22 <= SHELF.text_bottom);
    assert!(PAGER_BOTTOM <= i32::from(SCREEN.footer_top()));
    assert!(2 * PAGER_TARGET < PAGE_CLIP.width && PAGER_BOTTOM - PAGER_TOP >= 48);
}

#[test]
fn pager_targets_stop_short_of_any_page_counter() {
    use crate::{PAGER_TARGET, pager_target};
    for width in 0..=PAGE_CLIP.width {
        let counter = (PAGE_CLIP.x + (PAGE_CLIP.width - width) / 2, width);
        let [previous, next] = [false, true].map(|forward| pager_target(forward, counter));
        assert!(previous.x == PAGE_CLIP.x && previous.x + previous.width <= counter.0);
        assert!(next.x >= counter.0 + counter.1 && next.x + next.width == PAGE_CLIP.x + PAGE_CLIP.width);
        assert!(previous.width <= PAGER_TARGET && next.width <= PAGER_TARGET);
    }
    // A short counter leaves each side its full reach.
    let short = (PAGE_CLIP.x + PAGE_CLIP.width / 2 - 50, 100);
    assert_eq!([false, true].map(|forward| pager_target(forward, short).width), [PAGER_TARGET; 2]);
}

#[test]
fn caption_centres_the_measured_run_including_bold_and_clipped_labels() {
    let tile = SHELF.tile(0);
    for bold in [false, true] {
        for label in [b"Add books".as_slice(), b"Add", b"An alternate label wider than the caption"] {
            let left = crate::caption_left(tile.x, label, bold);
            let width = newt_ui_canvas::text_width(Some(label), 21, bold).min(192);
            assert_eq!(left + width / 2, tile.x + tile.width / 2);
        }
    }
}

#[test]
fn details_strip_html_and_controls_without_reading_past_the_capture() {
    let mut page = crate::Details::new();
    let html = b"<p>Hello\n <b>there</b></p>\t world!";
    page.description[..html.len()].copy_from_slice(html);
    page.describe(b"fallback.epub\0", 1025);
    assert_eq!(newt_core::xml_input::c_bytes(&page.description), b"Hello there world!");
    assert_eq!(newt_core::xml_input::c_bytes(&page.title), b"fallback.epub");
    assert_eq!(newt_core::xml_input::c_bytes(&page.filename), "fallback.epub · 2 KB".as_bytes());
}

#[test]
fn details_rows_put_book_stats_between_open_and_delete_and_keep_confirm_unchanged() {
    use crate::{Action, DetailIntent};
    let mut page = crate::Details::new();
    page.removable = true;
    // Focus starts on Open book (0); one Next reaches Book stats (1); two reaches Delete (2).
    assert!(matches!(page.dispatch(Action::Previous), DetailIntent::Ignore));
    assert!(matches!(page.dispatch(Action::Next), DetailIntent::Stay));
    assert!(matches!(page.dispatch(Action::Activate), DetailIntent::Stats));
    // Returning from Book stats keeps focus on Book stats (1), so one more Next reaches Delete (2).
    assert!(matches!(page.dispatch(Action::Next), DetailIntent::Stay));
    assert!(matches!(page.dispatch(Action::Next), DetailIntent::Ignore));
    assert!(matches!(page.dispatch(Action::Activate), DetailIntent::Stay));
    assert!(page.confirming());
    assert!(!page.deletion_selected());
    // Confirm page has 2 rows: Cancel (0, default) and Delete book (1).
    assert!(matches!(page.dispatch(Action::Next), DetailIntent::Stay));
    assert!(page.deletion_selected());
    assert!(matches!(page.dispatch(Action::Next), DetailIntent::Ignore));
    assert!(matches!(page.dispatch(Action::Activate), DetailIntent::Remove));
    // Back from Confirm returns to Details with Open book focused (0).
    assert!(matches!(page.dispatch(Action::Back), DetailIntent::Stay));
    assert!(!page.confirming());
    assert!(matches!(page.dispatch(Action::Activate), DetailIntent::Open));

    // Books outside /Newt/Books show only 2 rows: Open book and Book stats.
    let mut outside = crate::Details::new();
    outside.removable = false;
    assert!(outside.select(1));
    assert!(!outside.select(2));
    assert!(matches!(outside.dispatch(Action::Next), DetailIntent::Ignore));
    assert!(matches!(outside.dispatch(Action::Activate), DetailIntent::Stats));
}

#[test]
fn details_long_metadata_never_overlaps_open_book_row() {
    use newt_core::frame::{FRAME_BYTES, Frame, INPUT_CAPS, SCREEN};
    use newt_system_ui::SystemBar;

    let mut page = crate::Details::new();
    page.removable = true;
    let long_title = b"An Extraordinarily Long Multi-Line Book Title Designed Specifically To Fill Every Available Title Row On Both X3 And A4 Screens Without Ever Overflowing Or Colliding With The Action Buttons Below In Book Details View";
    let long_author = b"A Remarkably Verbose Author Name";
    let long_name = b"an-extraordinarily-long-epub-filename-spanning-multiple-lines-to-verify-strict-vertical-bounding-above.epub\0";
    let long_desc = b"Description text that must stay above the Open book row and never paint over it.";
    page.title[..long_title.len()].copy_from_slice(long_title);
    page.author[..long_author.len()].copy_from_slice(long_author);
    page.description[..long_desc.len()].copy_from_slice(long_desc);
    page.describe(long_name, 4_194_304);

    let mut frame: Frame = [0; FRAME_BYTES];
    let bar = SystemBar::default();
    page.render(&mut frame, &bar, &mut ());

    // Verify a clean whitespace gap strictly above Open book (first = 502 on A4, 491 on X3).
    let first = if INPUT_CAPS.has_touch() { 502usize } else { 491usize };
    let row_bytes = usize::from(SCREEN.width) / 8;
    for y in (first - 14)..first {
        let row = &frame[y * row_bytes..(y + 1) * row_bytes];
        assert!(row.iter().all(|&b| b == 0), "metadata leaked into gap row {y} above Open book ({first})");
    }
}
