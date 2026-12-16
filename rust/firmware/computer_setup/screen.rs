// SPDX-License-Identifier: MIT
use super::wire::SETTINGS;
use newt_core::app::Action;
use newt_system_ui::{ActionSet, ButtonContract, ListRow, PAGE_BODY_TOP, PAGE_BOTTOM, PAGE_LEFT as LEFT,
    PAGE_TITLE_TOP, PAGE_WIDTH as WIDTH, PageList, RowEnd, SystemBar, SystemButtons, SystemPage};
use newt_core::frame::{HintPlacement, INPUT_CAPS};
use newt_system_ui::clamped_list_buttons;
use newt_ui_canvas::{Frame, paragraph_rows};
use super::{Phase, ResultWord, Setup};

const TITLE: &[u8] = b"Set up from your computer?";
const NEXT: &[u8] = b"Next";

const fn buttons(phase: Phase, not_now: bool) -> SystemButtons<'static> {
    if matches!(INPUT_CAPS.hints, HintPlacement::None) { return SystemButtons::none(); }
    match phase {
        Phase::Consent => clamped_list_buttons(Some(b"Back"), Some(b"Choose"), not_now as u32, 2),
        Phase::Saving => SystemButtons::back_only(b"Cancel"),
        Phase::Summary => SystemButtons::confirm_only(NEXT),
        Phase::Idle | Phase::Books => SystemButtons::none(),
    }
}

const fn contract(phase: Phase, not_now: bool) -> ButtonContract<'static> {
    let mut handled = ActionSet::EMPTY;
    let mut i = 0;
    while i < ActionSet::ALL_ACTIONS.len() {
        let action = ActionSet::ALL_ACTIONS[i];
        let active = match action {
            Action::Sleep => super::accepts_sleep(phase),
            _ => super::accepts_press(phase, not_now, action),
        };
        if active {
            handled = handled.with(action);
        }
        i += 1;
    }
    let unlabeled = if matches!(INPUT_CAPS.hints, HintPlacement::None) {
        handled
    } else if super::accepts_sleep(phase) {
        ActionSet::SYSTEM_SLEEP
    } else {
        ActionSet::EMPTY
    };
    ButtonContract::new(buttons(phase, not_now), handled, unlabeled)
}

const _: () = {
    assert!(contract(Phase::Consent, false).check().is_ok());
    assert!(contract(Phase::Consent, true).check().is_ok());
    assert!(contract(Phase::Saving, false).check().is_ok());
    assert!(contract(Phase::Summary, false).check().is_ok());
};

pub fn render(setup: &Setup, notice: newt_core::quick_start::Notice, bar: &SystemBar,
    frame: &mut Frame, targets: &mut impl newt_system_ui::HitTargetSink,
) {
    // The setup's own name is too long for the title band, so it takes the column.
    let (band, column) = match setup.phase {
        Phase::Consent => (None, Some(TITLE)),
        Phase::Saving => (Some(b"Setting up".as_slice()), None),
        Phase::Summary => (None, Some(TITLE.split_at(TITLE.len() - 1).0)),
        _ => return,
    };
    let mut page = SystemPage::primary(Some(frame), bar, buttons(setup.phase, setup.not_now), band, targets);
    if column.is_some() {
        page.canvas().text(LEFT, PAGE_TITLE_TOP, column, 30, true, WIDTH, true);
    }
    let top = PAGE_BODY_TOP;
    match setup.phase {
        Phase::Consent => {
            paragraph(&mut page, top, b"Your computer wants to choose some of your settings.");
            let list = PageList::new(top + 88, 2, Some(u32::from(setup.not_now)));
            for (index, label) in [b"Allow".as_slice(), b"Not now"].into_iter().enumerate() {
                let row = ListRow { label, end: RowEnd::ACTION, target: index as u8, rule: true };
                page.list_row(list, index as u32, row);
            }
            paragraph(&mut page, list.note_top(2), b"You can change all of it in Settings.");
        }
        Phase::Saving => {
            paragraph(&mut page, top, b"Your computer is setting up Newt. Keep the cable on.");
            paragraph(&mut page, top + 88, "Saving your choices…".as_bytes());
        }
        Phase::Summary => {
            let mut line = top;
            for (result, label) in [
                (ResultWord::Saved, "Saved"), (ResultWord::NotSaved, "Not saved"),
                (ResultWord::NotConfirmed, "Not confirmed"),
            ] {
                if !setup.results.contains(&Some(result)) { continue; }
                page.canvas().text(LEFT, line, Some(label.as_bytes()), 24, true, WIDTH, true);
                line += 35;
                for (index, outcome) in setup.results.iter().enumerate() {
                    if *outcome == Some(result) {
                        page.canvas().text(LEFT + 20, line, Some(SETTINGS[index].name.as_bytes()), 21, false, WIDTH - 20, true);
                        line += 30;
                    }
                }
                line += 12;
            }
            let note = if notice == newt_core::quick_start::Notice::SaveFailed {
                newt_tiny_app::quick_start::SAVE_NOTE
            } else {
                b"Change any of these in Settings."
            };
            paragraph(&mut page, line + 12, note);
            page.confirm_row(NEXT, || line + 12 + paragraph_rows(Some(note), 21, WIDTH).max(1) * 30 + 20);
        }
        _ => {}
    }
}

fn paragraph(page: &mut SystemPage<'_, impl newt_system_ui::HitTargetSink>, top: i32, text: &[u8]) {
    page.canvas().paragraph(LEFT, top, Some(text), 21, WIDTH, PAGE_BOTTOM);
}
