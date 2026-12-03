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
        capture: Option<&mut Option<newt_sdk_heap::Fixed<crate::reader_exit_metadata::ExitMetadata>>>,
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
        let candidate = *owner.tracker.snapshot(at);
        let mut peers = newt_core::progress_store::PeerLocators::default();
        if !self.save_with_peers(
            io,
            card,
            resources,
            &opened_digest,
            candidate,
            false,
            *accepted_open_owed,
            (owner.state.opened() || allow_cancelled) && source_verified,
            capture.is_some().then_some(&mut peers),
            request,
        ) { return Err(ExitRefusal::Deadline); }
        if checkpoint_verified(self.checkpoint) {
            *accepted_open_owed = false;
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
            false,
            source_verified,
            request,
        );
        // The optional capture takes its heap only once the place and the
        // destination are saved, so on a tight heap it cannot cost either.
        // The save collected its peer places above, with no extra reads.
        if checkpoint_verified(self.checkpoint)
            && let (Some(slot), Some(saved)) = (capture, self.checkpoint.acknowledged_for(&opened_digest))
        {
            if slot.is_none() {
                *slot = newt_sdk_heap::Fixed::try_new_with(crate::reader_exit_metadata::ExitMetadata::new);
            }
            if let Some(capture) = slot.as_deref_mut() {
                let section = reader.section_at(saved.locator);
                capture.keep_identity(&opened_digest, saved.locator, Some(section.label),
                    &peers, |at| reader.section_at(at));
                if reader.info().overall_estimated {
                    capture.keep_estimate(reader.progress_estimate());
                }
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
            progress: if owner.state.opened() {
                *owner.tracker.snapshot(now())
            } else { recovery.map(|pending| pending.progress).unwrap_or_else(|| *owner.tracker.snapshot(now())) },
            preferences_unavailable,
            statistics: observe(statistics, owner, ui, self.checkpoint, accepted_open_owed),
        }
    }
}
