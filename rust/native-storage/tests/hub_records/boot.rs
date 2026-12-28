// SPDX-License-Identifier: MIT
//! The crashable card and the one fact a boot keeps beside it, as the
//! firmware's selected state does.
use super::card::Card as Fat;
use newt_native_storage::reading_state::StateFacts;
use std::ops::{Deref, DerefMut};

pub(super) struct Card {
    pub(super) fat: Fat,
    pub(super) facts: StateFacts,
}
impl Card {
    pub(super) fn new() -> Self {
        Self { fat: Fat::new(), facts: StateFacts::new() }
    }
    /// Boot again on what was durable, with every fact of the last boot gone.
    pub(super) fn boot(&mut self) {
        self.fat.boot();
        self.facts = StateFacts::new();
    }
}
impl Deref for Card {
    type Target = Fat;
    fn deref(&self) -> &Fat {
        &self.fat
    }
}
impl DerefMut for Card {
    fn deref_mut(&mut self) -> &mut Fat {
        &mut self.fat
    }
}
