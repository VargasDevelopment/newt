// SPDX-License-Identifier: MIT
//! Both Books painters share the primary page's text column and tile geometry.
use newt_core::frame::INPUT_CAPS;
use newt_system_ui::{Card, PAGE_BODY_TOP, PAGE_CLIP, PAGE_LEFT, PAGE_TITLE_TOP, PAGE_WIDTH};

const COLUMN_PITCH: i32 = 236;
const ROW_PITCH: i32 = 232;
const GRID_WIDTH: i32 = COLUMN_PITCH + crate::COVER_WIDTH;
/// Leave the focus ring clear of the title band, including Back on touch.
const GRID_TOP: i32 = PAGE_BODY_TOP + if INPUT_CAPS.has_touch() { 14 } else { 12 };
pub const TITLE_BAND_TOP: i32 = 196;
pub const TITLE_BAND_BOTTOM: i32 = 226;
pub const COUNTER_WIDTH: i32 = 180;
pub const COUNTER_HEIGHT: i32 = 32;
const RULE_TOP: i32 = GRID_TOP + ROW_PITCH + TITLE_BAND_BOTTOM + 14;
const DETAILS_TOP: i32 = RULE_TOP + 12;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShelfLayout {
    pub left: i32,
    pub width: i32,
    pub counter_top: i32,
    pub grid_left: i32,
    pub grid_top: i32,
    pub rule_top: i32,
    pub title_top: i32,
    pub title_bottom: i32,
    pub noted_title_bottom: i32,
    pub note_top: i32,
    pub body_top: i32,
    pub text_bottom: i32,
}

pub const SHELF: ShelfLayout = ShelfLayout {
    left: PAGE_LEFT,
    width: PAGE_WIDTH,
    counter_top: PAGE_TITLE_TOP + 6,
    grid_left: PAGE_CLIP.x + (PAGE_CLIP.width - GRID_WIDTH) / 2,
    grid_top: GRID_TOP,
    rule_top: RULE_TOP,
    title_top: DETAILS_TOP,
    title_bottom: DETAILS_TOP + 88,
    noted_title_bottom: DETAILS_TOP + 57,
    note_top: DETAILS_TOP + 63,
    body_top: DETAILS_TOP + 39,
    text_bottom: PAGE_CLIP.y + PAGE_CLIP.height,
};

impl ShelfLayout {
    pub const fn origin(self, slot: usize) -> (i32, i32) {
        let tile = self.tile(slot);
        (tile.x, tile.y)
    }

    /// Artwork, its placeholder and the tap target occupy the same rectangle.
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

    pub const fn details_clear(self) -> i32 {
        self.text_bottom - self.title_top
    }
}
