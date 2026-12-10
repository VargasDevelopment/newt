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
}

pub struct HitTargets<const N: usize = 16> {
    entries: [HitTarget; N],
    len: usize,
    screen: Screen,
    generation: u32,
    overflowed: bool,
}

impl<const N: usize> HitTargets<N> {
    pub const fn new(screen: Screen) -> Self {
        const EMPTY: HitTarget = HitTarget {
            rect: LayoutRect { left: 0, top: 0, right: 0, bottom: 0 },
            action: Action::Activate,
            index: None,
        };
        Self { entries: [EMPTY; N], len: 0, screen, generation: 0, overflowed: false }
    }

    /// Start a render, binding its logical geometry and generation together.
    pub fn clear(&mut self, screen: Screen, generation: u32) {
        self.len = 0;
        self.screen = screen;
        self.generation = generation;
        self.overflowed = false;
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
