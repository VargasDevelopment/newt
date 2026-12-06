// SPDX-License-Identifier: MIT
use newt_core::frame::{Frame, HEIGHT, WIDTH};
use newt_stage_home::{AppState, HeaderInfo, HomeData, HomePlane, HomeStyle};
use newt_system_ui::{SystemBar, SystemButtons};

fn padding_is_white(frame: &Frame, plane: HomePlane) {
    let white = if plane == HomePlane::Monochrome { 0 } else { 255 };
    for y in 0..HEIGHT {
        for x in 0..WIDTH / 8 {
            if x >= 528 / 8 || (y >= 748 && y < HEIGHT - 44) {
                assert_eq!(frame[y * (WIDTH / 8) + x], white, "source padding at {x},{y}");
            }
        }
    }
}
fn footer_is_visible(frame: &Frame, plane: HomePlane) {
    let white = if plane == HomePlane::Monochrome { 0 } else { 255 };
    assert!(frame[(HEIGHT - 10) * (WIDTH / 8)..].iter().any(|&b| b != white),
            "footer stays at the panel's bottom");
}
fn main() {
    let mut frame = [0; newt_core::frame::FRAME_BYTES];
    for plane in [HomePlane::Monochrome, HomePlane::Lsb, HomePlane::Msb] {
        newt_system_ui::draw_frosted_system_base(&SystemBar::default(), plane, Some(&mut frame));
        padding_is_white(&frame, plane);
        newt_system_ui::draw_system_footer(Some(&mut frame), SystemButtons {
            confirm: Some(b"Select"), ..SystemButtons::default()
        }, plane);
        footer_is_visible(&frame, plane);
        print!("FOOTER ");
        for y in HEIGHT - 44..HEIGHT {
            for byte in &frame[y * (WIDTH / 8)..y * (WIDTH / 8) + 528 / 8] {
                print!("{byte:02x}");
            }
        }
        println!();
        newt_stage_home::render_home(&AppState::default(), &HeaderInfo::default(),
            &HomeData::default(), plane, Some(&mut frame), &HomeStyle::default(), None);
        // The Home footer intentionally occupies the last 44 rows.
        let white = if plane == HomePlane::Monochrome { 0 } else { 255 };
        for y in 0..HEIGHT - 44 {
            for x in 528 / 8..WIDTH / 8 {
                assert_eq!(frame[y * (WIDTH / 8) + x], white);
            }
        }
        footer_is_visible(&frame, plane);
    }
    println!("PASS frozen source rasters and footer on {WIDTH}x{HEIGHT}");
}
