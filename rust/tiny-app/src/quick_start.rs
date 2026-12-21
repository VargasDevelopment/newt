// SPDX-License-Identifier: MIT
//! Quick Start screen rendering over Core's typed policy.
//! No AppState, dispatch or refresh authority.
use newt_core::{preferences::Orientation, quick_start::{Facts, Notice, ORDER, State, Step},
    settings_contract::{TIME_ZONE, WIFI}, time_zone::{TIME_ZONE_LABELS, time_zone_label}};
use newt_system_ui::{
    ActionSet, ButtonContract, Card, ListOverlay, ListRow, PAGE_BODY_TOP, PAGE_BOTTOM,
    PAGE_LEFT as LEFT, PAGE_TITLE_TOP, PAGE_TITLE_WIDTH, PAGE_WIDTH as WIDTH, PageList, RowEnd,
    SystemBar, SystemButtons, SystemPage, clamped_list_buttons, draw_frosted_system_header,
    draw_system_footer, list_overlay_buttons, list_overlay_contract,
};
use newt_ui_canvas::{Frame, HomePlane, UiCanvas, paragraph_rows, text_width};

pub const SAVE_NOTE: &[u8] = b"Could not confirm the save. After a restart it may change.";
#[cfg(feature = "a4")]
const A4_READING_TURN_NOTE: &[u8] =
    b"While reading, tap the left or right side of the page to turn pages, or use the side buttons.";
#[cfg(feature = "a4")]
const A4_READING_MENU_NOTE: &[u8] =
    b"Tap the center of the page to open the Reading menu, then tap Reading settings to change font, text size, or orientation.";
const BOTTOM: i32 = PAGE_BOTTOM;
const BRAND_WIDTH: i32 = 304;
const BRAND_HEIGHT: i32 = 416;
const OPTION_HEIGHT: i32 = 116;
// Tighter than a list's rows, so the three cards read as one choice.
const OPTION_GAP: i32 = 10;
// Where a card's name and pages line start: clear of the drawing's button bar.
const OPTION_TEXT: i32 = 140;
/// The Reading step's first rows are one card per orientation.
const CARDS: usize = Orientation::ALL.len();

// Presentation choices only; all enter/dispatch/saved policy remains in Core.
#[derive(Clone, Copy)]
enum Row { Start, SkipAll, Card(Orientation), Zone, SetUpWifi, ChangeWifi, Next, Skip, Home }
fn rows(step: Step, facts: &Facts) -> &'static [Row] {
    match step {
        Step::Welcome => &[Row::Start, Row::SkipAll],
        Step::Reading => &[Row::Card(Orientation::Portrait), Row::Card(Orientation::LandscapeCcw),
            Row::Card(Orientation::LandscapeCw), Row::Skip],
        Step::TimeZone => &[Row::Zone, Row::Skip],
        Step::Wifi if facts.wifi_saved => &[Row::Next, Row::ChangeWifi],
        Step::Wifi => &[Row::SetUpWifi, Row::Skip],
        Step::Books => &[Row::Next],
        Step::Done => &[Row::Home],
    }
}
fn paragraph(c: &mut UiCanvas<'_>, top: i32, text: &[u8]) -> i32 {
    c.paragraph(LEFT, top, Some(text), 21, WIDTH, BOTTOM);
    top + paragraph_rows(Some(text), 21, WIDTH).max(0) * 30
}
/// The pinned snprintf fields are local fixed scratch, never retained.
fn parts<'a>(out: &'a mut [u8], values: &[&[u8]]) -> &'a [u8] {
    out.fill(0);
    let mut used = 0;
    for value in values {
        for &byte in *value {
            if used + 1 >= out.len() { return out; }
            out[used] = byte;
            used += 1;
        }
    }
    out
}
fn row_content(row: Row, facts: &Facts) -> (&'static [u8], RowEnd<'static>) {
    match row {
        Row::Start => (b"Start", RowEnd::ACTION),
        Row::SkipAll => (b"Skip quick start", RowEnd::ACTION),
        Row::Card(orientation) => (orientation.label().as_bytes(), RowEnd::None),
        Row::Zone => (TIME_ZONE.name.as_bytes(), RowEnd::Value(time_zone_label(facts.zone).as_bytes())),
        Row::SetUpWifi => (b"Set up Wi-Fi", RowEnd::Opens),
        Row::ChangeWifi => (b"Change Wi-Fi", RowEnd::Opens),
        Row::Next => (b"Next", RowEnd::ACTION),
        Row::Skip => (b"Skip", RowEnd::ACTION),
        Row::Home => (b"Go to Home", RowEnd::ACTION),
    }
}
fn action(row: Row) -> &'static [u8] {
    match row {
        Row::Start => b"Start",
        Row::SkipAll | Row::Skip => b"Skip",
        Row::Card(_) | Row::Zone => b"Select",
        Row::SetUpWifi | Row::ChangeWifi => b"Open",
        Row::Next => b"Next",
        Row::Home => b"Done",
    }
}
fn counter(c: &mut UiCanvas<'_>, step: Step) -> i32 {
    let index = ORDER.iter().position(|&candidate| candidate == step).unwrap_or(0);
    if index == 0 || index + 1 >= ORDER.len() {
        return PAGE_BODY_TOP;
    }
    let mut text = [0; 24];
    text[..11].copy_from_slice(b"Step 1 of 4");
    text[5] = b'0' + index as u8;
    if PAGE_TITLE_WIDTH < WIDTH {
        // Touch-first pages place Back in the title band and centre the title,
        // so draw the step counter cleanly below the title band.
        c.text(LEFT, PAGE_BODY_TOP, Some(&text), 17, false, WIDTH, true);
        PAGE_BODY_TOP + 28
    } else {
        c.text(LEFT + WIDTH - text_width(Some(&text), 17, false), PAGE_TITLE_TOP + 12,
            Some(&text), 17, false, 0, true);
        PAGE_BODY_TOP
    }
}
/// A small page, with a bar on the side where the front buttons sit.
fn page_preview(c: &mut UiCanvas<'_>, center_x: i32, center_y: i32, orientation: Orientation) {
    let (w, h) = if orientation.is_landscape() { (92, 64) } else { (64, 92) };
    let y_shift = if newt_core::frame::INPUT_CAPS.home_key && !orientation.is_landscape() { 4 } else { 0 };
    let (x, y) = (center_x - w / 2, center_y - h / 2 - y_shift);
    if matches!(newt_core::frame::INPUT_CAPS.hints, newt_core::frame::HintPlacement::Rail { .. }) {
        match orientation {
            Orientation::Portrait => c.rect(x + 14, y + h + 4, w - 28, 4, true),
            Orientation::LandscapeCcw => c.rect(x + w + 4, y + 14, 4, h - 28, true),
            Orientation::LandscapeCw => c.rect(x - 8, y + 14, 4, h - 28, true),
        }
    } else if newt_core::frame::INPUT_CAPS.home_key {
        let (hx, hy) = match orientation {
            Orientation::Portrait => (center_x, y + h + 7),
            Orientation::LandscapeCcw => (x + w + 7, center_y),
            Orientation::LandscapeCw => (x - 7, center_y),
        };
        // Small open ring representing the capacitive ○ home button.
        c.rect(hx - 4, hy - 2, 9, 5, true);
        c.rect(hx - 2, hy - 4, 5, 9, true);
        c.rect(hx - 3, hy - 3, 7, 7, true);
        c.rect(hx - 2, hy - 2, 5, 5, false);
    }
    c.rect(x, y, w, 3, true);
    c.rect(x, y + h - 3, w, 3, true);
    c.rect(x, y, 3, h, true);
    c.rect(x + w - 3, y, 3, h, true);
    let mut top = y + 11;
    let mut line = 0;
    while top + 2 <= y + h - 10 {
        c.rect(x + 10, top, if line % 4 == 3 { (w - 20) * 3 / 5 } else { w - 20 }, 2, true);
        top += 7;
        line += 1;
    }
}
fn option(c: &mut UiCanvas<'_>, top: i32, orientation: Orientation, focused: bool) {
    let border = if focused { 4 } else { 1 };
    c.rect(LEFT, top, WIDTH, border, true);
    c.rect(LEFT, top + OPTION_HEIGHT - border, WIDTH, border, true);
    c.rect(LEFT, top, border, OPTION_HEIGHT, true);
    c.rect(LEFT + WIDTH - border, top, border, OPTION_HEIGHT, true);
    page_preview(c, LEFT + 66, top + OPTION_HEIGHT / 2, orientation);
    c.text(LEFT + OPTION_TEXT, top + 22, Some(orientation.label().as_bytes()), 24, true,
        WIDTH - OPTION_TEXT - 16, true);
    c.paragraph(LEFT + OPTION_TEXT, top + 56, Some(orientation.pages_line().as_bytes()), 21,
        WIDTH - OPTION_TEXT - 16, top + OPTION_HEIGHT - 4);
}
fn step_text(page: &mut SystemPage<'_, impl newt_system_ui::HitTargetSink>, state: &State, facts: &Facts,
    body_top: i32, show_focus: bool,
) -> i32 {
    let c = page.canvas();
    match state.step {
        Step::Welcome => {
            // Reuse Sleep's existing asset and brand-only paint, not its scene.
            newt_device_ui::draw_brand_stamp(c, (newt_core::frame::WIDTH as i32 - BRAND_WIDTH) / 2, PAGE_TITLE_TOP, false);
            paragraph(c, PAGE_TITLE_TOP + BRAND_HEIGHT + 12,
                if state.notice != Notice::None { SAVE_NOTE }
                else if show_focus && state.focus == 1 { b"You can run it any time from Settings, Quick start." }
                else { b"Let's set up your Newt for reading. Every step can be skipped." }) + 16
        }
        Step::Reading => {
            let next = paragraph(c, body_top, b"Books rotate; Home stays in portrait.") + 14;
            let mut top = next;
            for orientation in Orientation::ALL {
                option(page.canvas(), top, orientation, show_focus && state.focus == orientation as u8);
                page.record_target(Card { x: LEFT, y: top, width: WIDTH, height: OPTION_HEIGHT },
                    newt_core::app::Action::Activate, Some(orientation as u8));
                top += OPTION_HEIGHT + OPTION_GAP;
            }
            top + 2
        }
        Step::TimeZone => paragraph(c, body_top,
            b"Newt shows the time in this zone.") + 20,
        Step::Wifi if !facts.wifi_saved => paragraph(c, body_top,
            b"Newt sets the clock when it checks for updates. Reading never needs Wi-Fi.") + 20,
        Step::Wifi => paragraph(c, body_top,
            if facts.clock_set { b"Wi-Fi is saved, and the clock is set." }
            else { b"Wi-Fi is saved. Newt sets the clock when it checks for updates." }) + 20,
        Step::Books => {
            let next = paragraph(c, body_top,
                b"Copy EPUB books anywhere on the card from a computer.") + 14;
            let next = paragraph(c, next,
                if cfg!(feature = "a4") {
                    b"Or send them from a phone or computer: From Home, tap Books, then Add books."
                } else {
                    b"Or send them from a phone or computer: From Home, open Books, then Add books."
                }) + 14;
            paragraph(c, next, b"Open them from Books on Home.") + 20
        }
        Step::Done => {
            let mut next = paragraph(c, body_top,
                b"Home is next. To run this quick start again, open Settings, Quick start.") + 14;
            if !facts.wifi_saved {
                next = paragraph(c, next, b"Newt sets the clock when it checks for updates.") + 14;
            }
            #[cfg(feature = "a4")]
            {
                next = paragraph(c, next, A4_READING_TURN_NOTE) + 14;
                next = paragraph(c, next, A4_READING_MENU_NOTE) + 14;
                if facts.frontlight {
                    let mut hint = [0; 64];
                    let name = newt_core::settings_contract::FRONTLIGHT.name;
                    next = paragraph(c, next, parts(&mut hint, &[b"Swipe down from the top edge for ", name.as_bytes(), b"."])) + 14;
                }
            }
            next + 6
        }
    }
}
fn note<'a>(state: &State, facts: &Facts, row: Row, show_focus: bool, scratch: &'a mut [u8; 128]) -> Option<&'a [u8]> {
    if state.notice != Notice::None {
        let text = if state.notice == Notice::ZoneSaveFailed {
            parts(scratch, &[b"Could not confirm the save. Newt keeps ",
                time_zone_label(facts.zone).as_bytes(), b"; after a restart it may change."])
        } else { parts(scratch, &[SAVE_NOTE]) };
        return (state.step != Step::Welcome).then_some(text);
    }
    if !show_focus { return None; }
    match row {
        Row::Card(_) => Some(b"Change it in a book's Reading settings."),
        Row::SetUpWifi | Row::ChangeWifi => Some(b"Newt restarts to set up Wi-Fi, then comes back here."),
        Row::Skip if state.step == Step::Wifi => Some(b"Set it up later in Settings, Wi-Fi."),
        _ => None,
    }
}
fn title(step: Step) -> Option<&'static [u8]> {
    match step {
        Step::Welcome => None,
        Step::Reading => Some(b"How do you read?"),
        Step::TimeZone => Some(b"Your time zone"),
        Step::Wifi => Some(WIFI.name.as_bytes()),
        Step::Books => Some(b"Your books"),
        Step::Done => Some(b"You're all set"),
    }
}
fn step_buttons(state: &State, facts: &Facts) -> SystemButtons<'static> {
    let rows = rows(state.step, facts);
    let focus = if usize::from(state.focus) < rows.len() { usize::from(state.focus) } else { 0 };
    let backs = state.step != ORDER[0] || state.from_settings;
    clamped_list_buttons(backs.then_some(b"Back"), Some(action(rows[focus])), focus as u32, rows.len() as u32)
}

pub fn buttons(state: &State, facts: &Facts) -> SystemButtons<'static> {
    if state.zone_list_open {
        let labels = TIME_ZONE_LABELS.map(|label| Some(label.as_bytes()));
        if let Some(list) = ListOverlay::new(Some(TIME_ZONE.name.as_bytes()), &labels) {
            return list_overlay_buttons(&list, state.focus);
        }
    }
    step_buttons(state, facts)
}

pub fn contract(state: &State, facts: &Facts) -> ButtonContract<'static> {
    if state.zone_list_open {
        let labels = TIME_ZONE_LABELS.map(|label| Some(label.as_bytes()));
        if let Some(list) = ListOverlay::new(Some(TIME_ZONE.name.as_bytes()), &labels) {
            return list_overlay_contract(&list, state.focus);
        }
    }
    ButtonContract::from_buttons(step_buttons(state, facts), ActionSet::SYSTEM_SLEEP)
}

fn render_step(state: &State, facts: &Facts, bar: &SystemBar, frame: Option<&mut Frame>,
    targets: &mut impl newt_system_ui::HitTargetSink,
) {
    let rows = rows(state.step, facts);
    let focus = if usize::from(state.focus) < rows.len() { usize::from(state.focus) } else { 0 };
    let row = rows[focus];
    let mut page = SystemPage::primary(frame, bar, step_buttons(state, facts), title(state.step), targets);
    let body_top = counter(page.canvas(), state.step);
    let show_focus = bar.modality.shows_navigation_focus();
    let top = step_text(&mut page, state, facts, body_top, show_focus);
    let first = if state.step == Step::Reading { CARDS } else { 0 };
    let list_rows = &rows[first..];
    let list = PageList::new(top, list_rows.len() as u32, focus.checked_sub(first).map(|i| i as u32));
    for (offset, &item) in list_rows.iter().enumerate() {
        let (label, end) = row_content(item, facts);
        let after_action = offset > 0 && matches!(row_content(list_rows[offset - 1], facts).1, RowEnd::Action);
        let list_row = ListRow {
            label,
            end,
            target: (first + offset) as u8,
            rule: state.step != Step::Reading && !after_action,
        };
        page.list_row(list, offset as u32, list_row);
    }
    let mut note_scratch = [0; 128];
    if let Some(text) = note(state, facts, row, show_focus, &mut note_scratch) {
        page.canvas().paragraph(LEFT, list.note_top(list_rows.len() as u32), Some(text), 21, WIDTH, BOTTOM);
    }
}
/// The existing logical frame and distinct native scratch are short loans.
/// With a list, repaint the ENTIRE scratch behind it before the frost reads it.
/// No frame reference escapes, no refresh/capture occurs and no buffer is owned.
pub fn render(state: &State, facts: &Facts, bar: &SystemBar,
              frame: Option<&mut Frame>, scratch: Option<&mut Frame>) {
    render_to(state, facts, bar, frame, scratch, &mut ());
}

pub fn render_to(state: &State, facts: &Facts, bar: &SystemBar,
    mut frame: Option<&mut Frame>, scratch: Option<&mut Frame>, targets: &mut impl newt_system_ui::HitTargetSink,
) {
    if state.zone_list_open {
        if let Some(scratch) = scratch {
            let behind = State { zone_list_open: false, focus: 0, ..*state };
            render_step(&behind, facts, bar, Some(scratch), &mut ());
            let labels = TIME_ZONE_LABELS.map(|label| Some(label.as_bytes()));
            // The fixed 15-row source list satisfies ListOverlay's bound.
            let Some(mut list) = ListOverlay::new(Some(TIME_ZONE.name.as_bytes()), &labels) else { return; };
            list.current = Some(facts.zone as u8);
            newt_system_ui::render_list_overlay_to(&list, state.focus, Some(scratch), frame.as_deref_mut(), bar.modality, targets);
            draw_frosted_system_header(bar, HomePlane::Monochrome, frame.as_deref_mut());
            draw_system_footer(frame, list_overlay_buttons(&list, state.focus), HomePlane::Monochrome);
            return;
        }
    }
    render_step(state, facts, bar, frame, targets);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_line_adds_the_device_note_only_when_it_gives_one() {
        // Each device names where its buttons end up in each landscape, and
        // says nothing more about portrait.
        #[cfg(feature = "a4")]
        let (ccw, cw) = ("Wide pages, home button right.", "Wide pages, home button left.");
        #[cfg(not(feature = "a4"))]
        let (ccw, cw) = ("Wide pages, buttons right.", "Wide pages, buttons left.");
        assert_eq!(Orientation::LandscapeCcw.pages_line(), ccw);
        assert_eq!(Orientation::LandscapeCw.pages_line(), cw);
        assert_eq!(Orientation::Portrait.pages_line(), "Tall pages, held like a book.");
    }

    #[test]
    fn done_step_layout_matches_device_guidance_and_fits_save_note() {
        use newt_core::{frame::SCREEN, hit_target::HitTargets};
        #[cfg(feature = "a4")]
        use newt_core::frame::WIDTH as FRAME_WIDTH;

        let bar = SystemBar::default();
        let render_done = |facts: Facts, notice: Notice| {
            let state = State { step: Step::Done, notice, ..State::default() };
            let mut frame = [0; newt_core::frame::FRAME_BYTES];
            let mut targets = HitTargets::<16>::new(SCREEN);
            render_to(&state, &facts, &bar, Some(&mut frame), None, &mut targets);
            (frame, targets)
        };

        #[cfg(feature = "a4")]
        {
            let ink = |frame: &Frame, x: i32, y: i32| {
                frame[(y as usize * FRAME_WIDTH + x as usize) / 8] & (0x80 >> (x as usize % 8)) != 0
            };
            let turn_rows = paragraph_rows(Some(A4_READING_TURN_NOTE), 21, WIDTH);
            let menu_rows = paragraph_rows(Some(A4_READING_MENU_NOTE), 21, WIDTH);
            assert!((1..=3).contains(&turn_rows), "unexpected A4 turn guidance row count: {turn_rows}");
            assert!((1..=3).contains(&menu_rows), "unexpected A4 menu guidance row count: {menu_rows}");

            for wifi_saved in [false, true] {
                let mut bottoms = [0i32; 2];
                for (fi, frontlight) in [false, true].into_iter().enumerate() {
                    let facts = Facts { wifi_saved, frontlight, ..Facts::default() };
                    let (frame, targets) = render_done(facts, Notice::None);
                    let home = targets.as_slice().last().expect("Done Go to Home target");
                    let home_top = i32::from(home.rect.top);
                    let home_bottom = i32::from(home.rect.bottom);
                    assert_eq!(home_bottom - home_top, 56, "Done Go to Home compressed (wifi={wifi_saved}, fl={frontlight})");
                    assert!(home_bottom <= PAGE_BOTTOM);
                    bottoms[fi] = home_bottom;

                    // Verify SAVE_NOTE fits completely below Go to Home without clipping.
                    let (with_notice, _) = render_done(facts, Notice::SaveFailed);
                    let note_rows = paragraph_rows(Some(SAVE_NOTE), 21, WIDTH);
                    let note_top = home_bottom + 10;
                    assert!(note_top + note_rows * 30 <= PAGE_BOTTOM,
                        "Done SAVE_NOTE overflows PAGE_BOTTOM (wifi={wifi_saved}, fl={frontlight})");
                    for line in 0..note_rows {
                        let y0 = note_top + line * 30;
                        let y1 = (y0 + 26).min(PAGE_BOTTOM);
                        assert!((y0..y1).any(|y| (LEFT..LEFT + WIDTH).any(|x| ink(&with_notice, x, y) && !ink(&frame, x, y))),
                            "Done SAVE_NOTE line {line} did not render");
                    }
                    // Verify reading-controls ink sits between intro/clock and Go to Home.
                    let controls_top = PAGE_BODY_TOP
                        + paragraph_rows(Some(b"Home is next. To run this quick start again, open Settings, Quick start."), 21, WIDTH) * 30 + 14
                        + if wifi_saved { 0 } else {
                            paragraph_rows(Some(b"Newt sets the clock when it checks for updates."), 21, WIDTH) * 30 + 14
                        };
                    let controls_bottom = controls_top + turn_rows * 30 + 14 + menu_rows * 30;
                    assert!(controls_bottom < home_top, "A4 reading controls overlapped Go to Home");
                    for line in 0..turn_rows {
                        let y0 = controls_top + line * 30;
                        let y1 = (y0 + 26).min(home_top);
                        assert!((y0..y1).any(|y| (LEFT..LEFT + WIDTH).any(|x| ink(&frame, x, y))),
                            "missing A4 page-turn guidance ink on line {line} in {y0}..{y1}");
                    }
                    let menu_top = controls_top + turn_rows * 30 + 14;
                    for line in 0..menu_rows {
                        let y0 = menu_top + line * 30;
                        let y1 = (y0 + 26).min(home_top);
                        assert!((y0..y1).any(|y| (LEFT..LEFT + WIDTH).any(|x| ink(&frame, x, y))),
                            "missing A4 Reading menu guidance ink on line {line} in {y0}..{y1}");
                    }
                }
                // Frontlight hint adds one paragraph above Go to Home when frontlight is present.
                assert!(bottoms[1] > bottoms[0], "A4 frontlight hint did not render when facts.frontlight=true");
            }
        }
        #[cfg(not(feature = "a4"))]
        {
            // X3 Done keeps its exact baseline geometry with zero A4 guidance rows.
            for (wifi_saved, expected_top) in [(false, PAGE_BODY_TOP + 124), (true, PAGE_BODY_TOP + 80)] {
                let facts = Facts { wifi_saved, ..Facts::default() };
                let (_, targets) = render_done(facts, Notice::None);
                let home = targets.as_slice().last().expect("Done Go to Home target");
                assert_eq!(i32::from(home.rect.top), expected_top, "X3 Done Go to Home moved (wifi={wifi_saved})");
            }
        }
    }

    #[test]
    fn quick_start_button_contracts_match_dispatch_and_catch_drift() {
        use newt_core::{app::Action, quick_start::{Intent, dispatch}};
        use newt_system_ui::{ContractViolation, PhysicalInput};

        for wifi_saved in [false, true] {
            let facts = Facts { wifi_saved, ..Facts::default() };
            for from_settings in [false, true] {
                for &step in &ORDER {
                    let count = rows(step, &facts).len() as u8;
                    for focus in 0..count {
                        let state = State { step, focus, from_settings, ..State::default() };
                        let handles = |action: Action| {
                            if action == Action::Sleep {
                                return true;
                            }
                            let mut next = state;
                            dispatch(&mut next, &facts, action) != Intent::None
                        };
                        let c = contract(&state, &facts);
                        assert_eq!(c.verify_dispatch(handles), Ok(()), "{step:?} focus={focus} from_settings={from_settings}");
                        assert_eq!(
                            c.verify_physical_dispatch(|input| handles(input.system_action())),
                            Ok(())
                        );
                    }
                }
            }
        }
        // Time zone list overlay focus boundaries + no-scratch step fallback.
        let facts = Facts::default();
        for focus in [0u8, 7, 14] {
            let state = State { step: Step::TimeZone, focus, zone_list_open: true, ..State::default() };
            let handles = |action: Action| {
                if action == Action::Sleep { return true; }
                let mut next = state;
                dispatch(&mut next, &facts, action) != Intent::None
            };
            assert_eq!(contract(&state, &facts).verify_dispatch(handles), Ok(()));
        }
        let open = State { step: Step::TimeZone, focus: 7, zone_list_open: true, ..State::default() };
        let closed = State { step: Step::TimeZone, focus: 0, zone_list_open: false, ..State::default() };
        let (mut fallback_frame, mut step_frame) = ([0; newt_core::frame::FRAME_BYTES], [0; newt_core::frame::FRAME_BYTES]);
        render(&open, &facts, &SystemBar::default(), Some(&mut fallback_frame), None);
        render(&closed, &facts, &SystemBar::default(), Some(&mut step_frame), None);
        assert_eq!(fallback_frame, step_frame, "zone_list_open without scratch must draw step rail, not picker rail");
        // Negative controls: contextual Back shown on first-boot Welcome, and missing Next.
        let welcome = State { step: Step::Welcome, focus: 0, from_settings: false, ..State::default() };
        let mut bad_back = contract(&welcome, &facts);
        bad_back.buttons.back = Some(b"Back");
        assert_eq!(
            bad_back.verify_dispatch(|action| {
                if action == Action::Sleep { return true; }
                let mut next = welcome;
                dispatch(&mut next, &facts, action) != Intent::None
            }),
            Err(ContractViolation::LabeledUnhandled(Action::Back))
        );
        let mut missing_next = contract(&welcome, &facts);
        missing_next.buttons.next = None;
        assert_eq!(
            missing_next.verify_dispatch(|action| {
                if action == Action::Sleep { return true; }
                let mut next = welcome;
                dispatch(&mut next, &facts, action) != Intent::None
            }),
            Err(ContractViolation::UnlabeledHandled(Action::Next))
        );
        let mut bad_alias = contract(&welcome, &facts);
        assert_eq!(
            bad_alias.verify_physical_dispatch(|input| {
                if input == PhysicalInput::Down { return false; }
                if input == PhysicalInput::Power { return true; }
                let mut next = welcome;
                dispatch(&mut next, &facts, input.system_action()) != Intent::None
            }),
            Err(ContractViolation::PhysicalAliasMismatch(PhysicalInput::Down))
        );
        bad_alias.buttons.confirm = None;
        assert!(bad_alias.check().is_err());
        assert_quick_start_primary_layout_avoids_title_counter_overlap_and_collects_targets();
    }

    fn assert_quick_start_primary_layout_avoids_title_counter_overlap_and_collects_targets() {
        use newt_core::{
            app::Action,
            frame::{INPUT_CAPS, SCREEN, WIDTH as FRAME_WIDTH},
            hit_target::HitTargets,
        };
        use newt_system_ui::PAGE_CLIP;

        let facts = Facts::default();
        let bar = SystemBar::default();
        let ink = |frame: &Frame, x: i32, y: i32| {
            frame[(y as usize * FRAME_WIDTH + x as usize) / 8] & (0x80 >> (x as usize % 8)) != 0
        };
        let touch_back = PAGE_TITLE_WIDTH < WIDTH && INPUT_CAPS.touch_first();
        for from_settings in [false, true] {
            for &step in &ORDER {
                let state = State { step, focus: 0, from_settings, ..State::default() };
                let mut frame = [0; newt_core::frame::FRAME_BYTES];
                let mut targets = HitTargets::<16>::new(SCREEN);
                render_to(&state, &facts, &bar, Some(&mut frame), None, &mut targets);
                assert!(!targets.overflowed(), "{step:?} overflowed HitTargets");
                let expected_rows = rows(step, &facts).len();
                let expected_back = usize::from(touch_back && (step != ORDER[0] || from_settings));
                assert_eq!(targets.as_slice().len(), expected_rows + expected_back, "{step:?} target count");
                if expected_back == 1 {
                    assert_eq!(targets.as_slice()[0].action, Action::Back);
                }
                for (i, target) in targets.as_slice()[expected_back..].iter().enumerate() {
                    assert_eq!((target.action, target.index), (Action::Activate, Some(i as u8)), "{step:?} row {i}");
                    let height = i32::from(target.rect.bottom) - i32::from(target.rect.top);
                    if step == Step::Reading && i < CARDS {
                        assert_eq!(height, OPTION_HEIGHT, "{step:?} card {i} was clipped");
                    } else {
                        assert!(height >= 44, "{step:?} row {i} height {height} was clipped below finger pitch");
                    }
                    assert!(i32::from(target.rect.bottom) <= PAGE_BOTTOM, "{step:?} row {i} ran past PAGE_BOTTOM");
                }
                // No legacy peeking card borders in the outer left/right gutters under the header.
                for y in PAGE_CLIP.y..PAGE_CLIP.y + PAGE_CLIP.height {
                    for x in (0..LEFT).chain(LEFT + WIDTH..FRAME_WIDTH as i32) {
                        if touch_back && y < PAGE_BODY_TOP && x >= PAGE_CLIP.x && x < LEFT {
                            continue;
                        }
                        assert!(!ink(&frame, x, y), "{step:?} unexpected gutter ink at ({x}, {y})");
                    }
                }
                // Verify every titled step renders its title and every numbered step separates title and counter.
                if let Some(title_bytes) = title(step) {
                    let title_left = LEFT + WIDTH - PAGE_TITLE_WIDTH;
                    let title_w = text_width(Some(title_bytes), 32, true);
                    let title_right = if PAGE_TITLE_WIDTH < WIDTH { LEFT + WIDTH } else { LEFT + title_w };
                    assert!((PAGE_TITLE_TOP..PAGE_TITLE_TOP + 40).any(|y| {
                        (title_left..title_right).any(|x| ink(&frame, x, y))
                    }), "{step:?} missing rendered title");
                    let index = ORDER.iter().position(|&c| c == step).unwrap_or(0);
                    if index > 0 && index + 1 < ORDER.len() {
                        let counter_w = text_width(Some(b"Step 1 of 4"), 17, false);
                        if PAGE_TITLE_WIDTH < WIDTH {
                            // Touch layout places the counter at PAGE_BODY_TOP, below the title band,
                            // separated from the title (descenders end by PAGE_TITLE_TOP + 40) by blank rows.
                            assert!((PAGE_BODY_TOP..PAGE_BODY_TOP + 22).any(|y| {
                                (LEFT..LEFT + counter_w + 8).any(|x| ink(&frame, x, y))
                            }), "{step:?} missing counter below title band");
                            assert!((PAGE_TITLE_TOP + 42..PAGE_BODY_TOP).all(|y| {
                                (title_left..LEFT + WIDTH).all(|x| !ink(&frame, x, y))
                            }), "{step:?} title collided vertically with counter band");
                        } else {
                            let counter_left = LEFT + WIDTH - counter_w;
                            assert!(LEFT + title_w + 16 < counter_left,
                                "{step:?} title ({title_w}) collides with counter ({counter_w}) in width {WIDTH}");
                            assert!((PAGE_TITLE_TOP + 12..PAGE_TITLE_TOP + 34).any(|y| {
                                (counter_left..LEFT + WIDTH).any(|x| ink(&frame, x, y))
                            }), "{step:?} missing rendered counter at right edge");
                            assert!((PAGE_TITLE_TOP..PAGE_BODY_TOP).all(|y| {
                                (LEFT + title_w + 4..counter_left - 4).all(|x| !ink(&frame, x, y))
                            }), "{step:?} ink found in gap between title and counter");
                        }
                    }
                }
            }
        }
        // Verify the two-line SAVE_NOTE fits completely below Reading's Skip row without clipping.
        let notice_state = State { step: Step::Reading, notice: Notice::SaveFailed, ..State::default() };
        let mut with_notice = [0; newt_core::frame::FRAME_BYTES];
        let mut without_notice = [0; newt_core::frame::FRAME_BYTES];
        let mut reading_targets = HitTargets::<16>::new(SCREEN);
        render_to(&notice_state, &facts, &bar, Some(&mut with_notice), None, &mut reading_targets);
        render_to(&State { step: Step::Reading, ..State::default() }, &facts, &bar, Some(&mut without_notice), None, &mut ());
        let skip_bottom = i32::from(reading_targets.as_slice().last().unwrap().rect.bottom);
        let note_rows = paragraph_rows(Some(SAVE_NOTE), 21, WIDTH);
        assert!(note_rows >= 2, "expected multi-line SAVE_NOTE");
        let note_top = skip_bottom + 10;
        assert!(note_top + note_rows * 30 <= PAGE_BOTTOM, "Reading SAVE_NOTE overflows PAGE_BOTTOM");
        // Both lines of SAVE_NOTE must ink below Skip and above PAGE_BOTTOM.
        for line in 0..note_rows {
            let y0 = note_top + line * 30;
            let y1 = (y0 + 26).min(PAGE_BOTTOM);
            assert!((y0..y1).any(|y| (LEFT..LEFT + WIDTH).any(|x| ink(&with_notice, x, y) && !ink(&without_notice, x, y))),
                "Reading SAVE_NOTE line {line} did not render in {y0}..{y1}");
        }
    }
}
