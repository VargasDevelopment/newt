// SPDX-License-Identifier: MIT
//! X3 physical button placement relative to the displayed book frame.

use crate::Button;
use newt_core::{app::{Action, Screen, clockwise_book}, preferences::Orientation};

/// A press as the reader sees it. Clockwise landscape holds the X3 half a turn
/// from counterclockwise, so on a book screen the four front buttons mirror
/// (Back <-> Next, Activate <-> Previous — keeping Page forward at the top, as
/// in counterclockwise) while the two side page buttons keep their half-turn
/// swap (Previous <-> Next). Book screens follow the frame on the panel
/// (`shown`). Every other screen is portrait, even while a book's frame is
/// still shown: presses queued after leaving a book reach Home before its
/// first repaint. Cancellation tags fall outside the front button range.
#[inline]
pub fn facing(action: Action, button_code: u8, screen: Screen, shown: Orientation) -> Action {
    if !clockwise_book(screen, shown) { return action; }
    let front = button_code <= Button::Right as u8;
    match action {
        Action::Previous => if front { Action::Activate } else { Action::Next },
        Action::Next => if front { Action::Back } else { Action::Previous },
        Action::Back if front => Action::Next,
        Action::Activate if front => Action::Previous,
        _ => action,
    }
}
#[cfg(test)]
mod tests {
    use super::{Action, Button, Orientation, Screen, facing};
    use crate::{CANCEL_BACK, SCAN};

    const ALL: [Action; 6] = [Action::Previous, Action::Next, Action::Activate, Action::Back, Action::Sleep, Action::Read];
    const SCREENS: [Screen; 9] = [Screen::Home, Screen::Reading, Screen::Device, Screen::Sleeping,
        Screen::EpubReading, Screen::TinyApp, Screen::Library, Screen::QuickStart, Screen::Stats];

    #[test]
    fn only_clockwise_book_screens_mirror_front_and_swap_side_page_buttons() {
        for screen in SCREENS {
            for shown in [Orientation::Portrait, Orientation::LandscapeCcw] {
                for button in SCAN {
                    for action in ALL { assert_eq!(facing(action, button as u8, screen, shown), action); }
                }
            }
            let book = matches!(screen, Screen::EpubReading | Screen::Reading);
            let front = [Action::Activate, Action::Back, Action::Previous, Action::Next, Action::Sleep, Action::Read];
            let side = [Action::Next, Action::Previous, Action::Activate, Action::Back, Action::Sleep, Action::Read];
            for (button, turned) in [
                (Button::Back, front), (Button::Confirm, front), (Button::Left, front), (Button::Right, front),
                (Button::Up, side), (Button::Down, side), (Button::Power, side),
            ] {
                assert_eq!(ALL.map(|action| facing(action, button as u8, screen, Orientation::LandscapeCw)),
                    if book { turned } else { ALL }, "{screen:?} {button:?}");
            }
            assert_eq!(facing(Action::Back, CANCEL_BACK, screen, Orientation::LandscapeCw), Action::Back);
        }
    }
}
