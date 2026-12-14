// SPDX-License-Identifier: MIT
//! Time axes shared by Retrospectives and By book.
use super::{Line, PAGE_LEFT, PAGE_WIDTH};
use crate::{UiCanvas, text, width};
use newt_ui_canvas::Pattern;

const GUTTER: i32 = 48;
const LEFT: i32 = PAGE_LEFT + GUTTER;
const WIDTH: i32 = PAGE_WIDTH - GUTTER;

pub(super) fn center(index: usize, slots: usize) -> i32 {
    LEFT + offset(index, slots, WIDTH)
}

fn offset(index: usize, slots: usize, width: i32) -> i32 {
    (2 * index as i32 + 1) * width / (2 * slots as i32)
}

pub(super) fn missing_key(c: &mut UiCanvas<'_>, y: i32) {
    let x = PAGE_LEFT + PAGE_WIDTH - 87;
    super::activity::draw_cross(c, x, y + 9, 5);
    text(c, x + 13, y, b"No data", 17, false, 74);
}

pub(super) struct TimeAxis {
    top: u32,
    height: i32,
}

impl TimeAxis {
    pub(super) fn new(max: u32, height: i32) -> Self {
        // Use whole minutes on short scales and whole hours on long ones.
        // Round the half-range up so the middle tick is exact too.
        let step = match max {
            0..=600 => 60,
            601..=5400 => 300,
            5401..=86400 => 3600,
            86401..=432000 => 10800,
            _ => 36000,
        };
        Self { top: max.div_ceil(2 * step) * (2 * step), height }
    }

    pub(super) fn rise(&self, seconds: u32) -> i32 {
        // Even the longest month fits 31 u16 days.
        ((seconds * self.height as u32 + self.top / 2) / self.top.max(1)) as i32
    }

    #[inline(never)]
    pub(super) fn draw(&self, c: &mut UiCanvas<'_>, base: i32) {
        c.rect(LEFT, base - self.height, 1, self.height + 1, true);
        let mut buf = [0; 8];
        for i in 0..=2 {
            if i > 0 && (self.top == 0 || i == 1 && self.height < 48) { continue; }
            let seconds = i * self.top / 2;
            let y = base - self.rise(seconds);
            let hours = seconds >= 3600 && seconds % 3600 == 0;
            let mut l = Line::new(&mut buf);
            l.u32(if hours { seconds / 3600 } else { seconds / 60 });
            if seconds > 0 { l.str(if hours { "h" } else { "m" }); }
            let w = width(&buf, 15, false);
            text(c, LEFT - 9 - w, y - 9, &buf, 15, false, w);
            c.rect(LEFT - 4, y, 5, 1, true);
            if self.height >= 48 {
                c.span(y, LEFT, LEFT + WIDTH, &Pattern([0x80; 8]));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_cover_recorded_time_and_place_exact_reference_ticks() {
        for (peak, top) in [(0, 0), (1, 120), (900, 1200), (3600, 3600), (86400, 86400),
            (86760, 108000), (432000, 432000), (31 * 65535, 580 * 3600)] {
            let axis = TimeAxis::new(peak, 130);
            assert_eq!(axis.top, top);
            assert_eq!(axis.rise(0), 0);
            assert!(axis.rise(peak) <= 130);
            if peak != 0 {
                assert_eq!(axis.rise(top / 2), 65);
                assert_eq!(axis.rise(top), 130);
            }
        }
    }

    #[test]
    fn slots_clear_the_axis_and_each_other_even_on_a_narrow_page() {
        for width in [428, 476, 480] {
            let plot = width - GUTTER;
            for (slots, half) in [(31, 5), (12, 14), (6, 16)] {
                let mut edge = 0;
                for i in 0..slots {
                    let x = offset(i, slots, plot);
                    assert!(x - half > edge);
                    edge = x + half;
                }
                assert!(edge < plot);
            }
        }
    }
}
