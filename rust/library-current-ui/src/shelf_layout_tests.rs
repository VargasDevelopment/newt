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
        assert_eq!(targets.as_slice()[slot], HitTarget {
            rect: bounds, action: crate::Action::Activate, index: Some(slot as u8),
        });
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
        HitTarget {
            action: crate::Action::Activate,
            index: Some(slot),
            rect: LayoutRect {
                left: x as u16,
                top: y as u16,
                right: (x + crate::COVER_WIDTH) as u16,
                bottom: (y + crate::COVER_HEIGHT) as u16,
            },
        }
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
            assert_eq!(targets.as_slice()[0], HitTarget {
                action: crate::Action::Back, index: None,
                rect: LayoutRect { left: 24, top: 88, right: 128, bottom: 152 },
            });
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
    assert_eq!(dispatch(&mut state, count, Action::Activate), LibraryIntent::AddBooks);
    assert_eq!(frame, frame_before);
    assert!(!state.focus_pending);

    state.selected = 3;
    state.add_books_focused = false;
    assert!(paint_with_targets(Some(&mut catalog), &mut NoFiles, &mut state, Some(&mut frame), &bar, None, &mut targets, 2));
    assert_eq!(targets.as_slice().len(), 2 + BACK);
    assert!(!state.select_slot(count, 2));
    assert_eq!(dispatch(&mut state, count, Action::Next), LibraryIntent::Repaint);
    assert!(paint_with_targets(Some(&mut catalog), &mut NoFiles, &mut state, Some(&mut frame), &bar, None, &mut targets, 3));
    assert_eq!(targets.generation(), 3);
    let frame_before = frame;
    assert!(targets.as_slice()[BACK].index.is_some_and(|slot| state.select_slot(count, slot)));
    assert_eq!(dispatch(&mut state, count, Action::Activate), LibraryIntent::Open);
    assert_eq!(state.selected, 3);
    assert_eq!(frame, frame_before);

    state.no_card = true;
    assert!(!state.select_slot(count, 0));
}
