//! Books' shelf layout: the X3's exact coordinates, and A4 cards that fit.
use crate::COVER_WIDTH;
use crate::shelf_layout::{COUNTER_HEIGHT, SHELF, ShelfLayout, TITLE_BAND_BOTTOM};
use newt_system_ui::{Card, SYSTEM_CARD};

/// The system card on each A4 screen: 552×768, 28 px side insets, the 64 px
/// bar under the safe top and 30 px above the footer or safe bottom.
const A4_CARDS: [(&str, Card); 3] = [
    ("button hints", Card { x: 28, y: 64, width: 496, height: 630 }),
    ("no footer", Card { x: 28, y: 64, width: 496, height: 674 }),
    // Bezel insets: top 24, right 24, bottom 8, left 24.
    ("no footer, insets", Card { x: 52, y: 88, width: 448, height: 642 }),
];

#[test]
fn x3_shelf_keeps_its_coordinates() {
    assert_eq!(SYSTEM_CARD, Card { x: 28, y: 64, width: 472, height: 654 });
    assert_eq!(
        SHELF,
        ShelfLayout {
            left: 50,
            width: 428,
            counter_top: 90,
            grid_left: 74,
            grid_top: 138,
            rule_top: 604,
            title_top: 616,
            title_bottom: 704,
            noted_title_bottom: 673,
            note_top: 679,
            body_top: 655,
            text_bottom: 717,
        }
    );
    assert_eq!([0, 1, 2, 3].map(|slot| SHELF.origin(slot)), [(74, 138), (310, 138), (74, 370), (310, 370)]);
    assert_eq!(SHELF.right(), 478);
    assert_eq!(SHELF.details_clear(), 101);
}

#[test]
fn a4_shelf_centres_and_fits_its_card() {
    for (name, card) in A4_CARDS {
        let s = ShelfLayout::new(card);
        let centre = card.x + card.width / 2;
        assert_eq!(centre, 276, "{name}");
        let (left, _) = s.origin(0);
        let (right, _) = s.origin(1);
        assert_eq!(left + right + COVER_WIDTH, 2 * centre, "{name}: grid centred");
        assert_eq!(s.left + s.right(), 2 * centre, "{name}: text centred");
        let (_, last_row) = s.origin(2);
        // Focus ring under the counter and the title's descenders (39 px
        // under its top, 20 px into the card); the title band above the rule.
        assert!(s.grid_top - 5 >= s.counter_top + COUNTER_HEIGHT && s.grid_top - 5 >= card.y + 20 + 39, "{name}");
        assert!(last_row + TITLE_BAND_BOTTOM <= s.rule_top, "{name}");
        // The focus arrow and the 192 px title band stay off the side borders.
        assert!(left - 24 > card.x && right - 24 + 192 < card.x + card.width - 1, "{name}");
        // Text stays off the border on the card's last row: two 21 px lines
        // of the empty shelf's paragraph, the 18 px note, and the title.
        assert_eq!(s.text_bottom, card.y + card.height - 1, "{name}");
        assert!(s.body_top + 30 + 26 <= s.text_bottom, "{name}");
        assert!(s.note_top + 22 <= s.text_bottom, "{name}");
        assert!(s.noted_title_bottom <= s.note_top && s.title_bottom <= s.text_bottom, "{name}");
        // Moving focus clears the title and note, but not the border.
        let cleared = s.title_top + s.details_clear();
        assert!(s.title_bottom.max(s.note_top + 22) <= cleared && cleared <= s.text_bottom, "{name}");
    }
}

#[test]
fn any_card_keeps_the_rule_under_the_grid() {
    for card in [
        Card { x: 0, y: 0, width: 1, height: 1 },
        Card { x: 0, y: 0, width: 0, height: 0 },
        Card { x: 3, y: 7, width: 97, height: 301 },
        Card { x: 28, y: 64, width: 4000, height: 4000 },
    ] {
        let s = ShelfLayout::new(card);
        let (_, last_row) = s.origin(3);
        assert!(s.rule_top >= last_row + TITLE_BAND_BOTTOM, "{card:?}");
        assert!(s.title_bottom <= s.text_bottom && s.noted_title_bottom <= s.text_bottom, "{card:?}");
        assert!(s.details_clear() >= 0, "{card:?}");
        assert!(s.width >= 0, "{card:?}");
    }
}

#[test]
fn cover_targets_match_the_drawn_tile_bounds() {
    use crate::{Frame, HitTargetSink, UiCanvas, draw_cover_panel};
    use newt_core::frame::{FRAME_BYTES, FooterPolicy, Insets, SCREEN, Screen};
    use newt_core::hit_target::{HitTarget, HitTargets};

    let a4 = Screen { width: 552, height: 768, ..SCREEN };
    let inset = Screen { safe: Insets { top: 24, right: 24, bottom: 8, left: 24 }, ..a4 };
    for (screen, card) in [
        (SCREEN, SYSTEM_CARD),
        (a4, A4_CARDS[0].1),
        (Screen { footer: FooterPolicy::None, ..a4 }, A4_CARDS[1].1),
        (Screen { footer: FooterPolicy::None, ..inset }, A4_CARDS[2].1),
        (inset, Card { x: 52, y: 88, width: 448, height: 598 }),
    ] {
        let shelf = ShelfLayout::new(card);
        let width = usize::from(screen.width);
        // Every tile fits in the portion of the raster that fits in a host Frame.
        let height = (FRAME_BYTES * 8 / width).min(usize::from(screen.height));
        let mut targets = HitTargets::<4>::new(screen);
        for slot in 0..4 {
            let mut frame: Frame = [0; FRAME_BYTES];
            let mut canvas = UiCanvas::new(Some(&mut frame), width as i32, height as i32);
            canvas.clip(card.x, card.y, card.width, card.height);
            let tile = shelf.tile(slot);
            draw_cover_panel(&mut canvas, tile);
            targets.record(card, tile, crate::Action::Activate, Some(slot as u8));

            let bounds = targets.as_slice()[slot].rect;
            let ink = (0..height as u16).flat_map(|y| (0..screen.width).map(move |x| (x, y)))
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
    let mut targets = HitTargets::<4>::new(SCREEN);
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
        assert_eq!(targets.as_slice(), &expected[..count]);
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
        assert!(targets.as_slice().is_empty());
    }

    for add_books_available in [true, false] {
        let generation = targets.generation() + 1;
        let state = LibraryUiState { add_books_available, ..LibraryUiState::default() };
        render_with_targets(
            Some(&mut empty), &mut NoFiles, &state, Some(&mut frame), &bar, None, &mut targets, generation,
        );
        assert_eq!(targets.as_slice(), &expected[..usize::from(add_books_available)]);
    }

    let mut small = HitTargets::<2>::new(SCREEN);
    render_with_targets(
        Some(&mut catalog), &mut NoFiles, &LibraryUiState::default(), Some(&mut frame),
        &bar, None, &mut small, 20,
    );
    assert!(small.overflowed());
    assert_eq!(small.as_slice(), &expected[..2]);
    let mut no_card = LibraryUiState { no_card: true, painted_focus: 3, ..LibraryUiState::default() };
    assert!(paint_without_files_with_targets(&mut no_card, Some(&mut frame), &bar, &mut small, 21));
    assert_eq!(small.generation(), 21);
    assert!(small.as_slice().is_empty());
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
    assert!(state.select_slot(count, targets.as_slice()[0].index.unwrap()));
    assert_eq!(dispatch(&mut state, count, Action::Activate), LibraryIntent::AddBooks);
    assert_eq!(frame, frame_before);
    assert!(!state.focus_pending);

    state.selected = 3;
    state.add_books_focused = false;
    assert!(paint_with_targets(Some(&mut catalog), &mut NoFiles, &mut state, Some(&mut frame), &bar, None, &mut targets, 2));
    assert_eq!(targets.as_slice().len(), 2);
    assert!(!state.select_slot(count, 2));
    assert_eq!(dispatch(&mut state, count, Action::Next), LibraryIntent::Repaint);
    assert!(!paint_with_targets(Some(&mut catalog), &mut NoFiles, &mut state, Some(&mut frame), &bar, None, &mut targets, 3));
    assert_eq!(targets.generation(), 2);
    let frame_before = frame;
    assert!(state.select_slot(count, targets.as_slice()[0].index.unwrap()));
    assert_eq!(dispatch(&mut state, count, Action::Activate), LibraryIntent::Open);
    assert_eq!(state.selected, 3);
    assert_eq!(frame, frame_before);

    state.no_card = true;
    assert!(!state.select_slot(count, 0));
}
