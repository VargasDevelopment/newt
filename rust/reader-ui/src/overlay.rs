use crate::*;
use core::fmt::Write;
use newt_core::frame::{INPUT_CAPS, InputCaps};
use newt_core::progress::Progress;
use newt_core::settings_contract::{FONT, FULL_REFRESH, Lookup, ORIENTATION, SLIM_PROGRESS_BAR, TEXT_SIZE, on_off};
use newt_phased_reader::ChapterMenuView;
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
    let g = newt_core::preferences::geometry(settings);
    let mut c = UiCanvas::new(Some(&mut *frame), g.width.into(), g.height.into());
    let mut sample = None;
    let OverlayGeometry { x, y, width: w, height } = overlay_geometry(settings);
    let h = height + if ui.panel == ReaderPanel::Settings { SETTINGS_EXTRA_HEIGHT } else { 0 };
    c.clip(x, y, w, h);
    c.panel(x, y, w, h);
    let heading: &[u8] = match ui.panel {
        ReaderPanel::Chapters => b"Chapters",
        ReaderPanel::Settings => b"Reading settings",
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
    let row_y = y + 100;
    // One row's text, then the hint line, reuse this.
    let mut scratch = [0; 64];
    match ui.panel {
        ReaderPanel::Menu => {
            if ready {
                let labels: [&[u8]; 6] = [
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
                ];
                let hidden = ui.finish == ReaderFinishRow::Hidden;
                let focus = if ui.selected < 6 && !(hidden && ui.selected == 4) {
                    ui.selected
                } else {
                    5
                };
                let mut shown = 0;
                for (id, label) in labels.into_iter().enumerate() {
                    if id == 4 && hidden {
                        continue;
                    }
                    c.focus(
                        x + 18,
                        row_y + shown * 43,
                        w - 40,
                        Some(label),
                        id as u32 == focus,
                    );
                    shown += 1;
                }
            } else {
                c.focus(
                    x + 18,
                    row_y,
                    w - 40,
                    Some(b"Reading settings"),
                    ui.selected != 5,
                );
                c.focus(x + 18, row_y + 43, w - 40, Some(b"Home"), ui.selected == 5);
            }
        }
        ReaderPanel::Chapters => {
            let info = chapters.as_ref().map(|v| v.info()).unwrap_or_default();
            let fallback = chapters.as_ref().map(|v| v.fallback()).unwrap_or_default();
            if !ready || !info.valid || info.count == 0 {
                text(
                    &mut c,
                    x + 22,
                    row_y + 12,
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
                        let top = row_y + i as i32 * 43;
                        let marker = if chapter.current {
                            width(b"/ current", 17, true) + 18
                        } else {
                            0
                        };
                        if chapter.current {
                            c.clip(x, y, w - 30 - marker, h);
                        }
                        c.focus(
                            x + 18,
                            top,
                            w - 40,
                            Some(&label),
                            chapter.index == info.focus,
                        );
                        if chapter.current {
                            c.clip(x, y, w, h);
                            text(
                                &mut c,
                                x + w - 30 - marker,
                                top + 10,
                                b"/ current",
                                17,
                                true,
                                marker,
                            );
                        }
                    }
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
                text(&mut c, x + 22, y + h - 63, line, 21, false, w - 44);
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
                let top = row_y + i as i32 * 43;
                c.focus(x + 18, top, w - 40, Some(label), row == focus);
                if row == SettingsRow::Font {
                    // Right-aligned in the row, on a baseline above the focus underline.
                    sample = Some((x + w - 30, top + 30));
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
        _ => choose_hint(&INPUT_CAPS),
    };
    text(&mut c, x + 22, y + h - 32, hint, 17, false, w - 44);
    drop(c);
    if let Some((right, baseline)) = sample {
        draw_font_sample(frame, settings.orientation.is_landscape(), right, baseline, ui.draft);
    }
}

/// The menus' key legend. A touch-first device has no keys to name.
fn choose_hint(input: &InputCaps) -> &'static [u8] {
    if input.touch_first() { b"" } else { b"Prev/Next: choose / Select / Back" }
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
        // The same pages line as Quick start's card, with the device's note.
        (true, _, SettingsRow::Orientation) => {
            joined(out, ui.draft.orientation.pages_line(), " ", "Home stays in portrait.")
        }
        (true, _, SettingsRow::TextSize | SettingsRow::Font) => b"Book text only. Pages reflow when saved.",
        _ => choose_hint(&INPUT_CAPS),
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
        assert_eq!(choose_hint(&INPUT_CAPS), b"Prev/Next: choose / Select / Back");
        assert_eq!(choose_hint(&salamander_device::a4_fixture::INPUT_CAPS), b"");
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
                Some(&mut actual), Some(reader.chapter_menu()), None, None);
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
