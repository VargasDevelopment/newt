use super::*;
use newt_core::frame::{Insets, SCREEN, Screen};
use test_device::{A4, A4_CAPS};

#[test]
fn selectable_rows_match_the_focused_row_extent() {
    let inset = Screen {
        safe: Insets { top: 24, right: 24, bottom: 8, left: 24 },
        ..A4
    };
    let page = |screen| layout::PageLayout::new(layout::ShellLayout::new(screen, A4_CAPS), screen);
    for (screen, page) in [(SCREEN, layout::PAGE), (A4, page(A4)), (inset, page(inset))] {
        let mut frame = [0; FRAME_BYTES];
        let width = usize::from(screen.width);
        // All tested controls fit in the prefix of the A4 raster that the X3 frame can hold.
        let height = (FRAME_BYTES * 8 / width).min(usize::from(screen.height));
        let mut canvas = UiCanvas::new(Some(&mut frame), width as i32, height as i32);
        let clip = page.clip;
        canvas.clip(clip.x, clip.y, clip.width, clip.height);
        let mut targets = HitTargets::<3>::new(screen);
        let top = page.body_top;
        for (row, focus_index) in [2, 4, 7].into_iter().enumerate() {
            let bounds = row_rect(page.left, top, row as u32, page.width);
            draw_selectable_row(&mut canvas, clip, bounds, None, true, focus_index, &mut targets);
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
fn targets_clip_to_the_screen() {
    let mut targets = HitTargets::<1>::new(SCREEN);
    let card = Card { x: -4, y: -8, width: 550, height: 900 };
    targets.record(card, card, Action::Activate, Some(0));
    assert_eq!(targets.as_slice()[0].rect, LayoutRect {
        left: 0, top: 0, right: SCREEN.width, bottom: SCREEN.height,
    });
}

#[test]
fn confirm_row_is_a_page_action_only_where_no_footer_labels_it() {
    use newt_core::frame::{InputCaps, TouchCaps};
    let rail_touch = InputCaps { touch: A4_CAPS.touch, ..newt_core::frame::INPUT_CAPS };
    let no_touch = InputCaps { touch: None, ..A4_CAPS };
    let bad_touch = InputCaps { touch: Some(TouchCaps { contacts: 0, wake: false }), ..A4_CAPS };
    let render = |screen: Screen, layout: layout::ShellLayout| {
        let mut frame = [0; FRAME_BYTES];
        let width = usize::from(screen.width);
        let height = FRAME_BYTES * 8 / width;
        let mut targets = HitTargets::<2>::new(screen);
        let page = layout::PageLayout::new(layout, screen);
        let mut canvas = UiCanvas::new(Some(&mut frame), width as i32, height as i32);
        // As SystemPage draws: inside the page.
        canvas.clip(page.clip.x, page.clip.y, page.clip.width, page.clip.height);
        let area = Area { clip: page.clip, left: page.left, width: page.width };
        draw_confirm_row(&mut canvas, &layout, area, page.body_top, b"Next", &mut targets);
        (frame, targets, page)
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
    let (frame, targets, page) = render(touch, layout);
    let top = page.body_top;
    let (left, right) = (page.left as u16, (page.left + page.width) as u16);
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
