// SPDX-License-Identifier: MIT
use newt_core::frame::{FooterPolicy, Frame, HEIGHT, SCREEN, WIDTH, to_native_selector_regions};
use newt_stage_home::{AppState, HeaderInfo, HomeData, HomePlane, HomeStyle, STAGE_FOCUS_REGIONS};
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
