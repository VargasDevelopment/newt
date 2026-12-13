use crate::CoverSlotStatus;

/// Pure snapshot of the visible Books shelf state needed to validate cached
/// cover statuses without coupling `newt-library-current-ui` to firmware types.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct ShelfCoverSnapshot {
    pub view: u32,
    pub cover_generation: u32,
    pub settled_slots: u8,
    pub active: bool,
    pub all_stopped: bool,
    pub paused_retryable: bool,
}

/// Caches the 4 visible Books shelf cover statuses across focus-only repaints
/// while tracking the SD mount and cover generations that produced the
/// currently displayed shelf pixels.
#[derive(Clone, Copy, Default)]
pub struct ShelfCoverCache {
    view: u32,
    cover_generation: u32,
    mount_generation: u16,
    settled_slots: u8,
    flags: u8,
    slots: [CoverSlotStatus; 4],
}

impl ShelfCoverCache {
    const FRAME_TRACKED: u8 = 1;
    const ALL_STOPPED: u8 = 2;
    const PAUSED_RETRYABLE: u8 = 4;
    const HAS_PENDING: u8 = 8;
    const SLOTS_VALID: u8 = 16;

    fn state_flags(state: &ShelfCoverSnapshot) -> u8 {
        (u8::from(state.all_stopped) << 1) | (u8::from(state.paused_retryable) << 2)
    }

    pub fn invalidate(&mut self) {
        self.flags = 0;
    }

    /// Clear cached slot statuses while keeping the displayed-frame generation
    /// tracked until the shelf pixels themselves are invalidated or repainted.
    pub fn clear_slots(&mut self) {
        self.flags &= !Self::SLOTS_VALID;
    }

    fn matches_generation(&self, mount_generation: u16, cover_generation: u32) -> bool {
        self.mount_generation == mount_generation
            && (mount_generation & 1) != 0
            && self.cover_generation == cover_generation
    }

    pub fn check_fresh(&mut self, mount_generation: u16, cover_generation: u32) -> bool {
        let stale = self.flags & Self::FRAME_TRACKED != 0
            && !self.matches_generation(mount_generation, cover_generation);
        if stale {
            self.flags = 0;
        }
        stale
    }

    #[inline(never)]
    pub fn slots_for(
        &self,
        view: u32,
        mount_generation: u16,
        state: &ShelfCoverSnapshot,
    ) -> Option<&[CoverSlotStatus; 4]> {
        if self.flags & Self::SLOTS_VALID == 0
            || view == 0
            || !state.active
            || state.view != view
            || self.view != view
            || !self.matches_generation(mount_generation, state.cover_generation)
        {
            return None;
        }
        if self.flags & Self::HAS_PENDING != 0
            && (self.settled_slots != state.settled_slots
                || (self.flags & (Self::ALL_STOPPED | Self::PAUSED_RETRYABLE)) != Self::state_flags(state))
        {
            return None;
        }
        Some(&self.slots)
    }

    #[inline(never)]
    pub fn record(
        &mut self,
        view: u32,
        mount_generation: u16,
        state: &ShelfCoverSnapshot,
        slots: &[CoverSlotStatus; 4],
    ) {
        if view == 0 || (mount_generation & 1) == 0 {
            self.flags = 0;
            return;
        }
        let same_view = state.active && state.view == view;
        let has_pending = slots
            .iter()
            .any(|s| matches!(s, CoverSlotStatus::Making | CoverSlotStatus::Deferred));
        self.view = view;
        self.cover_generation = state.cover_generation;
        self.mount_generation = mount_generation;
        self.settled_slots = if same_view { state.settled_slots } else { 0 };
        self.flags = Self::FRAME_TRACKED
            | Self::SLOTS_VALID
            | if has_pending { Self::HAS_PENDING } else { 0 }
            | if same_view { Self::state_flags(state) } else { 0 };
        self.slots = *slots;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use newt_core::cover::NoCoverReason;

    #[test]
    fn clear_slots_keeps_frame_generation_tracking_across_focus_only_paints() {
        let mut cache = ShelfCoverCache::default();
        let initial = ShelfCoverSnapshot {
            view: 7,
            cover_generation: 3,
            settled_slots: 0,
            active: true,
            all_stopped: false,
            paused_retryable: false,
        };
        let slots = [
            CoverSlotStatus::Making,
            CoverSlotStatus::NoCover,
            CoverSlotStatus::Reason(NoCoverReason::Missing),
            CoverSlotStatus::NoCover,
        ];
        cache.record(7, 5, &initial, &slots);
        assert_eq!(cache.slots_for(7, 5, &initial), Some(&slots));

        // When a pending shelf sees settled_slots advance, slots_for rejects reuse
        // and the focus-only paint calls clear_slots() without dropping FRAME_TRACKED.
        let progressed = ShelfCoverSnapshot { settled_slots: 0b0010, ..initial };
        assert_eq!(cache.slots_for(7, 5, &progressed), None);
        cache.clear_slots();
        assert_eq!(cache.slots_for(7, 5, &initial), None);

        // A subsequent cover_generation bump still triggers check_fresh() so the
        // displayed shelf pixels get invalidated!
        assert!(!cache.check_fresh(5, 3));
        assert!(cache.check_fresh(5, 4));
        assert!(!cache.check_fresh(5, 4));

        // Same guarantee for an SD mount_generation transition after clear_slots().
        cache.record(7, 5, &initial, &slots);
        cache.clear_slots();
        assert!(cache.check_fresh(7, 3));

        // Full invalidate() clears both slot reuse and displayed-frame tracking.
        cache.record(7, 7, &initial, &slots);
        cache.invalidate();
        assert_eq!(cache.slots_for(7, 7, &initial), None);
        assert!(!cache.check_fresh(9, 4));
    }
}
