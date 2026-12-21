use crate::*;
use newt_system_ui::Card;
use newt_device_ui::stats_touch;
use core::fmt::Write;
use newt_core::{
    app::{StatsGraphPosition, StatsGraphView},
    progress::Progress,
    reading_stats::BookFacts,
    stats_graph_data::{StatsGraphs, stats_unknown_seconds},
};
use newt_device_ui::stats::{
    StatsAvailability, StatsBox, draw_stats_days, draw_stats_periods, format_stats_day,
    format_stats_duration, stats_finish_day, stats_graph_days,
};
// Share Device's caption policy with the reader statistics panel.
use newt_device_ui::stats::{days_caption, periods_caption, show_days_caption};

const TOUCH: bool = newt_core::frame::INPUT_CAPS.touch_first();

impl OverlayGeometry {
    pub(crate) fn stats_back(self) -> Card {
        Card { x: self.x + 22, y: self.y + 14, width: 80, height: 38 }
    }

    pub(crate) fn stats_controls(self, shown: StatsGraphPosition, earlier: bool) -> impl Iterator<Item = stats_touch::Control> {
        let tabs = Card { x: self.x + 22, y: self.y + 90, width: self.width - 44, height: 48 };
        stats_touch::controls(tabs, self.y + self.height - 68, b"This book", shown, earlier)
    }
}

#[derive(Clone, Copy)]
pub struct BookStatsView {
    pub ready: bool,
    pub earlier: bool,
    pub history: StatsAvailability,
    pub seconds: u32,
    pub pages: u32,
    pub sessions: u32,
    pub imported_seconds: u32,
    pub dates_availability: StatsAvailability,
    pub facts: BookFacts,
    pub graphs: StatsGraphs,
}
impl Default for BookStatsView {
    fn default() -> Self {
        Self {
            ready: false,
            earlier: false,
            history: StatsAvailability::Ready,
            seconds: 0,
            pages: 0,
            sessions: 0,
            imported_seconds: 0,
            dates_availability: StatsAvailability::Unavailable,
            facts: BookFacts::default(),
            graphs: StatsGraphs::default(),
        }
    }
}
pub fn book_panel_days(settings: ViewSettings) -> u32 {
    stats_graph_days(overlay_geometry(settings).width - 44)
}
/// Card data plus the canonical live counters; never writes or folds a ledger.
#[allow(clippy::too_many_arguments)]
pub fn render_statistics_panel(
    ui: &ReaderUiState,
    settings: ViewSettings,
    title: Option<&[u8]>,
    progress: &Progress,
    ready: bool,
    frame: Option<&mut Frame>,
    book: Option<&BookStatsView>,
) {
    let mut view = book.copied().unwrap_or_default();
    if book.is_none() {
        view.history = StatsAvailability::Unavailable;
    }
    view.ready = ready && progress.book != 0;
    view.seconds = view
        .seconds
        .wrapping_add((progress.active_milliseconds / 1000) as u32);
    view.pages = view.pages.wrapping_add(progress.forward_pages);
    view.sessions = view.sessions.wrapping_add(progress.qualified_sessions);
    view.graphs.periods.unknown_seconds =
        stats_unknown_seconds(&view.graphs.periods.seconds, u64::from(view.seconds));
    render_book_stats_panel(
        frame,
        settings,
        title,
        &view,
        ui.stats.position(ui.selected as u8),
        ui.modality,
    );
}
fn whole(c: &mut UiCanvas<'_>, x: i32, y: i32, s: &[u8], p: u32, b: bool, left: i32, right: i32) {
    let w = width(s, p, b);
    if w > right - left {
        return;
    }
    text(c, x.clamp(left, right - w), y, s, p, b, w);
}
fn row(c: &mut UiCanvas<'_>, left: i32, right: i32, top: i32, label: &[u8], value: &[u8]) {
    text(c, left, top, label, 21, false, right - left);
    whole(
        c,
        right - width(value, 21, true),
        top,
        value,
        21,
        true,
        left + width(label, 21, false) + 12,
        right,
    );
}
fn summary(c: &mut UiCanvas<'_>, left: i32, right: i32, top: i32, v: &BookStatsView) {
    let mut value = [0; 32];
    format_stats_duration(v.seconds, &mut value);
    row(c, left, right, top, b"Time read", &value);
    let _ = write!(Buffer::new(&mut value), "{}", v.pages);
    row(c, left, right, top + 31, b"Pages turned", &value);
    let _ = write!(Buffer::new(&mut value), "{}", v.sessions);
    row(c, left, right, top + 62, b"Sessions", &value);
    if v.dates_availability != StatsAvailability::Ready {
        let line: &[u8] = match v.dates_availability {
            StatsAvailability::Counting => b"Dates: counting...",
            StatsAvailability::Newer => b"Dates: from a newer Newt",
            _ => b"Dates unavailable",
        };
        text(c, left, top + 93, line, 21, false, right - left);
        return;
    }
    let finish = stats_finish_day(&v.facts);
    for (i, (label, day)) in [
        (b"Started".as_slice(), v.facts.first_day),
        (b"Last read".as_slice(), v.facts.last_day),
        (b"Finished".as_slice(), finish),
    ]
    .into_iter()
    .enumerate()
    {
        if i == 2 && finish == newt_core::reading_stats::DAY_UNSET {
            let _ = write!(Buffer::new(&mut value), "Not yet");
        } else {
            format_stats_day(day, &mut value);
        }
        row(c, left, right, top + 93 + i as i32 * 31, label, &value);
    }
}
pub fn render_book_stats_panel(
    frame: Option<&mut Frame>,
    settings: ViewSettings,
    title: Option<&[u8]>,
    v: &BookStatsView,
    shown: StatsGraphPosition,
    modality: newt_core::frame::RuntimeModality,
) {
    let Some(frame) = frame else { return };
    let g = newt_core::preferences::geometry(settings);
    let mut c = UiCanvas::new(Some(frame), g.width.into(), g.height.into());
    let card = overlay_geometry(settings);
    let OverlayGeometry { x, y, width: w, height: h } = card;
    c.clip(x, y, w, h);
    c.panel(x, y, w, h);
    if TOUCH {
        let back = card.stats_back();
        c.outline(back.x, back.y, back.width, back.height);
        text(&mut c, back.x + 12, back.y + 6, b"Back", 21, false, back.width - 24);
        for control in card.stats_controls(shown, v.earlier) {
            control.draw(&mut c);
        }
    }
    let inset = if TOUCH { 96 } else { 0 };
    text(&mut c, x + 22 + inset, y + if TOUCH { 16 } else { 22 }, b"Reading statistics", 28, true, w - 44 - inset);
    let mut buf = [0; 128];
    if v.ready && title.is_some_and(|s| !cstr(s).is_empty()) {
        newt_ui_canvas::book_title(title, &mut buf);
    } else {
        let _ = write!(Buffer::new(&mut buf), "Book unavailable");
    }
    para(&mut c, x + 22, y + 59, &buf, 21, w - 44, y + 89);
    let (left, right) = (x + 22, x + w - 22);
    let (top, bottom) = if TOUCH { (y + 145, y + h - 18) } else { (y + 100, y + h - 44) };
    let name: &[u8] = match shown.view {
        StatsGraphView::Days => b"DAYS READ",
        StatsGraphView::Periods => b"TIME OF DAY",
        _ => b"THIS BOOK",
    };
    let caption_left = if TOUCH {
        left
    } else {
        text(&mut c, left, top, name, 17, true, right - left);
        left + width(name, 17, true) + 16
    };
    let graph_bottom = if TOUCH && shown.view == StatsGraphView::Days { bottom - 58 } else { bottom };
    let box_ = StatsBox {
        x: left,
        y: top + 34,
        width: right - left,
        height: graph_bottom - top - 34,
    };
    if !v.ready {
        text(
            &mut c,
            left,
            top + 36,
            b"Reading history unavailable",
            21,
            false,
            right - left,
        );
    } else if shown.view == StatsGraphView::Summary {
        summary(&mut c, left, right, top + if TOUCH { 6 } else { 30 }, v);
        let mut note = [0; 80];
        let mut imported = [0; 24];
        format_stats_duration(v.imported_seconds, &mut imported);
        if v.imported_seconds != 0 {
            let _ = write!(
                Buffer::new(&mut note),
                "Includes {} read in CrossInk.",
                core::str::from_utf8(cstr(&imported)).unwrap_or("")
            );
        } else if TOUCH {
            let _ = write!(Buffer::new(&mut note), "Includes this session. Excludes menus and sleep.");
        } else {
            let _ = write!(
                Buffer::new(&mut note),
                "Includes this session. Menus and sleep don't count."
            );
        }
        text(&mut c, left, bottom - 22, &note, 17, false, right - left);
    } else if v.history != StatsAvailability::Ready {
        let top = box_.y + (box_.height / 3 - 30).max(0);
        let (heading, note): (&[u8], &[u8]) = if v.history == StatsAvailability::Newer {
            (
                b"From a newer Newt",
                b"A newer version of Newt saved this book's days.",
            )
        } else {
            (
                b"Graphs unavailable",
                b"This book's days could not be read from the card.",
            )
        };
        whole(&mut c, left, top, heading, 21, true, left, right);
        para(
            &mut c,
            left,
            top + 34,
            note,
            17,
            right - left,
            box_.y + box_.height,
        );
    } else {
        buf.fill(0);
        if shown.view == StatsGraphView::Days && show_days_caption(&v.graphs.days) {
            days_caption(&v.graphs.days, &mut buf);
        } else if shown.view == StatsGraphView::Periods {
            periods_caption(&v.graphs.periods, &mut buf);
        }
        if buf[0] != 0 {
            whole(
                &mut c,
                right - width(&buf, 17, false),
                top,
                &buf,
                17,
                false,
                caption_left,
                right,
            );
        }
        if shown.view == StatsGraphView::Days {
            // A book's imported days come only from CrossInk's book records.
            draw_stats_days(&mut c, box_, &v.graphs.days, newt_core::reading_stats::ImportOrigin::CrossInk);
        } else {
            draw_stats_periods(&mut c, box_, &v.graphs.periods);
        }
    }
    if !TOUCH {
        let hint = key_legend(modality.shows_navigation_focus(), v.ready, shown.view);
        text(&mut c, left, y + h - 32, hint, 17, false, right - left);
    }
}

/// The views' key legend. A touch-first device has no keys to name.
fn key_legend(show_focus: bool, ready: bool, view: StatsGraphView) -> &'static [u8] {
    if !show_focus {
        b""
    } else if !ready || view == StatsGraphView::Summary {
        "Next: days read · Back: menu".as_bytes()
    } else if view == StatsGraphView::Days {
        "Prev/Next: views · Select: earlier · Back: menu".as_bytes()
    } else {
        "Prev: days read · Back: menu".as_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_legend_names_keys_only_on_a_button_led_device() {
        for (ready, view, x3) in [
            (false, StatsGraphView::Days, "Next: days read · Back: menu"),
            (true, StatsGraphView::Summary, "Next: days read · Back: menu"),
            (true, StatsGraphView::Days, "Prev/Next: views · Select: earlier · Back: menu"),
            (true, StatsGraphView::Periods, "Prev: days read · Back: menu"),
        ] {
            assert_eq!(key_legend(true, ready, view), x3.as_bytes());
            assert_eq!(key_legend(false, ready, view), b"");
        }
    }

    #[test]
    fn book_panel_days_preserves_28_portrait_and_42_landscape() {
        let mut settings = ViewSettings::default();
        settings.orientation = newt_core::preferences::Orientation::Portrait;
        assert_eq!(book_panel_days(settings), 28);
        settings.orientation = newt_core::preferences::Orientation::LandscapeCcw;
        assert_eq!(book_panel_days(settings), 42);
        settings.orientation = newt_core::preferences::Orientation::LandscapeCw;
        assert_eq!(book_panel_days(settings), 42);
    }
}
