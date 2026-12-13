// SPDX-License-Identifier: MIT
use crate::{BACKDROP_HEIGHT, BACKDROP_WIDTH};
use newt_core::app::Action;
use newt_core::frame::{INPUT_CAPS, InputCaps, LayoutRect, NativeRegion, SCREEN, Screen};
use newt_core::hit_target::{HitTarget, HitTargets};

pub(crate) const TILE_WIDTH: i32 = 128;
pub(crate) const TILE_HEIGHT: i32 = 132;
pub(crate) const HALO_MARGIN: i32 = 19;
/// Top of the book's mat or empty slot, the highest thing the book draws.
pub(crate) const BOOK_TOP: i32 = 56;
pub(crate) const TITLE_Y: i32 = 364;
pub(crate) const TITLE_LINES: usize = 2;
pub(crate) const TITLE_LINE_HEIGHT: i32 = 38;
pub(crate) const READ_HINT_TOP: i32 = 46;
pub(crate) const READ_HINT_HEIGHT: i32 = 30;
pub(crate) const PILL_TOP: i32 = 37;
pub(crate) const PILL_HEIGHT: i32 = 46;
pub(crate) const BOOK_BOTTOM: i32 =
    TITLE_Y + TITLE_LINES as i32 * TITLE_LINE_HEIGHT
    + if INPUT_CAPS.touch_first() { PILL_TOP + PILL_HEIGHT } else { READ_HINT_TOP + READ_HINT_HEIGHT };
const TILE_STEP: i32 = 164;
pub(crate) const SECTION_COUNT: usize = 3;

pub(crate) const LAYOUT: StageLayout = StageLayout::new(SCREEN, INPUT_CAPS);

pub(crate) struct StageLayout {
    pub screen: Screen,
    pub body: LayoutRect,
    pub centre: i32,
    pub top: i32,
    pub title_width: i32,
    pub dock_top: i32,
    /// None without a rail the device's buttons line up with.
    pub rail: Option<StageRail>,
}

/// Home's button-hint rail.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct StageRail {
    pub top: i32,
    /// Pill centres, in Back, Activate, Previous, Next order.
    pub centres: [i16; 4],
}

impl StageLayout {
    pub const fn new(screen: Screen, input: InputCaps) -> Self {
        let body = screen.content_rect();
        let width = body.right as i32 - body.left as i32;
        let top = body.top as i32;
        let preferred_dock_top = screen.body_bottom() as i32 - 50 - TILE_HEIGHT;
        let book_clearance = top + BOOK_BOTTOM + HALO_MARGIN;
        let last_dock_top = screen.body_bottom() as i32 - TILE_HEIGHT - HALO_MARGIN;
        // Give up some of the gap below the dock when the book needs the space.
        let dock_top = min(max(preferred_dock_top, book_clearance), max(top, last_dock_top));
        // Keep the byte-aligned focus mark flush with the tile border when it fits.
        let before = ((dock_top + 2) & !7) - 2;
        let after = ((dock_top + 9) & !7) - 2;
        let dock_top = if before >= book_clearance {
            before
        } else if after <= last_dock_top {
            after
        } else {
            dock_top
        };
        Self {
            screen,
            body,
            centre: screen.centre_x() as i32,
            top,
            title_width: max(0, width - 88),
            dock_top,
            rail: match input.rail_centres(screen) {
                Some(centres) => Some(StageRail { top: screen.footer_top() as i32 + 1, centres }),
                None => None,
            },
        }
    }

    pub const fn tile_left(&self, index: usize) -> i32 {
        self.centre - TILE_WIDTH / 2 + (index as i32 - 1) * TILE_STEP
    }

    /// A dock tile, as drawn and as tapped.
    pub const fn tile(&self, index: usize) -> LayoutRect {
        let left = self.tile_left(index);
        self.clamped(left, self.dock_top, left + TILE_WIDTH, self.dock_top + TILE_HEIGHT)
    }

    /// The book's cover, title and prompt, which read the book when tapped.
    pub const fn book(&self) -> LayoutRect {
        let left = self.centre - self.title_width / 2;
        let padding = if INPUT_CAPS.touch_first() { 12 } else { 0 };
        self.clamped(left, self.top + BOOK_TOP, left + self.title_width, self.top + BOOK_BOTTOM + padding)
    }

    /// Home's touch targets: the dock tiles, and the book when it can be read.
    pub fn hit_targets<const N: usize>(&self, read: bool, targets: &mut HitTargets<N>) {
        let book = read.then(|| HitTarget { rect: self.book(), action: Action::Read, index: None });
        let tiles = (0..SECTION_COUNT).map(|i| HitTarget {
            rect: self.tile(i),
            action: Action::Activate,
            index: Some(i as u8),
        });
        for target in book.into_iter().chain(tiles) {
            // A rejected target is unreachable, never misplaced; overflow latches.
            let _ = targets.push(target);
        }
    }

    const fn clamped(&self, left: i32, top: i32, right: i32, bottom: i32) -> LayoutRect {
        LayoutRect {
            left: clamp(left, self.body.left, self.body.right),
            top: clamp(top, self.body.top, self.body.bottom),
            right: clamp(right, self.body.left, self.body.right),
            bottom: clamp(bottom, self.body.top, self.body.bottom),
        }
    }

    pub const fn cover_origin(&self) -> (i32, i32) {
        (self.centre - 72, self.top + 94)
    }

    pub const fn focus(&self, index: usize) -> LayoutRect {
        let left = self.tile_left(index) + 10;
        // A portrait row becomes a native column. Keep the mark on a complete
        // native byte even when the footer or safe area moves the dock.
        let top = (self.dock_top + 2 + 7) & !7;
        let bottom = if top + 8 <= self.body.bottom as i32 { top + 8 } else { top };
        self.clamped(left, top, left + TILE_WIDTH - 20, bottom)
    }

    pub const fn native_focus(&self, index: usize) -> NativeRegion {
        let focus = self.focus(index);
        // Portrait is a quarter turn from the panel scan order.
        NativeRegion {
            x: focus.top,
            y: self.screen.width - focus.right,
            width: focus.bottom - focus.top,
            height: focus.right - focus.left,
        }
    }

    pub const fn backdrop_left(&self) -> i32 {
        self.centre - BACKDROP_WIDTH as i32 / 2
    }

    pub fn backdrop_pixel(&self, x: i32, y: i32) -> Option<usize> {
        // The printed wordmark shares the safe-area origin with the header text.
        let source_x = x - self.backdrop_left();
        let source_y = y - self.top;
        if (0..i32::from(self.screen.width)).contains(&x)
            && (0..BACKDROP_WIDTH as i32).contains(&source_x)
            && (0..i32::from(self.screen.height)).contains(&y)
            && (0..BACKDROP_HEIGHT as i32).contains(&source_y)
        {
            Some(source_y as usize * BACKDROP_WIDTH + source_x as usize)
        } else {
            None
        }
    }
}

const fn min(a: i32, b: i32) -> i32 {
    if a < b { a } else { b }
}

const fn max(a: i32, b: i32) -> i32 {
    if a > b { a } else { b }
}

const fn clamp(value: i32, min: u16, max: u16) -> u16 {
    if value < min as i32 {
        min
    } else if value > max as i32 {
        max
    } else {
        value as u16
    }
}

/// Native binary-gray regions, ordered by Home section for the refresh mask.
pub const STAGE_FOCUS_REGIONS: [NativeRegion; SECTION_COUNT] =
    [LAYOUT.native_focus(0), LAYOUT.native_focus(1), LAYOUT.native_focus(2)];

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
