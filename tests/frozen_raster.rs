// SPDX-License-Identifier: MIT
use newt_core::frame::{FRAME_BYTES, FooterPolicy, Frame, HEIGHT, SCREEN, WIDTH, to_native_selector_regions,
    to_native_selectors};
use newt_core::preferences::Orientation;
use newt_stage_home::{AppState, HeaderInfo, HomeData, HomeFocusStyle, HomePlane, HomeStyle, PreparedHomeCover,
    STAGE_FOCUS_REGIONS};
use newt_system_ui::{SystemBar, SystemButtons};

// The 528-wide system frost is centred on the panel; these fixtures have no
// safe insets, so its left edge is the panel centre less 264.
const FROST_LEFT: usize = WIDTH / 2 - 264;
fn ink(frame: &Frame, x: usize, y: usize) -> bool {
    frame[(y * WIDTH + x) / 8] & (0x80 >> (x % 8)) != 0
}
fn padding_is_white(frame: &Frame, plane: HomePlane) {
    let white = plane != HomePlane::Monochrome;
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            if x < FROST_LEFT || x >= FROST_LEFT + 528 || (y >= 748 && y < HEIGHT - 44) {
                assert_eq!(ink(frame, x, y), white, "source padding at {x},{y}");
            }
        }
    }
}
fn footer_is_visible(frame: &Frame, plane: HomePlane) {
    let white = if plane == HomePlane::Monochrome { 0 } else { 255 };
    assert!(frame[(HEIGHT - 10) * (WIDTH / 8)..].iter().any(|&b| b != white),
            "footer stays at the panel's bottom");
}

// Home's one-pass Direct paint against its two separate plane paints, the Lsb
// plane rotated as the firmware rotates it, over Home's states and focus styles.
fn direct_planes() {
    let mut pixels = [0; 3384];
    for (i, byte) in pixels.iter_mut().enumerate() { *byte = (i * 37 % 251) as u8; }
    let covers = [None, Some(PreparedHomeCover { pixels: &pixels, ready: true }),
        Some(PreparedHomeCover { pixels: &pixels, ready: false })];
    let mut chapter = [0; 96];
    chapter[..9].copy_from_slice(b"Chapter 3");
    let reading = HomeData { percent: 42, chapter_title: chapter, clock: Some(c"9:41"), ..HomeData::default() };
    use newt_stage_home::{BOOK_ON_CARD, ESTIMATE, FINISHED, NO_CARD, SAMPLE_CHOSEN, SAVE_WARNING, TWELVE_HOUR};
    let homes = [
        HomeData::default(),
        HomeData { flags: ESTIMATE | TWELVE_HOUR, ..reading },
        HomeData { flags: FINISHED, ..reading },
        HomeData { flags: SAVE_WARNING | BOOK_ON_CARD, ..reading },
        HomeData { flags: NO_CARD, ..reading },
        HomeData { book_title: None, ..reading },
        HomeData { progress_unavailable: true, ..reading },
        HomeData { reading_available: false, flags: SAMPLE_CHOSEN, ..reading },
        HomeData { fixture_cover: true, ..reading },
    ];
    let (mut differ, mut total) = (0, 0);
    let (mut lsb, mut expected, mut msb, mut mono) = ([0; FRAME_BYTES], [0; FRAME_BYTES], [0; FRAME_BYTES], [0; FRAME_BYTES]);
    for (i, data) in homes.iter().enumerate() {
        for (j, focus) in [HomeFocusStyle::Approved, HomeFocusStyle::BinaryCursor, HomeFocusStyle::None]
            .into_iter().enumerate() {
            let state = AppState { selected: ((i + j) % 3) as u32, ..AppState::default() };
            let info = HeaderInfo { battery_known: j != 1, battery_percent: 73 };
            let style = HomeStyle { focus, ..HomeStyle::default() };
            let cover = covers[(i + j) % 3].as_ref();
            newt_stage_home::render_home(&state, &info, data, HomePlane::Lsb, Some(&mut lsb), &style, cover);
            to_native_selectors(&lsb, &mut expected, Orientation::Portrait);
            newt_stage_home::render_home(&state, &info, data, HomePlane::Msb, Some(&mut msb), &style, cover);
            newt_stage_home::render_home(&state, &info, data, HomePlane::Monochrome, Some(&mut mono), &style, cover);
            // Stale bytes stand in for the previous screen in both buffers.
            let (mut paired, mut native) = ([0xa5; FRAME_BYTES], [0x5a; FRAME_BYTES]);
            newt_stage_home::render_home_direct(&state, &info, data, &mut paired, &mut native, &style, cover);
            // Golden-pinned Monochrome anchors Msb outside the shared paint:
            // tone >= 2 against tone < 2 over the inverted paper.
            let complement = paired.iter().zip(&mono).all(|(m, w)| *m == !*w);
            differ += usize::from(paired != msb || native != expected || !complement);
            total += 1;
        }
    }
    println!("DIRECT {differ} of {total} one-pass Home paints differ");
}

fn inset_home(frame: &mut Frame) {
    let body = SCREEN.content_rect();
    assert_eq!(SCREEN.safe.top, 24);
    let plane = HomePlane::Monochrome;
    newt_stage_home::render_home(&AppState::default(), &HeaderInfo::default(),
        &HomeData::default(), plane, Some(frame), &HomeStyle::default(), None);

    let bit = |bytes: &[u8], pixel: usize| bytes[pixel / 8] & (0x80 >> (pixel % 8)) != 0;
    assert!(frame[..usize::from(body.top) * WIDTH / 8].iter().all(|&byte| byte == 0));
    let side = WIDTH / 2 - 528 / 2;
    let mut rail_ink = false;
    // The dock ends above this band with either footer policy.
    let bottom = HEIGHT - usize::from(SCREEN.safe.bottom);
    let rail_top = bottom - 43;
    let backdrop_msb = &newt_stage_home::APPROVED_BACKDROP[528 * 792 / 8..];
    for y in rail_top..bottom {
        for x in usize::from(body.left)..usize::from(body.right) {
            let source = (y - usize::from(body.top)) * 528 + x - side;
            rail_ink |= bit(frame, y * WIDTH + x) == bit(backdrop_msb, source);
        }
    }
    assert_eq!(rail_ink, SCREEN.footer == FooterPolicy::ButtonHints);

    let mut patched = *frame;
    assert!(newt_stage_home::render_stage_home_focus(0, plane, Some(&mut patched)));
    assert_eq!(patched, *frame, "full and partial paints agree on the selected mark");
    let mut native = [0; newt_core::frame::FRAME_BYTES];
    assert!(to_native_selector_regions(&patched, &mut native, &STAGE_FOCUS_REGIONS));
    for (i, region) in STAGE_FOCUS_REGIONS.iter().enumerate() {
        let stride = HEIGHT / 8;
        for y in usize::from(region.y)..usize::from(region.y + region.height) {
            assert_eq!(native[y * stride + usize::from(region.x) / 8], if i == 0 { 0xff } else { 0 });
        }
    }
    println!("PASS inset Stage Home on {WIDTH}x{HEIGHT} with {:?}", SCREEN.footer);
}

fn main() {
    let mut frame = [0; newt_core::frame::FRAME_BYTES];
    direct_planes();
    if SCREEN.safe.top != 0 {
        inset_home(&mut frame);
        return;
    }
    for plane in [HomePlane::Monochrome, HomePlane::Lsb, HomePlane::Msb] {
        newt_system_ui::draw_frosted_system_base(&SystemBar::default(), plane, Some(&mut frame));
        padding_is_white(&frame, plane);
        newt_system_ui::draw_system_footer(Some(&mut frame), SystemButtons::confirm_only(b"Select"), plane);
        footer_is_visible(&frame, plane);
        // The footer moves with the panel centre: its 528 px band matches the
        // X3's pixels exactly, and the paper either side stays white.
        print!("FOOTER ");
        for y in HEIGHT - 44..HEIGHT {
            for x in 0..WIDTH {
                if x < FROST_LEFT || x >= FROST_LEFT + 528 {
                    assert_eq!(ink(&frame, x, y), plane != HomePlane::Monochrome, "footer padding at {x},{y}");
                } else {
                    print!("{}", u8::from(ink(&frame, x, y)));
                }
            }
        }
        println!();
        newt_stage_home::render_home(&AppState::default(), &HeaderInfo::default(),
            &HomeData::default(), plane, Some(&mut frame), &HomeStyle::default(), None);
        // Wider panels pad both sides, including partial bytes at the raster edges.
        let left = WIDTH.saturating_sub(528) / 2;
        let white = plane != HomePlane::Monochrome;
        for y in 0..HEIGHT - 44 {
            for x in (0..left).chain(WIDTH - left..WIDTH) {
                let bit = frame[y * (WIDTH / 8) + x / 8] & (0x80 >> (x % 8));
                assert_eq!(bit != 0, white, "Home side padding at {x},{y}");
            }
        }
        footer_is_visible(&frame, plane);
    }
    println!("PASS frozen source rasters and footer on {WIDTH}x{HEIGHT}");
}
