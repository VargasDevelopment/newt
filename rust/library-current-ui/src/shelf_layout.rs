// SPDX-License-Identifier: MIT
//! Where Books draws inside the system card. `newt-library-ui` includes this
//! file too, so both shelves share one layout.
use newt_system_ui::{Card, SYSTEM_CARD, SYSTEM_CONTENT_LEFT, SYSTEM_TITLE_TOP};

const CONTENT_INSET: i32 = SYSTEM_CONTENT_LEFT - SYSTEM_CARD.x;
const COLUMN_PITCH: i32 = 236;
const ROW_PITCH: i32 = 232;
/// A cover's title sits in a band under it, from the cover's top.
pub const TITLE_BAND_TOP: i32 = 196;
pub const TITLE_BAND_BOTTOM: i32 = 226;
const GRID_WIDTH: i32 = COLUMN_PITCH + crate::COVER_WIDTH;
const GRID_HEIGHT: i32 = ROW_PITCH + TITLE_BAND_BOTTOM;
/// The counter shares the page title's line.
const COUNTER_TOP: i32 = 26;
pub const COUNTER_WIDTH: i32 = 180;
pub const COUNTER_HEIGHT: i32 = 32;
/// The 32 px bold page title's descenders end this far under the card's top.
const TITLE_INK_BOTTOM: i32 = SYSTEM_TITLE_TOP - SYSTEM_CARD.y + 39;
/// The grid's natural top, and the highest it may rise on a short card: its
/// 5 px focus ring then just clears the counter and the title's descenders.
const GRID_TOP: i32 = 74;
const GRID_TOP_MIN: i32 = max(COUNTER_TOP + COUNTER_HEIGHT, TITLE_INK_BOTTOM) + 5;
/// The rule, the selected book's details and the gap above the card's edge.
const DETAILS_HEIGHT: i32 = 114;
const GRID_GAP: i32 = 8;
const RULE_GAP: i32 = 12;

/// Books' shelf inside the card it is clipped to. The X3's card fits it
/// exactly. A taller card opens space above the details, which hug the card's
/// bottom. A shorter card first raises the grid toward the counter, then
/// closes the gap above the rule; any shortfall left comes out of the
/// details' spare space at the bottom.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShelfLayout {
    /// The text column, shared by the counter, rule and details.
    pub left: i32,
    pub width: i32,
    pub counter_top: i32,
    pub grid_left: i32,
    pub grid_top: i32,
    pub rule_top: i32,
    pub title_top: i32,
    /// Bottom of the selected title, without and with a note under it.
    pub title_bottom: i32,
    pub noted_title_bottom: i32,
    pub note_top: i32,
    /// The empty shelf's paragraph under its heading.
    pub body_top: i32,
    /// Text and clears stop above this row: the card's bottom border.
    pub text_bottom: i32,
}

impl ShelfLayout {
    pub const fn new(card: Card) -> Self {
        let bottom = card.y + card.height;
        let text_bottom = bottom - 1;
        let natural = bottom - DETAILS_HEIGHT - GRID_GAP - GRID_HEIGHT;
        let grid_top = clamp(natural, card.y + GRID_TOP_MIN, card.y + GRID_TOP);
        let rule_top = max(bottom - DETAILS_HEIGHT, grid_top + GRID_HEIGHT);
        let title_top = rule_top + RULE_GAP;
        let left = card.x + CONTENT_INSET;
        Self {
            left,
            width: max(card.width - 2 * CONTENT_INSET, 0),
            counter_top: card.y + COUNTER_TOP,
            grid_left: card.x + (card.width - GRID_WIDTH) / 2,
            grid_top,
            rule_top,
            title_top,
            title_bottom: min(title_top + 88, text_bottom),
            noted_title_bottom: min(title_top + 57, text_bottom),
            note_top: title_top + 63,
            body_top: title_top + 39,
            text_bottom,
        }
    }

    /// Top left of a slot's cover, row by row.
    pub const fn origin(self, slot: usize) -> (i32, i32) {
        let tile = self.tile(slot);
        (tile.x, tile.y)
    }

    /// Artwork and its placeholder occupy this same rectangle.
    pub const fn tile(self, slot: usize) -> Card {
        Card {
            x: self.grid_left + (slot % 2) as i32 * COLUMN_PITCH,
            y: self.grid_top + (slot / 2) as i32 * ROW_PITCH,
            width: crate::COVER_WIDTH,
            height: crate::COVER_HEIGHT,
        }
    }

    pub const fn right(self) -> i32 {
        self.left + self.width
    }

    /// Height of the clear over the selected book's title and note, from
    /// `title_top` down to the card's border.
    pub const fn details_clear(self) -> i32 {
        max(self.text_bottom - self.title_top, 0)
    }
}

pub const SHELF: ShelfLayout = ShelfLayout::new(SYSTEM_CARD);

const fn min(a: i32, b: i32) -> i32 {
    if a < b { a } else { b }
}
const fn max(a: i32, b: i32) -> i32 {
    if a > b { a } else { b }
}
const fn clamp(value: i32, low: i32, high: i32) -> i32 {
    max(low, min(value, high))
}
