// SPDX-License-Identifier: MIT
use super::wire::SETTINGS;
use newt_core::app::Action;
use newt_system_ui::{ActionSet, ButtonContract, SystemBar, SystemButtons, SystemPage, SYSTEM_BODY_TOP,
    SYSTEM_CONTENT_LEFT as LEFT, SYSTEM_CONTENT_WIDTH as WIDTH, SYSTEM_TITLE_TOP};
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
    let title = match setup.phase {
        Phase::Consent => None,
        Phase::Saving => Some(b"Setting up".as_slice()),
        Phase::Summary => Some(TITLE.split_at(TITLE.len() - 1).0),
        _ => return,
    };
    let mut page = SystemPage::collect(Some(frame), bar, buttons(setup.phase, setup.not_now), title, targets);
    let top = SYSTEM_BODY_TOP;
    match setup.phase {
        Phase::Consent => {
            page.canvas().text(LEFT, SYSTEM_TITLE_TOP, Some(TITLE), 30, true, WIDTH, true);
            paragraph(&mut page, top, b"Your computer wants to choose some of your settings.");
            page.selectable_row(top + 88, 0, Some(b"Allow"), !setup.not_now, 0);
            page.selectable_row(top + 88, 1, Some(b"Not now"), setup.not_now, 1);
            paragraph(&mut page, top + 200, b"You can change all of it in Settings.");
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
    page.canvas().paragraph(LEFT, top, Some(text), 21, WIDTH, 700);
}
