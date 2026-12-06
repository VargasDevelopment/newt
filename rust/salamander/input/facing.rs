// SPDX-License-Identifier: MIT
//! X3 physical button placement relative to the displayed book frame.

use newt_core::app::{Action, Screen, clockwise_book};

/// A press as the reader sees it. Clockwise landscape holds the X3 half a turn
/// from counterclockwise, so on a book screen the four front buttons mirror
/// (Back <-> Next, Activate <-> Previous — keeping Page forward at the top, as
/// in counterclockwise) while the two side page buttons keep their half-turn
/// swap (Previous <-> Next). Book screens follow the frame on the panel
/// (`shown`). Every other screen is portrait, even while a book's frame is
/// still shown: presses queued after leaving a book reach Home before its
/// first repaint.
pub fn facing(action: Action, front: bool, screen: Screen, shown: newt_core::preferences::Orientation) -> Action {
    if !clockwise_book(screen, shown) { return action; }
    match (action, front) {
        (Action::Back, true) => Action::Next,
        (Action::Activate, true) => Action::Previous,
        (Action::Previous, true) => Action::Activate,
        (Action::Next, true) => Action::Back,
        (Action::Previous, false) => Action::Next,
        (Action::Next, false) => Action::Previous,
        _ => action,
    }
}
#[cfg(test)]
mod tests {
    use super::{Action, Screen, facing};
    use newt_core::preferences::Orientation;

    const ALL: [Action; 6] = [Action::Previous, Action::Next, Action::Activate, Action::Back, Action::Sleep, Action::Read];
    const SCREENS: [Screen; 8] = [Screen::Home, Screen::Reading, Screen::Device, Screen::Sleeping,
        Screen::EpubReading, Screen::TinyApp, Screen::Library, Screen::QuickStart];

    #[test]
    fn only_clockwise_book_screens_mirror_front_and_swap_side_page_buttons() {
        for screen in SCREENS {
            for shown in [Orientation::Portrait, Orientation::LandscapeCcw] {
                for front in [true, false] {
                    for action in ALL { assert_eq!(facing(action, front, screen, shown), action); }
                }
            }
            let front_turned = ALL.map(|action| facing(action, true, screen, Orientation::LandscapeCw));
            let side_turned = ALL.map(|action| facing(action, false, screen, Orientation::LandscapeCw));
            let book = matches!(screen, Screen::EpubReading | Screen::Reading);
            // Front buttons 1-4 (Back, Activate, Previous, Next) mirror to Next, Previous, Activate, Back.
            assert_eq!(front_turned == [Action::Activate, Action::Back, Action::Previous, Action::Next, Action::Sleep, Action::Read],
                book, "{screen:?}");
            // Side buttons keep their Previous <-> Next swap and never become Activate or Back;
            // CancelBack (Action::Back with front=false) stays Action::Back.
            assert_eq!(side_turned == [Action::Next, Action::Previous, Action::Activate, Action::Back, Action::Sleep, Action::Read],
                book, "{screen:?}");
            assert_eq!(front_turned == ALL && side_turned == ALL, !book, "{screen:?}");
        }
    }

}
