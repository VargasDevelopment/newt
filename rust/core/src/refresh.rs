//! Independent shell and reader e-ink refresh budgets.
pub const FAST_PAINTS_BEFORE_FULL: u8 = 9;

#[derive(Clone, Copy, Debug, Default)]
pub struct UiRefresh {
    fast_paints: u8,
}

impl UiRefresh {
    pub fn needs_full(&self) -> bool {
        self.fast_paints >= FAST_PAINTS_BEFORE_FULL
    }
    pub fn painted(&mut self, full: bool) {
        self.fast_paints = if full {
            0
        } else {
            self.fast_paints
                .saturating_add(1)
                .min(FAST_PAINTS_BEFORE_FULL)
        };
    }
    /// The next paint clears, whatever the budget has counted.
    pub fn owe_full(&mut self) {
        self.fast_paints = FAST_PAINTS_BEFORE_FULL;
    }
    /// The next paint clears if exactly `count` Fast paints have run. A later
    /// count waits for the shared budget.
    pub fn clear_at(&mut self, count: u8) {
        if self.fast_paints == count {
            self.owe_full();
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ReadingRefresh {
    changes: u8,
    initial: bool,
    fast: UiRefresh,
}

impl Default for ReadingRefresh {
    fn default() -> Self {
        Self {
            changes: 0,
            initial: true,
            fast: UiRefresh::default(),
        }
    }
}

impl ReadingRefresh {
    /// Reset preserves the physical fast-paint budget across sessions.
    pub fn reset(&mut self) {
        self.changes = 0;
        self.initial = true;
    }
    pub fn page_changed(&mut self) {
        self.changes = self.changes.saturating_add(1);
    }
    pub fn needs_full(&self, interval: u32) -> bool {
        self.initial || u32::from(self.changes) >= interval || self.fast.needs_full()
    }
    pub fn painted(&mut self, full: bool) {
        if full {
            self.changes = 0;
            self.initial = false;
        }
        self.fast.painted(full);
    }
}

#[cfg(test)]
mod tests {
    use super::{FAST_PAINTS_BEFORE_FULL, UiRefresh};

    #[test]
    fn a_clear_is_owed_until_a_full_paint_pays_it() {
        let mut budget = UiRefresh::default();
        budget.owe_full();
        budget.painted(false);
        assert!(budget.needs_full());
        budget.painted(true);
        assert!(!budget.needs_full());
        for _ in 0..FAST_PAINTS_BEFORE_FULL { budget.painted(false); }
        assert!(budget.needs_full());
    }

    #[test]
    fn an_early_clear_is_owed_only_at_its_count() {
        for (painted, owed) in [(3, false), (4, true), (5, false)] {
            let mut budget = UiRefresh::default();
            for _ in 0..painted { budget.painted(false); }
            assert!(!budget.needs_full());
            budget.clear_at(4);
            assert_eq!(budget.needs_full(), owed, "{painted} Fast paints");
        }
    }
}
