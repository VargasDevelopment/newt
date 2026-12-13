//! The touch pager under a list too long for its card.
use crate::{Action, Card, HitTargetSink, UiCanvas};
use newt_ui_canvas::text_width;

/// The pager's row height: a finger's reach, like a list row's pitch.
pub const PAGER_HEIGHT: i32 = 44;
const CHEVRON: i32 = 8;

/// `< Previous` at the band's left and `Next >` at its right, each the target
/// for its half of the band. A side at the list's end is left blank and inert.
pub fn pager_sides(band: Card, previous: bool, next: bool) -> impl Iterator<Item = (Card, Action)> {
    let half = band.width / 2;
    [
        (previous, Card { width: half, ..band }, Action::Previous),
        (next, Card { x: band.x + half, width: band.width - half, ..band }, Action::Next),
    ]
    .into_iter()
    .filter_map(|(shown, side, action)| shown.then_some((side, action)))
}

/// Paint the pager in `band` and record its sides within `clip`.
pub fn draw_pager(
    c: &mut UiCanvas<'_>, clip: Card, band: Card, previous: bool, next: bool, targets: &mut impl HitTargetSink,
) {
    let middle = band.y + band.height / 2;
    for (side, action) in pager_sides(band, previous, next) {
        let forward = action == Action::Next;
        let word: &[u8] = if forward { b"Next" } else { b"Previous" };
        let width = text_width(Some(word), 21, true);
        // The chevron points the way the list moves, outside the word; a
        // 2 px brush paints a column left of its point, so the tips sit 1 px in.
        let (tip, x) = if forward {
            (band.x + band.width - 1, band.x + band.width - 1 - CHEVRON - 8 - width)
        } else {
            (band.x + 1, band.x + 1 + CHEVRON + 8)
        };
        let back = if forward { tip - CHEVRON } else { tip + CHEVRON };
        c.line(back, middle - CHEVRON, tip, middle, 2, true);
        c.line(tip, middle, back, middle + CHEVRON, 2, true);
        c.text(x, middle - 13, Some(word), 21, true, width, true);
        targets.record(clip, side, action, None);
    }
}
