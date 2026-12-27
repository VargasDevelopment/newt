use crate::*;
use core::fmt::Write;
use newt_core::frame::LayoutRect;
use newt_core::hit_target::{HitTarget, HitTargets};
use newt_core::progress::Progress;
use newt_core::settings_contract::{FONT, FULL_REFRESH, Lookup, ORIENTATION, SLIM_PROGRESS_BAR, TEXT_SIZE, on_off};
use newt_phased_reader::ChapterMenuView;
use newt_reader_navigation::MenuInfo;
/// The menu view borrows canonical navigation for this paint only.
#[allow(clippy::too_many_arguments)]
pub fn render_reader_overlay(
    ui: &ReaderUiState,
    settings: ViewSettings,
    title: Option<&[u8]>,
    progress: &Progress,
    ready: bool,
    frame: Option<&mut Frame>,
    chapters: Option<ChapterMenuView<'_>>,
    #[cfg(feature = "hub-demo")] page: &newt_phased_reader::PageInfo,
    failure_line: Option<&[u8]>,
    book: Option<&BookStatsView>,
) {
    let Some(frame) = frame else { return };
    if ui.panel == ReaderPanel::Page {
        return;
    }
    if ui.panel == ReaderPanel::Statistics {
        return render_statistics_panel(ui, settings, title, progress, ready, Some(frame), book);
    }
    #[cfg(feature = "hub-demo")]
    if ui.panel == ReaderPanel::Syncing {
        let g = newt_core::preferences::geometry(settings);
        return render_hub_sync_card(i32::from(g.width), i32::from(g.height), None, Some(frame));
    }
    let g = newt_core::preferences::geometry(settings);
    let mut c = UiCanvas::new(Some(&mut *frame), g.width.into(), g.height.into()).with_modality(ui.modality);
    let mut sample = None;
    let card = overlay_geometry(settings).for_panel(ui.panel);
    let OverlayGeometry { x, y, width: w, height: h } = card;
    c.clip(x, y, w, h);
    c.panel(x, y, w, h);
    let heading: &[u8] = match ui.panel {
        ReaderPanel::Chapters => b"Chapters",
        ReaderPanel::Settings => b"Reading settings",
        #[cfg(feature = "hub-demo")]
        ReaderPanel::Offer | ReaderPanel::OfferMissing | ReaderPanel::StayUnconfirmed => b"Sync",
        _ => b"Reading menu",
    };
    text(&mut c, x + 22, y + 22, heading, 28, true, w - 44);
    let mut shown = [0; 128];
    if ready && title.is_some_and(|s| !cstr(s).is_empty()) {
        newt_ui_canvas::book_title(title, &mut shown);
    } else {
        let _ = write!(Buffer::new(&mut shown), "Book unavailable");
    }
    para(&mut c, x + 22, y + 59, &shown, 21, w - 44, y + 89);
    // One row's text, then the hint line, reuse this.
    let mut scratch = [0; 64];
    match ui.panel {
        ReaderPanel::Menu => {
            if ready {
                let labels: [&[u8]; MENU_ROWS as usize] = [
                    b"Return to reading",
                    b"Chapters",
                    b"Reading settings",
                    b"Reading statistics",
                    if ui.finish == ReaderFinishRow::Undo {
                        b"Mark as not finished"
                    } else {
                        b"Mark as finished"
                    },
                    b"Home",
                    #[cfg(feature = "hub-demo")]
                    b"Sync",
                ];
                let focus = if ui.selected < MENU_ROWS && !(ui.finish == ReaderFinishRow::Hidden && ui.selected == 4) {
                    ui.selected
                } else {
                    5
                };
                for (slot, id) in menu_rows(ui, ready) {
                    let row = card.row(slot);
                    c.focus(row.x, row.y, row.width, Some(labels[usize::from(id)]), u32::from(id) == focus);
                }
            } else {
                let (settings, home) = (card.row(0), card.row(1));
                c.focus(settings.x, settings.y, settings.width, Some(b"Reading settings"), ui.selected != 5);
                c.focus(home.x, home.y, home.width, Some(b"Home"), ui.selected == 5);
            }
        }
        ReaderPanel::Chapters => {
            let info = chapters.as_ref().map(|v| v.info()).unwrap_or_default();
            let fallback = chapters.as_ref().map(|v| v.fallback()).unwrap_or_default();
            if !ready || !info.valid || info.count == 0 {
                text(
                    &mut c,
                    x + 22,
                    card.row(0).y + 12,
                    b"No chapters available",
                    21,
                    false,
                    w - 44,
                );
            } else {
                if let Some(chapters) = chapters {
                    for i in 0..u32::from(info.visible) {
                        let chapter = chapters.row(info.first + i);
                        if !chapter.valid {
                            continue;
                        }
                        let mut label = [0; 96];
                        newt_ui_canvas::chapter_label(
                            Some(chapter.label),
                            chapter.spine,
                            &mut label,
                        );
                        let row = card.row(i as i32);
                        let marker = if chapter.current {
                            width(b"/ current", 17, true) + 18
                        } else {
                            0
                        };
                        if chapter.current {
                            c.clip(x, y, w - 30 - marker, h);
                        }
                        c.focus(row.x, row.y, row.width, Some(&label), chapter.index == info.focus);
                        if chapter.current {
                            c.clip(x, y, w, h);
                            text(
                                &mut c,
                                x + w - 30 - marker,
                                row.y + 10,
                                b"/ current",
                                17,
                                true,
                                marker,
                            );
                        }
                    }
                }
                let pager = chapters_pager(ui, card, info);
                if let Some((band, previous, next)) = pager {
                    let clip = newt_system_ui::Card { x, y, width: w, height: h };
                    newt_system_ui::draw_pager(&mut c, clip, band, previous, next, &mut ());
                }
                let line: &[u8] =
                    if ui.notice == ReaderUiNotice::ChapterJumpFailed && failure_line.is_some() {
                        failure_line.unwrap_or(b"")
                    } else if ui.notice == ReaderUiNotice::ChapterLocationUnresolved {
                        b"That chapter's location could not be found"
                    } else if fallback == newt_phased_reader::ContentsFallback::Capacity {
                        b"Contents too large; numbers shown."
                    } else if fallback == newt_phased_reader::ContentsFallback::Invalid {
                        b"Contents unreadable; numbers shown."
                    } else if info.authored {
                        b"From the book's contents"
                    } else {
                        b"This book has no contents list"
                    };
                // Under a pager the line takes the touch-empty hint's place.
                let line_top = if pager.is_some() { y + h - 32 } else { y + h - 63 };
                text(&mut c, x + 22, line_top, line, 21, false, w - 44);
            }
        }
        #[cfg(feature = "hub-demo")]
        ReaderPanel::Offer | ReaderPanel::OfferMissing => {
            let exact = ui.panel == ReaderPanel::Offer;
            let line: &[u8] = if exact {
                offer_location(ui.offered, page, &mut scratch);
                &scratch
            } else {
                b"This Newt can't find that place. Open the same book file on both Newts."
            };
            para(&mut c, x + 22, card.row(0).y + 4, line, 21, w - 44, card.row(0).y + 90);
            let rows: &[&[u8]] = if exact { &[b"Go to that place", b"Stay here"] } else { &[b"Stay here"] };
            for (i, label) in rows.iter().enumerate() {
                let row = offer_row(card, i as u8);
                let focused = i as u32 == ui.selected;
                if newt_core::frame::INPUT_CAPS.touch_first() {
                    draw_action(&mut c, row, label, focused);
                } else {
                    c.focus(row.x, row.y, row.width, Some(label), focused);
                }
            }
        }
        #[cfg(feature = "hub-demo")]
        ReaderPanel::StayUnconfirmed => {
            para(&mut c, x + 22, card.row(0).y + 4,
                b"Stay may not be saved. Opening this book again checks the card.", 21, w - 44, card.row(0).y + 90);
            if newt_core::frame::INPUT_CAPS.touch_first() {
                let row = offer_row(card, 0);
                draw_action(&mut c, row, b"Return to the page", true);
            }
        }
        ReaderPanel::Settings => {
            let draft = ui.draft;
            let focus = SettingsRow::at(ui.selected);
            for (i, row) in SettingsRow::ALL.into_iter().enumerate() {
                let setting = match row {
                    SettingsRow::Orientation => Some((ORIENTATION.name, draft.orientation.label())),
                    SettingsRow::TextSize => Some((TEXT_SIZE.name, draft.text_size.label())),
                    SettingsRow::Font => Some((FONT.name, FONT_LABELS[draft.font as usize])),
                    SettingsRow::SlimProgressBar => {
                        Some((SLIM_PROGRESS_BAR.name, on_off(draft.slim_progress_bar)))
                    }
                    SettingsRow::Refresh => Some((FULL_REFRESH.name, REFRESH.get(draft.refresh_pages))),
                    SettingsRow::Save | SettingsRow::Cancel => None,
                };
                let label: &[u8] = match (setting, row) {
                    (Some((name, choice)), _) => joined(&mut scratch, name, ": ", choice),
                    (None, SettingsRow::Save) if ui.preferences_writable => b"Save and return",
                    (None, SettingsRow::Save) => b"Save unavailable",
                    (None, _) => b"Cancel",
                };
                let bounds = card.row(i as i32);
                if newt_core::frame::INPUT_CAPS.touch_first()
                    && ((row == SettingsRow::Save && ui.preferences_writable) || row == SettingsRow::Cancel)
                {
                    draw_action(&mut c, bounds, label, row == focus);
                } else {
                    c.focus(bounds.x, bounds.y, bounds.width, Some(label), row == focus);
                }
                if row == SettingsRow::Font {
                    // Right-aligned in the row, on a baseline above the focus underline.
                    sample = Some((x + w - 30, bounds.y + 30));
                }
            }
        }
        _ => {}
    }
    let hint: &[u8] = match (ui.panel, ui.notice) {
        (ReaderPanel::Menu, ReaderUiNotice::FinishSaveFailed) => b"Could not save. Try again.",
        (ReaderPanel::Menu, ReaderUiNotice::FinishUnconfirmed) => {
            b"Save unconfirmed. Restart may use old or new."
        }
        (ReaderPanel::Menu, ReaderUiNotice::FinishOpening) => {
            b"Still opening this book. Try again soon."
        }
        (ReaderPanel::Settings, _) => settings_note(ui, &mut scratch),
        #[cfg(feature = "hub-demo")]
        (ReaderPanel::Offer | ReaderPanel::OfferMissing, ReaderUiNotice::SaveFailed) => b"Could not save. Try again.",
        #[cfg(feature = "hub-demo")]
        (ReaderPanel::StayUnconfirmed, _) if ui.modality.shows_navigation_focus() => b"Select or Back: return to the page",
        _ => choose_hint(ui.modality.shows_navigation_focus()),
    };
    text(&mut c, x + 22, y + h - 32, hint, 17, false, w - 44);
    drop(c);
    if let Some((right, baseline)) = sample {
        draw_font_sample(frame, settings.orientation.is_landscape(), right, baseline, ui.draft);
    }
}

#[inline(always)]
fn draw_action(c: &mut UiCanvas<'_>, bounds: OverlayRow, label: &[u8], focused: bool) {
    let style = if focused && c.shows_navigation_focus() {
        newt_system_ui::ButtonStyle::Filled
    } else {
        newt_system_ui::ButtonStyle::Outline
    };
    let rect = newt_system_ui::Card {
        x: bounds.x,
        y: bounds.y,
        width: bounds.width,
        height: ROW_HEIGHT,
    };
    newt_system_ui::draw_touch_button(c, rect, label, style);
}

#[cfg(feature = "hub-demo")]
fn offer_location(place: newt_core::progress::Locator, page: &newt_phased_reader::PageInfo, out: &mut [u8]) {
    // A spine can contain several authored chapters. Only the open section has a known length.
    let mut line = Buffer::new(out);
    let direction = if (place.spine, place.character) < (page.spine, page.char_start) {
        "behind"
    } else {
        "ahead"
    };
    let _ = write!(line, "Your other Newt is {direction} in Section {}", place.spine.saturating_add(1));
    if place.spine == page.spine && page.total_chars != 0 && place.character <= page.total_chars {
        let percent = u64::from(place.character) * 100 / u64::from(page.total_chars);
        let _ = write!(line, ", {percent}% through it");
    }
}

/// The reading screen's touch targets in `targets.screen()`, the oriented
/// logical screen it paints ([`reader_screen`] on this device), for what
/// `compose_reader_ui` shows. A page splits into [`page_tap_targets`]. Overlay
/// rows activate with the index that focuses them: the Menu's `selected` id,
/// the Reading settings row, or the chapter's visible slot (add
/// `MenuInfo::first`). Off the card goes Back, and so does the whole failure
/// page shown in place of an unavailable panel.
///
/// The Back strips sit flush with the card. Rows tile the card's row area
/// across its full width and pitch (with the last row reaching the card's
/// bottom unless a Chapters pager sits below it) so taps inside the row area
/// never miss or fall through to Back, while the card's header stays inert.
pub fn reader_hit_targets<const N: usize>(
    ui: &ReaderUiState,
    ready: bool,
    chapters: Option<&ChapterMenuView<'_>>,
    targets: &mut HitTargets<N>,
) {
    if ui.panel == ReaderPanel::Page {
        return page_tap_targets(targets);
    }
    let screen = targets.screen();
    let whole = LayoutRect { left: 0, top: 0, right: screen.width, bottom: screen.height };
    if !overlay_painted(ui, ready, chapters) {
        let _ = targets.push(HitTarget::new(whole, Action::Back, None));
        return;
    }
    let card = overlay_in(screen).for_panel(ui.panel);
    // A rejected target is unreachable, never misplaced; overflow latches.
    let mut push = |rect, action, index| {
        let _ = targets.push(HitTarget::new(rect, action, index));
    };
    let mut row = |slot: i32, id: u8, last: bool| {
        push(card.row_band(slot, last, screen), Action::Activate, Some(id));
    };
    match ui.panel {
        ReaderPanel::Menu => {
            let mut rows = menu_rows(ui, ready).peekable();
            while let Some((slot, id)) = rows.next() {
                row(slot, id, rows.peek().is_none());
            }
        }
        ReaderPanel::Chapters => {
            if let Some(chapters) = chapters.filter(|view| chapters_listed(ready, view.info())) {
                let pager = chapters_pager(ui, card, chapters.info());
                let mut slots = chapter_slots(chapters).peekable();
                while let Some(slot) = slots.next() {
                    row(slot, slot as u8, pager.is_none() && slots.peek().is_none());
                }
                if let Some((band, previous, next)) = pager {
                    for (side, action) in newt_system_ui::pager_sides(band, previous, next) {
                        push(rect_in(screen, side.x, side.y, side.x + side.width, side.y + side.height), action, None);
                    }
                }
            }
        }
        ReaderPanel::Settings => {
            let last = SettingsRow::ALL.len() - 1;
            (0..SettingsRow::ALL.len()).for_each(|i| row(i as i32, i as u8, i == last));
        }
        ReaderPanel::Statistics if newt_core::frame::INPUT_CAPS.touch_first() => {
            let mut button = |r: newt_system_ui::Card, action, index| {
                push(rect_in(screen, r.x, r.y, r.x + r.width, r.y + r.height), action, index);
            };
            button(card.stats_back(), Action::Back, None);
            for control in card.stats_controls(ui.stats.position(ui.selected as u8), ui.stats_earlier) {
                if let Some(tap) = control.tap {
                    button(control.rect, Action::Activate, Some(tap.index()));
                }
            }
        }
        ReaderPanel::Page | ReaderPanel::Statistics => {}
        #[cfg(feature = "hub-demo")]
        ReaderPanel::Offer | ReaderPanel::OfferMissing => {
            for index in 0..offer_rows(ui.panel) {
                push(offer_row(card, index).rect_in(screen), Action::Activate, Some(index));
            }
        }
        #[cfg(feature = "hub-demo")]
        ReaderPanel::StayUnconfirmed => push(offer_row(card, 0).rect_in(screen), Action::Activate, None),
        #[cfg(feature = "hub-demo")]
        ReaderPanel::Syncing => {}
    }
    let card = card.rect_in(screen);
    for rect in [
        LayoutRect { bottom: card.top, ..whole },
        LayoutRect { top: card.bottom, ..whole },
        LayoutRect { left: 0, right: card.left, ..card },
        LayoutRect { left: card.right, right: whole.right, ..card },
    ] {
        push(rect, Action::Back, None);
    }
}

/// Apply the selected row or Statistics control before Activate.
pub fn select_overlay_row(
    ui: &mut ReaderUiState, ready: bool, chapters: Option<&ChapterMenuView<'_>>, index: u8,
) -> bool {
    let selected = match ui.panel {
        ReaderPanel::Statistics if ready => {
            let mut focus = ui.selected as u8;
            if !ui.stats.select(&mut focus, index) { return false; }
            u32::from(focus)
        }
        ReaderPanel::Menu if menu_rows(ui, ready).any(|(_, id)| index == id) => u32::from(index),
        ReaderPanel::Settings if usize::from(index) < SettingsRow::ALL.len() => u32::from(index),
        #[cfg(feature = "hub-demo")]
        ReaderPanel::Offer | ReaderPanel::OfferMissing if index < offer_rows(ui.panel) => u32::from(index),
        ReaderPanel::Chapters => {
            let Some(chapters) = chapters.filter(|view| chapters_listed(ready, view.info())) else { return false; };
            if !chapter_slots(chapters).any(|slot| slot == i32::from(index)) { return false; }
            chapters.info().first + u32::from(index)
        }
        _ => return false,
    };
    ui.selected = selected;
    true
}

/// Give the forward turn more thumb room while keeping the centre in Menu.
pub fn page_tap_targets<const N: usize>(targets: &mut HitTargets<N>) {
    let body = targets.screen().content_rect();
    let width = u32::from(body.right - body.left);
    let first = body.left + (width * 28 / 100) as u16;
    let second = body.left + (width * 55 / 100) as u16;
    for (left, right, action) in [
        (body.left, first, Action::Previous),
        (first, second, Action::Activate),
        (second, body.right, Action::Next),
    ] {
        let _ = targets.push(HitTarget::new(LayoutRect { left, right, ..body }, action, None));
    }
}

/// Menu rows, top to bottom, as `(slot, id)`; `id` is the `selected` value
/// that focuses the row. Until the book is ready only settings and Home show.
fn menu_rows(ui: &ReaderUiState, ready: bool) -> impl Iterator<Item = (i32, u8)> {
    let hidden = ui.finish == ReaderFinishRow::Hidden;
    (0..).zip((0..MENU_ROWS as u8).filter(move |&id| {
        if ready { !(hidden && id == 4) } else { id == 2 || id == 5 }
    }))
}

#[cfg(feature = "hub-demo")]
fn offer_rows(panel: ReaderPanel) -> u8 { if panel == ReaderPanel::Offer { 2 } else { 1 } }

#[cfg(feature = "hub-demo")]
fn offer_row(card: OverlayGeometry, index: u8) -> OverlayRow {
    let mut row = card.row(i32::from(index));
    row.y += 100;
    row
}

/// Whether Chapters lists rows rather than saying none are available. The
/// overlay spells this condition out: through this call it costs X3 flash.
fn chapters_listed(ready: bool, info: MenuInfo) -> bool {
    ready && info.valid && info.count != 0
}

/// Touch turns a Chapters list longer than its rows with a pager under them:
/// its band and whether each side shows.
fn chapters_pager(ui: &ReaderUiState, card: OverlayGeometry, info: MenuInfo) -> Option<(newt_system_ui::Card, bool, bool)> {
    let window = newt_reader_navigation::chapter_window(info.count);
    if ui.modality.shows_navigation_focus() || window.count <= window.shown {
        return None;
    }
    let row = card.row(window.shown as i32);
    let band = newt_system_ui::Card { x: row.x, y: row.y, width: row.width, height: newt_system_ui::PAGER_HEIGHT };
    Some((band, info.first > 0, info.first < window.count - window.shown))
}

/// The visible slots holding a valid chapter; an invalid row leaves its slot empty.
fn chapter_slots<'a>(chapters: &'a ChapterMenuView<'_>) -> impl Iterator<Item = i32> + 'a {
    let info = chapters.info();
    (0..u32::from(info.visible)).filter(move |&i| chapters.row(info.first + i).valid).map(|i| i as i32)
}

/// The menus' key legend for button navigation.
fn choose_hint(show_focus: bool) -> &'static [u8] {
    if show_focus { b"Prev/Next: choose / Select / Back" } else { b"" }
}
/// Small centered Sync status card over a frosted backdrop, shared by the
/// reader's immediate acknowledgment and the Hub-sync boot screen.
#[cfg(feature = "hub-demo")]
pub fn render_hub_sync_card(width: i32, height: i32, title: Option<&[u8]>, frame: Option<&mut Frame>) {
    let Some(frame) = frame else { return };
    let mut c = UiCanvas::new(Some(frame), width, height);
    let has_title = title.is_some_and(|s| !cstr(s).is_empty());
    let w = 448;
    let h = if has_title { 164 } else { 132 };
    let x = (width - w) / 2;
    let y = (height - h) / 2;
    c.clip(x, y, w, h);
    c.panel(x, y, w, h);
    text(&mut c, x + 22, y + 22, b"Sync", 28, true, w - 44);
    let body_y = if has_title {
        let mut shown = [0; 128];
        newt_ui_canvas::book_title(title, &mut shown);
        para(&mut c, x + 22, y + 59, &shown, 21, w - 44, y + 89);
        y + 100
    } else {
        y + 66
    };
    para(
        &mut c,
        x + 22,
        body_y,
        "Syncing with your other Newt…".as_bytes(),
        21,
        w - 44,
        y + h - 18,
    );
}


/// Full refresh's labels. Its value is a page count, not a typed choice.
const REFRESH: Lookup<3> = FULL_REFRESH.labels();
const FONT_LABELS: [&str; newt_core::preferences::ReadingFont::ALL.len()] = FONT.labels().by_stored();

/// `first`, `between` and `second` end to end in `out`, cut to fit. Every
/// formatted line on this panel comes through here, so the formatting code
/// is in flash once.
#[inline(never)]
fn joined<'a>(out: &'a mut [u8; 64], first: &str, between: &str, second: &str) -> &'a [u8] {
    let _ = write!(Buffer::new(out), "{first}{between}{second}");
    out
}

/// Reading settings' hint line: storage and save problems first, then a note
/// on the focused row.
fn settings_note<'a>(ui: &ReaderUiState, out: &'a mut [u8; 64]) -> &'a [u8] {
    match (ui.preferences_writable, ui.notice, SettingsRow::at(ui.selected)) {
        (false, _, _) => b"Settings storage unavailable",
        (true, ReaderUiNotice::PartialSave, _) => b"Some changes saved. Try again.",
        (true, ReaderUiNotice::SaveFailed, _) => b"Could not verify save. Draft kept.",
        (true, _, _) if !ui.modality.shows_navigation_focus() => b"",
        // The same pages line as Quick start's card, with the device's note.
        (true, _, SettingsRow::Orientation) => {
            joined(out, ui.draft.orientation.pages_line(), " ", "Home stays in portrait.")
        }
        (true, _, SettingsRow::TextSize | SettingsRow::Font) => b"Book text only. Pages reflow when saved.",
        _ => choose_hint(ui.modality.shows_navigation_focus()),
    }
}

/// "Aa" in the draft reading font and size, right-aligned at `right`, so
/// the row previews the choice. Placed right to left: "a" ends at `right`.
fn draw_font_sample(frame: &mut Frame, landscape: bool, right: i32, baseline: i32, draft: ViewSettings) {
    use newt_core::page_renderer::Font;
    let mut atlas = newt_reader_atlas::ReaderAtlas::new(draft.font);
    let (px, geometry) = (draft.text_size.px(), newt_reader_atlas::Geometry::reader(landscape));
    let (upper, lower) = (u32::from(b'A'), u32::from(b'a'));
    let lower_at = right - i32::from(atlas.advance(lower, px, 0));
    let upper_at = lower_at - i32::from(atlas.advance(upper, px, 0) + atlas.kerning(upper, lower, px, 0));
    // The frame and geometry match by construction, so drawing cannot fail.
    let _ = atlas.draw(frame, geometry, upper_at, baseline, upper, px, 0);
    let _ = atlas.draw(frame, geometry, lower_at, baseline, lower, px, 0);
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use newt_phased_reader::{ContentsFallback, PageLayout, PhasedReader, Selection};
    use newt_reader_navigation::{Section, metadata::Metadata};
    use newt_core::{package_parsers::{ManifestItem, PackageResult, TocEntry}, zip_window::arena::Arena};
    use std::boxed::Box;

    #[test]
    fn key_legend_names_keys_only_on_a_button_led_device() {
        assert_eq!(choose_hint(true), b"Prev/Next: choose / Select / Back");
        assert_eq!(choose_hint(false), b"");
    }

    #[test]
    fn orientation_hint_names_the_pages_and_the_device_note() {
        let hint = |orientation| {
            let ui = ReaderUiState {
                panel: ReaderPanel::Settings,
                draft: ViewSettings { orientation, ..Default::default() },
                ..Default::default()
            };
            let mut out = [0; 64];
            cstr(settings_note(&ui, &mut out)).to_vec()
        };
        // The X3 names where its buttons end up in each landscape, and says
        // nothing about portrait.
        assert_eq!(hint(Orientation::LandscapeCcw), b"Wide pages, buttons right. Home stays in portrait.");
        assert_eq!(hint(Orientation::LandscapeCw), b"Wide pages, buttons left. Home stays in portrait.");
        assert_eq!(hint(Orientation::Portrait), b"Tall pages, held like a book. Home stays in portrait.");
    }

    #[test]
    fn contents_overlay_explains_capacity_damage_and_absence() {
        let settings = ViewSettings { orientation: Orientation::Portrait, ..Default::default() };
        let ui = ReaderUiState { panel: ReaderPanel::Chapters, ..Default::default() };
        let OverlayGeometry { x, y, width: w, height: h } = overlay_geometry(settings);
        assert_eq!(newt_core::preferences::geometry(settings).width, 528);
        for (fallback, authored, expected) in [
            (ContentsFallback::Capacity, false, b"Contents too large; numbers shown.".as_slice()),
            (ContentsFallback::Invalid, false, b"Contents unreadable; numbers shown.".as_slice()),
            (ContentsFallback::None, false, b"This book has no contents list".as_slice()),
            (ContentsFallback::None, true, b"From the book's contents".as_slice()),
        ] {
            assert!(width(expected, 21, false) <= w - 44, "portrait notice is clipped");
            let mut bytes = [0; 64];
            let mut arena = Arena::new(&mut bytes);
            let href = arena.copy_nul_ref(Some(b"chapter.xhtml"));
            let title = arena.copy_nul_ref(Some(b"Start"));
            let media_type = arena.copy_nul_ref(Some(b"application/xhtml+xml"));
            let manifest = [ManifestItem { href, media_type, ..Default::default() }];
            let entries = [newt_core::zip_container::Entry { name: href,
                name_hash: newt_core::zip_container::hash_path(b"chapter.xhtml"), ..Default::default() }];
            let toc = [TocEntry { href, title, ..Default::default() }];
            let package = PackageResult { spine_count: 1, ..Default::default() };
            let book = Metadata { arena: &arena, package: &package,
                manifest: &manifest, spine: &[0], toc: if authored { &toc } else { &[] }, entries: &entries,
                directory_offset: 0 };
            let mut selections = [Selection::default(), Selection::default()];
            assert!(selections[1].navigation.bind_menu(&book, Section::default(), 0, &mut [0]));
            selections[1].navigation.set_contents_fallback(fallback);
            let reader = PhasedReader::new(&mut selections, None, PageLayout::PORTRAIT);
            assert!(reader.chapter_menu().info().valid);
            assert_eq!(reader.chapter_menu().info().authored, authored);
            let mut actual = Box::new([0; newt_core::frame::FRAME_BYTES]);
            render_reader_overlay(&ui, settings, None, &Progress::default(), true,
                Some(&mut actual), Some(reader.chapter_menu()), #[cfg(feature = "hub-demo")] &Default::default(), None, None);
            // Replace only the notice with its independently specified text;
            // the rest of the real overlay must remain identical.
            let mut wanted = actual.clone();
            let g = newt_core::preferences::geometry(settings);
            let mut canvas = UiCanvas::new(Some(&mut wanted), g.width.into(), g.height.into());
            canvas.rect(x + 22, y + h - 63, w - 44, 26, false);
            text(&mut canvas, x + 22, y + h - 63, expected, 21, false, w - 44);
            assert!(actual[..] == wanted[..], "wrong Contents footer for {fallback:?}");
        }
    }
}

#[cfg(test)]
#[path = "overlay_targets_tests.rs"]
mod targets_tests;
