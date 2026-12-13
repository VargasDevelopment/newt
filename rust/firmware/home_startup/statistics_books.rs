// SPDX-License-Identifier: MIT
//! Explicit book lookups use the mounted, read-only stats loader. Leave a
//! queued input with its original consumer, including Power and A4 contacts.
use super::*;
use newt_core::{
    book_days::BookDays,
    book_days_store::{load_book_days, load_day_block},
    reading_history::{BOOK_LOAN, BookScan},
    reading_stats::StatsLedger,
};
use newt_input_policy::native::UiQueue;
use newt_native_storage::{Directory, reading_state::FIRMWARE_STATS};


impl<L: Write, N: nvs::Native> HomeRuntime<'_, L, N, FirmwareCard> {
    #[inline(never)]
    pub(crate) fn lookup_books(&mut self, visit: &mut HistoryVisit, cache: &mut HomeRefresh,
        logical: &mut [u8], queue: &UiQueue<'_>,
    ) -> bool {
        if visit.lookup == Lookup::Interrupted {
            visit.lookup = Lookup::Offered;
            return true;
        }
        let mut pending = || {
            crate::app_power::delay_ms(1);
            queue.pending()
        };
        // The logical counting screen has already been published. Its next
        // use is a full composition. No display or reader-owned bank is lent.
        let Some(bytes) = logical.first_chunk_mut::<BOOK_LOAN>() else {
            visit.lookup = Lookup::Refused;
            return true;
        };
        let mut scan = BookScan::new(bytes);
        let result = self.history_store(|store, io, mount| {
            let HomeRefresh::Stats(saved) = cache else { return None; };
            if saved.mount != mount { return None; }
            let mut stats = StatsStore::new(store);
            let mut state = StatsState::default();
            let loaded = stats.load_ledger(&mut state);
            if loaded != StatsLoad::Loaded && !saved.use_count(loaded, &mut state) { return None; }
            let ledger = state.seeded()?;
            if pending() { return None; }
            let mut copy = CrossInkGlobalCopy::default();
            let loaded = stats.load_cross_ink_copy(&mut copy);
            let status = classify_cross_ink_load(loaded, copy.status);
            let cross = (status == ArchiveStatus::Loaded).then(|| cross_ink_history(&copy));
            if snapshot_revision(ledger, cross.as_ref(), status) != visit.snapshot_rev() { return None; }
            scan.prepare(visit, ledger, status == ArchiveStatus::Absent, &mut |m, out| {
                if pending() { ArchiveStatus::Unavailable } else { saved.months.load(&mut stats, m, out) }
            });
            if queue.pending() || !walk(&mut scan, ledger, &mut stats, io, &mut pending) { return None; }
            Some(scan.finish(ledger))
        }).flatten();
        if queue.pending() {
            visit.lookup = Lookup::Interrupted;
            return false;
        }
        if result.is_none() && let HomeRefresh::Stats(saved) = cache { saved.months.clear_months(); }
        if let Some(result) = result.filter(|r| !matches!(r, BookResult::Summary(b) if b.partial && visit.view == HistoryView::AllTime)) {
            if let HomeRefresh::Stats(saved) = cache { saved.books = Some(result); }
            visit.lookup = Lookup::Ready;
        } else {
            visit.lookup = Lookup::Failed;
        }
        true
    }
}

#[inline(never)]
fn walk<B: StatsBackend>(scan: &mut BookScan, ledger: &StatsLedger, stats: &mut StatsStore<'_, B>,
    io: &UiIo, pending: &mut dyn FnMut() -> bool,
) -> bool {
    let mut port = io.port();
    let Ok(mut dir) = port.open_dir(FIRMWARE_STATS) else { return false };
    let mut lease = ledger.leased();
    // Check every entry, including unrelated archives and temporary files.
    let complete = loop {
        if pending() { break false; }
        let mut digest = *ledger.lease_digest();
        let mut facts = *ledger.lease_facts();
        let current = core::mem::take(&mut lease);
        if !current {
            let mut name = [0; 19];
            match port.read_dir(&mut dir, &mut name) {
                Ok(None) => break true,
                Err(_) => break false,
                Ok(Some(19)) if name.starts_with(b"sb") && name.ends_with(b".nrs") => {}
                _ => continue,
            }
            if pending() { break false; }
            let Ok(stem) = core::str::from_utf8(&name[..15]) else { scan.unreadable(); continue };
            match stats.load_named_book(stem, &mut digest, &mut facts) {
                StatsLoad::Loaded => {}
                StatsLoad::Unavailable => break false,
                _ => { scan.unreadable(); continue; }
            }
            if ledger.leases(&digest) { continue; }
        }
        if let Some(span) = scan.facts(&facts) {
            if pending() { break false; }
            let mut head = BookDays::default();
            if load_book_days(stats, &digest, &mut head) != StatsLoad::Loaded {
                scan.missing_days();
                continue;
            }
            scan.book(&digest, current, span, &head, &mut |block, out| {
                if pending() { StatsLoad::Unavailable } else { load_day_block(stats, &digest, block, out) }
            });
        }
    };
    port.close_dir(dir).is_ok() && complete
}
