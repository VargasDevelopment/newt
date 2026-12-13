// SPDX-License-Identifier: MIT
//! The rows a scrolling list shows around its focus.
use crate::frame::RuntimeModality;

/// `shown` of `count` rows, scrolled so the focus sits `lead` rows below the
/// top until the list ends.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ListWindow {
    pub count: u32,
    pub shown: u32,
    pub lead: u32,
}

impl ListWindow {
    /// A list overlay's card: up to nine rows, the focus mid-card.
    pub const fn overlay(count: u32) -> Self {
        let shown = if count < 9 { count } else { 9 };
        Self { count, shown, lead: shown / 2 }
    }

    /// The first row shown with `focus` focused.
    pub const fn first(self, focus: u32) -> u32 {
        let last = self.count.saturating_sub(self.shown);
        let first = focus.saturating_sub(self.lead);
        if first < last { first } else { last }
    }

    /// Previous or Next from `focus`, or `None` at that end of the list. The
    /// buttons move the focus a row; touch has no cursor, so it turns a window.
    pub fn step(self, focus: u32, forward: bool, modality: RuntimeModality) -> Option<u32> {
        if !modality.shows_navigation_focus() {
            return self.turn(focus, forward);
        }
        if forward { (focus + 1 < self.count).then_some(focus + 1) } else { focus.checked_sub(1) }
    }

    /// The focus that shows the window after (or before) `focus`'s.
    fn turn(self, focus: u32, forward: bool) -> Option<u32> {
        let first = self.first(focus);
        let last = self.count.saturating_sub(self.shown);
        let next = if forward { (first + self.shown).min(last) } else { first.saturating_sub(self.shown) };
        (next != first).then_some(next + self.lead)
    }
}

#[cfg(test)]
mod tests {
    use super::ListWindow;

    #[test]
    fn turning_reaches_every_row_and_stops_at_the_ends() {
        let window = ListWindow::overlay(15);
        assert_eq!(window.turn(0, false), None);
        let next = window.turn(0, true).unwrap();
        assert_eq!(window.first(next), 6);
        assert_eq!(window.turn(next, true), None);
        assert_eq!(window.first(window.turn(next, false).unwrap()), 0);
        // A window opened mid-list turns back to the top, not past it.
        assert_eq!(window.first(window.turn(5, false).unwrap()), 0);
    }

    #[test]
    fn a_list_that_fits_never_turns() {
        let window = ListWindow { count: 5, shown: 5, lead: 3 };
        assert_eq!(window.first(4), 0);
        assert_eq!(window.turn(0, true), None);
        assert_eq!(window.turn(4, false), None);
    }
}
