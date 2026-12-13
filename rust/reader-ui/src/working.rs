use crate::*;
use newt_core::frame::{ButtonSet, INPUT_CAPS};
use newt_system_ui::{PAGE_BODY_TOP, PAGE_BOTTOM, PAGE_LEFT, PAGE_WIDTH, SystemBar, SystemButtons, SystemPage};
use newt_ui_canvas::paragraph_rows;
#[derive(Clone, Copy)]
pub enum SlowWork {
    FirstOpen,
    Opening,
    Saving,
    Applying,
    Loading,
}
const READY: &[u8] = b"Getting your page ready. A book's first open takes a little longer.";
/// Only a front Back button stops an open; touch is not read until the book
/// loads, so a device without that button offers no Cancel it cannot honour.
const BACK_CANCELS: bool = INPUT_CAPS.buttons.contains(ButtonSet::BACK);
const STOP: &[u8] = if BACK_CANCELS {
    b"Press Back to cancel. Your saved position is kept."
} else {
    b"If this takes too long, Newt stops. Your saved position is kept."
};
pub fn render_book_opening_ui(bar: &SystemBar, frame: Option<&mut Frame>) {
    if frame.is_none() {
        return;
    }
    let buttons = if BACK_CANCELS { SystemButtons::back_only(b"Cancel") } else { SystemButtons::none() };
    let mut page = SystemPage::primary(frame, bar, buttons, Some(b"Opening your book"), ());
    let c = page.canvas();
    let top = PAGE_BODY_TOP + 16;
    para(c, PAGE_LEFT, top, READY, 24, PAGE_WIDTH, PAGE_BOTTOM);
    let rule = top + paragraph_rows(Some(READY), 24, PAGE_WIDTH) * 33 + 16;
    c.rect(PAGE_LEFT, rule, PAGE_WIDTH, 1, true);
    para(c, PAGE_LEFT, rule + 24, STOP, 21, PAGE_WIDTH, PAGE_BOTTOM);
}
pub fn render_reader_working_ui(work: SlowWork, settings: ViewSettings, frame: Option<&mut Frame>) {
    let Some(frame) = frame else { return };
    let line = match work {
        SlowWork::Saving => "Saving your place…",
        SlowWork::Applying => "Applying settings…",
        SlowWork::Loading => "Loading page…",
        _ => "Opening your book…",
    };
    let g = newt_core::preferences::geometry(settings);
    let (w, h) = (i32::from(g.width), i32::from(g.height));
    let mut c = UiCanvas::new(Some(frame), w, h);
    c.rect(0, 0, w, h, false);
    let (left, top) = ((w - 400) / 2, (h - 104) / 2);
    c.panel(left, top, 400, 104);
    c.clip(left, top, 400, 104);
    c.center(top + 36, Some(line.as_bytes()), 28, true);
}
