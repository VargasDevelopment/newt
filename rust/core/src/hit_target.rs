// SPDX-License-Identifier: MIT
//! Logical touch targets shared by renderers and Salamander input.
#![forbid(unsafe_code)]

use crate::{app::Action, frame::{LayoutRect, Screen}};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub x: i16,
    pub y: i16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HitTarget {
    pub rect: LayoutRect,
    pub action: Action,
    /// An optional focus index to apply with the action.
    pub index: Option<u8>,
    /// Semantic owner for targets whose meaning depends on the view showing.
    /// Shared chrome uses `0`; view-scoped controls use a non-zero discriminant
    /// so a cross-view repaint never treats them as semantically identical.
    pub scope: u8,
}

const _: () = assert!(core::mem::size_of::<HitTarget>() == 12);

impl HitTarget {
    pub const fn new(rect: LayoutRect, action: Action, index: Option<u8>) -> Self {
        Self { rect, action, index, scope: 0 }
    }

    pub const fn with_scope(mut self, scope: u8) -> Self {
        self.scope = scope;
        self
    }
}

pub struct HitTargets<const N: usize = 16> {
    entries: [HitTarget; N],
    len: usize,
    screen: Screen,
    generation: u32,
    overflowed: bool,
    /// While a `restage` still matches: how many entries the frame it repaints held.
    repeating: Option<usize>,
}

impl<const N: usize> HitTargets<N> {
    pub const fn new(screen: Screen) -> Self {
        const EMPTY: HitTarget = HitTarget::new(
            LayoutRect { left: 0, top: 0, right: 0, bottom: 0 },
            Action::Activate,
            None,
        );
        Self { entries: [EMPTY; N], len: 0, screen, generation: 0, overflowed: false, repeating: None }
    }

    /// Snapshot the active targets in place without a stack-sized copy.
    pub fn copy_from(&mut self, other: &Self) {
        self.entries[..other.len].copy_from_slice(&other.entries[..other.len]);
        self.len = other.len;
        self.screen = other.screen;
        self.generation = other.generation;
        self.overflowed = other.overflowed;
        self.repeating = None;
    }

    /// Start a render, binding its logical geometry and generation together.
    /// Clearing a list already empty for this screen and generation changes
    /// nothing, so it keeps a restage's comparison.
    pub fn clear(&mut self, screen: Screen, generation: u32) {
        if self.len == 0 && !self.overflowed && screen == self.screen && generation == self.generation { return; }
        self.len = 0;
        self.screen = screen;
        self.generation = generation;
        self.overflowed = false;
        self.repeating = None;
    }

    /// Start a render that keeps the generation and checks, entry by entry,
    /// whether it records exactly the targets it replaces (see `repeats`).
    pub fn restage(&mut self, screen: Screen) {
        self.repeating = (screen == self.screen && !self.overflowed).then_some(self.len);
        self.len = 0;
        self.screen = screen;
        self.overflowed = false;
    }

    /// Whether this render, since `restage`, recorded the same screen and the
    /// same targets in the same order, without overflowing.
    pub fn repeats(&self) -> bool {
        self.repeating == Some(self.len) && !self.overflowed
    }

    /// Bind retained rectangles to a newly published frame.
    pub fn retag(&mut self, generation: u32) {
        self.generation = generation;
    }

    /// Reject empty rectangles and rectangles outside the logical screen.
    /// Capacity overflow latches until the next render.
    #[must_use]
    pub fn push(&mut self, target: HitTarget) -> bool {
        let rect = target.rect;
        if rect.left >= rect.right || rect.top >= rect.bottom
            || rect.right > self.screen.width || rect.bottom > self.screen.height
        {
            return false;
        }
        let Some(entry) = self.entries.get_mut(self.len) else {
            self.overflowed = true;
            return false;
        };
        if self.repeating.is_some_and(|kept| self.len >= kept || *entry != target) {
            self.repeating = None;
        }
        *entry = target;
        self.len += 1;
        true
    }

    pub fn as_slice(&self) -> &[HitTarget] {
        &self.entries[..self.len]
    }

    pub const fn screen(&self) -> Screen {
        self.screen
    }

    pub const fn generation(&self) -> u32 {
        self.generation
    }

    pub const fn overflowed(&self) -> bool {
        self.overflowed
    }
}
