use super::*;
use newt_core::frame::{Insets, SCREEN, Screen};
use shell::draw_page_title;
use test_device::{A4, A4_CAPS};

#[test]
fn selectable_rows_match_the_focused_row_extent() {
    let inset = Screen {
        safe: Insets { top: 24, right: 24, bottom: 8, left: 24 },
        ..A4
    };
    for (screen, card) in [
        (SCREEN, SYSTEM_CARD),
        (A4, layout::ShellLayout::new(A4, A4_CAPS).card),
        (inset, layout::ShellLayout::new(inset, A4_CAPS).card),
    ] {
        let mut frame = [0; FRAME_BYTES];
        let width = usize::from(screen.width);
        // All tested controls fit in the prefix of the A4 raster that the X3 frame can hold.
        let height = (FRAME_BYTES * 8 / width).min(usize::from(screen.height));
        let mut canvas = UiCanvas::new(Some(&mut frame), width as i32, height as i32);
        canvas.clip(card.x, card.y, card.width, card.height);
        let mut targets = HitTargets::<3>::new(screen);
        let top = card.y + BODY_TOP_OFFSET;
        for (row, focus_index) in [2, 4, 7].into_iter().enumerate() {
            let bounds = row_rect(card.x + CONTENT_INSET, top, row as u32, card.width - 2 * CONTENT_INSET);
            draw_selectable_row(&mut canvas, card, bounds, None, true, focus_index, &mut targets);
        }
        let ink = |x: u16, y: u16| frame[(usize::from(y) * width + usize::from(x)) / 8] & (0x80 >> (x % 8)) != 0;
        assert_eq!(targets.as_slice().len(), 3);
        for (row, (target, index)) in targets.as_slice().iter().zip([2, 4, 7]).enumerate() {
            let rect = target.rect;
            assert_eq!((target.action, target.index), (Action::Activate, Some(index)));
            assert_eq!(rect.top, (top + row as i32 * SYSTEM_ROW_PITCH) as u16);
            assert!(ink(rect.left, rect.top + 8));
            assert!(!ink(rect.left - 1, rect.top + 8));
            assert!(ink(rect.right - 1, rect.bottom - 1));
            assert!(!ink(rect.right, rect.bottom - 1));
            assert!(!ink(rect.right - 1, rect.bottom));
        }
    }
}

#[test]
fn system_page_collects_selectable_rows_until_capacity() {
    let mut frame = [0; FRAME_BYTES];
    let mut targets = HitTargets::<2>::new(SCREEN);
    let mut page = SystemPage::new_with_targets(
        &mut frame, &SystemBar::default(), SystemButtons::back_only(b"Back"),
        Some(b"Settings"), &mut targets,
    );
    page.selectable_row(SYSTEM_BODY_TOP, 0, Some(b"First"), true, 4);
    page.row(SYSTEM_BODY_TOP, 1, Some(b"Static"), false);
    page.selectable_row(SYSTEM_BODY_TOP, 2, Some(b"Second"), false, 5);
    page.selectable_row(SYSTEM_CARD.y + SYSTEM_CARD.height, 0, Some(b"Outside"), true, 6);
    assert!(!page.targets.overflowed());
    page.selectable_row(SYSTEM_BODY_TOP, 3, Some(b"Third"), false, 6);
    assert!(targets.overflowed());
    assert_eq!(targets.as_slice().len(), 2);
    for (target, (row, focus)) in targets.as_slice().iter().zip([(0, 4), (2, 5)]) {
        let top = (SYSTEM_BODY_TOP + row * SYSTEM_ROW_PITCH) as u16;
        assert_eq!(*target, HitTarget {
            action: Action::Activate,
            index: Some(focus),
            rect: LayoutRect {
                left: SYSTEM_CONTENT_LEFT as u16,
                top,
                right: (SYSTEM_CONTENT_LEFT + SYSTEM_CONTENT_WIDTH) as u16,
                bottom: top + 36,
            },
        });
    }

    targets.clear(SCREEN, 1);
    let contract = ButtonContract::from_buttons(SystemButtons::none(), ActionSet::single(Action::Back));
    let mut page = SystemPage::with_contract_and_targets(
        &mut frame, &SystemBar::default(), contract, None, &mut targets,
    );
    let bottom = SYSTEM_CARD.y + SYSTEM_CARD.height;
    page.selectable_row(bottom - 12, 0, None, true, 3);
    assert_eq!(targets.as_slice()[0].rect.bottom, bottom as u16);
    assert_eq!(targets.as_slice().len(), 1);

    targets.clear(SCREEN, 2);
    let card = Card { x: -4, y: -8, width: 550, height: 900 };
    targets.record(card, card, Action::Activate, Some(0));
    assert_eq!(targets.as_slice()[0].rect, LayoutRect {
        left: 0, top: 0, right: SCREEN.width, bottom: SCREEN.height,
    });
}

#[test]
fn header_back_target_matches_its_painted_edges() {
    let inset = Screen { safe: Insets { top: 24, right: 24, bottom: 8, left: 24 }, ..A4 };
    let narrow = Screen { safe: Insets { left: 200, right: 200, ..Insets::ZERO }, ..A4 };
    for (screen, layout) in [(SCREEN, layout::SHELL), (narrow, layout::ShellLayout::new(narrow, A4_CAPS))] {
        let mut canvas = UiCanvas::portrait(None);
        let mut targets = HitTargets::<0>::new(screen);
        draw_page_title(&mut canvas, &layout, None, true, &mut targets);
        assert!(!targets.overflowed());
    }
    for screen in [A4, inset] {
        let layout = layout::ShellLayout::new(screen, A4_CAPS);
        let mut frame = [0; crate::FRAME_BYTES];
        let width = usize::from(screen.width);
        // The Back outline fits in the portion of an A4 raster that fits in a host Frame.
        let height = crate::FRAME_BYTES * 8 / width;
        let mut canvas = UiCanvas::new(Some(&mut frame), width as i32, height as i32);
        canvas.clip(layout.card.x, layout.card.y, layout.card.width, layout.card.height);
        let mut targets = HitTargets::<1>::new(screen);
        draw_page_title(&mut canvas, &layout, None, false, &mut targets);
        assert!(targets.as_slice().is_empty());
        let mut no_room = HitTargets::<0>::new(screen);
        draw_page_title(&mut canvas, &layout, None, true, &mut no_room);
        assert!(no_room.overflowed());
        draw_page_title(&mut canvas, &layout, None, true, &mut targets);

        let ink = (0..height as u16).flat_map(|y| (0..screen.width).map(move |x| (x, y)))
            .filter(|&(x, y)| frame[(usize::from(y) * width + usize::from(x)) / 8] & (0x80 >> (x % 8)) != 0);
        let (left, top, right, bottom) = ink.fold(
            (u16::MAX, u16::MAX, 0, 0),
            |(left, top, right, bottom), (x, y)| (left.min(x), top.min(y), right.max(x + 1), bottom.max(y + 1)),
        );
        assert!(left < right && top < bottom);
        assert_eq!(targets.as_slice(), &[HitTarget {
            rect: LayoutRect { left, top, right, bottom }, action: crate::Action::Back, index: None,
        }]);
    }
}

#[test]
fn confirm_row_is_a_card_action_only_where_no_footer_labels_it() {
    use newt_core::frame::{InputCaps, TouchCaps};
    let rail_touch = InputCaps { touch: A4_CAPS.touch, ..newt_core::frame::INPUT_CAPS };
    let no_touch = InputCaps { touch: None, ..A4_CAPS };
    let bad_touch = InputCaps { touch: Some(TouchCaps { contacts: 0, wake: false }), ..A4_CAPS };
    let render = |screen: Screen, layout: layout::ShellLayout| {
        let mut frame = [0; FRAME_BYTES];
        let width = usize::from(screen.width);
        let height = FRAME_BYTES * 8 / width;
        let mut targets = HitTargets::<2>::new(screen);
        let top = layout.card.y + BODY_TOP_OFFSET;
        let mut canvas = UiCanvas::new(Some(&mut frame), width as i32, height as i32);
        // As SystemPage draws: inside the card.
        canvas.clip(layout.card.x, layout.card.y, layout.card.width, layout.card.height);
        let area = Area {
            clip: layout.card,
            left: layout.card.x + CONTENT_INSET,
            width: layout.card.width - 2 * CONTENT_INSET,
        };
        draw_confirm_row(&mut canvas, &layout, area, top, b"Next", &mut targets);
        (frame, targets, top)
    };
    for (screen, layout) in [
        (SCREEN, layout::SHELL),
        (SCREEN, layout::ShellLayout::new(SCREEN, rail_touch)),
        (A4, layout::ShellLayout::new(A4, no_touch)),
        (A4, layout::ShellLayout::new(A4, bad_touch)),
    ] {
        let (frame, targets, _) = render(screen, layout);
        assert!(frame.iter().all(|&byte| byte == 0), "a footer or no touch: the row is not drawn");
        assert!(targets.as_slice().is_empty());
    }
    // Text draws only on a full frame, so the touch screen here is X3-sized without a rail.
    let touch = Screen { footer: newt_core::frame::FooterPolicy::None, ..SCREEN };
    let layout = layout::ShellLayout::new(touch, A4_CAPS);
    assert!(layout.touch_actions);
    let (frame, targets, top) = render(touch, layout);
    let left = (layout.card.x + CONTENT_INSET) as u16;
    let right = (layout.card.x + layout.card.width - CONTENT_INSET) as u16;
    assert_eq!(targets.as_slice(), &[HitTarget {
        rect: LayoutRect { left, top: top as u16, right, bottom: top as u16 + 36 },
        action: Action::Activate, index: None,
    }]);
    let width = usize::from(touch.width);
    let inked = |xs: core::ops::Range<usize>, y: usize| xs.into_iter().any(|x| frame[(y * width + x) / 8] & (0x80 >> (x % 8)) != 0);
    let row = usize::from(left)..usize::from(right);
    // The label sits right of the focus marker and above the focus underline.
    let label = usize::from(left) + 22..usize::from(right);
    assert!((top as usize..top as usize + 32).any(|y| inked(label.clone(), y)), "the label is drawn inside its target");
    assert!(!(0..top as usize).chain(top as usize + 36..FRAME_BYTES * 8 / width).any(|y| inked(row.clone(), y)));
}

#[test]
fn primary_list_rows_and_their_targets_span_the_safe_width() {
    let mut frame = [0; FRAME_BYTES];
    let mut targets = HitTargets::<4>::new(SCREEN);
    let list = PageList::new(PAGE_BODY_TOP, 3, Some(0));
    let mut page = SystemPage::primary(Some(&mut frame), &SystemBar::default(), SystemButtons::none(), None, &mut targets);
    page.list_row(list, 0, ListRow { label: b"First", end: RowEnd::Opens, target: 7, rule: false });
    page.list_row(list, 1, ListRow { label: b"Quiet", end: RowEnd::Quiet(b"None"), target: 8, rule: true });
    page.list_row(list, 2, ListRow { label: b"Third", end: RowEnd::Value(b"On"), target: 9, rule: true });
    let clip = layout::PAGE.clip;
    let row = |index: u32, focus: u8| HitTarget {
        action: Action::Activate,
        index: Some(focus),
        rect: LayoutRect {
            left: clip.x as u16,
            top: list.row_top(index) as u16,
            right: (clip.x + clip.width) as u16,
            bottom: list.row_top(index + 1) as u16,
        },
    };
    assert_eq!(targets.as_slice(), &[row(0, 7), row(1, 8), row(2, 9)]);

    let ink = |x: i32, y: i32| frame[(y as usize * WIDTH + x as usize) / 8] & (0x80 >> (x % 8)) != 0;
    // Button focus fills its row across the column; text inside it is white.
    let (top, pitch) = (list.row_top(0), list.row_top(1) - list.row_top(0));
    assert!(ink(PAGE_LEFT, top) && ink(PAGE_LEFT + PAGE_WIDTH - 1, top + pitch - 1));
    assert!(!ink(PAGE_LEFT - 1, top + 1) && !ink(PAGE_LEFT + PAGE_WIDTH, top + 1));
    assert!((top..top + pitch).any(|y| (PAGE_LEFT..PAGE_LEFT + 100).any(|x| !ink(x, y))));
    // The rule under a focused row would thicken it, so it is left out; later rules draw.
    let interior = PAGE_LEFT + PAGE_WIDTH / 2;
    assert!(!ink(interior, list.row_top(1)));
    assert!(ink(interior, list.row_top(2)));
}

#[test]
fn list_pitch_fits_the_page_between_finger_and_calm_bounds() {
    // Rows stay between a finger's height and a calm pitch; a list that fits
    // leaves its note's room below whether or not a note shows.
    for count in [1, 4, 10, 11, 40] {
        let list = PageList::new(PAGE_BODY_TOP, count, None);
        let pitch = list.row_top(1) - list.row_top(0);
        assert!((LIST_MIN_PITCH..=LIST_MAX_PITCH).contains(&pitch), "count={count} pitch={pitch}");
        assert!(list.row_top(count) <= PAGE_BOTTOM - LIST_NOTE_SPACE || pitch == LIST_MIN_PITCH, "count={count}");
    }
    // X3 Settings: ten rows and a two-line note fill the page.
    let settings = PageList::new(PAGE_BODY_TOP, 10, None);
    assert_eq!(settings.row_top(1) - settings.row_top(0), 53);
    assert!(settings.note_top(10) + 30 + 26 <= PAGE_BOTTOM);
}
