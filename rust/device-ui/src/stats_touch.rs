// SPDX-License-Identifier: MIT
//! Both Statistics cards paint and hit-test the same controls.
use crate::{UiCanvas, text, width};
use newt_core::app::{StatsGraphPosition, StatsGraphView, StatsTap};
use newt_system_ui::Card;

pub struct Control {
    pub rect: Card,
    pub tap: Option<StatsTap>,
    label: &'static [u8],
    button: bool,
}

impl Control {
    pub fn draw(&self, c: &mut UiCanvas<'_>) {
        let Card { x, y, width: w, height: h } = self.rect;
        let active = self.tap.is_none();
        if self.button {
            c.outline(x, y, w, h);
        } else {
            let line = if active { 4 } else { 1 };
            c.rect(x, y + h - line, w, line, true);
        }
        let left = x + (w - width(self.label, 19, active)) / 2;
        text(c, left, y + 11, self.label, 19, active, w);
    }
}

pub fn controls(
    tabs: Card, steps_y: i32, summary: &'static [u8], shown: StatsGraphPosition, earlier: bool,
) -> impl Iterator<Item = Control> {
    use StatsTap::{Earlier, Later, View};
    let mid = (tabs.width + 2) / 4;
    // Summary takes a third, Days a quarter, the longest label gets the rest.
    let first = tabs.width * 33 / 100;
    let half = (tabs.width - 8) / 2;
    let tab = |x, width, label, view| Control {
        rect: Card { x: tabs.x + x, width, ..tabs },
        tap: (view != shown.view).then_some(View(view)),
        label,
        button: false,
    };
    let step = |x, label, tap| Control {
        rect: Card { x: tabs.x + x, y: steps_y, width: half, ..tabs },
        tap: Some(tap), label, button: true,
    };
    let days = shown.view == StatsGraphView::Days;
    [
        Some(tab(0, first, summary, StatsGraphView::Summary)),
        Some(tab(first, mid, b"Days", StatsGraphView::Days)),
        Some(tab(first + mid, tabs.width - first - mid, b"Time of day", StatsGraphView::Periods)),
        (days && earlier).then(|| step(0, b"Earlier", Earlier)),
        (days && shown.back > 0).then(|| step(tabs.width - half, b"Later", Later)),
    ].into_iter().flatten()
}
