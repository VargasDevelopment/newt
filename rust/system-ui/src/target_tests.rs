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
    let render = |screen: Screen, layout: layout::ShellLayout, style: ButtonStyle| {
        let mut frame = [0; FRAME_BYTES];
        let width = usize::from(screen.width);
        let height = FRAME_BYTES * 8 / width;
        let mut targets = HitTargets::<2>::new(screen);
        let page = layout::PageLayout::new(layout, screen);
        let mut canvas = UiCanvas::new(Some(&mut frame), width as i32, height as i32);
        // As SystemPage draws: inside the page.
        canvas.clip(page.clip.x, page.clip.y, page.clip.width, page.clip.height);
        let rect = Card { x: page.left, y: page.body_top, width: page.width, height: TOUCH_BUTTON_HEIGHT };
        draw_touch_button_in(
            &mut canvas, &layout, page.clip,
            TouchButton { rect, label: b"Next", style, action: Action::Activate, index: None },
            &mut targets,
        );
        (frame, targets, page)
    };
    for (screen, layout) in [
        (SCREEN, layout::SHELL),
        (SCREEN, layout::ShellLayout::new(SCREEN, rail_touch)),
        (A4, layout::ShellLayout::new(A4, no_touch)),
        (A4, layout::ShellLayout::new(A4, bad_touch)),
    ] {
        let (frame, targets, _) = render(screen, layout, ButtonStyle::Outline);
        assert!(frame.iter().all(|&byte| byte == 0), "a footer or no touch: the row is not drawn");
        assert!(targets.as_slice().is_empty());
    }
    // Text draws only on a full frame, so the touch screen here is X3-sized without a rail.
    let touch = Screen { footer: newt_core::frame::FooterPolicy::None, ..SCREEN };
    let layout = layout::ShellLayout::new(touch, A4_CAPS);
    assert!(layout.touch_actions);
    let (frame, targets, page) = render(touch, layout, ButtonStyle::Outline);
    let top = page.body_top;
    let (left, right) = (page.left as u16, (page.left + page.width) as u16);
    assert_eq!(targets.as_slice(), &[HitTarget::new(
        LayoutRect { left, top: top as u16, right, bottom: top as u16 + TOUCH_BUTTON_HEIGHT as u16 },
        Action::Activate, None,
    )]);
    let width = usize::from(touch.width);
    let bit = |buf: &Frame, x: usize, y: usize| buf[(y * width + x) / 8] & (0x80 >> (x % 8)) != 0;
    let inked = |buf: &Frame, xs: core::ops::Range<usize>, y: usize| xs.into_iter().any(|x| bit(buf, x, y));
    let row = usize::from(left)..usize::from(right);
    let top_u = top as usize;
    let bottom_u = top_u + TOUCH_BUTTON_HEIGHT as usize;
    // Outline: r=4 rounded corners uninked, 4 edges inked, interior padding white, centered label inked.
    assert!(!bit(&frame, usize::from(left), top_u), "rounded top-left corner must stay uninked");
    assert!(!bit(&frame, usize::from(right) - 1, top_u), "rounded top-right corner must stay uninked");
    assert!(bit(&frame, usize::from(left) + 4, top_u), "top border edge must be inked");
    assert!(bit(&frame, usize::from(left) + 4, bottom_u - 1), "bottom border edge must be inked");
    assert!(bit(&frame, usize::from(left), top_u + 4), "left border edge must be inked");
    assert!(bit(&frame, usize::from(right) - 1, top_u + 4), "right border edge must be inked");
    assert!(!bit(&frame, usize::from(left) + 6, top_u + 6), "outline button interior must be white");
    assert!(!bit(&frame, usize::from(right) - 7, bottom_u - 7), "outline button lower interior must be white");
    let center_x = (usize::from(left) + usize::from(right)) / 2;
    assert!((top_u + 10..bottom_u - 10).any(|y| inked(&frame, center_x - 30..center_x + 30, y)),
        "centered label must be drawn inside its rounded button");
    assert!(!(0..top_u).chain(bottom_u..FRAME_BYTES * 8 / width).any(|y| inked(&frame, row.clone(), y)));

    // Filled: same r=4 rounded silhouette, solid black interior, white label knockout, nothing outside.
    let (filled, _, _) = render(touch, layout, ButtonStyle::Filled);
    assert!(!bit(&filled, usize::from(left), top_u), "filled rounded top-left corner must stay uninked");
    assert!(!bit(&filled, usize::from(right) - 1, bottom_u - 1), "filled rounded bottom-right corner must stay uninked");
    assert!(bit(&filled, usize::from(left) + 6, top_u + 6), "filled button interior must be black");
    assert!(bit(&filled, usize::from(right) - 7, bottom_u - 7), "filled button lower interior must be black");
    assert!((top_u + 10..bottom_u - 10).any(|y| (center_x - 30..center_x + 30).any(|x| !bit(&filled, x, y))),
        "filled button label must knock out white pixels inside the black fill");
    assert!(!(0..top_u).chain(bottom_u..FRAME_BYTES * 8 / width).any(|y| inked(&filled, row.clone(), y)));
}

#[test]
fn action_list_row_is_byte_identical_to_none_on_x3_and_outlined_on_touch() {
    let mut none_frame = [0; FRAME_BYTES];
    let mut action_frame = [0; FRAME_BYTES];
    let list = PageList::new(PAGE_BODY_TOP, 2, Some(0));
    let bar = SystemBar {
        modality: newt_core::frame::RuntimeModality::new(newt_core::frame::InteractionModality::TouchDirect),
        ..SystemBar::default()
    };
    let mut p1 = SystemPage::primary(Some(&mut none_frame), &bar, SystemButtons::none(), None, ());
    p1.list_row(list, 0, ListRow { label: b"Start", end: RowEnd::None, target: 0, rule: true });
    let mut p2 = SystemPage::primary(Some(&mut action_frame), &bar, SystemButtons::none(), None, ());
    p2.list_row(list, 0, ListRow { label: b"Start", end: RowEnd::Action, target: 0, rule: true });
    if layout::SHELL.touch_actions {
        assert_ne!(none_frame, action_frame, "A4 Action row must draw a rounded button outline");
    } else {
        assert_eq!(none_frame, action_frame, "X3 Action row must be byte-identical to RowEnd::None");
    }
}
