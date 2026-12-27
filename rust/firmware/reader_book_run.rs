// SPDX-License-Identifier: MIT
//! Reader operations within a short image loan.
use super::*;
use stats_title::TitleWork;
use newt_core::tracker::TitleCapture;

#[inline(never)]
pub(crate) fn drive<'io, 'm, 'p, 'scope, 'sdk, 'route, P: CardPort, F, N: nvs::Native>(
    io: &'io UiIo, card: &mut P, request: &BookRequest<'_>,
    reader: &mut PhasedReader<'m, 'p>, owner: &mut ExternalOwner, ui: &mut ReaderUiState,
    revision: &mut impl newt_reader_ui::SourceOperations,
    mut resources: &mut Resources<'_, 'scope, 'sdk, 'route, '_, P::Port<'io>>,
    preferences: &mut ReaderPreferences, checkpoint: &mut MountedCheckpoint<'_, N>,
    stats_sha256: Sha256<'_>, statistics: &mut ReadingStatsRuntime,
    accepted_open: &mut bool, recovery: &mut Option<PendingRecovery>,
    producer: &ProducerCallbacks<'_>, producer_ledger: Option<&mut [u8; 256]>,
    indexed: Option<&newt_phased_reader::index_build::Indexed>, paint_first: bool, accepted_save: bool,
    visit_parts: Option<VisitParts<'_>>,
    title_deferred: bool, mut saves: Option<&mut newt_core::save_notice::ReadingSaveNotice>,
    index_trim_owed: &mut bool, mut legacy_sweep: Option<&mut newt_native_storage::page_entry_census::LegacySweep>,
    mut next: F, pause: &mut ProducerPauseFn<'_, 'io, N, P>,
) -> Result<BookExit, BookFailure>
where
    P::Port<'io>: Directory + newt_native_storage::page_entries::PageEntries,
    F: FnMut(Between<'_, 'io, 'm, 'p, 'scope, 'sdk, '_, P>, &mut N, &mut StateFacts)
        -> Option<BookStep>,
{
    let initialize = indexed.is_some();
    checkpoint.checkpoint.begin_operation();
    let (mut reader, mut owner, mut ui) = (reader, owner, ui);
    if initialize {
        reader.set_closed_layout(resources.settings.page_layout());
    }
    ui.preferences_writable = preferences.writable();
    resources.recovery = *recovery;
    let mut producer_visit = producer_ledger.map(|ledger| visit::Visit::new(ledger, visit_parts));
    let mut idle_quiet_from = None;
    let now = request.now;
    let policy = request.policy;
    let opened_at = now();
    let mut action_at = opened_at;
    let opened = if let Some(indexed) = indexed {
        #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
        let _heap = crate::reader_heap::Stage::start("chapter");
        let _action = StatsActionScope::new(request, crate::reader_action::ActionStage::OrdinaryFallback);
        let mut ports = resources.owner();
        ports.opening_presence = request.opening_presence;
        owner.open_physical(indexed, &mut reader, &mut *revision, request.identity, request.saved, policy,
            opened_at, &mut ports)
    } else { owner.state.opened() || owner.state.has_progress() };
    let mut result = if opened {
        if initialize {
            if let Some(fallback) = resources.recovery.and_then(|pending| pending.reflow_fallback) {
                owner.saved_place_fallback = Some(fallback);
            } else if !request.session_checkpoint && owner.saved_place_fallback.is_none()
                && checkpoint.checkpoint.loaded() == newt_core::durable::Load::Loaded(())
                && checkpoint.checkpoint.acknowledged_for(&request.digest) == Some(request.saved)
            {
                owner.saved_place_fallback = Some(newt_reader_ui::SavedPlaceFallback::Exact);
            }
            ui.note_saved_place_open(owner.saved_place_fallback);
        }
        // The selected identity outlives revocable receipt authority.
        let opened_digest = &request.digest;
        let info = request.info;
        let mut statistics = &mut *statistics;
        let mut accepted_open_owed = *accepted_open;
        let mut accept_open = false;
        if initialize {
            #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
            let _heap = crate::reader_heap::Stage::start("restore");
            let source_verified = revision.source_verified() && revision.digest() == *opened_digest;
            checkpoint.stats(
                io, card, resources, reader, owner, ui, opened_digest, source_verified,
                request.zone, request.cancel, stats_sha256, statistics, opened_at,
                StatsOperation::RestoreOpen(&request.saved),
            );
            accepted_open_owed = checkpoint.finish_restore_open(resources, owner, request, accepted_save);
            accept_open = accepted_open_owed && source_verified;
        }
        #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
        let render = (initialize && paint_first).then(|| crate::reader_heap::Stage::start("render"));
        let first = if paint_first { Some(checkpoint.paint(
            io, card, &mut resources, &statistics, opened_digest, request,
            &mut reader, &mut *revision, &mut owner, &mut ui, info, now(),
        )) } else { None };
        #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
        drop(render);
        let mut composed = first;
        let intent = loop {
            let turn = Between {
                panel: &mut *resources.panel,
                reader: &reader,
                owner: &owner,
                ui: &ui,
                pages: &mut *resources.pages,
                io,
                card: &mut *card,
                composed: composed.take(),
                statistics: observe(
                    &statistics,
                    &owner,
                    &ui,
                    checkpoint.checkpoint,
                    accepted_open_owed,
                ),
            };
            let Some(step) = next(turn, &mut *checkpoint.nvs, &mut *checkpoint.facts) else {
                break None;
            };
            let at = now();
            action_at = at;
            let settings = resources.settings;
            let action = match step {
                BookStep::Action(action) => action,
                BookStep::MarkFinished(mark) => {
                    checkpoint.stats(
                        io,
                        card,
                        &mut resources,
                        &reader,
                        &mut owner,
                        &mut ui,
                        opened_digest,
                        revision.source_verified() && revision.digest() == *opened_digest,
                        request.zone,
                        request.cancel,
                        stats_sha256,
                        &mut statistics,
                        at,
                        StatsOperation::Mark {
                            opening: accepted_open_owed || revision.source_verification_pending(),
                            mark,
                        },
                    );
                    if ui.notice == ReaderUiNotice::None && owner.tracker.title != TitleCapture::Checked
                    {
                        owner.tracker.title = checkpoint.retain_title(
                            io, card, resources, revision, opened_digest, request, TitleWork::Label);
                    }
                    break Some(ReaderUiIntent::Repaint);
                }
                BookStep::Sleep(plane) => {
                    composed = Some(match request.sleep {
                        Some(scene) => resources.paint_sleep(
                            &mut reader, &mut *revision, &mut owner, scene, info, plane, at,
                        ),
                        None => Err(Status::Unsupported),
                    });
                    continue;
                }
                #[cfg(feature = "hub")]
                BookStep::HubHolding(place) => {
                    ui.landed = owner.holding_physical(
                        &mut reader, &mut *revision, place, at, &mut resources.owner(),
                    );
                    continue;
                }
                BookStep::Idle { .. } | BookStep::Save | BookStep::ReflowCheckpoint { .. } => {
                    let idle = matches!(step, BookStep::Idle { .. });
                    let requested = matches!(step, BookStep::Idle { checkpoint: true, .. });
                    let entered = matches!(step, BookStep::Idle { admitted: true, .. });
                    let ready = owner.state.opened() && (entered || !request.cancel.cancelled());
                    let save = owner.saved_place_fallback.is_none() && (!idle || (requested && ready));
                    if save {
                        let mut peers = newt_core::progress_store::PeerLocators::default();
                        // An admitted save finishes despite a press, so an idle one, even
                        // the first after an accepted open, leaves Home's metadata owed
                        // to the deferred pass, which a press stops.
                        let publish_metadata = !idle;
                        let mut quiet = || !request.cancel.cancelled();
                        let mut admission = newt_core::durable::Admission {
                            quiet: Some(&mut quiet), entered, deferred: false,
                        };
                        if idle && !admission.ready() { continue; }
                        // Lease reads the loaded acknowledgement before the save changes it.
                        let admitted = checkpoint.stats(
                            io,
                            card,
                            &mut resources,
                            &reader,
                            &mut owner,
                            &mut ui,
                            opened_digest,
                            revision.source_verified() && revision.digest() == *opened_digest,
                            request.zone,
                            request.cancel,
                            stats_sha256,
                            &mut statistics,
                            at,
                            StatsOperation::Lease { idle },
                        );
                        if !admitted {
                            continue;
                        }
                        if idle && !entered && request.cancel.cancelled() {
                            continue;
                        }
                        action_at = now();
                        let mut candidate = *owner.tracker.snapshot(action_at);
                        let reflow = match step {
                            BookStep::ReflowCheckpoint { anchor, settings } => Some((anchor, settings)),
                            _ => None,
                        };
                        if let Some((anchor, _)) = reflow {
                            candidate.locator = anchor;
                        }
                        let commit_reading = reflow.is_none();
                        checkpoint.save_admitted_core(
                            io,
                            card,
                            resources,
                            opened_digest,
                            candidate,
                            commit_reading && !publish_metadata,
                            accepted_open_owed,
                            owner.state.opened() && revision.source_verified() && revision.digest() == *opened_digest,
                            publish_metadata.then_some(&mut peers),
                            request,
                            idle.then_some(&mut admission),
                        );
                        if admission.deferred { continue; }
                        if publish_metadata && checkpoint.checkpoint.result().progress == checkpoint::Outcome::Verified {
                            if let Some(saved) = checkpoint.checkpoint.acknowledged_for(opened_digest)
                                && crate::reader_metadata::invalidate_home_cache(&mut card.port(io))
                            {
                                super::metadata::publish(resources.pages, reader, opened_digest,
                                    &saved, &peers, revision.source_verified(), title_deferred,
                                    revision.with_producer_source(|source| source.is_some()),
                                    false, false, &|| false);
                            }
                            let (destination_settings, anchor) = match reflow {
                                Some((_, settings)) => (settings, true),
                                None => (resources.settings, false),
                            };
                            checkpoint.destination(io, card, resources.pages, opened_digest,
                                destination_settings, true, anchor, revision.source_verified(), request);
                        }
                        PendingRecovery::complete_checkpoint(&mut resources.recovery, checkpoint.checkpoint,
                            candidate, resources.settings, opened_digest);
                        if checkpoint_verified(checkpoint.checkpoint) {
                            if idle { owner.tracker.note_title_checkpoint(); }
                            accepted_open_owed = false;
                            if checkpoint.checkpoint.notice().is_none() {
                                resources.recovery = None;
                            }
                        }
                        // Frozen idle checkpoints rearm quiet before any later duty.
                        if idle {
                            idle_quiet_from = Some(now());
                            continue;
                        }
                    }
                    if idle {
                        if checkpoint.stats(
                            io,
                            card,
                            &mut resources,
                            &reader,
                            &mut owner,
                            &mut ui,
                            opened_digest,
                            revision.source_verified() && revision.digest() == *opened_digest,
                            request.zone,
                            request.cancel,
                            stats_sha256,
                            &mut statistics,
                            now(),
                            StatsOperation::Idle,
                        ) {
                            // An attempted seed/fold consumes this quiet turn too.
                            idle_quiet_from = Some(now());
                            continue;
                        }
                        if let Some(saves) = saves.as_deref_mut() {
                            let (attempted, repaint) = checkpoint.import_book(io, card, resources,
                                &reader, &mut owner, &ui, opened_digest,
                                revision.source_verified() && revision.digest() == *opened_digest,
                                request, saves, stats_sha256);
                            if attempted {
                                idle_quiet_from = Some(now());
                                if repaint { break Some(ReaderUiIntent::Repaint); }
                                continue;
                            }
                        }
                        let production = if let Some(visit) = producer_visit.as_mut() {
                            let Some(result) = revision.with_producer_source(|source| source.map(|source|
                                visit.with(|visit| resources.producer_idle(io, card, checkpoint, pause, visit,
                                    &mut reader, source, &mut owner, &mut ui, &mut statistics,
                                    &mut accepted_open_owed, opened_digest, request, producer))))
                                .flatten() else { return Err(BookFailure::Revision); };
                            result
                        } else { None };
                        // A blocked or interrupted producer still owns this quiet turn.
                        // A failed capture waits for another verified checkpoint.
                        if production.is_none() && owner.tracker.title == TitleCapture::Pending {
                            owner.tracker.title = checkpoint.retain_title(
                                io, card, resources, revision, opened_digest, request, TitleWork::Backfill(reader.on_yield));
                            idle_quiet_from = Some(now());
                            continue;
                        }
                        let (parsed, repaint, quiet_from) = production.unwrap_or((false, false, None));
                        if quiet_from.is_some() { idle_quiet_from = quiet_from; }
                        if parsed {
                            let restored = resources.owner().restore_retained_native(
                                &reader, &owner, &ui, settings, info,
                                owner.tracker.snapshot(now()), None,
                            );
                            if repaint || restored.is_err() { composed = Some(restored); }
                        } else if quiet_from.is_none() && !request.cancel.cancelled() {
                            idle_cache_housekeeping(
                                resources.pages,
                                request,
                                producer.wait,
                                opened_digest,
                                index_trim_owed,
                                legacy_sweep.as_deref_mut(),
                            );
                        }
                    }
                    continue;
                }
            };
            let handled = owner.handle_ui_physical(
                &mut reader,
                &mut *revision,
                &mut ui,
                settings,
                action,
                at,
                &mut resources.owner(),
            );
            let done = owner.complete_ui_physical(
                &mut reader,
                &mut *revision,
                &mut ui,
                handled,
                at,
                &mut resources.owner(),
                &|| request.cancel.cancelled(),
            );
            match done.work {
                ReaderUiWork::Intent(ReaderUiIntent::None) => {}
                ReaderUiWork::Intent(ReaderUiIntent::Repaint) => {
                    // The image loop composes after this short action returns.
                    break Some(ReaderUiIntent::Repaint);
                }
                ReaderUiWork::Intent(ReaderUiIntent::MarkFinished) => {
                    // Carry the mark intent explicitly so the image layer
                    // settles verification and owed commits before marking.
                    break Some(ReaderUiIntent::MarkFinished);
                }
                // Settings and exits settle after this loan ends.
                ReaderUiWork::Intent(intent) => break Some(intent),
                // complete_ui settles every turn and jump into an intent.
                ReaderUiWork::Turn(_) | ReaderUiWork::Jump(_) => {}
                #[cfg(feature = "hub")]
                ReaderUiWork::Go(_) => {}
            }
        };
        *accepted_open = accepted_open_owed;
        let mut exit = checkpoint.observe_exit(intent, action_at, *opened_digest, &mut owner, &ui,
            resources.recovery, preferences.unavailable(), &statistics,
            accepted_open_owed, now);
        exit.idle_quiet_from = idle_quiet_from;
        exit.accept_open = accept_open;
        Ok(exit)
    } else {
        Err(BookFailure::Open(owner.state.status()))
    };
    let index_removed = resources.pages.0.take_index_removed();
    if let Ok(exit) = &mut result { exit.index_removed = index_removed; }
    *recovery = resources.recovery;
    result
}

/// Idle cache housekeeping yields to page production: runs only on a pass where
/// the producer did no work, trimming the index folder first and then sweeping
/// pre-P2b long-named files and orphan temporaries in `Meta/` and `Imported/`.
// Keep census scratch and the pinned name out of the shared drive frame.
#[inline(never)]
fn idle_cache_housekeeping<N: newt_native_storage::Native + newt_native_storage::page_entries::PageEntries>(
    pages: &mut crate::reader_pages::ReaderPages<'_, N>,
    request: &BookRequest<'_>,
    wait: Option<fn()>,
    digest: &Digest,
    index_trim_owed: &mut bool,
    legacy_sweep: Option<&mut newt_native_storage::page_entry_census::LegacySweep>,
) {
    if *index_trim_owed {
        let pinned = newt_core::book_index::FileName::new(digest, newt_core::book_index::FileKind::Index);
        *index_trim_owed = pages.0.index_trim(request.cancel, request.now, wait, pinned.as_bytes()).outcome
            == newt_native_storage::MissingProbe::Stopped;
        return;
    }
    if let Some(sweep) = legacy_sweep {
        pages.0.legacy_sweep_step(sweep, request.cancel, Some(request.now), wait);
    }
}
