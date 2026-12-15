// SPDX-License-Identifier: MIT
//! One actual exit checkpoint/fold/destination operation, shared with restart.
use super::*;

impl<N: nvs::Native> MountedCheckpoint<'_, N> {
    pub(crate) fn finish_exit_captured<'io, P: CardPort>(
        &mut self, io: &'io UiIo, card: &mut P,
        mut resources: &mut Resources<'_, '_, '_, '_, '_, P::Port<'io>>,
        reader: &PhasedReader<'_, '_>, source_verified: bool,
        mut owner: &mut ExternalOwner, mut ui: &mut ReaderUiState,
        opened_digest: Digest, request: &impl StatsRequest, stats_sha256: Sha256<'_>,
        mut statistics: &mut ReadingStatsRuntime, at: u32,
        accepted_open_owed: &mut bool, sleeping: bool, allow_cancelled: bool,
        capture: Option<metadata::ExitCapture<'_>>,
    ) -> Result<(), ExitRefusal> where P::Port<'io>: Directory {
        if request.cancelled() { return Err(ExitRefusal::Deadline); }
        if !source_verified { return Err(ExitRefusal::Unavailable); }
        let settings = resources.settings;
        self.stats(
            io,
            card,
            &mut resources,
            &reader,
            &mut owner,
            &mut ui,
            &opened_digest,
            source_verified,
            request,
            stats_sha256,
            &mut statistics,
            at,
            StatsOperation::ExitLease,
        );
        if request.cancelled() { return Err(ExitRefusal::Deadline); }
        let kept = owner.saved_place_fallback.is_some();
        let mut peers = newt_core::progress_store::PeerLocators::default();
        if kept {
            self.checkpoint.keep_loaded_place(&opened_digest);
        } else if !self.save_with_peers(
            io,
            card,
            resources,
            &opened_digest,
            *owner.tracker.snapshot(at),
            false,
            *accepted_open_owed,
            (owner.state.opened() || allow_cancelled) && source_verified,
            capture.is_some().then_some(&mut peers),
            request,
        ) { return Err(ExitRefusal::Deadline); }
        if checkpoint_verified(self.checkpoint) {
            *accepted_open_owed = false;
            if !kept { self.mark_read_day(resources.panel, request.zone()); }
            if self.checkpoint.notice().is_none() {
                resources.recovery = None;
            }
        }
        self.stats(
            io,
            card,
            &mut resources,
            &reader,
            &mut owner,
            &mut ui,
            &opened_digest,
            source_verified,
            request,
            stats_sha256,
            &mut statistics,
            at,
            StatsOperation::ExitFold,
        );
        // Publish the destination even if a completed checkpoint used the
        // remaining time. This makes the acknowledged page the one that opens.
        self.destination(
            io,
            card,
            &mut *resources.pages,
            &opened_digest,
            settings,
            sleeping,
            owner.saved_place_is_inexact() || (kept && self.checkpoint.acknowledged_for(&opened_digest)
                .is_some_and(|saved| saved.locator != owner.tracker.snapshot(at).locator)),
            source_verified,
            request,
        );
        // The save collected its peer places above, with no extra reads.
        // Capture whenever the reading checkpoint itself is verified, even if
        // Back's destination sync remained unconfirmed (Power or a later commit
        // can clear the barrier and still flush Home's .ntpe/.ntci).
        if self.checkpoint.result().progress == checkpoint::Outcome::Verified
            && let Some(saved) = self.checkpoint.acknowledged_for(&opened_digest)
        {
            match (owner.saved_place_fallback, capture) {
                (None, Some(metadata::ExitCapture::Now(slot, mount))) =>
                    metadata::capture_exit(slot, mount, reader, &opened_digest, saved.locator, saved.sequence, Some(&peers)),
                (None, Some(metadata::ExitCapture::Peers(kept))) => *kept = Some(peers),
                // Sleep keeps optional metadata off the path to its picture.
                (Some(newt_reader_ui::SavedPlaceFallback::Exact), Some(metadata::ExitCapture::Now(slot, mount))) => {
                    if !self.facts.barrier_owed() {
                        metadata::repair_estimate(resources.pages, reader, &opened_digest, saved.locator,
                            &|| request.cancelled(), || crate::reader_metadata::invalidate_home_cache(&mut card.port(io)));
                    }
                    metadata::capture_exit(slot, mount, reader, &opened_digest, saved.locator, saved.sequence, None);
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(crate) fn observe_exit(&self, intent: Option<ReaderUiIntent>, action_at: u32, digest: Digest,
        owner: &mut ExternalOwner, ui: &ReaderUiState, recovery: Option<PendingRecovery>,
        preferences_unavailable: bool, statistics: &ReadingStatsRuntime,
        accepted_open_owed: bool, now: fn() -> u32,
    ) -> BookExit {
        BookExit {
            intent, action_at, digest,
            idle_quiet_from: None,
            index_removed: false,
            accept_open: false,
            progress: if owner.state.opened() {
                *owner.tracker.snapshot(now())
            } else { recovery.map(|pending| pending.progress).unwrap_or_else(|| *owner.tracker.snapshot(now())) },
            preferences_unavailable,
            statistics: observe(statistics, owner, ui, self.checkpoint, accepted_open_owed),
        }
    }
}
