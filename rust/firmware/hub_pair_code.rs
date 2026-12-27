// SPDX-License-Identifier: MIT
use super::*;
use crate::update_ui::{EditorPaint, KEYPAD_CLEAR, KEYPAD_DELETE, KEYPAD_DONE};

pub(super) fn show(ui: &mut ModeUi<'_>, frame: &mut Frame, control: &newt_input_policy::UiControl<'_>, code: u32) -> SetupResult<()> {
    let mut digits = [0; 6];
    let mut code = code;
    for digit in digits.iter_mut().rev() {
        *digit = (code % 10) as u8;
        code /= 10;
    }
    draw(ui, frame, control, &digits, None, EditorPaint::Enter)
}

fn draw(ui: &mut ModeUi<'_>, frame: &mut Frame, control: &newt_input_policy::UiControl<'_>, digits: &[u8; 6], focus: Option<usize>, phase: EditorPaint) -> SetupResult<()> {
    ui.paint_hub_code(frame, control, phase, digits, focus).map_err(|_| NOT_READY)
}

fn code_value(digits: [u8; 6]) -> u32 {
    digits.into_iter().fold(0, |code, digit| code * 10 + u32::from(digit))
}

pub(super) fn enter(
    ui: &mut ModeUi<'_>, view: &UpdateView<'_>, frame: &mut Frame, events: &mut Events<'_, '_>,
    began: u32,
) -> SetupResult<u32> {
    if newt_core::frame::INPUT_CAPS.touch_first() {
        return enter_keypad(ui, view, frame, events, began);
    }
    let mut digits = [0; 6];
    let mut focus = 0;
    draw(ui, frame, events.control, &digits, Some(focus), EditorPaint::Enter)?;
    if let Some(reason) = discard(ui, view, frame, events) { return Err(reason); }
    while exchange::remaining(began, ui.bus.board.millis()) != 0 {
        let mut synthetic = false;
        ui.poll(view, Some(frame), events).map_err(|_| NOT_READY)?;
        let before = ui.generation();
        if exchange::remaining(began, ui.bus.board.millis()) == 0 { break; }
        let buttons = HubButtons::Code(Some(focus));
        let Some(action) = ui.next_hub_action(view, frame, events, &mut synthetic, |_| false)
            .map_err(|_| NOT_READY)?.and_then(|input| buttons.action(input)) else {
            ui.render_returned(synthetic, before);
            app_power::delay_ms(10);
            continue;
        };
        match action {
            Action::Previous => digits[focus] = (digits[focus] + 9) % 10,
            Action::Next => digits[focus] = (digits[focus] + 1) % 10,
            Action::Activate if focus == digits.len() - 1 => {
                ui.render_returned(synthetic, before);
                return Ok(code_value(digits));
            }
            Action::Activate => focus += 1,
            Action::Back if focus > 0 => focus -= 1,
            Action::Back | Action::Sleep => {
                ui.render_returned(synthetic, before);
                return Err(if action == Action::Sleep { POWER_CANCEL } else { exchange::CANCELLED });
            }
            _ => {
                ui.render_returned(synthetic, before);
                continue;
            }
        }
        draw(ui, frame, events.control, &digits, Some(focus), EditorPaint::Edit)?;
        ui.render_returned(synthetic, before);
    }
    Err(exchange::EXPIRED)
}

fn next_keypad_event(
    ui: &mut ModeUi<'_>, view: &UpdateView<'_>, frame: &Frame,
    events: &mut Events<'_, '_>, synthetic: &mut bool,
) -> SetupResult<Option<(Action, Option<u8>)>> {
    let mut key = None;
    let event = ui.next_hub_action(view, frame, events, synthetic, |index| {
        if index <= KEYPAD_DONE { key = Some(index); true } else { false }
    }).map_err(|_| NOT_READY)?;
    Ok(event.map(|(action, _)| (action, key)))
}

fn apply_keypad_edit(digits: &mut [u8; 6], len: &mut usize, key: u8) -> bool {
    match key {
        d @ 0..=9 if *len < digits.len() => {
            digits[*len] = d;
            *len += 1;
            true
        }
        KEYPAD_CLEAR if *len > 0 => {
            *digits = [0; 6];
            *len = 0;
            true
        }
        KEYPAD_DELETE if *len > 0 => {
            *len -= 1;
            digits[*len] = 0;
            true
        }
        _ => false,
    }
}

fn enter_keypad(
    ui: &mut ModeUi<'_>, view: &UpdateView<'_>, frame: &mut Frame, events: &mut Events<'_, '_>,
    began: u32,
) -> SetupResult<u32> {
    let mut digits = [0u8; 6];
    let mut len = 0usize;
    ui.paint_hub_keypad(frame, events.control, EditorPaint::Enter, &digits, len)
        .map_err(|_| NOT_READY)?;
    if let Some(reason) = discard(ui, view, frame, events) { return Err(reason); }
    while exchange::remaining(began, ui.bus.board.millis()) != 0 {
        let mut synthetic = false;
        ui.poll(view, Some(frame), events).map_err(|_| NOT_READY)?;
        let before = ui.generation();
        if exchange::remaining(began, ui.bus.board.millis()) == 0 { break; }
        let Some((action, key)) = next_keypad_event(ui, view, frame, events, &mut synthetic)? else {
            ui.render_returned(synthetic, before);
            app_power::delay_ms(10);
            continue;
        };
        let mut changed = false;
        match (action, key) {
            (Action::Back, _) => {
                ui.render_returned(synthetic, before);
                return Err(exchange::CANCELLED);
            }
            (Action::Sleep, _) => {
                ui.render_returned(synthetic, before);
                return Err(POWER_CANCEL);
            }
            (Action::Activate, Some(KEYPAD_DONE)) if len == digits.len() => {
                ui.render_returned(synthetic, before);
                return Ok(code_value(digits));
            }
            (Action::Activate, Some(k)) => {
                changed = apply_keypad_edit(&mut digits, &mut len, k);
            }
            _ => {}
        }
        if changed {
            // Drain any additional already-queued edits before repainting so a
            // two-digit burst captured during a Clear/Delete preserved epoch is
            // not split across a repaint that clears `preserved_generation`.
            // Never submit Done on unseen coalesced edits: stop and repaint first.
            while let Some((next_action, next_key)) = next_keypad_event(ui, view, frame, events, &mut synthetic)? {
                match (next_action, next_key) {
                    (Action::Back, _) => {
                        ui.render_returned(synthetic, before);
                        return Err(exchange::CANCELLED);
                    }
                    (Action::Sleep, _) => {
                        ui.render_returned(synthetic, before);
                        return Err(POWER_CANCEL);
                    }
                    (Action::Activate, Some(KEYPAD_DONE)) => break,
                    (Action::Activate, Some(k)) => {
                        let _ = apply_keypad_edit(&mut digits, &mut len, k);
                    }
                    _ => {}
                }
            }
            ui.paint_hub_keypad(frame, events.control, EditorPaint::Edit, &digits, len)
                .map_err(|_| NOT_READY)?;
        }
        ui.render_returned(synthetic, before);
    }
    Err(exchange::EXPIRED)
}
