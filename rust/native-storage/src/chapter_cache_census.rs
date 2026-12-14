//! The existing native owner lends its pinned name and native operation together.
use super::*;
impl<S: crate::page_entries::PageEntries> ChapterCacheStorage<'_, S> {
    /// Census the same card while preserving the displayed descriptor's name.
    pub fn census(
        &mut self, cancel: &dyn Authority, clock: Option<fn() -> u32>,
        wait: Option<fn()>, need: Option<&newt_core::cache_names::namespace::PageCacheNeed>,
    ) -> crate::page_entry_census::Grant {
        let port = &mut self.file;
        let pinned = self.state.read_active.then(|| port.state.pinned_page()).flatten();
        crate::page_entry_census::entry_census(&mut *port.native, crate::page_entry_census::Request {
            policy: &crate::page_entry_census::PAGES, root: Some(port.route.root()), cancel, clock, wait,
            pinned: pinned.map(str::as_bytes), need,
        })
    }
    /// Advance the one-time pre-P2b legacy LFN migration sweep for
    /// `Cache/Meta/` and `Cache/Imported/`.
    pub fn legacy_sweep_step(
        &mut self,
        state: &mut crate::page_entry_census::LegacySweep,
        cancel: &dyn Authority,
        clock: Option<fn() -> u32>,
        wait: Option<fn()>,
    ) {
        let port = &mut self.file;
        crate::page_entry_census::legacy_sweep_step(
            &mut *port.native,
            Some(port.route.root()),
            state,
            cancel,
            clock,
            wait,
        );
    }
    /// Admit a single foreground chapter write-through under the same Pages
    /// 128-entry / 32 MiB quota enforced for background producers.
    pub fn admit_foreground_page(&mut self) -> bool {
        let mut need = newt_core::cache_names::namespace::PageCacheNeed::default();
        need.files = 1;
        let cancel = self.file.route.cancel();
        let grant = self.census(cancel, None, None, Some(&need));
        if grant.outcome != crate::MissingProbe::Ready
            || grant.entries == 0
            || grant.units < newt_core::cache_names::namespace::PAGE_REQUIRED_UNITS
        {
            return false;
        }
        self.access().set_foreground_page_grant(grant.units);
        true
    }
    /// Book indexes: their own folder and quota. `pinned` is the open book's
    /// 8.3 index file name in that folder; only that `.IDX` is never evicted.
    /// Callers treat any outcome as advisory: a failed eviction must not fail
    /// the open.
    pub fn index_census(
        &mut self, cancel: &dyn Authority, clock: Option<fn() -> u32>,
        wait: Option<fn()>, pinned: Option<&[u8]>,
    ) -> crate::page_entry_census::Grant {
        self.index_policy_census(&crate::page_entry_census::INDEXES, cancel, clock, wait, pinned)
    }
    /// Only reserve the cap's slots before a build; leave reserve trimming for settled idle.
    pub fn index_write_census(&mut self, cancel: &dyn Authority) -> crate::page_entry_census::Grant {
        self.index_policy_census(&crate::page_entry_census::INDEX_WRITE, cancel, None, None, None)
    }
    /// The open `.IDX` survives and consumes no reserve in the idle trim.
    pub fn index_trim(&mut self, cancel: &dyn Authority, clock: fn() -> u32,
        wait: Option<fn()>, pinned: &[u8],
    ) -> crate::page_entry_census::Grant {
        self.index_policy_census(&crate::page_entry_census::INDEX_TRIM, cancel, Some(clock), wait, Some(pinned))
    }
    fn index_policy_census(&mut self, policy: &crate::page_entry_census::Policy,
        cancel: &dyn Authority, clock: Option<fn() -> u32>, wait: Option<fn()>, pinned: Option<&[u8]>,
    ) -> crate::page_entry_census::Grant {
        let port = &mut self.file;
        crate::page_entry_census::entry_census(&mut *port.native, crate::page_entry_census::Request {
            policy, root: Some(port.route.root()), cancel, clock, wait,
            pinned, need: None,
        })
    }
}
