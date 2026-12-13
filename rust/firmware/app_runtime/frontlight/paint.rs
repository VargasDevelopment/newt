// SPDX-License-Identifier: MIT
use super::{Drawer, Layout, Level, Rect};
use newt_core::settings_contract::FRONTLIGHT;
use newt_ui_canvas::{Frame, HomePlane, UiCanvas, text_width};

const NAME: &[u8] = FRONTLIGHT.name.as_bytes();
const RETRY: &[u8] = b"Try again";

fn text(c: &mut UiCanvas<'_>, x: i32, y: i32, value: &[u8], size: u32, bold: bool) {
    c.text(x, y, Some(value), size, bold, 0, true);
}

fn rounded(c: &mut UiCanvas<'_>, rect: Rect, r: i32, black: bool) {
    for y in 0..rect.h {
        let dy = (2 * y + 1 - (2 * y + 1).clamp(2 * r, 2 * (rect.h - r))).abs();
        let mut inset = 0;
        while (2 * r - 2 * inset - 1).max(0).pow(2) + dy * dy > 4 * r * r {
            inset += 1;
        }
        c.rect(rect.x + inset, rect.y + y, rect.w - 2 * inset, 1, black);
    }
}

fn circle(c: &mut UiCanvas<'_>, x: i32, y: i32, r: i32, black: bool) {
    rounded(c, Rect::new(x - r, y - r, 2 * r + 1, 2 * r + 1), r, black);
}

fn diagonal(c: &mut UiCanvas<'_>, x: i32, y: i32, dx: i32, dy: i32, length: i32) {
    for step in 0..length {
        c.rect(x + step * dx - 1, y + step * dy - 1, 3, 3, true);
    }
}

fn sun(c: &mut UiCanvas<'_>, x: i32, y: i32) {
    circle(c, x, y, 7, true);
    for direction in [-1, 1] {
        let ray = if direction < 0 { -16 } else { 11 };
        c.rect(x + ray, y - 1, 6, 3, true);
        c.rect(x - 1, y + ray, 3, 6, true);
        c.pixel(x + 10 * direction, y, true);
        c.pixel(x, y + 10 * direction, true);
        // Mirror one diagonal ray's scanlines into each quadrant.
        for (row, (left, right)) in [(8, 9), (7, 10), (7, 11), (8, 11), (9, 12), (11, 11)].into_iter().enumerate() {
            let offset = if direction < 0 { -right } else { left };
            for side in [-1, 1] {
                c.rect(x + offset, y + (7 + row as i32) * side, right - left + 1, 1, true);
            }
        }
    }
}

fn thermometer(c: &mut UiCanvas<'_>, x: i32, y: i32) {
    rounded(c, Rect::new(x - 8, y - 16, 12, 26), 6, true);
    rounded(c, Rect::new(x - 6, y - 14, 8, 22), 4, false);
    circle(c, x - 2, y + 9, 8, true);
    c.rect(x - 4, y - 6, 4, 12, true);
    for tick in [-13, -8, -3] { c.rect(x + 7, y + tick, 6, 2, true); }
}

fn percent(value: u8, bytes: &mut [u8; 4]) -> &[u8] {
    if value == 100 { return b"100%"; }
    *bytes = [b'0' + value / 10, b'0' + value % 10, b'%', 0];
    &bytes[usize::from(value < 10)..3]
}

impl Drawer {
    pub(super) fn paint(&self, frame: &mut Frame, layout: Layout, plane: HomePlane) {
        if !self.open {
            let black_bit = plane == HomePlane::Monochrome;
            let center = layout.width / 2;
            let mut c = UiCanvas::new(Some(frame), layout.width, layout.height);
            c.rect(center - 24, 4, 48, 16, !black_bit);
            rounded(&mut c, Rect::new(center - 16, 10, 32, 3), 1, black_bit);
            return;
        }

        let sheet = layout.sheet(self.retry.is_some());
        // Ascenders can reach into the top strip and past the sheet sides.
        let bytes = ((sheet.y + sheet.h) * layout.width / 8) as usize;
        frame[..bytes].fill(0);
        let mut c = UiCanvas::new(Some(frame), layout.width, layout.height);

        c.panel(sheet.x, sheet.y, sheet.w, sheet.h);
        c.rect(sheet.x + 4, sheet.y + sheet.h - 2, sheet.w - 8, 1, true);
        let (left, right) = (layout.left(), layout.right());
        text(&mut c, left, sheet.y + 19, NAME, 24, true);
        let switch_x = left + 16 + text_width(Some(NAME), 24, true);
        rounded(&mut c, Rect::new(switch_x, sheet.y + 12, 76, 40), 20, true);
        if self.saved.enabled() {
            circle(&mut c, switch_x + 56, sheet.y + 32, 14, false);
        } else {
            rounded(&mut c, Rect::new(switch_x + 2, sheet.y + 14, 72, 36), 18, false);
            circle(&mut c, switch_x + 20, sheet.y + 32, 14, true);
            circle(&mut c, switch_x + 20, sheet.y + 32, 12, false);
        }
        let close_x = layout.close().x + 40;
        diagonal(&mut c, close_x - 9, sheet.y + 23, 1, 1, 19);
        diagonal(&mut c, close_x - 9, sheet.y + 41, 1, -1, 19);
        c.rect(left, sheet.y + 63, right - left, 1, true);

        self.paint_level(&mut c, &layout, Level::Brightness, self.saved.brightness());
        if self.dual { self.paint_level(&mut c, &layout, Level::Warmth, self.saved.warmth()); }
        if self.retry.is_some() {
            let y = layout.status_top();
            c.rect(left, y, right - left, 1, true);
            text(&mut c, left, y + 12, b"Could not confirm the save.", 21, true);
            text(&mut c, left, y + 42, b"After a restart it may change.", 21, false);
            let retry = layout.retry();
            c.outline(retry.x + 8, retry.y + 14, retry.w - 16, 38);
            let label_x = retry.x + retry.w / 2 - text_width(Some(RETRY), 21, false) / 2;
            text(&mut c, label_x, retry.y + 20, RETRY, 21, false);
        }
        rounded(&mut c, Rect::new(sheet.x + sheet.w / 2 - 18, sheet.y + sheet.h - 12, 36, 4), 2, true);
    }

    fn paint_level(&self, c: &mut UiCanvas<'_>, layout: &Layout, level: Level, value: u8) {
        let rail = layout.rail(level);
        let y = rail.y + rail.h / 2;
        let (left, right) = (layout.left(), layout.right());
        match level {
            Level::Brightness => sun(c, left + 16, y),
            Level::Warmth => thermometer(c, left + 16, y),
        }
        let mut bytes = [0; 4];
        let label = percent(value, &mut bytes);
        text(c, right - text_width(Some(label), 24, true), y - 13, label, 24, true);
        let fill = rail.w * i32::from(value) / 100;
        c.rect(rail.x, y - 1, rail.w, 2, true);
        c.rect(rail.x, y - 3, fill, 6, true);
        circle(c, rail.x + fill, y, 14, false);
        circle(c, rail.x + fill, y, 11, true);
        if !self.saved.enabled() {
            for yy in rail.y..rail.y + rail.h {
                for xx in (left + yy % 2..right).step_by(2) { c.pixel(xx, yy, false); }
            }
        }
    }
}
