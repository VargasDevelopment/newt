// SPDX-License-Identifier: MIT
extern crate std;
use super::*;
use newt_core::frame::{FRAME_BYTES, Insets};
use salamander_device::a4;
use std::{boxed::Box, vec::Vec};

const PORTRAIT_X3: ViewSettings = ViewSettings { orientation: Orientation::Portrait, ..ViewSettings::DEFAULT };

fn settings(orientation: Orientation) -> ViewSettings {
    ViewSettings { orientation, ..PORTRAIT_X3 }
}

fn targets(ui: &ReaderUiState, ready: bool, screen: Screen) -> HitTargets {
    let mut targets = HitTargets::new(screen);
    targets.clear(screen, 3);
    reader_hit_targets(ui, ready, None, &mut targets);
    assert!(!targets.overflowed());
    assert_eq!(targets.generation(), 3);
    targets
}

fn render(ui: &ReaderUiState, settings: ViewSettings, ready: bool, fill: u8) -> Box<Frame> {
    let mut frame = Box::new([fill; FRAME_BYTES]);
    render_reader_overlay(ui, settings, Some(b"Book"), &Progress::default(), ready, Some(&mut frame), None, #[cfg(feature = "hub-demo")] &Default::default(), None, None);
    frame
}

/// The bounding box of pixels in `area` where `keep(at)` holds.
fn bounds(screen: Screen, area: LayoutRect, keep: impl Fn(usize) -> bool) -> Option<LayoutRect> {
    let mut found: Option<LayoutRect> = None;
    for y in area.top..area.bottom.min(screen.height) {
        for x in area.left..area.right.min(screen.width) {
            if keep(usize::from(y) * usize::from(screen.width) + usize::from(x)) {
                let b = found.get_or_insert(LayoutRect { left: x, top: y, right: x + 1, bottom: y + 1 });
                *b = LayoutRect { left: b.left.min(x), top: b.top.min(y), right: b.right.max(x + 1), bottom: b.bottom.max(y + 1) };
            }
        }
    }
    found
}

fn bit(frame: &Frame, at: usize) -> bool {
    frame[at / 8] & (0x80 >> (at % 8)) != 0
}

fn rows(targets: &HitTargets) -> Vec<HitTarget> {
    targets.as_slice().iter().copied().filter(|t| t.action == Action::Activate).collect()
}

fn whole(screen: Screen) -> LayoutRect {
    LayoutRect { left: 0, top: 0, right: screen.width, bottom: screen.height }
}

/// Every pixel of `screen` lies in exactly one Back strip or the card.
fn assert_back_surrounds(targets: &HitTargets, card: LayoutRect) {
    let screen = targets.screen();
    let backs: Vec<_> = targets.as_slice().iter().filter(|t| t.action == Action::Back).collect();
    assert!(backs.iter().all(|t| t.index.is_none()));
    let inside = |r: LayoutRect, x, y| (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y);
    for y in 0..screen.height {
        for x in 0..screen.width {
            let hits = backs.iter().filter(|t| inside(t.rect, x, y)).count() + usize::from(inside(card, x, y));
            assert_eq!(hits, 1, "({x}, {y})");
        }
    }
}

#[test]
fn x3_rows_and_card_are_drawn_where_they_are_tapped() {
    // Sync is the last row, and like Mark it needs a ready book.
    let hidden = &[0, 1, 2, 3, 5, #[cfg(feature = "hub-demo")] 6][..];
    let undo = &[0, 1, 2, 3, 4, 5, #[cfg(feature = "hub-demo")] 6][..];
    let panels = [
        (ReaderPanel::Menu, ReaderFinishRow::Hidden, true, hidden),
        (ReaderPanel::Menu, ReaderFinishRow::Undo, true, undo),
        (ReaderPanel::Menu, ReaderFinishRow::Mark, false, &[2, 5][..]),
        (ReaderPanel::Settings, ReaderFinishRow::Hidden, true, &[0, 1, 2, 3, 4, 5, 6][..]),
        (ReaderPanel::Statistics, ReaderFinishRow::Hidden, true, &[][..]),
    ];
    for orientation in Orientation::ALL {
        let settings = settings(orientation);
        let screen = reader_screen(settings);
        for (panel, finish, ready, ids) in panels {
            let ui = |selected| ReaderUiState { panel, finish, selected, ..ReaderUiState::default() };
            let targets = targets(&ui(0), ready, screen);
            let rows = rows(&targets);
            assert_eq!(rows.iter().map(|t| t.index.unwrap()).collect::<Vec<_>>(), ids, "{panel:?} {orientation:?}");
            // The card is what the overlay paints over the page.
            let (dark, light) = (render(&ui(0), settings, ready, 0), render(&ui(0), settings, ready, 0xff));
            let card = bounds(screen, whole(screen), |at| bit(&dark, at) == bit(&light, at)).unwrap();
            assert_back_surrounds(&targets, card);
            let overlay_card = overlay_geometry(settings).for_panel(panel);
            for (slot, row) in rows.iter().enumerate() {
                let is_last = slot + 1 == rows.len();
                assert_eq!(row.rect, overlay_card.row_band(slot as i32, is_last, screen));
                let drawn_rect = overlay_card.row(slot as i32).rect_in(screen);
                // Focus moves to this row from another: drawing pixels are unchanged inside row(slot).
                let id = u32::from(row.index.unwrap());
                let other = if slot == 0 { rows[1].index.unwrap() } else { rows[0].index.unwrap() };
                let (on, off) = (render(&ui(id), settings, ready, 0), render(&ui(u32::from(other)), settings, ready, 0));
                // From just below the row above, so a row drawn too high still shows.
                let slot_band = LayoutRect { top: drawn_rect.top - (ROW_PITCH - ROW_HEIGHT) as u16, bottom: drawn_rect.top + ROW_PITCH as u16, ..card };
                let drawn = bounds(screen, slot_band, |at| bit(&on, at) != bit(&off, at)).unwrap();
                assert_eq!((drawn.left, drawn.right, drawn.bottom), (drawn_rect.left, drawn_rect.right, drawn_rect.bottom));
                assert!(drawn.top >= drawn_rect.top, "{panel:?} row {slot}");
                assert!(drawn.left >= row.rect.left && drawn.right <= row.rect.right);
                assert!(drawn.top >= row.rect.top && drawn.bottom <= row.rect.bottom);
            }
        }
    }
}

#[test]
fn a4_overlays_fit_their_capacity_in_every_orientation() {
    for safe in [Insets::ZERO, a4::SCREEN.safe] {
        let portrait = Screen { safe, ..a4::SCREEN };
        for orientation in Orientation::ALL {
            let screen = orientation.screen(portrait);
            let mut listed = Vec::new();
            for panel in [ReaderPanel::Menu, ReaderPanel::Settings, ReaderPanel::Statistics] {
                let ui = ReaderUiState { panel, finish: ReaderFinishRow::Mark, ..ReaderUiState::default() };
                listed.push((panel, targets(&ui, true, screen)));
            }
            #[cfg(feature = "hub-demo")]
            for panel in [ReaderPanel::Offer, ReaderPanel::OfferMissing, ReaderPanel::StayUnconfirmed] {
                let ui = ReaderUiState { panel, ..ReaderUiState::default() };
                listed.push((panel, targets(&ui, true, screen)));
            }
            with_chapters(7, |view| listed.push((ReaderPanel::Chapters, chapter_targets(true, Some(&view), screen))));
            for (panel, targets) in listed {
                let card = overlay_in(screen).for_panel(panel).rect_in(screen);
                assert_back_surrounds(&targets, card);
                let shown = rows(&targets);
                let expected = match panel {
                    ReaderPanel::Menu => if cfg!(feature = "hub-demo") { 7 } else { 6 },
                    ReaderPanel::Settings => SettingsRow::ALL.len(),
                    ReaderPanel::Chapters => 5,
                    #[cfg(feature = "hub-demo")]
                    ReaderPanel::Offer => 2,
                    #[cfg(feature = "hub-demo")]
                    ReaderPanel::OfferMissing | ReaderPanel::StayUnconfirmed => 1,
                    _ => 0,
                };
                assert_eq!(shown.len(), expected, "{panel:?} {orientation:?}");
                for row in shown {
                    let r = row.rect;
                    assert!(r.left >= card.left && r.right <= card.right && r.top >= card.top && r.bottom <= card.bottom);
                }
            }
        }
    }
}

#[test]
fn an_unavailable_panel_goes_back_from_anywhere() {
    let screen = reader_screen(PORTRAIT_X3);
    let back = [HitTarget::new(whole(screen), Action::Back, None)];
    for panel in [ReaderPanel::Statistics, ReaderPanel::Chapters] {
        let ui = ReaderUiState { panel, ..ReaderUiState::default() };
        assert_eq!(targets(&ui, false, screen).as_slice(), back, "{panel:?}");
    }
    // Menu and Settings still paint their card without a ready book.
    let menu = ReaderUiState { panel: ReaderPanel::Menu, ..ReaderUiState::default() };
    assert_eq!(rows(&targets(&menu, false, screen)).len(), 2);
    let settings = ReaderUiState { panel: ReaderPanel::Settings, ..ReaderUiState::default() };
    assert_eq!(rows(&targets(&settings, false, screen)).len(), SettingsRow::ALL.len());
    // A failed jump goes Back unless it kept a valid contents list.
    let mut selections = [newt_phased_reader::Selection::default(), newt_phased_reader::Selection::default()];
    let reader = newt_phased_reader::PhasedReader::new(&mut selections, None, newt_phased_reader::PageLayout::PORTRAIT);
    let invalid = reader.chapter_menu();
    assert!(!invalid.info().valid);
    for notice in [ReaderUiNotice::ChapterJumpFailed, ReaderUiNotice::ChapterLocationUnresolved] {
        let lost = ReaderUiState { panel: ReaderPanel::Chapters, notice, ..ReaderUiState::default() };
        assert_eq!(targets(&lost, true, screen).as_slice(), back, "{notice:?}");
        assert_eq!(chapter_targets_for(&lost, true, Some(&invalid), screen).as_slice(), back, "{notice:?}");
        with_chapters(7, |view| {
            let kept = chapter_targets_for(&lost, true, Some(&view), screen);
            assert_eq!((rows(&kept).len(), kept.as_slice().len()), (5, 9), "{notice:?}");
        });
    }
}

fn with_chapters(focus: u32, check: impl FnOnce(ChapterMenuView<'_>)) {
    use newt_core::{package_parsers::{ManifestItem, PackageResult}, zip_window::arena::Arena};
    use newt_phased_reader::{PageLayout, PhasedReader, Selection};
    use newt_reader_navigation::{Section, metadata::Metadata};
    let mut bytes = [0; 64];
    let mut arena = Arena::new(&mut bytes);
    let href = arena.copy_nul_ref(Some(b"chapter.xhtml"));
    let media_type = arena.copy_nul_ref(Some(b"application/xhtml+xml"));
    let manifest = [ManifestItem { href, media_type, ..Default::default() }];
    let entries = [newt_core::zip_container::Entry { name: href,
        name_hash: newt_core::zip_container::hash_path(b"chapter.xhtml"), ..Default::default() }];
    let package = PackageResult { spine_count: 8, ..Default::default() };
    let book = Metadata { arena: &arena, package: &package, manifest: &manifest, spine: &[0; 8], toc: &[],
        entries: &entries, directory_offset: 0 };
    let mut selections = [Selection::default(), Selection::default()];
    assert!(selections[1].navigation.bind_menu(&book, Section::default(), focus, &mut [0]));
    check(PhasedReader::new(&mut selections, None, PageLayout::PORTRAIT).chapter_menu());
}

fn chapter_targets(ready: bool, chapters: Option<&ChapterMenuView<'_>>, screen: Screen) -> HitTargets {
    let ui = ReaderUiState { panel: ReaderPanel::Chapters, ..ReaderUiState::default() };
    chapter_targets_for(&ui, ready, chapters, screen)
}

fn chapter_targets_for(ui: &ReaderUiState, ready: bool, chapters: Option<&ChapterMenuView<'_>>, screen: Screen) -> HitTargets {
    let mut targets = HitTargets::new(screen);
    reader_hit_targets(ui, ready, chapters, &mut targets);
    assert!(!targets.overflowed());
    targets
}

fn render_chapters(focus: u32, settings: ViewSettings) -> Box<Frame> {
    let ui = ReaderUiState { panel: ReaderPanel::Chapters, ..ReaderUiState::default() };
    let mut frame = Box::new([0; FRAME_BYTES]);
    with_chapters(focus, |view| render_reader_overlay(&ui, settings, Some(b"Book"), &Progress::default(), true,
        Some(&mut frame), Some(view), #[cfg(feature = "hub-demo")] &Default::default(), None, None));
    frame
}

#[test]
fn chapters_tap_their_visible_slot_only_when_listed() {
    for orientation in Orientation::ALL {
        let settings = settings(orientation);
        let screen = reader_screen(settings);
        let mut slots = Vec::new();
        with_chapters(7, |view| {
            let info = view.info();
            assert_eq!((info.first, info.visible, info.focus), (3, 5, 7));
            let listed = rows(&chapter_targets(true, Some(&view), screen));
            slots = listed.iter().map(|t| t.rect).collect();
            assert_eq!(listed.iter().map(|t| t.index).collect::<Vec<_>>(), (0..5).map(Some).collect::<Vec<_>>());
            let mut ui = ReaderUiState { panel: ReaderPanel::Chapters, ..ReaderUiState::default() };
            assert!(select_overlay_row(&mut ui, true, Some(&view), 0));
            assert_eq!(ui.selected, info.first);
            assert!(!select_overlay_row(&mut ui, false, Some(&view), 0));
            assert!(!select_overlay_row(&mut ui, true, Some(&view), info.visible));
            // Unready, Chapters shows its failure page, so only Back remains.
            let unready = chapter_targets(false, Some(&view), screen);
            assert_eq!(unready.as_slice(), [HitTarget::new(whole(screen), Action::Back, None)]);
        });
        assert_eq!(chapter_targets(true, None, screen).as_slice().len(), 4);
        // At the end the window stays put as focus moves onto the last chapter.
        let (on, off) = (render_chapters(7, settings), render_chapters(6, settings));
        let overlay_card = overlay_geometry(settings);
        let card = overlay_card.rect_in(screen);
        for (slot, rect) in slots.into_iter().enumerate().skip(3) {
            let is_last = slot == 4;
            assert_eq!(rect, overlay_card.row_band(slot as i32, is_last, screen));
            let drawn_rect = overlay_card.row(slot as i32).rect_in(screen);
            let band = LayoutRect { top: drawn_rect.top - (ROW_PITCH - ROW_HEIGHT) as u16, bottom: drawn_rect.top + ROW_PITCH as u16, ..card };
            let drawn = bounds(screen, band, |at| bit(&on, at) != bit(&off, at)).unwrap();
            assert_eq!((drawn.left, drawn.right, drawn.bottom), (drawn_rect.left, drawn_rect.right, drawn_rect.bottom), "{orientation:?}");
            assert!(drawn.top >= drawn_rect.top, "{orientation:?} slot {slot}");
            assert!(drawn.left >= rect.left && drawn.right <= rect.right);
            assert!(drawn.top >= rect.top && drawn.bottom <= rect.bottom);
        }
    }
}

#[test]
fn centered_chapters_keep_taps_and_navigation_on_the_visible_rows() {
    use newt_core::frame::{InteractionModality, RuntimeModality};
    let mut ui = ReaderUiState { panel: ReaderPanel::Chapters, selected: 3, ..Default::default() };
    with_chapters(3, |view| {
        let info = view.info();
        assert_eq!((info.first, info.focus), (1, 3));
        ui.modality = RuntimeModality::new(InteractionModality::TouchDirect);
        let targets = chapter_targets_for(&ui, true, Some(&view), reader_screen(PORTRAIT_X3));
        let listed = rows(&targets);
        assert_eq!(listed.len(), 5);
        if !ui.modality.shows_navigation_focus() {
            for action in [Action::Previous, Action::Next] {
                assert!(targets.as_slice().iter().any(|target| target.action == action));
            }
        }
        for (slot, target) in listed.iter().enumerate() {
            assert!(select_overlay_row(&mut ui, true, Some(&view), target.index.unwrap()));
            assert_eq!(ui.selected, 1 + slot as u32);
        }
    });
    ui.modality = RuntimeModality::default();
    ui.selected = 3;
    assert_eq!(dispatch_reader_ui(&mut ui, PORTRAIT_X3, Action::Next, 8), ReaderUiIntent::Repaint);
    assert_eq!(ui.selected, 4);
    ui.modality = RuntimeModality::new(InteractionModality::TouchDirect);
    if !ui.modality.shows_navigation_focus() {
        ui.selected = 3;
        for (action, focus, intent) in [
            (Action::Next, 5, ReaderUiIntent::Repaint),
            (Action::Next, 5, ReaderUiIntent::None),
            (Action::Previous, 2, ReaderUiIntent::Repaint),
            (Action::Previous, 2, ReaderUiIntent::None),
        ] {
            assert_eq!(dispatch_reader_ui(&mut ui, PORTRAIT_X3, action, 8), intent);
            assert_eq!(ui.selected, focus);
        }
    }
}

#[test]
fn pages_give_next_45_percent_and_keep_the_centre_in_menu() {
    let portraits = [reader_screen(PORTRAIT_X3), a4::SCREEN, Screen { safe: Insets::ZERO, ..a4::SCREEN },
        Screen { width: 500, ..a4::SCREEN }];
    for portrait in portraits {
        for orientation in Orientation::ALL {
            let screen = orientation.screen(portrait);
            let page = ReaderUiState::default();
            let zones = targets(&page, true, screen);
            let body = screen.content_rect();
            let [back, menu, forward] = zones.as_slice() else { panic!("{orientation:?}") };
            assert_eq!([back.action, menu.action, forward.action], [Action::Previous, Action::Activate, Action::Next]);
            assert!([back, menu, forward].iter().all(|t| t.index.is_none() && t.rect.top == body.top && t.rect.bottom == body.bottom));
            assert_eq!((back.rect.left, back.rect.right), (body.left, menu.rect.left));
            assert_eq!((menu.rect.right, forward.rect.right), (forward.rect.left, body.right));
            let widths = [back, menu, forward].map(|t| t.rect.right - t.rect.left);
            let width = body.right - body.left;
            for (actual, percent) in widths.into_iter().zip([28, 27, 45]) {
                assert!((actual * 100).abs_diff(width * percent) < 100, "{widths:?}");
            }
            assert!((menu.rect.left..menu.rect.right).contains(&screen.centre_x()));
        }
    }
}

#[test]
fn a_full_target_list_latches_overflow() {
    let screen = reader_screen(PORTRAIT_X3);
    let mut targets = HitTargets::<2>::new(screen);
    reader_hit_targets(&ReaderUiState::default(), true, None, &mut targets);
    assert!(targets.overflowed());
    assert_eq!(targets.as_slice().len(), 2);
}

#[test]
fn a_card_taller_than_the_screen_keeps_back_beside_it() {
    let screen = Screen { width: 800, height: 300, safe: Insets::ZERO, footer: newt_core::frame::FooterPolicy::None };
    let ui = ReaderUiState { panel: ReaderPanel::Settings, ..ReaderUiState::default() };
    let targets = targets(&ui, true, screen);
    let card = overlay_in(screen).for_panel(ui.panel).rect_in(screen);
    assert_eq!((card.top, card.bottom), (0, 300));
    assert_back_surrounds(&targets, card);
    assert_eq!(targets.as_slice().iter().filter(|t| t.action == Action::Back).count(), 2);
}

#[test]
fn menu_and_settings_targets_activate_the_tapped_row_directly() {
    use crate::{ReaderUiIntent, SettingsRow, dispatch::dispatch_reader_ui_with_availability};
    let settings = ViewSettings::default();
    let mut ui = ReaderUiState { panel: ReaderPanel::Menu, selected: 0, ..ReaderUiState::default() };
    let mut targets = HitTargets::<16>::new(reader_screen(settings));
    reader_hit_targets(&ui, true, None, &mut targets);
    let statistics = targets.as_slice().iter().find(|target| target.index == Some(3)).unwrap();
    assert!(!select_overlay_row(&mut ui, true, None, 4));
    assert!(!select_overlay_row(&mut ui, false, None, statistics.index.unwrap()));
    assert!(select_overlay_row(&mut ui, true, None, statistics.index.unwrap()));
    assert_eq!(dispatch_reader_ui_with_availability(&mut ui, settings, statistics.action, 0, true), ReaderUiIntent::Repaint);
    assert_eq!(ui.panel, ReaderPanel::Statistics);
    assert_eq!(dispatch_reader_ui_with_availability(&mut ui, settings, Action::Back, 0, true), ReaderUiIntent::Repaint);
    assert_eq!(ui.panel, ReaderPanel::Menu);

    ui.panel = ReaderPanel::Settings;
    ui.draft = settings;
    targets.clear(reader_screen(settings), 1);
    reader_hit_targets(&ui, true, None, &mut targets);
    let cancel = targets.as_slice().iter().find(|target| target.index == Some(SettingsRow::Cancel as u8)).unwrap();
    assert!(select_overlay_row(&mut ui, true, None, cancel.index.unwrap()));
    assert_eq!(dispatch_reader_ui_with_availability(&mut ui, settings, cancel.action, 0, true), ReaderUiIntent::Repaint);
    assert_eq!(ui.panel, ReaderPanel::Menu);
}

#[test]
fn menu_rows_tile_card_with_zero_gaps_and_never_fall_through_to_back() {
    use newt_core::frame::{INPUT_CAPS, InteractionModality, RuntimeModality};
    for portrait in [reader_screen(PORTRAIT_X3), a4::SCREEN] {
        for orientation in Orientation::ALL {
            let screen = orientation.screen(portrait);
            for (panel, finish, ready) in [
                (ReaderPanel::Menu, ReaderFinishRow::Mark, true),
                (ReaderPanel::Menu, ReaderFinishRow::Hidden, true),
                (ReaderPanel::Menu, ReaderFinishRow::Hidden, false),
                (ReaderPanel::Settings, ReaderFinishRow::Hidden, true),
            ] {
                let ui = ReaderUiState { panel, finish, ..ReaderUiState::default() };
                let hit = targets(&ui, ready, screen);
                let overlay_card = overlay_in(screen).for_panel(panel);
                let card = overlay_card.rect_in(screen);
                let row_targets = rows(&hit);
                assert!(!row_targets.is_empty());
                // Rows span full card width, tile contiguously with 0 px gaps, and last row reaches card bottom.
                let first_top = (overlay_card.y + ROW_TOP) as u16;
                assert_eq!(row_targets[0].rect.top, first_top);
                assert_eq!(row_targets.last().unwrap().rect.bottom, card.bottom);
                for pair in row_targets.windows(2) {
                    assert_eq!(pair[0].rect.bottom, pair[1].rect.top, "inert gap between rows");
                }
                for row in &row_targets {
                    assert_eq!((row.rect.left, row.rect.right), (card.left, card.right));
                }
                // Back strips lie strictly outside `card` (so no card pixel can hit Back),
                // and no target overlaps the inert header `[card.top, first_top)`.
                assert_back_surrounds(&hit, card);
                for target in hit.as_slice() {
                    if target.action != Action::Back {
                        assert!(target.rect.left >= card.left && target.rect.right <= card.right);
                        assert!(target.rect.top >= first_top && target.rect.bottom <= card.bottom);
                    }
                }
            }

            // Chapters pager boundary: the 5th chapter row band (last=false) ends at or above
            // the pager band top unconditionally, and under A4 touch modality `reader_hit_targets`
            // emits non-empty pager targets strictly below the 5th row band.
            let chapters_card = overlay_in(screen).for_panel(ReaderPanel::Chapters);
            let last_paged_row = chapters_card.row_band(4, false, screen);
            let pager_row = chapters_card.row(5);
            assert!(last_paged_row.bottom <= pager_row.y as u16, "5th chapter row band overlapped pager band");
            let touch_chapters = ReaderUiState {
                panel: ReaderPanel::Chapters,
                modality: RuntimeModality::new(InteractionModality::TouchDirect),
                ..ReaderUiState::default()
            };
            with_chapters(7, |view| {
                let hit = chapter_targets_for(&touch_chapters, true, Some(&view), screen);
                let card = chapters_card.rect_in(screen);
                let row_targets = rows(&hit);
                let pagers: Vec<_> = hit.as_slice().iter()
                    .filter(|t| matches!(t.action, Action::Previous | Action::Next))
                    .collect();
                assert_eq!(row_targets.len(), 5);
                for pair in row_targets.windows(2) {
                    assert_eq!(pair[0].rect.bottom, pair[1].rect.top);
                }
                for row in &row_targets {
                    assert_eq!((row.rect.left, row.rect.right), (card.left, card.right));
                }
                if INPUT_CAPS.touch_first() {
                    assert!(!pagers.is_empty(), "A4 touch Chapters must emit pager targets");
                    for pager in &pagers {
                        assert!(row_targets[4].rect.bottom <= pager.rect.top, "chapter row overlapped pager");
                    }
                } else {
                    assert_eq!(row_targets[4].rect.bottom, card.bottom);
                }
            });
        }
    }
}

#[cfg(feature = "hub-demo")]
#[test]
fn offer_uses_the_target_and_only_its_own_section_length() {
    use newt_core::progress::Locator;
    let page = newt_phased_reader::PageInfo { spine: 3, char_start: 500, total_chars: 1000, ..Default::default() };
    for (spine, character, label) in [
        (3, 370, "Your other Newt is behind in Section 4, 37% through it"),
        (4, 370, "Your other Newt is ahead in Section 5"),
        (3, 1001, "Your other Newt is ahead in Section 4"),
    ] {
        let mut out = [0; 64];
        super::offer_location(Locator { spine, character }, &page, &mut out);
        assert_eq!(cstr(&out), label.as_bytes());
    }
}
