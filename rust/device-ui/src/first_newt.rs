// SPDX-License-Identifier: MIT
//! The first Newt: the character from the owner's first working X3, kept as
//! an Easter egg. A port of the awake `newtMascot` and its `Canvas::line`
//! and filled `Canvas::circle` from render.cpp at 44c454d
//! (assets/first-boot-newt), so the drawing matches the original pixel for pixel.
use newt_system_ui::{PAGE_CLIP, SystemBar, SystemPage};
use newt_ui_canvas::{Frame, UiCanvas};
use salamander_device::{CURRENT, Target};

/// Body, toes and mouth, as (ax, ay, bx, by) in the original's units.
const STROKES: [[i32; 4]; 24] = [
    [8, 34, 15, 23], [15, 23, 32, 20], [32, 20, 46, 26], [46, 26, 51, 36],
    [51, 36, 62, 39], [62, 39, 74, 30], [74, 30, 74, 20], [74, 20, 67, 16],
    [8, 34, 10, 45], [10, 45, 25, 49], [25, 49, 46, 45], [46, 45, 62, 46],
    [62, 46, 79, 35], [79, 35, 82, 23], [82, 23, 76, 12], [76, 12, 67, 10],
    [18, 48, 16, 57], [16, 57, 9, 60], [16, 57, 20, 61],
    [39, 48, 44, 57], [44, 57, 38, 61], [44, 57, 51, 60],
    [24, 41, 31, 43], [31, 43, 36, 40],
];
/// The two eyes' centres; each is a filled circle of radius 3.
const EYES: [[i32; 2]; 2] = [[22, 30], [38, 31]];

/// The original page as a system page: its title, drawing and caption. Its
/// centred "Back to About" hint is the rail's Back button here.
pub(crate) fn first_newt(frame: Option<&mut Frame>, bar: &SystemBar, targets: &mut impl newt_system_ui::HitTargetSink) {
    let mut page = SystemPage::primary(frame, bar, crate::buttons::first_newt_buttons(), Some(b"The first Newt"), targets);
    draw_first_newt(page.canvas());
    page.canvas().center(565, Some(b"A little device. A little friend."), 21, false);
}

fn draw_first_newt(c: &mut UiCanvas<'_>) {
    let (y, scale) = (310, 3);
    // The strokes span 8..82 plus a two-unit stamp, so the ink centres at 46.
    // Keep the original newtMascot(c, 124, 310, 3) placement on X3.
    let offset = match CURRENT.target {
        Target::X3 => 140,
        Target::A4 => 46 * scale,
    };
    let x = PAGE_CLIP.x + PAGE_CLIP.width / 2 - offset;
    for [ax, ay, bx, by] in STROKES {
        line(c, x + ax * scale, y + ay * scale, x + bx * scale, y + by * scale, 2 * scale);
    }
    for [ex, ey] in EYES {
        disc(c, x + ex * scale, y + ey * scale, 3 * scale);
    }
}

// Canvas::line: Bresenham, stamping a weight-square at every step.
fn line(c: &mut UiCanvas<'_>, mut x0: i32, mut y0: i32, x1: i32, y1: i32, weight: i32) {
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut error = dx + dy;
    loop {
        c.rect(x0, y0, weight, weight, true);
        if x0 == x1 && y0 == y1 {
            break;
        }
        let twice = 2 * error;
        if twice >= dy {
            error += dy;
            x0 += sx;
        }
        if twice <= dx {
            error += dx;
            y0 += sy;
        }
    }
}

// Canvas::circle with filled = true.
fn disc(c: &mut UiCanvas<'_>, x: i32, y: i32, radius: i32) {
    for yy in -radius..=radius {
        for xx in -radius..=radius {
            if xx * xx + yy * yy <= radius * radius {
                c.pixel(x + xx, y + yy, true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use newt_core::frame::{FRAME_BYTES, WIDTH};

    #[test]
    fn the_drawing_keeps_the_x3_original_and_centres_on_a4() {
        let mut frame = [0; FRAME_BYTES];
        first_newt(Some(&mut frame), &SystemBar::default(), &mut ());
        let ink = |x: usize, y: usize| frame[(y * WIDTH + x) / 8] & (0x80 >> (x % 8)) != 0;
        // Between the title band and the caption, only the drawing has ink.
        let columns = (0..WIDTH).filter(|&x| (300..520).any(|y| ink(x, y)));
        let (left, right) = columns.fold((WIDTH, 0), |(left, right), x| (left.min(x), right.max(x + 1)));
        assert!(left < right, "missing mascot");
        match CURRENT.target {
            Target::X3 => assert_eq!((left, right), (148, 376)),
            Target::A4 => assert_eq!(left, WIDTH - right),
        }
    }
}
