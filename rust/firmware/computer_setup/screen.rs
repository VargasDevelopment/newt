// SPDX-License-Identifier: MIT
use super::wire::SETTINGS;
use newt_system_ui::{SystemBar, SystemButtons, SystemPage, SYSTEM_BODY_TOP, SYSTEM_CONTENT_LEFT as LEFT,
    SYSTEM_CONTENT_WIDTH as WIDTH, SYSTEM_TITLE_TOP, clamped_list_buttons};
use newt_ui_canvas::Frame;
use super::{Phase, ResultWord, Setup};

const TITLE: &[u8] = b"Set up from your computer?";

pub fn render(setup: &Setup, notice: newt_core::quick_start::Notice, bar: &SystemBar, frame: &mut Frame) {
    let (title, buttons) = match setup.phase {
        Phase::Consent => (None, clamped_list_buttons(
            Some(b"Back"), Some(b"Choose"), u32::from(setup.not_now), 2)),
        Phase::Saving => (Some(b"Setting up".as_slice()), SystemButtons { back: Some(b"Cancel"), ..SystemButtons::default() }),
        Phase::Summary => (Some(TITLE.split_at(TITLE.len() - 1).0), SystemButtons { confirm: Some(b"Next"), ..SystemButtons::default() }),
        _ => return,
    };
    let mut page = SystemPage::new(Some(frame), bar, buttons, title);
    let top = SYSTEM_BODY_TOP;
    match setup.phase {
        Phase::Consent => {
            page.canvas().text(LEFT, SYSTEM_TITLE_TOP, Some(TITLE), 30, true, WIDTH, true);
            paragraph(&mut page, top, b"Your computer wants to choose some of your settings.");
            page.row(top + 88, 0, Some(b"Allow"), !setup.not_now);
            page.row(top + 88, 1, Some(b"Not now"), setup.not_now);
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
        }
        _ => {}
    }
}

fn paragraph(page: &mut SystemPage<'_>, top: i32, text: &[u8]) {
    page.canvas().paragraph(LEFT, top, Some(text), 21, WIDTH, 700);
}
