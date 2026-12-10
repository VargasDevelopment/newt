// SPDX-License-Identifier: MIT
extern crate std;
use super::*;
use crate::{HomePlane, render_stage_home_focus};
use newt_core::frame::{FRAME_BYTES, FooterPolicy, HintPlacement, Insets, WIDTH, to_native_selector_regions};
use salamander_device::a4_fixture;

#[test]
fn x3_home_keeps_its_pixel_geometry() {
    assert_eq!(LAYOUT.centre, 264);
    assert_eq!(LAYOUT.cover_origin(), (192, 94));
    assert_eq!(LAYOUT.title_width, 440);
    assert_eq!(LAYOUT.dock_top, 566);
    assert_eq!([0, 1, 2].map(|i| LAYOUT.tile_left(i)), [36, 200, 364]);
    assert_eq!(LAYOUT.rail, Some(StageRail { top: 749, centres: [95, 201, 331, 437] }));
    assert_eq!(LAYOUT.backdrop_left(), 0);
    assert_eq!(LAYOUT.backdrop_pixel(527, 791), Some(BACKDROP_WIDTH * BACKDROP_HEIGHT - 1));
    for (i, left) in [46, 210, 374].into_iter().enumerate() {
        assert_eq!(LAYOUT.focus(i), LayoutRect { left, top: 568, right: left + 108, bottom: 576 });
    }
}

#[test]
fn a4_home_fits_the_safe_area_with_or_without_button_hints() {
    // A button-hint footer comes with a rail centred like the X3's.
    let railed = InputCaps { hints: HintPlacement::Rail { centres: [107, 213, 343, 449] }, ..INPUT_CAPS };
    for safe_top in [12, 24] {
        for (footer, input) in [(FooterPolicy::ButtonHints, railed), (FooterPolicy::None, a4_fixture::INPUT_CAPS)] {
            let layout = StageLayout::new(Screen {
                width: 552,
                height: 768,
                safe: Insets { top: safe_top, right: 24, bottom: 8, left: 24 },
                footer,
            }, input);
            let body = layout.body;
            assert_eq!(layout.centre, 276);
            assert_eq!(layout.cover_origin(), (204, 94 + i32::from(safe_top)));
            assert_eq!(layout.title_width, 416);
            assert_eq!(layout.tile_left(0) + layout.tile_left(2) + TILE_WIDTH, 2 * layout.centre);
            assert!(layout.tile_left(0) - HALO_MARGIN >= i32::from(body.left));
            assert!(layout.tile_left(2) + TILE_WIDTH + HALO_MARGIN <= i32::from(body.right));
            assert!(layout.dock_top - HALO_MARGIN >= i32::from(safe_top) + BOOK_BOTTOM);
            assert!(layout.dock_top + TILE_HEIGHT + HALO_MARGIN <= i32::from(body.bottom));
            for i in 0..SECTION_COUNT {
                let region = layout.native_focus(i);
                assert_eq!(region.x % 8, 0);
                assert_eq!(region.width, 8);
                assert_eq!(region.height, 108);
            }
            if footer == FooterPolicy::None {
                assert_eq!(i32::from(layout.focus(0).top), layout.dock_top + 2);
            }
            if let Some(StageRail { top, centres }) = layout.rail {
                assert_eq!(top + 42, 759);
                assert!(i32::from(centres[0]) - 47 >= i32::from(body.left));
                assert!(i32::from(centres[3]) + 47 <= i32::from(body.right));
            } else {
                assert_eq!(footer, FooterPolicy::None);
            }
            let y = i32::from(safe_top);
            assert_eq!(layout.backdrop_pixel(12, y - 1), None);
            assert_eq!(layout.backdrop_pixel(12, y), Some(0));
        }
    }
    let asymmetric = StageLayout::new(Screen {
        width: 552, height: 768, safe: Insets { left: 20, ..Insets::ZERO }, footer: FooterPolicy::None,
    }, a4_fixture::INPUT_CAPS);
    assert_eq!(asymmetric.centre, 286);
    assert_eq!(asymmetric.cover_origin().0 + 72, 286);
    assert_eq!(asymmetric.tile_left(1) + TILE_WIDTH / 2, 286);
}

#[test]
fn backdrop_centres_without_scaling_and_crops_at_screen_edges() {
    let wider = StageLayout::new(a4_fixture::SCREEN, a4_fixture::INPUT_CAPS);
    assert_eq!(wider.backdrop_left(), 12);
    assert_eq!(wider.backdrop_pixel(11, 0), None);
    assert_eq!(wider.backdrop_pixel(12, 0), Some(0));
    assert_eq!(wider.backdrop_pixel(539, 767), Some(768 * BACKDROP_WIDTH - 1));
    assert_eq!(wider.backdrop_pixel(540, 767), None);
    assert_eq!(wider.backdrop_pixel(12, 768), None);

    let narrower = StageLayout::new(Screen {
        width: 480, height: 800, safe: Insets::ZERO, footer: FooterPolicy::ButtonHints,
    }, INPUT_CAPS);
    assert_eq!(narrower.backdrop_left(), -24);
    assert_eq!(narrower.backdrop_pixel(0, 0), Some(24));
    assert_eq!(narrower.backdrop_pixel(479, 0), Some(503));
    assert_eq!(narrower.backdrop_pixel(480, 0), None);
    assert_eq!(narrower.backdrop_pixel(0, 792), None);
}

#[test]
fn focus_pixels_match_the_native_table_exported_by_firmware() {
    let mut logical = [0; FRAME_BYTES];
    let mut native = [0; FRAME_BYTES];
    for (selected, y) in [374, 210, 46].into_iter().enumerate() {
        let target = STAGE_FOCUS_REGIONS[selected];
        assert_eq!(target, NativeRegion { x: 568, y, width: 8, height: 108 });
        assert!(render_stage_home_focus(selected as u32, HomePlane::Monochrome, Some(&mut logical)));
        assert!(to_native_selector_regions(&logical, &mut native, &STAGE_FOCUS_REGIONS));
        for (row, bytes) in native.chunks_exact(newt_core::frame::NATIVE_WIDTH / 8).enumerate() {
            for (column, byte) in bytes.iter().copied().enumerate() {
                let selected = (usize::from(target.y)..usize::from(target.y + target.height)).contains(&row)
                    && column == usize::from(target.x / 8);
                assert_eq!(byte, if selected { 0xff } else { 0 });
            }
        }
        assert_eq!(logical.iter().map(|byte| byte.count_ones()).sum::<u32>(), 8 * 108);
        assert_eq!(usize::from(target.y) + usize::from(LAYOUT.focus(selected).right), WIDTH);
    }
}

/// Pixels Home paints over the backdrop: they read the same over a black and
/// a white backdrop, where the backdrop shows through they differ.
fn painted(data: &crate::HomeData<'_>) -> std::boxed::Box<[bool]> {
    use crate::{AppState, HeaderInfo, HomeFocusStyle, render_stage_home_focused};
    let render = |fill| {
        let backdrop = std::boxed::Box::new([fill; 2 * crate::BACKDROP_PLANE_BYTES]);
        let mut frame = std::boxed::Box::new([0; FRAME_BYTES]);
        render_stage_home_focused(&AppState::default(), &HeaderInfo::default(), data, HomePlane::Monochrome,
            Some(&mut frame), &backdrop, None, HomeFocusStyle::BinaryCursor);
        frame
    };
    let (black, white) = (render(0), render(0xff));
    (0..FRAME_BYTES * 8).map(|at| (black[at / 8] ^ white[at / 8]) & (0x80 >> (at % 8)) == 0).collect()
}

/// The bounding box of painted pixels inside `area`.
fn painted_bounds(painted: &[bool], area: LayoutRect) -> Option<LayoutRect> {
    let mut bounds: Option<LayoutRect> = None;
    for y in area.top..area.bottom {
        for x in area.left..area.right {
            if painted[usize::from(y) * WIDTH + usize::from(x)] {
                let b = bounds.get_or_insert(LayoutRect { left: x, top: y, right: x + 1, bottom: y + 1 });
                *b = LayoutRect { left: b.left.min(x), top: b.top.min(y), right: b.right.max(x + 1), bottom: b.bottom.max(y + 1) };
            }
        }
    }
    bounds
}

fn targets(data: &crate::HomeData<'_>) -> HitTargets {
    let mut targets = HitTargets::new(LAYOUT.screen);
    targets.clear(LAYOUT.screen, 7);
    crate::stage_home_hit_targets(data, &mut targets);
    targets
}

#[test]
fn x3_targets_are_the_drawn_tiles_and_book() {
    use crate::{HomeData, NO_CARD, SAMPLE_CHOSEN, SAVE_WARNING, card_flags};
    let mut begin = HomeData::default();
    begin.book_title = Some(b"A title long enough to wrap onto a second line of Home");
    let sample = HomeData { flags: card_flags(true, true, false), ..HomeData::default() };
    assert_eq!(sample.flags, SAMPLE_CHOSEN);
    let warned = HomeData { flags: SAVE_WARNING, reading_available: false, ..HomeData::default() };
    for (data, two_lines_and_key) in [(&begin, true), (&sample, false), (&warned, false)] {
        let painted = painted(data);
        let targets = targets(data);
        let [book, tiles @ ..] = targets.as_slice() else { panic!("no targets") };
        assert_eq!((book.action, book.index), (Action::Read, None));
        assert_eq!(book.rect, LAYOUT.book());
        // Everything between the header and the dock is the book, and its mat is the top.
        let band = LayoutRect { top: book.rect.top - 8, bottom: LAYOUT.dock_top as u16, ..LAYOUT.body };
        let drawn = painted_bounds(&painted, band).unwrap();
        assert!(drawn.left >= book.rect.left && drawn.right <= book.rect.right, "{drawn:?}");
        assert_eq!(drawn.top, book.rect.top);
        if two_lines_and_key {
            assert_eq!(drawn.bottom, book.rect.bottom, "the Read key ends the book");
        } else {
            assert!(drawn.bottom <= book.rect.bottom);
        }
        assert_eq!(tiles.len(), SECTION_COUNT);
        for (i, tile) in tiles.iter().enumerate() {
            assert_eq!((tile.action, tile.index), (Action::Activate, Some(i as u8)));
            // Halfway into the gaps either side, and a halo's margin above and below.
            let gap = (TILE_STEP - TILE_WIDTH) as u16 / 2;
            let around = LayoutRect {
                left: tile.rect.left - gap, right: tile.rect.right + gap,
                top: tile.rect.top - HALO_MARGIN as u16, bottom: tile.rect.bottom + HALO_MARGIN as u16,
            };
            assert_eq!(painted_bounds(&painted, around), Some(tile.rect), "tile {i}");
        }
        assert!(!targets.overflowed());
        assert_eq!(targets.generation(), 7);
    }
    // Home without the card, or with no book, offers nothing to read.
    let no_card = HomeData { flags: NO_CARD, ..HomeData::default() };
    let no_book = HomeData { book_title: None, ..HomeData::default() };
    for data in [no_card, no_book] {
        let targets = targets(&data);
        assert_eq!(targets.as_slice().len(), SECTION_COUNT);
        assert!(targets.as_slice().iter().all(|t| t.action == Action::Activate));
    }
}

#[test]
fn a4_targets_stay_inside_the_body_and_apart() {
    let bezel = Insets { top: 24, right: 24, bottom: 8, left: 24 };
    for safe in [Insets::ZERO, bezel] {
        let screen = Screen { safe, ..a4_fixture::SCREEN };
        let layout = StageLayout::new(screen, a4_fixture::INPUT_CAPS);
        // The public entry point lays Home out for the targets' own screen.
        let mut targets = HitTargets::<16>::new(screen);
        crate::stage_home_hit_targets(&crate::HomeData::default(), &mut targets);
        assert_eq!(targets.as_slice()[0].rect, layout.book());
        let all = targets.as_slice();
        assert_eq!(all.len(), 1 + SECTION_COUNT);
        let body = screen.content_rect();
        for (i, a) in all.iter().enumerate() {
            let r = a.rect;
            assert!(r.left >= body.left && r.right <= body.right && r.top >= body.top && r.bottom <= body.bottom);
            for b in &all[i + 1..] {
                let apart = r.right <= b.rect.left || b.rect.right <= r.left
                    || r.bottom <= b.rect.top || b.rect.bottom <= r.top;
                assert!(apart, "{r:?} overlaps {:?}", b.rect);
            }
        }
        for (i, tile) in all[1..].iter().enumerate() {
            let left = layout.tile_left(i) as u16;
            let top = layout.dock_top as u16;
            assert_eq!(tile.rect, LayoutRect {
                left, top, right: left + TILE_WIDTH as u16, bottom: top + TILE_HEIGHT as u16,
            });
        }
    }
}

#[test]
fn a_full_target_list_latches_overflow() {
    let mut targets = HitTargets::<2>::new(LAYOUT.screen);
    LAYOUT.hit_targets(true, &mut targets);
    assert!(targets.overflowed());
    assert_eq!(targets.as_slice().len(), 2);
}
