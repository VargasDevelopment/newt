// SPDX-License-Identifier: MIT
//! A single book visit. The destructive row is never selected on entry.
use super::*;
use newt_core::frame::INPUT_CAPS;
use newt_system_ui::{ButtonStyle, PAGE_BODY_TOP, PAGE_LEFT as X, PAGE_WIDTH as W};

pub struct Details {
    pub title: [u8; 256],
    pub author: [u8; 128],
    pub description: [u8; 256],
    pub filename: [u8; 128],
    pub removable: bool,
    name_len: usize,
    confirming: bool,
    /// 0 Open book, 1 Book stats, 2 Delete book. Confirm page uses 0 Cancel, 1 Delete book.
    focus: u8,
}

pub enum DetailIntent { Ignore, Stay, Leave, Open, Stats, Remove }

impl Details {
    pub const fn new() -> Self {
        Self { title: [0; 256], author: [0; 128], description: [0; 256], filename: [0; 128],
            removable: false, name_len: 0, confirming: false, focus: 0 }
    }

    fn row_count(&self) -> u8 {
        if self.confirming { 2 } else { 2 + u8::from(self.removable) }
    }

    pub fn select(&mut self, index: u8) -> bool {
        if index >= self.row_count() { return false; }
        self.focus = index;
        true
    }

    pub fn confirming(&self) -> bool { self.confirming }

    pub fn deletion_selected(&self) -> bool { self.removable && self.confirming && self.focus == 1 }

    pub fn dispatch(&mut self, action: Action) -> DetailIntent {
        match action {
            Action::Next if self.focus + 1 < self.row_count() => self.focus += 1,
            Action::Previous if self.focus > 0 => self.focus -= 1,
            Action::Activate if self.deletion_selected() => return DetailIntent::Remove,
            Action::Activate if self.confirming => {
                self.confirming = false;
                self.focus = 0;
            }
            Action::Activate if self.focus == 2 && self.removable => {
                self.confirming = true;
                self.focus = 0;
            }
            Action::Activate if self.focus == 1 => return DetailIntent::Stats,
            Action::Activate => return DetailIntent::Open,
            Action::Back if self.confirming => {
                self.confirming = false;
                self.focus = 0;
            }
            Action::Back | Action::Sleep => return DetailIntent::Leave,
            _ => return DetailIntent::Ignore,
        }
        DetailIntent::Stay
    }

    pub fn describe(&mut self, name: &[u8], bytes: u32) {
        let filename = library_base_name(Some(name)).unwrap_or_default();
        if self.title[0] == 0 { newt_ui_canvas::fold(Some(filename), &mut self.title, true); }
        let mut suffix = Counter { bytes: [0; 48], used: 0 };
        let _ = write!(suffix, " · {} KB", bytes.div_ceil(1024));
        self.name_len = filename.len();
        self.filename[..filename.len()].copy_from_slice(filename);
        self.filename[filename.len()..filename.len() + suffix.used].copy_from_slice(&suffix.bytes[..suffix.used]);
        // Expat removes real markup. Some OPFs carry escaped HTML or CDATA.
        let mut raw = self.description;
        let mut tag = false;
        for byte in &mut raw {
            if *byte == b'<' { tag = true; }
            if tag {
                tag = *byte != b'>';
                *byte = b' ';
            }
        }
        newt_ui_canvas::fold(Some(&raw), &mut self.description, true);
    }

    pub fn render(&self, frame: &mut Frame, bar: &SystemBar, targets: &mut impl HitTargetSink) {
        let title = if self.confirming { b"Delete book".as_slice() } else { b"Book details" };
        let buttons = clamped_list_buttons(Some(b"Back"), Some(b"Select"), u32::from(self.focus), u32::from(self.row_count()));
        let mut page = SystemPage::primary(Some(frame), bar, buttons, Some(title), targets);
        let c = page.canvas();
        let top = PAGE_BODY_TOP + 10;
        let first = if self.confirming {
            if INPUT_CAPS.has_touch() { 572 } else { 548 }
        } else if INPUT_CAPS.has_touch() {
            502
        } else {
            491
        };
        if self.confirming {
            let mut question = [0; 272];
            let text = newt_core::xml_input::c_bytes(&self.title);
            question[..8].copy_from_slice(b"Delete \"");
            question[8..8 + text.len()].copy_from_slice(text);
            question[8 + text.len()..10 + text.len()].copy_from_slice(b"\"?");
            let mut y = top;
            if text_width(Some(&question), 26, true) <= W {
                c.text(X, top, Some(&question), 26, true, W, true);
                y += 43;
            } else {
                c.paragraph(X, top, Some(&question), 18, W, top + 189);
                y += newt_ui_canvas::paragraph_rows(Some(&question), 18, W).clamp(1, 7) * 27 + 6;
            }
            let name = &self.filename[..self.name_len];
            c.paragraph(X, y, Some(name), 18, W, y + 108);
            y += newt_ui_canvas::paragraph_rows(Some(name), 18, W).clamp(1, 4) * 27 + 24;
            c.paragraph(X, y, Some(b"Removes this EPUB file from your SD card."), 21, W, y + 60);
            c.text(X, y + 60, Some(b"Your reading stats and history are kept."), 21, true, W, true);
        } else {
            let mut y = top;
            let limit = first - 16;
            let fit_rows = |space: i32, max: i32| (space / 27).clamp(1, max);
            if text_width(Some(&self.title), 28, true) <= W {
                c.text(X, y, Some(&self.title), 28, true, W, true);
                y += 43;
            } else {
                let reserve = 74 + if self.author[0] != 0 { 34 } else { 0 };
                let max_rows = fit_rows(limit - y - reserve, 8);
                c.paragraph(X, y, Some(&self.title), 18, W, y + max_rows * 27);
                y += newt_ui_canvas::paragraph_rows(Some(&self.title), 18, W).clamp(1, max_rows) * 27 + 6;
            }
            if self.author[0] != 0 {
                c.text(X, y, Some(&self.author), 21, false, W, true);
                y += 34;
            }
            let name_rows = fit_rows(limit - y - 14, 4);
            c.paragraph(X, y, Some(&self.filename), 18, W, y + name_rows * 27);
            y += newt_ui_canvas::paragraph_rows(Some(&self.filename), 18, W).clamp(1, name_rows) * 27 + 14;
            c.rect(X, y, W, 1, true);
            if y + 14 < first - 24 {
                c.paragraph(X, y + 14, Some(&self.description), 21, W, first - 24);
            }
        }
        let labels: [&[u8]; 3] = if self.confirming {
            [b"Cancel", b"Delete book", b""]
        } else {
            [b"Open book", b"Book stats", b"Delete book"]
        };
        let last = if INPUT_CAPS.has_touch() { 654 } else { 630 };
        let step = if self.confirming { 82 } else if INPUT_CAPS.has_touch() { 68 } else { 55 };
        for index in 0..usize::from(self.row_count()) {
            let focused = self.focus == index as u8;
            let y = if index == 2 { last } else { first + index as i32 * step };
            let label = labels[index];
            let rect = Card { x: X, y, width: W, height: 56 };
            if INPUT_CAPS.has_touch() {
                let style = if focused { ButtonStyle::Filled } else { ButtonStyle::Outline };
                page.touch_button(rect, label, style, Action::Activate, Some(index as u8));
            } else {
                let c = page.canvas();
                c.rect(X, rect.y, W, if focused { 56 } else { 1 }, true);
                c.rect(X, rect.y + 55, W, 1, true);
                c.text(X + 16, rect.y + 14, Some(label), 21, focused, W - 32, !focused);
            }
        }
    }
}
