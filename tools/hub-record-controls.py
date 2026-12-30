#!/usr/bin/env python3
"""Negative controls of the Hub's book and roster records and of the rules over
them. Run under the build lock.

Each control breaks one rule in a scratch copy and needs the named test to fail
with the named text.
"""
import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

import hub_workspace


# A read that starts a short file again, as a write does.
ZEROED = (
    """        let mode = if readonly { Open::ReadNonblock } else { Open::ReadWrite };
        let fd = match self.open_file(mode) {""",
    """        if readonly && let Ok(fd) = self.open_file(Open::ReadWrite) {
            let short = matches!(self.native.fstat(fd), Ok(info) if info.size < self.bytes() as i64);
            let _ = short && self.zero(fd, &[0; SECTOR]);
            let _ = self.native.close(fd);
        }
        let mode = if readonly { Open::ReadNonblock } else { Open::ReadWrite };
        let fd = match self.open_file(mode) {""",
)


def controls(rust):
    slots = rust / "core/src/hub_slots.rs"
    migrate = rust / "core/src/hub_slots/migrate.rs"
    book = rust / "core/src/hub_book_state.rs"
    roster = rust / "core/src/hub_roster_state.rs"
    roster_layout = rust / "core/src/hub_roster_state/layout.rs"
    cutover = rust / "core/src/hub_cutover.rs"
    removal = rust / "native-storage/src/hub_removal.rs"
    card = rust / "native-storage/src/hub_file.rs"
    records = rust / "native-storage/src/hub_records.rs"
    wire = rust / "native-storage/src/hub_wire.rs"

    def of_book(case):
        return "hub_book_state", case

    def of_roster(case):
        return "hub_roster_state", case

    book_layout = of_book("a_record_has_the_frozen_layout")
    book_rules = of_book("a_slot_against_the_rules_is_corrupt")
    book_exact = of_book("what_reads_is_exactly_what_would_be_written")
    book_build = of_book("a_state_against_the_rules_cannot_be_built")
    book_order = of_book("the_slots_decide_in_one_order")
    rules = of_roster("a_slot_against_the_rules_is_corrupt")
    build = of_roster("a_change_against_the_rules_cannot_be_built")
    order = of_roster("the_slots_decide_in_one_order")
    unread = of_roster("a_write_never_lands_on_a_record_it_did_not_read")
    later = of_book("the_next_owner_neither_reads_nor_overwrites_unsynced_bytes")
    barrier = of_book("unsynced_bytes_never_make_a_read_write")
    book_faults = of_book("a_failed_call_never_lets_unsynced_bytes_be_read")
    roster_faults = of_roster("a_failed_call_never_lets_unsynced_bytes_be_read")
    forgets = of_roster("forget_empties_both_slots")
    forget_cut = of_roster("a_cut_during_forget_leaves_what_stood_or_nothing")
    change_cut = of_roster("a_cut_during_a_change_leaves_the_old_record_or_the_new_one")
    rotation = of_roster("a_removal_cannot_skip_or_replay_an_epoch_or_cross_a_collection")
    rotation_signature = of_roster("a_removal_requires_the_current_authoritys_exact_signature")
    rotation_cut = of_roster("a_cut_during_removal_keeps_the_old_epoch_or_the_verified_successor")
    frontier = rust / "core/src/hub_cutover/frontier.rs"
    complete = rust / "core/src/hub_completeness.rs"
    runs = rust / "native-storage/src/hub_cutover/observations_file.rs"
    merkle_stage = rust / "native-storage/src/hub_removal/merkle.rs"
    prior_stage = rust / "native-storage/src/hub_removal/prior.rs"
    reconcile_stage = rust / "native-storage/src/hub_removal/reconcile.rs"
    return [
        (frontier, "            || !state.authentic()\n", "",
         ("hub_cutover", "frontier::frontier_rejects_body_and_tag_tampering_with_valid_slot_checksums"),
         "tampered frontier checkpoint"),
        (frontier, "            && self.peaks().iter().enumerate().all(|(level, hash)| count & (1 << level) != 0 || zero(hash))",
         "", ("hub_cutover", "frontier::frontier_rejects_a_mac_valid_noncanonical_peak"),
         "unused peak must be zero"),
        (complete, "source.revision == 0 || self.last.is_some_and(|last| last >= source.book)",
         "source.revision == 0",
         ("hub_cutover", "streams::rejects_unordered_or_duplicate_inventory"),
         "an incomplete inventory reached EOF"),
        (complete, "        if matches!(self.carried, Head::Row(_)) || matches!(self.local_head, Head::Row(_)) {\n"
         "            return Err(Error::Omitted);\n        }\n", "",
         ("hub_cutover", "streams::rejects_omitted_observations_and_short_pages"),
         "an incomplete inventory reached EOF"),
        (runs, "    if matches!(mode, Open::CreateExclusive) {\n        unlink(native, &name)?;\n    }\n", "",
         ("hub_book_state", "local_runs_rebuild_after_power_loss_and_unlink_the_scratch"),
         "called `Result::unwrap()` on an `Err` value: Io"),
        (runs, "    if !verify_row(mac_key, at, row_bytes, tag) {\n        return Err(SortError::Invalid);\n    }", "",
         ("hub_book_state", "local_runs_rebuild_after_power_loss_and_unlink_the_scratch"),
         "same-size substitution must not reach the merge"),
        (runs, "    msg[..4].copy_from_slice(&logical_offset.to_le_bytes());", "    let _ = logical_offset;",
         ("hub_book_state", "merge_position_resumes_multi_run_stream_without_rereading_consumed_rows"),
         "swapped rows must be rejected by offset-bound per-row HMAC"),
        (runs, "    msg[53..85].copy_from_slice(&content);", "    let _ = content;",
         ("hub_book_state", "stale_same_offset_row_from_cold_boot_is_rejected_after_local_revision_changes"),
         "stale same-offset row from cold boot must be rejected after local revision changes"),
        (runs, "            if settled.digest != offer.digest {\n"
         "                return Err(Failure::Refused);\n            }\n            rows[1] = None;",
         "            if settled.digest == offer.digest { rows[1] = None; }",
         ("hub_book_state", "a_local_conflict_at_a_run_boundary_refuses_before_staging"),
         "cross-run conflict must refuse offline"),
        (frontier, "                self.stored.seen = seen;", "                let _ = seen;",
         ("hub_cutover", "frontier::v3_freezing_and_signing_preserve_the_package_through_torn_mirrors"),
         "called `Result::unwrap()` on an `Err` value: Changed"),
        (cutover, "version: LEGACY, ..seen.target(mirror)", "..seen.target(mirror)",
         ("hub_cutover", "cutover_progress_has_a_v2_header_that_v1_refuses"),
         "cutover slot must declare format 2"),
        (removal, "    if fresh && matches!(local, LocalScan::Refused) {\n        return Stage::Refused;\n    }",
         "    if false && matches!(local, LocalScan::Refused) {\n        return Stage::Refused;\n    }",
         ("hub_rules", "one_book::removal::durable_bad_book_record_refuses_fresh_removal_and_aborts_a_resumed_fence"),
         "durable refusal before begin"),
        (merkle_stage, "            let abort_if_fenced = saved_inv.count == 0 || matches!(local, LocalScan::Refused);",
         "            let abort_if_fenced = saved_inv.count == 0;",
         ("hub_rules", "one_book::removal::durable_bad_book_record_refuses_fresh_removal_and_aborts_a_resumed_fence"),
         "durable refusal after begin"),
        (removal, "        Err(ObservationFailure::Refused) => Ok(LocalScan::Refused),\n        Err(ObservationFailure::Io) => Err(()),",
         "        Err(ObservationFailure::Refused | ObservationFailure::Io) => Ok(LocalScan::Refused),",
         ("hub_rules", "one_book::removal::staging_retries_if_the_sd_cannot_read_a_book_observation"),
         "Stage::Retry"),
        (merkle_stage, "    for row in merkle::read(inventory, start, count, bytes).map_err(|_| Failure::Authentication)? {\n        row.map_err(|_| Failure::Authentication)?;\n    }",
         "    let _ = (inventory, start, count, bytes);",
         ("hub_rules", "one_book::removal::bad_batch_merkle_proof_aborts_fence_before_staging"),
         "tampered batch subtree proof must abort"),
        # Removal must carry a record form it cannot parse, and must still
        # refuse one that fails authentication.
        (merkle_stage, "        let payload = admitted.open_payload(old, bucket.0).map_err(|_| Authentication)?;\n",
         "        let payload = admitted.open_payload(old, bucket.0).map_err(|_| Authentication)?;\n"
         "        newt_hub_protocol::wire::Codec::new(&newt_hub_protocol::wire::V1Bounds, |_| Ok(true))\n"
         "            .unpad_locator(payload).map_err(|_| Authentication)?;\n",
         ("hub_rules", "one_book::removal::removal_reseals_an_authentic_record_it_cannot_read_unchanged"),
         "an unreadable authentic record must reseal"),
        (merkle_stage, "        let payload = admitted.open_payload(old, bucket.0).map_err(|_| Authentication)?;\n",
         "        let payload = admitted.open_payload(old, bucket.0).map_err(|_| Retry)?;\n",
         ("hub_rules", "one_book::removal::removal_aborts_on_a_changed_source_ciphertext_or_tag"),
         "bytes from its end must abort"),
        (removal, "    proto_merkle::Root::decode(manifest).ok() == Some(proto_merkle::Root { count, hash: *root })",
         "    let _ = (manifest, count, root); true",
         ("hub_rules", "one_book::removal::draft_matches_root_rejects_wrong_merkle_root_or_count"),
         "wrong merkle root must fail"),
        (merkle_stage, "            match end {\n                Ok(None) => {}\n                Ok(Some(_)) => return Err(Authentication),\n                Err(CompletenessError::Stream(ObservationFailure::Io)) => return Err(Failure::LocalIo),\n                Err(_) => return Err(Authentication),\n            }",
         "            let _ = end;",
         ("hub_rules", "one_book::removal::empty_inventory_still_drives_completeness_and_rejects_omitted_local_observation"),
         "empty inventory cannot omit a local observation"),
        (merkle_stage, "    let (fence, inventory, prior, reconciled_this_pass) = if was_frontier {",
         "    let (fence, inventory, prior, reconciled_this_pass) = if false && was_frontier {",
         ("hub_rules", "one_book::removal::resumed_frontier_reconciles_committed_abort_without_re_fencing"),
         "committed abort receipt must reconcile to AlreadyAborted"),
        (merkle_stage, "        if saved_inv.count == 0 || !matches!(local, LocalScan::Sorted(_)) {",
         "        if !matches!(local, LocalScan::Sorted(_)) {",
         ("hub_rules", "one_book::removal::resumed_frontier_reconciles_committed_abort_without_re_fencing"),
         "expired abort receipt on empty v3 frontier must reconcile via pairing/pending"),
        (merkle_stage, "        let saved_inv = saved_frontier_inventory(key, package, journal.tag()).ok_or(Retry)?;\n        let saved_staged = {\n            let frontier_bytes = package.first_chunk_mut::<STATE_BYTES>().ok_or(Retry)?;\n            Frontier::resume(journal, frontier_bytes, &saved_inv, &mac).ok_or(Retry)?.staged_count()\n        };",
         "        let saved_inv = Inventory { fence: [0x23; 32], root: [0x44; 32], count: 2 };\n        let saved_staged = 0u32;",
         ("hub_rules", "one_book::removal::resumed_frontier_mismatched_inventory_root_refuses_to_restart"),
         "tampered v3 frontier + LocalScan::Refused must fail closed"),
        (merkle_stage, "        let prior = load_prior(\n            link, card, stored, &mut sign, p256, parent, epoch_start,\n            &mut room.roster, room.turn.bucket, room.body, room.reply, prior_buf,\n        )?;\n        let (fence, inventory) = begin_merkle(\n            link, card, journal, key, room.turn.book.sector, &mut sign, &service, removal,\n            room.turn.envelope, room.body, room.turn.bucket, room.reply,\n        )?;",
         "        let (fence, inventory) = begin_merkle(\n            link, card, journal, key, room.turn.book.sector, &mut sign, &service, removal,\n            room.turn.envelope, room.body, room.turn.bucket, room.reply,\n        )?;\n        let prior = load_prior(\n            link, card, stored, &mut sign, p256, parent, epoch_start,\n            &mut room.roster, room.turn.bucket, room.body, room.reply, prior_buf,\n        )?;",
         ("hub_rules", "one_book::removal::a_migration_proof_sd_read_failure_retries_with_the_fence"),
         "refused prior roster read must happen BEFORE begin_merkle"),
        (merkle_stage, "    persist_abort_fence(card, journal, key, &nonce, sector)?;",
         "    let _ = (card, journal, key, &nonce, sector);",
         ("hub_rules", "one_book::removal::lost_begin_merkle_reply_persists_challenge_and_aborts_without_rebegins"),
         "pre-begin challenge nonce must be persisted before posting begin_merkle"),
        (reconcile_stage, "        Ok(false) => {\n            *cursor = None;\n            Ok(Stage::RestartRequired)\n        }",
         "        Ok(false) => {\n            *cursor = None;\n            Ok(Stage::BeginRefused)\n        }",
         ("hub_rules", "one_book::removal::legacy_upgrade_recovers_and_aborts_inline_fence"),
         "ambiguous expired zero-progress journal on unfenced Hub must require fresh user decision"),
        (reconcile_stage, "        if roster_moved(\n            link, sign, p256, room.verified, &removal.parent,\n            room.turn.bucket, room.body, room.reply,\n        )? {\n            *cursor = None;\n            return Ok(Stage::RosterChanged);\n        }",
         "        if roster_moved(\n            link, sign, p256, room.verified, &removal.parent,\n            room.turn.bucket, room.body, room.reply,\n        )? {\n            *cursor = None;\n            return Ok(Stage::BeginRefused);\n        }",
         ("hub_rules", "one_book::removal::legacy_upgrade_recovers_and_aborts_inline_fence"),
         "verified next successor must return neutral RosterChanged"),
        (reconcile_stage, "            Ok(FenceProbe::Unfenced) => {\n                step = PROBE_UNFENCED;\n            }\n            Ok(FenceProbe::ClosingRefused) => {\n                *cursor = None;\n                return Ok(Stage::LegacyBeginReady);\n            }",
         "            Ok(FenceProbe::Unfenced) => {\n                *cursor = None;\n                return post_legacy_begin(link, card, &mut sign, &service, removal, key, room, journal);\n            }\n            Ok(FenceProbe::ClosingRefused) => {\n                *cursor = None;\n                return Ok(Stage::LegacyBeginReady);\n            }",
         ("hub_rules", "one_book::removal::legacy_upgrade_recovers_and_aborts_inline_fence"),
         "confirmed legacy recovery must re-probe unfenced Hub before begin"),
        (rust / "core/src/hub_observations.rs", "            Some(pos) => (pos.cursors, pos.last),",
         "            Some(_) => ([0; MAX_RUNS], None),",
         ("hub_book_state", "merge_position_resumes_multi_run_stream_without_rereading_consumed_rows"),
         "resumed multi-run merge must yield exact same ordered stream"),
        (merkle_stage, "                save_frontier(&mut frontier, card, room.turn.book.sector)?;",
         "                let _ = &mut frontier;",
         ("hub_rules", "one_book::removal::zero_progress_abort_persists_fence_before_sending_abort"),
         "fresh Merkle removal must persist v3 frontier immediately after begin_merkle"),
        (merkle_stage, "        let (source, envelope_bytes, _) = batch_cursor.next()?.ok_or(Authentication)?;\n        let obs = Observation { book: source.book, revision: source.revision, digest: source.digest };",
         "        let (source, envelope_bytes, _) = batch_cursor.next()?.ok_or(Authentication)?;\n        let obs = Observation { book: source.book, revision: u32::MAX, digest: source.digest };",
         ("hub_rules", "one_book::removal::cold_boot_rejects_newer_local_revision_in_already_staged_prefix"),
         "newer local rev in staged prefix must abort"),
        (merkle_stage, "        decode_source(p256, envelope_bytes, collection, &source, covered.predecessor.as_ref())?;",
         "        let _ = (p256, envelope_bytes, collection);",
         ("hub_rules", "one_book::removal::cold_boot_rejects_conflicting_predecessor_in_already_staged_prefix"),
         "conflicting predecessor in staged prefix must abort"),
        (merkle_stage, "            if abort_committed(\n                link, &mut sign, &service, removal, &saved_inv.fence,\n                room.turn.bucket, room.body, room.reply,\n            )? {",
         "            if false && abort_committed(\n                link, &mut sign, &service, removal, &saved_inv.fence,\n                room.turn.bucket, room.body, room.reply,\n            )? {",
         ("hub_rules", "one_book::removal::resumed_frontier_reconciles_committed_abort_without_re_fencing"),
         "committed abort receipt must reconcile before pairing/pending probe"),
        (removal, "    } else if journal.is_frontier() {\n        Ok(sort_local(card, collection, id_key, frame).unwrap_or(LocalScan::NotNeeded))",
         "    } else if journal.is_frontier() {\n        sort_local(card, collection, id_key, frame)",
         ("hub_rules", "one_book::removal::staging_retries_if_the_sd_cannot_read_a_book_observation"),
         "empty v3 frontier must abort even under persistent Readdir EIO"),
        (removal, "    } else {\n        Ok(LocalScan::NotNeeded)\n    }",
         "    } else {\n        sort_local(card, collection, id_key, frame)\n    }",
         ("hub_rules", "one_book::removal::legacy_upgrade_recovers_and_aborts_inline_fence"),
         "v2 progress upgrade must abort authenticated saved fence even when .nhb directory returns EIO"),
        (merkle_stage, "        Err(Failure::ReadRefused) if was_frontier => {\n            *cursor = None;\n            return match hub_fence_state(link, &mut sign, room.turn.bucket, room.body, room.reply) {\n                Ok(HubFence::Unfenced) => Ok(Stage::AlreadyAborted),\n                Ok(HubFence::Refused) => Err(Retry),\n                Ok(HubFence::ClosingRefused) | Err(_) => Ok(Stage::ProbeFence),\n            };\n        }",
         "        Err(Failure::ReadRefused) if false && was_frontier => {\n            let _ = (&mut sign, room, link);\n            return Err(Retry);\n        }",
         ("hub_rules", "one_book::removal::resumed_frontier_reconciles_committed_abort_without_re_fencing"),
         "expired abort receipt on v3 frontier must reconcile via pairing/pending"),
        (merkle_stage, "                Ok(HubFence::ClosingRefused) | Err(_) => Ok(Stage::ProbeFence),",
         "                Ok(HubFence::ClosingRefused) | Err(_) => Err(Retry),",
         ("hub_rules", "one_book::removal::closing_403_transport_recovers_nonempty_frontier_and_legacy_fence"),
         "closing 403 on read_batch must request a fresh-pass fence probe"),
        (merkle_stage, "            if advanced {\n                return Ok(BatchOutcome::Continue { staged: saved_count, total: ctx.inventory.count });\n            }",
         "            if false && advanced {\n                return Ok(BatchOutcome::Continue { staged: saved_count, total: ctx.inventory.count });\n            }",
         ("hub_rules", "one_book::removal::slow_link_deadline_preserves_verified_prefix_cursor_and_reaches_draft"),
         "verified prefix cursor must advance to (1, 1, 0)"),
        (merkle_stage, "                if ctx.reconciled_this_pass {\n                    *cursor = Some(PassCursor::reconciled(ctx.fence.fence, ctx.inventory, saved_count));\n                    return Ok(BatchOutcome::Continue { staged: saved_count, total: ctx.inventory.count });\n                }",
         "                if false && ctx.reconciled_this_pass {\n                    *cursor = Some(PassCursor::reconciled(ctx.fence.fence, ctx.inventory, saved_count));\n                    return Ok(BatchOutcome::Continue { staged: saved_count, total: ctx.inventory.count });\n                }",
         ("hub_rules", "one_book::removal::slow_link_zero_staged_reconciles_and_reaches_draft"),
         "zero-staged slow-link timeout after abort_committed must carry reconciled cursor into Pass 2"),
        (prior_stage, "        if let Some(len) = read_cached_prior(card.native, card.state, reply) {",
         "        if let Some(len) = Option::<usize>::None {",
         ("hub_rules", "one_book::removal::slow_link_second_removal_caches_prior_and_reaches_draft"),
         "Pass 2 must not re-fetch cached prior rotation over network"),
        (prior_stage, "                if let Some(len) = read_cached_manifest_page(\n                    card.native, card.state, state.next_fetch, count as u32, reply,\n                ) {",
         "                if let Some(len) = Option::<usize>::None {",
         ("hub_rules", "one_book::removal::slow_link_second_removal_caches_prior_and_reaches_draft"),
         "second removal on slow link must reuse cached prior rotation and manifest page to reach Draft"),
        (merkle_stage, "                if fetched_carried_page {",
         "                if false && fetched_carried_page {",
         ("hub_rules", "one_book::removal::slow_link_second_removal_caches_prior_and_reaches_draft"),
         "Pass 2 after caching carried manifest page must carry progress (0, 0, 1) into Pass 3"),
        (reconcile_stage, "pub(super) const CHALLENGE_WINDOW_MS: u32 = 45_000;",
         "pub(super) const CHALLENGE_WINDOW_MS: u32 = 30_000;",
         ("hub_rules", "one_book::removal::slow_link_zero_progress_legacy_recovery_reaches_consent_and_unfenced_restart"),
         "Pass 1 must advance to FenceRefusedOnce (0, 0, 2)"),
        (reconcile_stage, "            Err(Retry) if *step > entry_step => {\n                *cursor = Some(PassCursor::probe(removal.intent, *step));\n                return Ok(Stage::Continue { staged: 0, total: 0 });\n            }\n            Err(err) => {\n                *cursor = None;\n                return Err(err);\n            }\n        }\n    }\n    if *step < PROBE_LEGACY3_PENDING {",
         "            Err(Retry) if false && *step > entry_step => {\n                *cursor = Some(PassCursor::probe(removal.intent, *step));\n                return Ok(Stage::Continue { staged: 0, total: 0 });\n            }\n            Err(err) => {\n                *cursor = None;\n                return Err(err);\n            }\n        }\n    }\n    if *step < PROBE_LEGACY3_PENDING {",
         ("hub_rules", "one_book::removal::slow_link_zero_progress_legacy_recovery_reaches_consent_and_unfenced_restart"),
         "unfenced crash-after-prepare on slow link must carry read-only checks to RestartRequired"),
        (reconcile_stage, "            } else if L::status(&failure) == Some(REFUSED) {\n                Ok(FenceProbe::ClosingRefused)",
         "            } else if false && L::status(&failure) == Some(REFUSED) {\n                Ok(FenceProbe::ClosingRefused)",
         ("hub_rules", "one_book::removal::closing_403_transport_recovers_nonempty_frontier_and_legacy_fence"),
         "Branch C closing 403 pass 1 must yield ProbeFence"),
        (merkle_stage, "        while step < PROBE_UNFENCED {\n            match probe_fence_once(link, &mut sign, room.turn.bucket, room.body, room.reply) {\n                Ok(FenceProbe::Unfenced) => {",
         "        while step < PROBE_UNFENCED {\n            match Err::<FenceProbe, _>(Retry) {\n                Ok(FenceProbe::Unfenced) => {",
         ("hub_rules", "one_book::removal::resumed_frontier_reconciles_committed_abort_without_re_fencing"),
         "expired abort receipt on v2 progress must reconcile via pairing/pending"),
        (merkle_stage, "                Err(Retry) if step > entry_step => {\n                    *cursor = Some(PassCursor::probe(removal.intent, step));\n                    return Ok(Stage::Continue { staged: 0, total: 0 });\n                }",
         "                Err(Retry) if false && step > entry_step => {\n                    *cursor = Some(PassCursor::probe(removal.intent, step));\n                    return Ok(Stage::Continue { staged: 0, total: 0 });\n                }",
         ("hub_rules", "one_book::removal::slow_link_pre_begin_fence_and_empty_frontier_reconcile_unfenced"),
         "slow-link 32-byte pre-begin fence on unfenced Hub must reconcile to RestartRequired"),
        (merkle_stage, "                    Err(Retry) if step > entry_step => {\n                        let mut c = PassCursor::reconciled(saved_inv.fence, inv_root, saved_staged);\n                        c.probe_step = step;\n                        *cursor = Some(c);\n                        return Ok(Stage::Continue { staged: saved_staged, total: saved_inv.count });\n                    }",
         "                    Err(Retry) if false && step > entry_step => {\n                        let mut c = PassCursor::reconciled(saved_inv.fence, inv_root, saved_staged);\n                        c.probe_step = step;\n                        *cursor = Some(c);\n                        return Ok(Stage::Continue { staged: saved_staged, total: saved_inv.count });\n                    }",
         ("hub_rules", "one_book::removal::slow_link_pre_begin_fence_and_empty_frontier_reconcile_unfenced"),
         "slow-link empty v3 frontier Pass 1 must preserve abort_committed check"),
        (reconcile_stage, "            FenceProbe::KeptRefused => {\n                if confirmed {\n                    return Ok(HubFence::Refused);\n                }",
         "            FenceProbe::KeptRefused => {\n                if confirmed {\n                    return Ok(HubFence::Unfenced);\n                }",
         ("hub_rules", "one_book::removal::resumed_frontier_reconciles_committed_abort_without_re_fencing"),
         "nonempty v3 frontier after two refused probes on unfenced Hub must Retry via fence-bound read_batch"),
        (reconcile_stage, "    roster.advance_signed(&successor).map_err(|_| Retry)?;\n    Ok(true)",
         "    let _ = (roster, successor);\n    Ok(true)",
         ("hub_rules", "one_book::removal::legacy_upgrade_recovers_and_aborts_inline_fence"),
         "unverified successor signature must NOT clear journal via BeginRefused"),
        (merkle_stage, "    if !was_frontier && !fresh {",
         "    if false && !was_frontier && !fresh {",
         ("hub_rules", "one_book::removal::legacy_upgrade_recovers_and_aborts_inline_fence"),
         "retained receipt + two refused probes on unfenced Hub must require confirmation with 0 begins"),
        (reconcile_stage, "    if journal_state.is_frontier()\n        || (journal_state.progress_len() != 0 && journal_state.progress_len() != 32)\n    {\n        return Ok(());\n    }",
         "    let _ = (card, journal_state, key, fence, sector);\n    return Ok(());",
         ("hub_rules", "one_book::removal::zero_progress_abort_persists_fence_before_sending_abort"),
         "zero-progress Merkle abort must persist 32-byte fence record before sending abort"),
        (removal, "matches!(chain.role(), roster::Role::None | roster::Role::Kept)",
         "matches!(chain.role(), roster::Role::None)",
         ("hub_rules", "one_book::removal::kept_enrollment_can_stage_removal_after_sync"),
         "a kept enrollment must reach begin"),
        (removal, "matches!(chain.role(), roster::Role::None | roster::Role::Kept)",
         "matches!(chain.role(), roster::Role::None | roster::Role::Kept | roster::Role::Staged)",
         ("hub_rules", "one_book::removal::staged_enrollment_cannot_start_removal"),
         "a staged enrollment must refuse removal"),
        (merkle_stage, "            if L::kept_refusal(&failure) && before.saturating_sub(link.remaining_ms()) < CHALLENGE_WINDOW_MS {",
         "            if L::status(&failure) == Some(REFUSED) && before.saturating_sub(link.remaining_ms()) < CHALLENGE_WINDOW_MS {",
         ("hub_rules", "one_book::removal::begin_merkle_refusal_requires_fresh_kept_403_within_challenge_window"),
         "closing 403 on begin_merkle must return Retry"),
        (merkle_stage, "            if L::kept_refusal(&failure) && before.saturating_sub(link.remaining_ms()) < CHALLENGE_WINDOW_MS {",
         "            if L::kept_refusal(&failure) && before.saturating_sub(link.remaining_ms()) <= CHALLENGE_WINDOW_MS {",
         ("hub_rules", "one_book::removal::begin_merkle_refusal_requires_fresh_kept_403_within_challenge_window"),
         "kept 403 at exact 45 s boundary must return Retry"),
        (merkle_stage, "    let before = link.remaining_ms();\n    let chal_len = link.post(CHALLENGE,",
         "    let before = 90_000u32;\n    let chal_len = link.post(CHALLENGE,",
         ("hub_rules", "one_book::removal::begin_merkle_refusal_requires_fresh_kept_403_within_challenge_window"),
         "fresh kept 403 after prior TLS overhead must measure elapsed from challenge, not 90 s"),
        (reconcile_stage, "            if before.saturating_sub(link.remaining_ms()) >= CHALLENGE_WINDOW_MS {",
         "            if before.saturating_sub(link.remaining_ms()) > CHALLENGE_WINDOW_MS {",
         ("hub_rules", "one_book::removal::begin_merkle_refusal_requires_fresh_kept_403_within_challenge_window"),
         "probe_fence_once at exact 45 s boundary must reject 403 and stop at RosterUnchanged (1)"),
        (removal, "verify_hmac_sha256(&*draft_key(sealing_key, epoch_key), draft, tag)",
         "{ let _ = (sealing_key, epoch_key, draft, tag); true }",
         ("hub_cutover", "a_valid_card_checksum_cannot_authorize_an_altered_draft"),
         "a valid card checksum cannot authenticate altered draft bytes"),
        (cutover, "matches!(self.phase, Phase::Signed(_)) && self.mirrored",
         "matches!(self.phase, Phase::Signed(_))",
         ("hub_cutover", "signing_a_removal_keeps_its_original_sealed_key_and_request"),
         "assertion failed: !surviving.can_publish()"),
        (cutover, "if stored.seen.chosen.is_none() {", "if false {",
         ("hub_cutover", "interrupted_preparation_can_retry_before_the_first_fence"),
         "preparation can always resume"),
        (migrate, "let slot1 = Target { slot: 1, mirror: true, ..target };",
         "let slot1 = Target { slot: 0, mirror: true, ..target };",
         of_roster("nhr1_reads_transparently_and_migrates_atomically_to_nhr2_through_every_cut"),
         "migration cut"),
        (migrate, "        if last && !v1.verify_all() {",
         "        if false && last && !v1.verify_all() {",
         of_roster("nhr1_staged_migrates_to_nhr2_kept_preserving_wraps_and_recovers_from_partial_extension"),
         "V1Reader::verify_all must prevent valid NHR2"),
        (card, "        (legacy / SECTOR..usize::from(self.total_sectors))",
         "        ({ let _ = legacy; 0 }..usize::from(self.total_sectors))",
         of_roster("nhr1_reads_transparently_and_migrates_atomically_to_nhr2_through_every_cut"),
         "migration cut"),
        (cutover, "            } else if scan_out.empty[0] && scan_out.empty[1] && v2_empty[1] {",
         "            } else if false && scan_out.empty[0] && scan_out.empty[1] && v2_empty[1] {",
         ("hub_cutover", "nhc1_torn_empty_and_v3_frontier_migrate_to_nhc2_through_cuts"),
         "torn-empty NHC1 migration bricked"),
        (cutover, "            } else if scan_out.empty[0] && scan_out.empty[1] && v2_empty[1] {",
         "            } else if scan_out.empty[0] && scan_out.empty[1] {",
         ("hub_cutover", "nhc1_torn_empty_and_v3_frontier_migrate_to_nhc2_through_cuts"),
         "torn non-empty NHC2 slot 1 must never read as Empty"),
        (cutover, "        (1.., FLAG_PREPARED) if length <= max_pkg && target != [0; 16] => Some((Phase::Prepared(length), target, 0)),",
         "        (1.., FLAG_PREPARED) if length <= max_pkg && length & 0x4000 == 0 && target != [0; 16] => Some((Phase::Prepared(length), target, 0)),",
         ("hub_cutover", "nhc2_round_trips_24000_byte_payload_with_bit14_set_across_all_phases"),
         "called `Option::unwrap()` on a `None` value"),
        (slots, "    if let Some(v1) = legacy && seen.slots == [None, None] {",
         "    if false && let Some(v1) = legacy && seen.slots == [None, None] {",
         of_roster("nhr1_staged_migrates_to_nhr2_kept_preserving_wraps_and_recovers_from_partial_extension"),
         "swapped-in NHR1 must not be overwritten"),
        (book, "book.parts.pending.offer().map(|offer| selected(&offer.version))]",
         "None]", of_book("cutover_inventory_uses_durable_observations_and_refuses_unknown_books"),
         "the authenticated rival is durable evidence"),
        (roster, "&& verifier.verify(chain, signed)", "&& { let _ = verifier; true }",
         rotation_signature, "wrong signer"),
        (roster, "&& verifier.verify(chain, signed)", "&& { let _ = verifier; true }",
         of_roster("a_retiring_member_cannot_sign_its_removal"), "retired signer"),
        (roster, "        && body.version == u64::from(version) + 1\n", "", rotation, "version skip"),
        (slots, "Some((sum == sector[SUM..]).then(", "Some(true.then(",
         rotation_cut, "left: (4, 1,"),
        (roster, "&& next.epoch == epoch", "&& next.epoch >= epoch",
         rotation, "epoch skip"),
        (roster, "&& next.epoch == epoch", "&& matches!(next.epoch, 1 | 2) && next.epoch <= epoch",
         rotation, "epoch replay"),
        (roster, "    body.collection == *collection\n        && ", "    let _ = collection; ",
         rotation, "other collection"),
        (roster, "        && body.parent == *parent\n", "",
         rotation, "other parent"),
        (roster, "&& wire.sha256(body) == *head\n            && verifier",
         "&& verifier", rotation, "wrong digest"),
        (slots, "slot: 1 - i,\n", "slot: i,\n", rotation_cut, "1 writes: Empty"),
        # Newer, and the envelope every version keeps.
        (slots, "newer: !(VERSION..=layout.latest).contains(&get32(&head, 4)),", "newer: false,", book_order,
         "  left: Keep(OtherBook)\n right: Keep(Newer)"),
        (slots, "newer: !(VERSION..=layout.latest).contains(&get32(&head, 4)),", "newer: false,", order,
         "  left: Known(1, None)\n right: Newer"),
        (slots, "    Some((sum == sector[SUM..]).then(|| Intact {",
         "    Some((sum == sector[SUM..] || !(VERSION..=layout.latest).contains(&get32(&head, 4))).then(|| Intact {",
         of_book("a_damaged_slot_is_never_newer"), "byte 4"),
        (slots, "    Some((sum == sector[SUM..]).then(|| Intact {",
         "    Some((sum == sector[SUM..] || !(VERSION..=layout.latest).contains(&get32(&head, 4))).then(|| Intact {",
         of_roster("a_damaged_slot_is_never_newer"), "byte 7"),
        (slots, "if head[..4] != layout.magic {", "if i > layout.sectors {",
         of_book("a_damaged_slot_is_never_newer"), "version 1"),
        (slots, "Some((sum == sector[SUM..]).then(", "Some(true.then(", of_book("a_damaged_slot_never_stands"),
         "  left: Ours(10)\n right: Ours(3)"),
        (slots, "Some((sum == sector[SUM..]).then(", "Some(true.then(", of_roster("a_damaged_slot_never_stands"),
         "  left: Known(2, Frozen)\n right: Known(1, None)"),
        (book, "if slots.iter().flatten().any(|slot| slot.newer) {", "if false {", book_order,
         "  left: Ours(1)\n right: Keep(Newer)"),
        (book, "if slots.iter().flatten().any(|slot| slot.newer) {",
         "if slots.iter().all(|slot| slot.is_some_and(|slot| slot.newer)) {", book_order,
         "  left: Ours(1)\n right: Keep(Newer)"),
        (roster, "if newer != [false; 2] {", "if false {", order,
         "  left: Known(1, None)\n right: Newer"),
        (roster, "if newer != [false; 2] {", "if newer == [true; 2] {", order,
         "  left: Known(1, None)\n right: Newer"),
        # Another book, another collection, and the choice of a slot.
        (book, "if content.iter().any(|content| content.other_book) {", "if false {", book_order,
         "  left: Ours(0)\n right: Keep(OtherBook)"),
        (book, "        content[slot] = Content {",
         "        if !(tail && valid_record(wire, prefix)) { continue; }\n"
         "        content[slot] = Content {",
         of_book("another_book_is_kept_even_when_its_record_is_invalid"),
         "  left: Ours(2)\n right: Keep(OtherBook)"),
        (book, "other_collection: prefix[COLLECTION..COLLECTION + 32] != owner.collection,",
         "other_collection: false,", book_order, "  left: Ours(2)\n right: OtherCollection"),
        (book, "replace: content[chosen].other_collection }",
         "replace: content.iter().any(|content| content.other_collection) }", book_order,
         "  left: OtherCollection\n right: Ours(2)"),
        (book, "match choose(&slots, content.map(|content| content.valid)) {",
         "match choose(&slots, slots.map(|slot| slot.is_some())) {", book_order,
         "  left: Failed\n right: Ours(1)"),
        (roster, "match choose(&slots, rosters.map(|roster| roster.is_some())) {",
         "match choose(&slots, slots.map(|slot| slot.is_some())) {", order,
         "  left: Empty\n right: Known(1, None)"),
        (slots, "slots[0].map(|s| s.sum) == slots[1].map(|s| s.sum)", "true", book_order,
         "  left: Ours(1)\n right: Keep(Ambiguous)"),
        (slots, "slots[0].map(|s| s.sum) == slots[1].map(|s| s.sum)", "true", order,
         "  left: Known(1, None)\n right: Ambiguous"),
        (book, "Choice::Ambiguous => return Err(Some(Keep::Ambiguous)),",
         "Choice::Ambiguous => 0,", book_order, "  left: Ours(1)\n right: Keep(Ambiguous)"),
        (roster, "Choice::Ambiguous => Read::Ambiguous,",
         "Choice::Ambiguous => Read::Roster(empty(Seen { slots, ..Seen::EMPTY }, format)),", order,
         "  left: Empty\n right: Ambiguous"),
        (roster, "                Read::OtherCollection(empty(seen, format))",
         "                Read::Roster(Stored { roster, seen, code_join, format })", order,
         "  left: Known(1, None)\n right: OtherCollection"),
        ([(book, "Ok(base) if base.seen.replace =>", "Ok(base) if false =>"),
          (book, "if !seen.replace && chosen == 1 {", "if chosen == 1 {")],
         None, None, book_order,
         "  left: Ours(2)\n right: OtherCollection"),
        # Frozen sizes.
        (card, " || info.size > wanted {", " {",
         of_book("a_larger_file_or_not_a_file_is_never_written"), "  left: Empty\n right: Keep(File)"),
        (card, " || info.size > wanted {", " {",
         of_roster("a_larger_file_or_not_a_file_is_never_written"), "  left: Empty\n right: Kept"),
        # A read of a short file changes nothing.
        (card, *ZEROED, of_book("a_smaller_file_is_an_unfinished_creation"), "a read changed it"),
        (card, "if info.kind != Kind::Regular ||", "if",
         of_book("a_larger_file_or_not_a_file_is_never_written"), "  left: Empty\n right: Keep(File)"),
        # A write lands only on what was read, and is read back.
        (slots, "Some(false) => return Saved::Changed,", "",
         of_book("a_save_never_lands_on_a_record_it_did_not_read"), "a save landed on another record"),
        (slots, "Some(false) => return Saved::Changed,", "", unread,
         "  left: Saved(())\n right: Changed"),
        (slots, "        same &= &scan::<F, D>(file, layout, slot, sector, &mut |_, _| {})? == intact;",
         "        same &= &scan::<F, D>(file, layout, slot, sector, &mut |_, _| {})? == intact || slot == 1;",
         of_book("a_save_never_lands_on_a_record_it_did_not_read"), "a save landed on another record"),
        (slots, "scan::<F, D>(file, layout, target.slot, sector, &mut |_, _| {}) == Some(Some(wrote))",
         "scan::<F, D>(file, layout, target.slot, sector, &mut |_, _| {}).is_some()",
         of_book("a_card_that_returns_other_bytes_is_not_saved"), "a lost sector passed read-back"),
        (roster, "            Some(Some(ref read)) if read == expected",
         "            Some(Some(_)) if { let _ = expected; true }", unread, "a piece of another record"),
        (book, "    if state.owner != owner {", "    if false {", of_book("a_base_saves_only_its_own_owner"),
         "assertion failed: matches!(put(&mut file, base, &state), Saved::NotSaved)"),
        (roster, "    if roster != change.from {", "    if false {", build,
         "  left: Saved(())\n right: NotSaved"),
        # Durable, or not said to be.
        (slots, "slot: 1 - i,\n", "slot: i,\n", of_book("a_half_written_slot_leaves_the_old_record"),
         "1 writes: Ours(1)"),
        (slots, "slot: 1 - i,\n", "slot: i,\n", change_cut, "1 writes: Known(1, None)"),
        (slots, "if file.commit() && scan::<F, D>(", "if scan::<F, D>(",
         of_book("a_save_is_durable_before_its_file_closes"), "  left: Ours(1)\n right: Ours(2)"),
        (slots, "sequence: intact.sequence.wrapping_add(1),", "sequence: intact.sequence,",
         of_book("saves_alternate_and_wrap"), "  left: Keep(Ambiguous)\n right: Ours(3)"),
        (slots, "        return Saved::Unconfirmed;\n    };\n    seen.slots[target.slot]",
         "        return Saved::NotSaved;\n    };\n    seen.slots[target.slot]",
         of_book("a_failed_sync_is_unconfirmed_and_never_reads_as_the_new_record"), " right: Unconfirmed"),
        *((slots, "        return Saved::Unconfirmed;\n    }\n    let base = ",
           f"        return {told};\n    }}\n    let base = ",
           of_book("a_failed_creation_is_unconfirmed"), "  left: NotSaved\n right: Unconfirmed")
          for told in ("Saved::NotSaved", "unwritten(session.0)")),
        (slots, "    sector.fill(0);\n    if !session.0.make", "    if !session.0.make",
         of_book("a_half_written_slot_leaves_the_old_record"), "a file was made from lent bytes"),
        (card, "        if readonly && !self.durable() {", "        if false {",
         of_book("a_failed_sync_is_unconfirmed_and_never_reads_as_the_new_record"),
         "  left: Ours(2)\n right: Failed"),
        (card, "        if readonly && !self.durable() {", "        if false {",
         of_roster("a_failed_sync_is_unconfirmed_and_never_reads_as_the_new_record"),
         "  left: Known(1, Frozen)\n right: Failed"),
        (card, "        if readonly && !self.durable() {", "        if false {", later,
         "  left: Ours(2)\n right: Failed"),
        (records, "self.file.begin(!write)", "self.file.begin(false)", later, "  left: Ours(2)\n right: Failed"),
        (card, "        self.facts.sync_failed = true;\n        let written", "        let written",
         of_roster("an_unfinished_copy_is_not_read_by_its_own_owner"), "  left: Empty\n right: Failed"),
        (card, "        self.facts.sync_failed = true;\n        let written", "        let written", book_faults,
         "unsynced bytes were read"),
        (card, "        self.facts.sync_failed = true;\n        let written", "        let written", roster_faults,
         "unsynced bytes were read"),
        (card, "        self.facts.sync_failed = true;\n        let made", "        let made",
         of_book("an_unfinished_creation_is_unsynced"), "an unsynced creation was read"),
        (card, "        if synced {\n", "        if true {\n", book_faults,
         "unsynced bytes were read"),
        (card, "        self.sync(fd) && self.read_exact(fd, self.barrier(), &mut [0])",
         "        self.facts.sync_failed = false;\n"
         "        self.sync(fd) && self.read_exact(fd, self.barrier(), &mut [0])", later,
         "  left: Ours(2)\n right: Failed"),
        (card, "            Err(Error::Missing) => {\n                self.current_sectors = self.total_sectors;\n                self.session = Session::Absent(None);",
         "            Err(Error::Missing) => {\n                self.current_sectors = self.total_sectors;\n                self.session = Session::Absent(None);\n"
         "                if !self.make(&[0; SECTOR]) { return FileOpen::Failed; }",
         of_book("a_refused_save_leaves_a_missing_or_short_file_as_it_is"),
         "a refused save changed the file"),
        (card, "        self.session = if readonly { Session::Reading(fd) } else { Session::Judging(fd) };",
         "        self.session = if readonly { Session::Reading(fd) } else { Session::Judging(fd) };\n"
         "        if !readonly && !self.settled(fd) { return FileOpen::Failed; }", barrier,
         "a file was written to settle"),
        (slots, "if file.durable() { Saved::NotSaved } else { Saved::Unconfirmed }", "{ let _ = file; Saved::NotSaved }",
         of_book("nothing_is_not_saved_while_bytes_are_unsynced"), " right: Unconfirmed"),
        (slots, "    for _ in 0..2 {", "    for _ in 0..1 {",
         of_book("one_failed_sync_is_settled_before_the_retry"),
         "assertion failed: matches!(put(&mut file, base, &marked(OWNER, 2)), Saved::Saved(_))"),
        (card, "            Session::Changed(fd) => self.settled(fd) &&", "            Session::Changed(fd) => self.durable() &&",
         of_roster("one_failed_sync_is_settled_before_the_retry"), "sync 1"),
        # Both slots, and Forget.
        (book, "seen.target(seen.replace)", "seen.target(false)",
         of_book("another_collections_record_is_replaced_in_both_slots"), "slot Some(1) damaged"),
        (roster, "..stored.seen.target(replace || matches!(change.edit, Edit::Freeze))",
         "..stored.seen.target(matches!(change.edit, Edit::Freeze))",
         of_roster("another_collections_record_is_replaced_in_both_slots"), "Some(1) damaged"),
        (roster, "..stored.seen.target(replace || matches!(change.edit, Edit::Freeze))",
         "..stored.seen.target(replace)", of_roster("frozen_survives_either_slot"), "Some(1) damaged"),
        (roster, "Target { base: !replace,", "Target { base: true,",
         of_roster("another_collections_record_is_replaced_in_both_slots"), "None damaged"),
        (roster, "    let write = seen.target(true);",
         "    let write = seen.target(false);", forgets,
         "assertion failed: slot[..4] == *b\"NHR2\" && slot[12..SLOT - 32].iter().all(|&b| b == 0)"),
        (roster, "usize::from(choose(&slots, newer) == Choice::Slot(1));",
         "usize::from(newer[0]);", forget_cut, "1 writes: Known(1, Frozen)"),
        (roster, "usize::from(choose(&slots, newer) == Choice::Slot(1));",
         "usize::from(!newer[0]);", of_roster("forget_never_revives_a_newer_firmwares_older_record"),
         "4 5, 1 writes: Some(4)"),
        (slots, "            sequence: intact.sequence.wrapping_add(1),", "            sequence: 1,",
         of_roster("forget_never_revives_a_newer_firmwares_older_record"), "not past the newest"),
        # The book record's rules.
        (book, "Some(Mark { record: Progress::decode(bytes)?, owed })",
         "Some(Mark { record: Progress::decode(bytes)?, owed: false })", book_exact, "byte 87 mask 0x1"),
        (book, "|| !zero(&bytes[FIELDS_END..])", "", book_rules, "a spare byte"),
        (book, "valid: tail && valid_record(wire, prefix),", "valid: valid_record(wire, prefix),", book_rules,
         "a spare byte"),
        (book, "if !zero(&bytes[12..COLLECTION])\n            || ", "if ", book_rules, "a spare byte"),
        (book, "            || (owed && !mark)\n", "", book_rules, "a flag without its section"),
        (book, "            || (gap && !offer)\n", "", book_rules, "a flag without its section"),
        (book, "            || rival != (offer && upload)\n", "", book_rules, "a section without its flag"),
        (book, "bytes.iter().all(|&flag| flag <= 1).then(", "true.then(", book_rules, "a flag above 1"),
        (book, "zero(bytes).then_some(None) }", "Some(None) }", book_rules, "a section without its flag"),
        (slots, "    zero(spare).then_some(bytes)", "    Some(bytes)", book_rules,
         "a byte after the passage's locator"),
        (book, "(bytes.len() <= Self::MAX && wire.locator(bytes).is_some()).then_some(Self(bytes))",
         "(bytes.len() <= Self::MAX).then_some(Self(bytes))", book_rules, "a present section with no bytes"),
        (book, "record.book == book && book != 0 && record", "book != 0 && record", book_build,
         "another book's mark"),
        (book, "record.book == book && book != 0 && record", "record.book == book && record", book_build,
         "a place of no book"),
        (book, " && record.session_milliseconds == 0", "", book_build,
         "a record with session time"),
        (book, " && record.counting_model == 0", "", book_build,
         "a record with counting model"),
        (book, "upload.envelope.collection == owner.collection", "true", book_build,
         "another collection's envelope"),
        (book, "seen.revision >= offer.version.revision,", "true,", book_build,
         "an offer past the observed record"),
        (book, "seen.revision >= offer.version.revision,", "seen.revision == offer.version.revision,",
         of_book("every_valid_state_survives_a_round_trip"), "observed Some("),
        (book, "(Pending::Offer(_), None) => false,", "(Pending::Offer(_), None) => true,", book_build,
         "an offer nothing observed"),
        (book, "owner.collection != [0; 32]\n            && ", "", book_build, "no collection"),
        (book, "            && owner.digest != [0; 32]\n", "", book_build, "no digest"),
        (wire, "((revision == NonZeroU32::MIN) == predecessor.is_none()).then_some(Header {",
         "true.then_some(Header {", book_build,
         "revision 1 after another rule"),
        # The roster record's rules.
        (roster, "        && body.parent == *parent\n", "", rules, "another parent row"),
        (roster, "    body.collection == *collection\n        && ", "    ", rules,
         "another collection's body"),
        (roster, "        && body.version == u64::from(version) + 1\n", "", rules, "another version's body"),
        (roster, "(format == expected || compatible)\n            && (self.epoch_start != 0) == (self.epoch != 0)",
         "(self.epoch_start == 0 || format == 2)", rules, "a later epoch's body"),
        (roster, "(self.valid && (format == expected || compatible)",
         "(self.valid && (format == expected || compatible || role == Role::Kept)", rules, "a kept step with format 1"),
        (roster, "let version = if code { CODE_JOIN_FORMAT } else if kept { 3 } else if rotated { 2 } else { 1 };",
         "let version = if code { CODE_JOIN_FORMAT } else if rotated { 2 } else { 1 };",
         of_roster("kept_slot_uses_format_3_so_founder_fails_closed_and_torn_follow_up_keeps_kept"),
         "Kept slot must use format 3"),
        ([(roster, "let expected = if self.code_join { CODE_JOIN_FORMAT }\n            else if role == Role::Kept { 3 } else if self.epoch != 0 { 2 } else { 1 };",
           "let expected = if self.code_join { CODE_JOIN_FORMAT } else if self.epoch != 0 { 2 } else { 1 };"),
          (roster, "let version = if code { CODE_JOIN_FORMAT } else if kept { 3 } else if rotated { 2 } else { 1 };",
           "let version = if code { CODE_JOIN_FORMAT } else if rotated { 2 } else { 1 };")],
         None, None,
         of_roster("kept_slot_uses_format_3_so_founder_fails_closed_and_torn_follow_up_keeps_kept"),
         "Kept slot must use format 3"),
        ([(roster, "if self.code_join { CODE_JOIN_FORMAT }", "if self.code_join { 1 }"),
          (roster, "if code { CODE_JOIN_FORMAT }", "if code { 1 }")],
         None, None, of_roster("code_join_cannot_look_empty_to_the_previous_reader"),
         "older reader must refuse the intact join"),
        (roster, " && matches!(body.kind, 1 | 3 | 4)", "", rules, "a rotation's body"),
        (roster, " && !body.manifest", "", rules, "a body with a manifest"),
        (roster, "&& body.issued_count == wraps).then_some(body)", ").then_some(body)", rules,
         "an add with two wraps"),
        (roster, "        _ => return None,\n    };\n    (follows", "        _ => body.issued_count,\n    };\n    (follows", rules,
         "a staged recovery"),
        (roster, "wire.wrap(wrap) && wire.sha256(wrap) == *issued", "wire.wrap(wrap)", rules,
         "another wrap"),
        (roster, "((start.epoch == 0 || start.epoch < start.version) && start", "(start", rules, "another pairing"),
        (roster, " && start.version < u64::from(VERSIONS)", "", rules, "another pairing"),
        (roster, " && start.version < u64::from(VERSIONS)", "", build, "a full chain"),
        (roster, "                    == Some(self.collection);", "                    .is_some();", rules,
         "another pairing"),
        (roster, "self.wire.sha256(bytes) == *head\n                && match", "match", rules,
         "another genesis"),
        (roster, "self.wire.sha256(bytes) == *head\n                && match", "match",
         of_roster("nothing_else_in_a_valid_slot_is_free"), "byte 2226 mask 0x1"),
        (roster, "self.valid &= used == (*row != [0; 32]);", "self.valid &= !used || *row != [0; 32];", rules,
         "an empty record with something in it"),
        (roster, "self.valid &= used == (*row != [0; 32]);", "self.valid &= used || *row == [0; 32];",
         of_roster("a_slot_against_the_rules_is_corrupt"), "a missing row nothing else names"),
        (roster, "self.valid &= spare >= end || zero(&sector[spare..end]);", "", rules, "a spare byte"),
        (roster, "            && zero(&sector[EPOCH_START + 1..COUNT])\n", "", rules, "a spare byte"),
        (roster, "            && zero(&sector[COUNT + 2..TABLE])\n", "", rules, "a spare byte"),
        (roster, "            && (frozen == 0 || role == 0)\n", "", rules, "frozen with a step"),
        (roster, "            && role <= ROLE_KEPT\n", "", rules, "an enum out of range"),
        (roster, "            && self.version <= u16::from(VERSIONS)\n", "", rules, "320 versions"),
        (roster, "                    && role != ROLE_STAGED\n", "", rules,
         "a staged step of no collection"),
        (roster, "has_collection && (role != ROLE_KEPT || self.version >= 1)", "has_collection", rules,
         "attempt to subtract with overflow"),
        (roster, "(self.wire.sha256(self.wire.successor(bytes)?) == self.heads[0]).then_some(body)",
         "Some(body)", rules, "a kept step for another head"),
        (roster, "&& has_collection == (role == ROLE_JOINING)", "", rules,
         "an empty record with something in it"),
        (roster, "_ => self.valid = zero(part),", "_ => {}", rules,
         "an empty record with something in it"),
        (roster, "self.part[..2] == [count as u8, 0]", "true", rules, "a wrap count"),
        (roster, "            && zero(&self.part[used..width])\n", "", rules,
         "a second wrap of an add"),
        (roster, "self.valid = self.valid && zero(&self.part[..width]);", "", rules,
         "an empty record with something in it"),
        # While bytes may be unsynced, a write that wrote nothing is unconfirmed.
        (book, "return unwritten(file);", "return Saved::NotSaved;", of_book("a_base_saves_only_its_own_owner"),
         "another owner, unsynced"),
        (roster, "return unwritten(file);", "return Saved::NotSaved;",
         of_roster("a_change_for_another_roster_is_unconfirmed_while_bytes_may_be_unsynced"), "another roster's"),
        # What a change may be built from.
        (roster, "(chain.role != Role::Frozen\n            && ", "(", build,
         "assertion failed: Change::adopt(&WIRE, &frozen, &[sha256(&body)], &body).is_none()"),
        (roster, "            && wire.sha256(body) == *last\n            && wire.body(body)", "            && wire.body(body)", build, "another head"),
        (roster, "            && heads.iter().all(|head| *head != [0; 32])\n", "", build, "a missing head"),
        (roster, "chain.role == Role::None && chain.collection == collection", "chain.role == Role::None", build,
         "assertion failed: Change::join(&WIRE, &roster, &transcript(&[7; 32], 1, 0, 11)).is_none()"),
        (roster, "chain.role == Role::None && chain.collection == collection", "chain.collection == collection", build,
         "assertion failed: Change::join(&WIRE, &roster, &start).is_none()"),
        (roster, "(matches!(chain.role, Role::None | Role::Kept)\n            && wraps_match(wire, &body, MAX_WRAP, wraps.iter().copied()))",
         "(wraps_match(wire, &body, MAX_WRAP, wraps.iter().copied()))", build,
         "assertion failed: Change::stage(&WIRE, &frozen, &successor, &[&wraps[0]]).is_none()"),
        (roster, "(matches!(chain.role, Role::None | Role::Kept)\n            && wraps_match(wire, &body, MAX_WRAP, wraps.iter().copied()))",
         "(matches!(chain.role, Role::None | Role::Kept))", build, "assertion failed: !stage(&successor, &[])"),
        (roster, "(matches!(chain.role, Role::None | Role::Kept)\n            && wraps_match(wire, &body, MAX_WRAP, wraps.iter().copied()))",
         "(chain.role == Role::None\n            && wraps_match(wire, &body, MAX_WRAP, wraps.iter().copied()))", build,
         "valid change"),
        (roster, "draw_zero(&mut draw, WRAPS + 2 + wraps.len() * WRAP_BYTES, FIELDS_END);", "", build,
         "assertion failed: matches!(superseded, Roster::Known(chain) if chain.role() == Role::Staged)"),
        (roster, "chain.role == Role::Joining,", "matches!(chain.role, Role::Joining | Role::Frozen),", build,
         "assertion failed: Change::settle(&frozen).is_none()"),
        (roster, "chain.role == Role::Joining,", "matches!(chain.role, Role::Staged | Role::Joining),", build,
         "assertion failed: Change::settle(&staged).is_none()"),
        (roster, "chain.role == Role::Joining,", "matches!(chain.role, Role::Joining | Role::Kept),", build,
         "assertion failed: Change::settle(&kept).is_none()"),
        (roster, "Roster::Joining { collection: joining } => *joining == collection,",
         "Roster::Joining { .. } => true,", build,
         "assertion failed: Change::begin(&WIRE, &joining, &genesis(2)).is_none()"),
        (roster, "StepEdit::Clear => clear_step(&mut draw),", "StepEdit::Clear => {}",
         of_roster("a_real_add_and_hand_over_are_staged_whole"),
         "assertion failed: matches!(roster, Roster::Known(chain) if chain.role() == Role::None)"),
        (roster, "Role::Staged if heads == [chain.staged_head] => StepEdit::MarkKept,",
         "Role::Staged if heads == [chain.staged_head] => StepEdit::Clear,",
         of_roster("a_real_add_and_hand_over_are_staged_whole"),
         "assertion failed: matches!(roster, Roster::Known(chain) if chain.role() == Role::Kept)"),
        (roster, "        && version < VERSIONS\n", "", of_roster("a_full_chain_fits_and_no_more"),
         "assertion failed: Change::adopt(&WIRE, &roster, &more.heads[65..], &more.newest).is_none()"),
        (roster_layout, "draw_zero(draw, at + 2 + bytes.len(), at + width);", "",
         of_roster("a_shorter_body_leaves_nothing_of_the_last"),
         "assertion failed: matches!(roster, Roster::Known(known) if *known.head() == heads[0])"),
        (roster, "                    draw(COLLECTION, &[0; 32]);\n", "", of_roster("a_pairing_that_ends_leaves_nothing"),
         " right: Empty"),
        (wire, "Codec::new(&V1Bounds, |_| Ok(true))", "Codec::new(&V1Bounds, |_| Ok(false))",
         of_roster("frozen_survives_either_slot"), "not a signed body"),
    ]


def rule_controls(rust):
    rules = rust / "core/src/hub_rules.rs"
    scope = rust / "core/src/hub_scope.rs"
    one_pass = rust / "core/src/hub_pass.rs"
    wire = rust / "native-storage/src/hub_wire.rs"
    notice = rust / "core/src/save_notice.rs"

    def of(case):
        return "hub_rules", case

    gate = of("the_gate_opens_only_for_the_active_collection")
    book = of("a_book_opens_only_for_its_gate_and_digest")
    settled = of("settled_needs_the_shown_page_durable_acknowledged_and_named")
    kept = of("a_kept_place_settles_only_on_the_page_the_reader_proved_holds_it")
    sent = of("a_kept_place_is_sent_marked_and_landed_as_saved")
    prompt = of("a_prompt_asks_unless_the_offer_is_exactly_here")
    stay = of("a_stay_owes_its_place_only_if_the_reader_moved")
    answer = of("an_answer_ends_the_upload_and_observes_the_offer")
    go = of("go_moves_only_after_the_found_page_is_settled")
    press = of("sync_prepares_a_place_only_when_one_is_wanted")
    observe = of("every_observation_that_continues_becomes_an_offer")
    waiting = of("a_waiting_offer_is_replaced_and_keeps_its_gap")
    seal = of("only_the_newest_named_moved_record_is_sealed")
    planned = of("only_the_planned_envelope_is_sealed")
    confirm = of("an_upload_is_confirmed_only_by_the_hub")
    send = of("an_upload_is_sent_once_over_the_record_it_was_sealed_on")
    foreign = of("another_devices_upload_ends_only_where_it_never_landed")
    rival = of("a_record_that_took_its_place_is_a_rival_to_answer")
    trust = of("a_chain_is_trusted_only_from_the_sealed_checkpoint")
    record = of("a_records_scope_is_judged_before_its_epoch")
    successor = of("a_successors_scope_is_judged_before_its_kind")
    forget = of("the_main_reader_is_the_newest_authority")
    owned = of("an_upload_of_another_book_or_chain_is_never_settled")
    admit = of("no_head_is_adopted_against_the_sealed_checkpoint")
    pairing = of("the_journal_decides_a_pairing")
    return [
        # The gate.
        (rules, "*active.filter(|collection| **collection != [0; 32])?", "*active.unwrap_or(&[0xc1; 32])", gate,
         "no active journal"),
        (rules, ".filter(|collection| **collection != [0; 32])", "", gate, "no collection"),
        (rules, "*chain.collection() == collection && chain", "chain", gate, "another collection's chain"),
        (rules, " && chain.role() != Role::Frozen", "", gate, "a frozen chain"),
        (rules, "Roster::Joining { collection: joining } => *joining == collection,",
         "Roster::Joining { .. } => true,", gate, "another collection's pairing"),
        (rules, "if *base.owner() != owner {", "if false {", book, "another book's record"),
        (rules, "if *state.owner() != owner || *base.owner() != owner {",
         "if *state.owner() != owner {", book, "another book's base"),
        (rules, "if *state.owner() != owner || *base.owner() != owner {",
         "if *base.owner() != owner {", book, "another book's state"),
        (rules, "if !gate.covers(&state.owner().collection) {", "if false {",
         of("a_change_saves_once_over_what_it_was_decided_from"), "saved through another gate"),
        (rules, "return unwritten(file);", "return Saved::NotSaved;",
         of("a_change_saves_once_over_what_it_was_decided_from"), "another gate, unsynced"),
        # Settled.
        (rules, "(facts.verified\n            && ", "(", settled, "settled with an unverified book"),
        (rules, "            && !facts.recovering\n", "", settled, "settled with a recovery"),
        (rules, "            && facts.notice.place_clear()\n", "", settled, "settled with notice bit 1"),
        (notice, "PAGE | DESTINATION | 3 << 4 |", "PAGE | DESTINATION |", settled, "settled with notice bit 4"),
        (notice, "3 << 11 | 15 << 13 |", "3 << 11 | 7 << 13 |", settled, "settled with notice bit 16"),
        (notice, " | 1 << 17 | 1 << 18;", " | 1 << 18;", settled, "settled with notice bit 17"),
        (notice, " | 1 << 17 | 1 << 18;", " | 1 << 17;", settled, "settled with notice bit 18"),
        (notice, " | 1 << 17 | 1 << 18;", " | 1 << 17 | 1 << 18 | FOLD_OWED;", settled, "a stricter rule"),
        (rules, "flag::COMMIT_OWED\n            | ", "", settled, "settled with selection 4096"),
        (rules, "            | flag::ACCEPTED_OPEN_OWED\n", "", settled, "settled with selection 8192"),
        (rules, "            | flag::UNCONFIRMED\n", "", settled, "settled with selection 256"),
        (rules, "            | flag::SAVE_FAILED\n", "", settled, "settled with selection 8"),
        (rules, "            | flag::UNAVAILABLE\n", "", settled, "settled with selection 4"),
        (rules, "            | flag::CARD_MISSING\n", "", settled, "settled with selection 64"),
        (rules, "            | flag::SAMPLE_CHOSEN;", ";", settled, "settled with selection 128"),
        (rules, "facts.selection & (UNSETTLED | flag::ACTIVE) == flag::ACTIVE", "facts.selection & UNSETTLED == 0",
         settled, "settled with no active selection"),
        (rules, "resume.valid()\n            && ", "", settled, "settled with an intent that is not valid"),
        (rules, "            && newest.book != 0\n", "", settled, "settled with no book"),
        (rules, "            && facts.acknowledged.map(durable) == Some(newest)\n", "", settled,
         "settled with no acknowledgement"),
        (rules, "facts.acknowledged.map(durable) ==", "facts.acknowledged ==", settled, "a stricter rule"),
        (rules, "let newest = durable(facts.newest?);", "let newest = facts.newest?;", settled,
         "a stricter record"),
        (rules, "            && named(&newest, facts.resume)\n", "", settled, "settled with no intent"),
        (rules, "resume.book == record.book\n            && ", "", settled, "settled with another book's intent"),
        (rules, "\n            && resume.checkpoint == progress_checkpoint(record)", "", settled,
         "settled with an intent for another record"),
        (rules, "(shown.book, shown.forward_pages) == (newest.book, newest.forward_pages)",
         "shown.book == newest.book", settled, "settled with another page"),
        (rules, "(shown.book, shown.forward_pages) == (newest.book, newest.forward_pages)",
         "shown.forward_pages == newest.forward_pages", settled, "settled with another page"),
        (rules, "(shown.locator == newest.locator || facts", "(true || facts", settled, "settled with another page"),
        # A kept place inside the shown page.
        (rules, "facts.page.is_some_and(|page|", "facts.page.is_none_or(|page|", kept, "no proof from the reader"),
        (rules, "newest.counting_model == progress::COUNTING_MODEL\n                    && ", "", kept,
         "settled a legacy place"),
        (rules, "page.start == shown.locator\n                    && ", "", kept,
         "settled a page the tracker does not show"),
        (rules, "\n                    && page.holds(&newest.locator)", "", kept,
         "settled the next page's first character"),
        (rules, "            start: shown.locator,\n", "            start: newest.locator,\n", kept,
         "101: the shown page's start"),
        (rules, "Some(page) if page.start == settled.start =>", "Some(page) if page.start == settled.record.locator =>",
         sent, "100: Ask"),
        (rules, "if settled.start != page.start ||", "if settled.record.locator != page.start ||", sent,
         "landed on the shown page"),
        (rules, "\n            && newest.book == book_number(facts.digest))", ")", settled,
         "settled with another book's digest"),
        (rules, "self.digest == book.owner().digest", "true", prompt, "another book's page"),
        # The prompt and its answers.
        (rules, "if let Some(place) = wire.locator(offer.locator.bytes())\n",
         "if !offer.gap && let Some(place) = wire.locator(offer.locator.bytes())\n", prompt, "a gap here retires"),
        (rules, "if let Some(place) = wire.locator(offer.locator.bytes())\n",
         "if !rival && let Some(place) = wire.locator(offer.locator.bytes())\n", prompt, "a rival here retires"),
        (rules, "            && place.text_model == text_model\n", "", prompt, "another text model"),
        (rules, "let offered = progress::Locator { spine, character };",
         "let offered = progress::Locator { spine, character: settled.record.locator.character };",
         prompt, "another offset"),
        (rules, "let offered = progress::Locator { spine, character };",
         "let offered = progress::Locator { spine: settled.record.locator.spine, character };",
         prompt, "another spine"),
        (rules, "let owed = sends(&settled.record, self.book.parts().mark.as_ref());", "let owed = false;", stay, "moved since the mark"),
        (rules, "record.same_checkpoint(mark)", "record == mark", stay, "bound owed mark stays owed"),
        (rules, "ask.retire(settled, false)\n    }", "ask.retire(settled, true)\n    }", go, "owed: false"),
        (rules, "            passage: None,\n            pending: Pending::None,\n        };\n        book.change",
         "            passage: book.parts().passage,\n            pending: Pending::None,\n        };\n        book.change",
         stay, "passage: None"),
        (rules, "            pending: Pending::None,\n        };\n        book.change",
         "            pending: book.parts().pending,\n        };\n        book.change", stay, "pending: None"),
        (rules, ".filter(|seen| seen.revision >= offer.version.revision)", "", answer, "an older observation"),
        (rules, "Some(observed.unwrap_or(offer.version))", "Some(offer.version)", answer, "a newer observation"),
        (rules, "Lookup::Missing => match", "Lookup::Missing | Lookup::Failed => match", go, "a failed search"),
        (rules, "Lookup::Approximate(target) => Go::Approximate(Approximate(Move { ask: self, target })),",
         "Lookup::Approximate(target) => Go::Move(Move { ask: self, target }),", go,
         "an approximate place moved unasked"),
        (rules, "self.0.ask.stay(settled)", "self.0.ask.retire(settled, false)", go,
         "stay at an approximate place"),
        (rules, "if !settled.of(&self.book) {", "if false {", go, "moved from another book"),
        (rules, "settled.start != page.start || ", "", go, "landed on a page not settled"),
        (rules, "order(&self.start) <= order(place)\n            && ", "", go, "landed on the page after"),
        (rules, "self.end.is_none_or(|end| order(place) < order(&end))", "true", go,
         "landed on the page before"),
        (rules, "order(place) < order(&end)", "order(place) <= order(&end)", go,
         "landed on the page before"),
        # Sync.
        (rules, "!settled.of(&self) || !settled.exit_saved", "!settled.exit_saved", press, "another book's page"),
        (rules, " || !settled.exit_saved", "", press, "a fold is owed"),
        (rules, "None => record.forward_pages > 0,", "None => true,", press, "no mark and no page read"),
        (rules, "(mark.owed || record.locator", "(record.locator", press, "an owed place"),
        (rules, "record.locator != mark.record.locator", "true", press, "the marked place"),
        (rules, "captured.filter(|_| wanted)", "captured", press, "the marked place"),
        (rules, "if passage == parts.passage {", "if false {", press, "a save of the same record"),
        # One pass: what it saw.
        (rules, "Self::New | Self::Successor | Self::Gap)", "Self::New | Self::Successor)", observe, "a gap"),
        (rules, "(Some(_), None) => return Self::Absent,", "(Some(_), None) => return Self::Nothing,", observe,
         "right: Done(Stopped(Absent))"),
        (rules, "None => Self::Regression,", "None => Self::Gap,", observe, "right: Done(Stopped(Regression))"),
        (rules, "Some(0) if record.digest == seen.digest =>", "Some(0) =>", observe, "same revision"),
        (rules, "Some(1) if predecessor == Some(&seen.digest) =>", "Some(1) =>", observe,
         "right: Done(Stopped(Conflict))"),
        (one_pass, "Pending::Rival { offer, .. } => Next::Done(waits(offer, live)),",
         "Pending::Rival { upload, .. } => match self.version(wire, &upload, |_| None) {\n"
         "                Some((own, base)) => self.settle(book, &upload, own, base, live),\n"
         "                None => Next::Done(Ended::Unsettled),\n            },", waiting,
         "right: Done(WaitingOld)"),
        # Sync calls the place synced only from these.
        (one_pass, "if live.is_some_and(|live| live.version.digest == offer.version.digest)", "if true", waiting,
         "right: Done(WaitingOld)"),
        (one_pass, "return Next::Done(Ended::Unsent);", "return Next::Done(Ended::Current);", seal, "no record"),
        (one_pass, "if sends(record, mark) { Ended::Unsent } else { Ended::Current }", "Ended::Current", seal,
         "an unnamed record"),
        (one_pass, "verdict == Verdict::Gap || waiting.is_some_and(|offer| offer.gap)", "verdict == Verdict::Gap",
         waiting, "only an answer ends a gap"),
        (one_pass, "let gap = verdict == Verdict::Gap || ", "let gap = ", waiting, "a gap"),
        (one_pass, "        if let Some(offer) = waiting {", "        if let Some(offer) = waiting.filter(|_| false) {", waiting, "right: Done(Waiting)"),
        # What it sends.
        (one_pass, "passage.record == *record && *named", "*named", seal, "another record's passage"),
        (one_pass, "record == *record && *named && sends", "record == *record && sends", seal, "an unnamed record"),
        (one_pass, " && *named && sends(record, mark)", " && *named", seal, "no mark and no page read"),
        (one_pass, "live.version.revision.checked_add(1));\n        match",
         "Some(live.version.revision.saturating_add(1)));\n        match", seal, "no revision is left"),
        (one_pass, "mark.is_none_or(|mark| !since(", "mark.is_some_and(|mark| !since(", seal, "no mark"),
        (one_pass, "!since(record, &mark.record))", "!since(record, &mark.record) && false)", seal, "an older record"),
        (rules, "(1..1 << 31).contains(", "(0..1 << 31).contains(", seal, "a reused sequence"),
        (rules, "(1..1 << 31).contains(", "(1..=1 << 31).contains(", seal, "a record half round"),
        (rules, "record.sequence.wrapping_sub(mark.sequence)", "record.sequence.saturating_sub(mark.sequence)",
         seal, "a wrapped sequence is later"),
        (one_pass, "(id, sealed, over, epoch) != (pass.book, self.revision, self.predecessor, pass.trust.epoch())",
         "(sealed, over, epoch) != (self.revision, self.predecessor, pass.trust.epoch())", planned, "another book"),
        (one_pass, "(id, sealed, over, epoch) != (pass.book, self.revision, self.predecessor, pass.trust.epoch())",
         "(id, over, epoch) != (pass.book, self.predecessor, pass.trust.epoch())", planned, "another revision"),
        (one_pass, "(id, sealed, over, epoch) != (pass.book, self.revision, self.predecessor, pass.trust.epoch())",
         "(id, sealed, epoch) != (pass.book, self.revision, pass.trust.epoch())", planned, "another predecessor"),
        (one_pass, "(id, sealed, over, epoch) != (pass.book, self.revision, self.predecessor, pass.trust.epoch())",
         "(id, sealed, over) != (pass.book, self.revision, self.predecessor)", planned, "a later epoch"),
        (one_pass, "            || writer != pass.trust.newest()\n", "", planned,
         "another version"),
        (one_pass, "writer != pass.trust.newest()", "writer.version != pass.trust.newest().version", planned,
         "another head"),
        (one_pass, "(parts.passage, parts.pending) = (None, Pending::Upload(upload))",
         "parts.pending = Pending::Upload(upload)", planned, "passage: None"),
        # How an upload ends.
        (one_pass, "\n            || header.book != self.book", "", owned, "another book, over its base"),
        (one_pass, "            || !self.trust.wrote(&writer, row)\n", "", owned, "another writer's head, over its base"),
        (scope, "_ if version == self.version => Some(self.head),", "_ if version == self.version => row(1),", send,
         "asked for the head of version 1"),
        (one_pass, "if observed_it || shown {", "if shown {", confirm, "it was observed"),
        (one_pass, "if observed_it || shown {", "if observed_it {", confirm, "it is live"),
        (one_pass, "let shown = ours\n            && ", "let shown = ", confirm, "a skipped revision"),
        (one_pass, "let accept_own = Verdict::of(parts.observed.as_ref(), Some((&own, base.as_ref()))).observes();",
         "let accept_own = true;", confirm, "right: Done(Stopped(Conflict))"),
        (one_pass, "let accept_own = Verdict::of(parts.observed.as_ref(), Some((&own, base.as_ref()))).observes();",
         "let accept_own = false;", confirm, "it is live"),
        (one_pass, "let accepted_ref = if accept_own { Some(&own) } else { parts.observed.as_ref() };",
         "let accepted_ref = Some(&own);", confirm, "right: Done(Stopped(Conflict))"),
        (one_pass, "let observed = if accept_own { Some(own) } else { parts.observed };",
         "let observed = if accept_own { Some(own) } else { None };", confirm, "it was observed"),
        (one_pass, "\n                    && live.version.revision.get() == own.revision.get().wrapping_add(1)\n                    && own.revision.get() < u32::MAX)", ")",
         confirm, "a skipped revision"),
        (one_pass, "live.predecessor.as_ref() == Some(&own.digest)", "true", rival, "past it"),
        (one_pass, "let mark = Some(Mark { record: upload.record, owed: false });", "let mark = parts.mark;", confirm,
         "it is live"),
        (one_pass, "                if !ours && ", "                if ", confirm, "its successor, against"),
        (one_pass, "        if verdict.stops() {\n            return Next::Done(Ended::Stopped(verdict));\n        }\n        let before",
         "        let before", rival, "right: Done(Stopped(Regression))"),
        (one_pass, "live.map(|live| &live.version.digest) == base.as_ref()\n            && ", "", rival, "another base"),
        (one_pass, "\n            && before.checked_add(1) == Some(own.revision.get())", "", send,
         "a skipped revision"),
        (one_pass, "if upload.writer != self.device {", "if false {", foreign, "left: Send"),
        (one_pass, "book.amend(|parts| {\n        parts.pending = Pending::None;\n        true\n    })",
         "book.amend(|_| true)", foreign, "pending: None"),
        (one_pass, "parts.pending = Pending::Rival { offer: *offer, upload };", "let _ = (offer, upload);", rival,
         "at its revision"),
        (one_pass, "} else if own.epoch != self.trust.epoch() {", "} else if false {", send, "a later epoch"),
        (one_pass, "self.sent.as_ref() == Some(&own.digest)", "self.sent.is_some()", send, "a new upload"),
        (one_pass, "self.sent.as_ref() == Some(&own.digest)", "false", send, "right: Done(Unconfirmed)"),
        (one_pass, "live.version.revision >= own.revision && verdict", "verdict", rival, "another base"),
        (one_pass, ">= own.revision && verdict.observes() =>", ">= own.revision =>", rival, "already observed"),
        (one_pass, "offer(live, verdict == Verdict::Gap);", "offer(live, false);", rival, "past it"),
        # What may be looked at.
        (scope, "0 => Some(self.collection),", "0 => row(0),", trust, "left: \"not yet\"\n right: \"yes\""),
        (scope, "_ if version == self.version => Some(self.head),",
         "_ if version == self.version => row(version),", trust, "left: \"not yet\"\n right: \"yes\""),
        (scope, "_ if version < self.version => row(version),",
         "_ => row(version),\n            #[expect(unreachable_patterns)]", trust, "past the chain"),
        (scope, "Some(head) if head != checkpoint.head => Trusted::Fork,",
         "Some(head) if head != checkpoint.head => Trusted::NotYet,", trust, "another row"),
        (scope, "if chain.role() == Role::Frozen\n            || checkpoint.epoch", "if checkpoint.epoch", trust,
         "a frozen chain"),
        (scope, "            || checkpoint.epoch != chain.epoch()\n", "", trust, "a rotated checkpoint"),
        (scope, "\n            || checkpoint.collection != *chain.collection()", "", trust,
         "another collection's checkpoint"),
        (scope, "chain.role() != Role::Frozen\n            && self.epoch", "self.epoch", admit, "a frozen chain"),
        (scope, "            && self.epoch == chain.epoch()\n", "", admit, "a rotated checkpoint"),
        (scope, "            && self.collection == *chain.collection()\n            && head.is_none_or", "            && head.is_none_or", admit, "another collection"),
        (scope, "\n            && head.is_none_or(|head| *head == self.head)", "", admit, "another first head"),
        (scope, "None if self.version + 1 == first => Some(chain.head()),", "None if false => None,", admit,
         "over another newest head"),
        (scope, "let first = u64::from(chain.version()) + 1;\n        let head", "let first = u64::from(chain.version());\n        let head",
         admit, "the checkpoint at 0"),
        (scope, "header.collection != self.collection\n            || ", "", record, "another collection"),
        (scope, "\n            || !gate.covers(&self.collection)", "", record, "another gate"),
        (scope, "\n            || header.book != *book", "", record, "another book"),
        (scope, "if header.epoch > self.epoch {", "if false {", record, "a later version, rotated"),
        (scope, "if header.epoch > self.epoch {", "if header.epoch > self.epoch && header.writer.is_some() {", record,
         "a migration, rotated"),
        (scope, "!self.wrote(&writer, row)", "writer.version > self.version", record, "another head"),
        (scope, "self.head_at(writer.version, row) == Some(writer.head)", "true", record, "a later version"),
        (scope, "collection != chain.collection()\n        || ", "", successor, "another collection"),
        (scope, "\n        || parent != chain.head()", "", successor, "another parent"),
        (scope, "\n        || version != u64::from(chain.version()) + 1", "", successor, "the version before"),
        (scope, "1 | 3 | 4 if epoch == chain.epoch() =>", "1 | 3 | 4 => ", successor, "kind 1 epoch 1"),
        (scope, "1 | 3 | 4 if epoch == chain.epoch() =>", "1..=5 if epoch == chain.epoch() =>", successor, "kind 2 epoch 0"),
        (scope, "1..=8 =>", "0..=8 =>", successor, "kind 0"),
        (scope, "1..=8 =>", "1.. =>", successor, "kind 9"),
        (scope, "(value >= least)", "(value >= least || least > 0)", successor, "a padded kind"),
        (scope, "        .strip_prefix(&[0x83, 4, 0x84, 3, 0x8a, 2, 1, 1])\n"
                "        .or_else(|| bytes.strip_prefix(&[0x83, 4, 0x84, 3, 0x8b, 2, 1, 2]))?",
         "        .get(8..)?", successor, "byte 0"),
        # Forget's words, and a pairing.
        (scope, "Some(authority) if authority == *device => Self::This,", "Some(authority) if authority != *device => Self::This,",
         forget, "right: This"),
        (scope, "            None => Self::Unknown,", "            None => Self::Another,", forget, "nothing"),
        (wire, "uint(device, 1) == Some(AUTHORITY)", "uint(device, 1) != Some(AUTHORITY)", forget, "right: This"),
        (scope, "Pairing::Restart(Change::settle(roster))", "Pairing::Restart(None)", pairing, "another attempt"),
        (scope, "        (Some(_), _) if frozen => Pairing::Frozen,\n", "", pairing, "right: \"frozen\""),
        (scope, "(Some(_), true) if attempt == held =>", "(Some(_), true) =>", pairing, "another attempt"),
        (scope, "(Some(_), true) if attempt == held =>", "(Some(_), _) if attempt == held =>", pairing,
         "no step is held"),
        (scope, "(None, true) => Change::settle(roster).map_or(Pairing::None, Pairing::Clear),",
         "(None, true) => Pairing::None,", pairing, "the journal no longer waits"),
    ]


def reading_controls(rust):
    """The reading boot's page end and the place it writes."""
    rules = rust / "core/src/hub_rules.rs"
    reading = rust / "native-storage/src/hub_reading.rs"
    page = ("hub_rules", "a_page_ends_where_the_next_page_or_chapter_begins")
    place = ("hub_rules", "a_settled_place_is_written_as_a_locator_this_reader_reads_back")
    return [
        # The next page's start alone, on every page.
        (rules, "let end = if next < page_count {", "let end = if true {", page, "a chapter's last page"),
        (rules, "            if character == 0 {\n                return None;", "            if false {\n                return None;",
         page, "a 0 that means no page became an end"),
        (reading, "0..=23 => return", "0..=22 => return", place, "a canonical locator"),
        (reading, "put(uint(u64::from(place.spine)", "put(uint(u64::from(place.character)", place, "character 23"),
        (reading, "pub const TEXT_MODEL: u64 = newt_core::progress::COUNTING_MODEL as u64;",
         "pub const TEXT_MODEL: u64 = 1;", place, "Hub send uses model 2"),
        (reading, "    if !newt_core::progress::is_exact_model(record.counting_model, record.locator.character) {\n"
                  "        return None;\n    }\n", "", place, "must send nothing"),
    ]


def stats_controls(rust):
    storage = rust / "native-storage/src"
    adapter = storage / "hub_stats.rs"
    exchange = storage / "hub_stats_pass.rs"
    router = rust / "core/src/reading_state_namespace.rs"
    cases = "one_book::stats::"
    # Redirect the derived view to the local NWTB file. The two-reader
    # fixture checks its bytes even if the merged totals still look right.
    return [
        (adapter, "if ledger.leased() {", "if false {",
         ("hub_rules", cases + "cloned_unfolded_checkpoint_is_counted_once"), "leased checkpoint counted twice"),
        (storage / "hub_stats/pack.rs", "facts.sync_failed = true;", "",
         ("hub_rules", cases + "damaged_temp_and_failed_sync_never_publish"), "unsynced pack lost the volume barrier"),
        (adapter, "pack::publish(native, pin)?;", "",
         ("hub_rules", cases + "interrupted_rename_finishes_on_cold_mount"), "rename was not finished"),
        (adapter, "pack::read_temp(native, pin)?;", "",
         ("hub_rules", cases + "damaged_temp_and_failed_sync_never_publish"), "unverified pack renamed"),
        (adapter, "if interrupted_create(native, facts)", "if false",
         ("hub_rules", cases + "every_seed_and_fork_cut_recovers_before_more_reading"), "fork=false cut="),
        (rust / "core/src/reading_stats_sync/lineage.rs", "Self { creator, fence, ..*self }",
         "Self { creator, fence, pending: [None; HANDOFFS], ..*self }",
         ("hub_rules", cases + "forget_then_fresh_setup_keeps_previously_published_handoffs"),
         "fresh collection lost local reading"),
        (exchange, "publish(bytes, handoff.from.origin(), start, end, false)?;\n        }",
         "publish(bytes, handoff.from.origin(), start, end, false)?;\n        } else { return None; }",
         ("hub_rules", cases + "damaged_middle_fence_does_not_freeze_published_history"),
         "damaged hand-off froze intact reading"),
        (exchange, "own[i].max(through[i])", "own[i]",
         ("hub_rules", cases + "peer_reading_survives_eviction_and_repeat_sync"),
         "peer reading lost to eviction"),
        (adapter, "return Some(interval(start?, end?));",
         "return Some(start.zip(end).map_or([0; 2], |(start, end)| interval(start, end)));",
         ("hub_rules", cases + "a_clone_can_replay_an_evicted_origin_alongside_new_reading"),
         "missing pinned pack counted as a peer"),
        (adapter, " && !known(pack::exists(native, id))?", "",
         ("hub_rules", cases + "a_clone_can_replay_an_evicted_origin_alongside_new_reading"),
         "counted a replayed origin twice"),
        (adapter, "known(pack::matches(native, id, start)) == Some(true)", "false",
         ("hub_rules", cases + "a_clone_sees_new_reading_on_the_original_after_eviction"),
         "re-enrollment lost original reading, shared turns 0"),
        (adapter, "known(pack::matches(native, id, fence)) == Some(true)", "false",
         ("hub_rules", cases + "a_clone_sees_new_reading_on_the_original_after_eviction"),
         "clone missed original reading, shared turns 0"),
        (adapter, "return Some(interval(start?, end?));", "return None;",
         ("hub_rules", cases + "a_clone_sees_new_reading_on_the_original_after_eviction"),
         "clone missed original reading, shared turns 1"),
        (storage / "hub_stats/view.rs", "if (0..2).any(|i| get32", "if false && (0..2).any(|i| get32",
         ("hub_rules", cases + "missing_oldest_handoff_falls_back_to_local_all_time"),
         "incomplete view displaced local All time"),
        (exchange, "if !suite2(room) {", "if true {",
         ("hub_rules", cases + "suite2_directory_survives_lost_replies_and_roster_changes"),
         "missing initial directory"),
        (exchange, "ancestor(card, stored, room) == Some(true)", "true",
         ("hub_rules", cases + "sync_retries_missing_and_stale_directories_but_refuses_unknown_heads"),
         "unsafe renewal"),
        (exchange, "room.turn.bucket[8..40].copy_from_slice(&head.head);",
         "if base.is_none() { room.turn.bucket[8..40].copy_from_slice(&head.head); }",
         ("hub_rules", cases + "sync_retries_missing_and_stale_directories_but_refuses_unknown_heads"),
         "missing renewal retry"),
        (storage / "hub_stats/view.rs", "identity(&head, &creator, origin)", "identity(collection, &creator, origin)",
         ("hub_rules", cases + "suite2_directory_survives_lost_replies_and_roster_changes"),
         "older roster totals still visible"),
        (exchange, "bytes[5] == MIN_CLIENT", "true",
         ("hub_rules", cases + "no_stats_without_current_opaque_directory"), "unsafe Stats publish"),
        (storage / "hub_stats/view.rs", 'FIRMWARE_STATE, format_args!("newt-hub.nhs"), 2 * SECTOR',
         'super::FIRMWARE_STATS, format_args!("sbd1d1d1d1d1d1d.nrs"), 8 * SECTOR',
         ("hub_rules", cases + "x3_and_a4_merge_offline_once_without_writeback"), "merged data entered local records"),
        (router, '    #[cfg(feature = "hub")]\n    if name == crate::reading_stats_sync::lineage::NAMESPACE',
         '    if name == crate::reading_stats_sync::lineage::NAMESPACE',
         ("core_off", "reading_state_namespace::tests::lineage_only_routes_with_hub"), "Stats lineage gate"),
    ]


def history_controls(rust):
    """The other Newts' months: nothing counts twice, every view and the Sleep
    screen read them, and a copy that cannot be trusted shows none."""
    storage = rust / "native-storage/src"
    exchange = storage / "hub_history_pass.rs"
    overlay = rust / "core/src/reading_stats_peer.rs"

    def of(case):
        return "hub_rules", f"one_book::history::{case}"

    clean = of("a_clean_newt_shows_the_whole_history_after_one_sync")
    copied = of("a_copied_card_counts_shared_reading_once")
    imports = of("shared_imports_count_once_and_reach_a_clean_newt")
    damaged = of("a_damaged_missing_or_foreign_copy_leaves_local_history")
    cuts = of("every_card_cut_shows_whole_history_or_local_and_recovers")
    repeat = of("repeat_syncs_fetch_no_month_and_write_nothing")
    told = of("history_is_reported_synced_only_when_every_part_finished")
    unread = of("history_the_card_cannot_read_is_not_reported_synced")
    directory = storage / "hub_stats_pass.rs"
    slept = of("a_synced_newt_sleeps_with_the_streak_stats_shows")
    table = rust / "core/src/reading_stats_books.rs"
    scan = rust / "core/src/reading_history/books.rs"
    books = storage / "hub_books_pass.rs"
    copy = storage / "hub_stats/books.rs"
    unusable = of("books::a_table_that_cannot_be_used_hides_nothing_else")
    return [
        # Accept any HTTP 200, including a conflict. The directory still has
        # read-back, so a damaged reply after a real write catches that case.
        *[(directory, "_ => Err(Outcome::Unconfirmed),", "_ => Ok(digest),", of("receipts::" + case), message)
          for case, message in (
              ("summary_requires_a_commit_receipt", "Summary Conflict reported Synced"),
              ("month_requires_a_commit_receipt", "Month Conflict reported Synced"),
              ("buckets_require_a_commit_receipt_before_publishing_the_tag", "Buckets Conflict reported Synced"),
              ("directory_requires_a_commit_receipt_even_with_readback", "Directory Malformed reported Synced"),
          )],
        (directory, "Ok(client::Outcome::Committed(hash)) if hash == digest", "Ok(client::Outcome::Committed(_))",
         of("receipts::summary_requires_a_commit_receipt"), "Summary WrongDigest reported Synced"),
        # Sync says that the reading is synced only from these.
        (storage / "hub_one_book.rs", "room, stats::Purpose::Sync).is_ok();", "room, stats::Purpose::Sync).is_ok() || true;",
         told, "cut after"),
        (directory, "if sync && lineage.is_none() { return Err(Outcome::Unsaved); }",
         "if sync && lineage.is_none() { return Ok(()); }", told, "no shared history on this card"),
        (exchange, "if own == Own::Current && pass.work.whole", "if pass.work.whole", told, "the ledger went back"),
        (directory, "if sync && !(history && whole)", "if sync && !whole",
         ("hub_rules", "one_book::stats::x3_and_a4_merge_offline_once_without_writeback"), "Suite 1 totals without the months"),
        ([(directory, "if sync && !(history && whole)", "if sync && !history"),
          (exchange, "work.whole &= hub_stats::load_imports(", "let _ = hub_stats::load_imports(")],
         None, None, unread, "an unreadable CrossPoint import"),
        (exchange, "*whole &= load == StatsLoad::Absent", "*whole &= true", unread, "an unreadable month"),
        (exchange, " && number != oldest && number != newest;", ";", unread, "an unreadable missing first month"),
        (directory, "place.short = (0..2).any(|i| sent[i] < through[i]);",
         "place.short = peers == [0; 2] && (0..2).any(|i| sent[i] < through[i]);",
         ("hub_rules", "one_book::stats::peer_reading_survives_eviction_and_repeat_sync"),
         "another Newt's reading hid reading that never reached the Hub"),
        (directory, "if id == origin || shared.is_some() { sent[i]", "if true { sent[i]",
         ("hub_rules", "one_book::stats::an_evicted_original_does_not_vouch_for_a_copy"),
         "stood in for a hand-off that never reached the Hub"),
        (directory, "let mut sent = legacy;", "let _ = legacy; let mut sent = own;",
         ("hub_rules", "one_book::stats::a_larger_legacy_of_another_newt_does_not_hide_a_lost_handoff"),
         "a larger legacy hid the lost hand-off"),
        (exchange, "self.work.whole &= ledger.newest_month() == MONTH_NONE", "let _ = ledger.newest_month() == MONTH_NONE",
         of("a_date_past_the_last_chunk_hides_no_other_month"),
         "a month the Hub has no place for was reported as synced"),
        (storage / "hub_one_book.rs", "stats::Purpose::Sync).is_ok();",
         "stats::Purpose::Sync).is_ok(); if (card.lost)() { return Outcome::CardLost; }",
         of("a_card_lost_during_history_keeps_the_place_confirmed"), "the settled place was dropped"),
        (storage / "hub_stats.rs", "*whole &= answer.is_some();", "let _ = &whole;",
         of("one_card_fault_never_reports_wrong_history_synced"), "failed stat"),
        (directory, "whole &= !place.short;", "",
         ("hub_rules", "one_book::stats::missing_oldest_handoff_falls_back_to_local_all_time"),
         "reading that never reached the Hub was reported as synced"),
        (exchange, "ledger.books_finished() == 0)", "ledger.books_finished() != u16::MAX)",
         of("a_finished_book_without_reading_waits_for_the_first_reading"),
         "an unsent finished book was reported as synced"),
        ([(exchange, "if me && !kept { continue; }", ""), (exchange, "if any && !me {", "if any {")],
         None, None, clean, "read-return delta"),
        (exchange, "self.work.apply(SHARED, REST, u32::max);", "self.work.apply(SHARED, REST, u32::saturating_add);",
         copied, "copied reading, synced first"),
        (exchange, "self.work.apply(REST, ONE, u32::saturating_sub);", "", copied, "copied reading, synced first"),
        (exchange, "if let Some(me) = self.place.me && self.part(me, BEFORE, chunk, REST)? {", "if false && let Some(me) = self.place.me && self.part(me, BEFORE, chunk, REST)? {", copied, "copied reading, synced first"),
        (exchange, "self.raise(me, BEFORE, chunk)?;", "",
         of("reading_dated_before_the_history_began_still_arrives"), "left == right` failed: None"),
        (exchange, "if base.is_some() { return Ok(Some(cut)); }", "",
         of("a_first_sync_cut_short_keeps_where_the_history_began"), "cut after"),
        (exchange, "if published.is_none() && fence", "if row == Row::default() && fence",
         of("first_dated_reading_of_a_paired_newt_is_its_own"), "dated reading"),
        (exchange, " || self.origin(index) == [0; 16] {", " {",
         of("a_row_newer_than_the_directory_waits_for_its_origin"), "the history was not confirmed"),
        (exchange, "let last = row.end.max(end);", "let last = end;",
         of("reading_on_a_restored_older_card_still_arrives"), "restored card, day"),
        (exchange, "if self.holds(chunk + 1, made_from) { continue; }", "",
         repeat, "only the shared counts are read"),
        (overlay, "if (mine.seconds, mine.pages) <= rank(import) { return; }",
         "let mut all = *mine; all.seconds += rank(import).0; let mine = &all;", imports, "imports added up"),
        (exchange, "if (!me || held & 1 << index != 0) && row", "if !me && row",
         of("a_card_restored_from_before_it_was_copied_counts_each_day_once"), "restored card read"),
        (exchange, "dated_pages = dated_pages.saturating_add(month.pages);", "dated_pages = u32::MAX;",
         of("undated_pages_before_the_first_sync_stay_out_of_the_months"), "undated pages"),
        (exchange, "if version.is_none() && divides { return Err(Outcome::Refused); }", "",
         of("a_missing_record_never_turns_earlier_reading_into_own"), "months the Hub withheld were reported as synced"),
        (storage / "hub_stats/months.rs", " || !beside(first, origin) {", " {",
         of("a_copy_made_beside_another_history_stays_out"), "replaced statistics"),
        (overlay, " || counts[COLLECTION..IMPORTED] != *collection", "", damaged, "another collection's reading"),
        (overlay, "(crc32(&page[..CHECK]) == get32(page, CHECK)).then(|| get32(page, 0))", "Some(get32(page, 0))",
         damaged, "damage at"),
        (overlay, "signature(counts) != Some(chain(whole, crc32(&counts[BODY..CHECK])))", "signature(counts).is_none()",
         cuts, "torn history after cut"),
        (overlay, "if status.is_error() || !self.month(number, &mut month) { return status; }", "return status;",
         clean, "clean Newt after one Sync"),
        (overlay, "let all = self.ledger(local);\n        let number =", "let all = *local;\n        let number =",
         clean, "clean Newt after one Sync"),
        (overlay, "if !self.present() || !self.today.trusted() { return; }", "",
         of("sleep_asks_for_shared_reading_only_when_peers_can_change_it"), "no peers"),
        (overlay, "(extras.days, extras.streak) = (week.days, week.streak);", "let _ = week;", slept, "the week alone"),
        (overlay, "if choices.week {", "if choices.week && choices.habit {", slept, "the week alone"),
        (overlay, "let known = !status.is_error();", "let known = true;", slept, "an unusable import"),
        (overlay, "if known { self.larger_import(&mut import); }", "",
         of("shared_imports_count_once_and_reach_a_clean_newt"), "days imported on one Newt"),
        (overlay, "known &= !detect_ledger_rollback(&all, CivilDate::from_clock(self.today), Some(import));", "",
         of("sleep_counts_no_streak_beside_reading_after_today"), "reading after today"),
        (overlay, "known = older.all(|number| self.readable(local, number, &mut month, archive));", "",
         of("sleep_counts_no_streak_beside_an_older_month_it_cannot_read"), "October is gone"),
        (overlay, "            extras.week = true;\n", "", slept, "unreadable only at first"),
        (overlay, "            extras.streak = 0;\n", "", slept, "a ledger lost since"),
        (overlay, "if back == 0 { seconds = seconds.saturating_add(unsaved_today); }", "", slept, "the week alone"),
        (overlay, "if took > 0 && self.month != MONTH_NONE && month.month == self.month {", "if false {",
         of("copied_cards_reading_in_another_bucket_before_first_sync_keep_exact_buckets_and_habit"),
         "baseline morning and both night sessions preserved"),
        (overlay, "    if let Some(buckets) = buckets {\n        buckets.encode(&mut page[BUCKETS..]);\n    }",
         "    let _ = buckets;",
         of("crossink_v3_buckets_sync_to_clean_and_third_readers_with_idempotent_resync_and_recovery"),
         "preserved NHH1 CrossInk buckets"),
        (overlay, "out.consistent_with(get32(import, 0), origin).then_some(out)", "Some(out)",
         of("crossink_v3_buckets_sync_to_clean_and_third_readers_with_idempotent_resync_and_recovery"),
         "corrupt NWI1 buckets must fail closed"),
        (exchange, "Err(err) if Self::optional_refused(&err) => return Ok(None),",
         "Err(err) if false && Self::optional_refused(&err) => return Ok(None),",
         of("crossink_v3_buckets_sync_to_clean_and_third_readers_with_idempotent_resync_and_recovery"),
         "the history was not confirmed"),
        (exchange, "        let Some(buckets) = self.work.buckets else {\n            if import_changed || self.resolve_import_buckets()?.is_none() {\n                put32(&mut self.work.summary, IMPORT_TAG, 0);\n            }\n            return Ok(());\n        };",
         "        let Some(buckets) = self.work.buckets else {\n            return Ok(());\n        };",
         of("crossink_v3_buckets_sync_to_clean_and_third_readers_with_idempotent_resync_and_recovery"),
         "cleared stale tag must restore 1-read idle sync"),
        (exchange, "            if import_changed || self.resolve_import_buckets()?.is_none() {\n                put32(&mut self.work.summary, IMPORT_TAG, 0);\n            }",
         "            put32(&mut self.work.summary, IMPORT_TAG, 0);",
         of("optional_nwi1_refusals_cuts_and_all_zero_buckets_keep_history_working"),
         "identical bucketless import must preserve valid peer NWI1 tag without rewriting NWS2"),
        (exchange, "self.id(&[b\"newt-stats-imp-1\\0\", &self.head.collection, &tag.to_le_bytes()])",
         "let _ = tag; self.id(&[b\"newt-stats-imp-1\\0\", &self.head.collection])",
         of("crossink_v3_buckets_sync_to_clean_and_third_readers_with_idempotent_resync_and_recovery"),
         "expected cut between NWI1 and NWS2"),
        (exchange, "            Err(err) if Self::optional_refused(&err) => return Ok(()),\n            Err(err) => return Err(err),\n        };",
         "            Err(err) if false && Self::optional_refused(&err) => return Ok(()),\n            Err(err) => return Err(err),\n        };",
         of("optional_nwi1_refusals_cuts_and_all_zero_buckets_keep_history_working"),
         "the history was not confirmed"),
        (exchange, "                Err(err) if Self::optional_refused(&err) => return Ok(()),\n                Err(err) => return Err(err),\n            }",
         "                Err(err) if false && Self::optional_refused(&err) => return Ok(()),\n                Err(err) => return Err(err),\n            }",
         of("optional_nwi1_refusals_cuts_and_all_zero_buckets_keep_history_working"),
         "refused NWI1 create must not block reading history"),
        (exchange, "        // Clear any prior winner's or stale tag before attempting optional publish\n        // so every refused/mismatched early exit commits cleanly without a stale tag.\n        put32(&mut self.work.summary, IMPORT_TAG, 0);",
         "",
         of("optional_nwi1_refusals_cuts_and_all_zero_buckets_keep_history_working"),
         "cleared tag must keep idle sync at 1 read"),
        ([(exchange, "        // Resolve optional buckets before storing any month page so a transient\n        // fetch error leaves the card's previous complete `NHH1` intact.\n        let buckets = self.resolve_import_buckets()?;\n",
           ""),
          (exchange, "        self.others(None)?;\n",
           "        let buckets = self.resolve_import_buckets()?;\n        self.others(None)?;\n")],
         None, None,
         of("optional_nwi1_refusals_cuts_and_all_zero_buckets_keep_history_working"),
         "tore existing NHH1"),
        (exchange, "            if self.room.turn.bucket[..head.len()] != head { return Ok(()); }",
         "            if self.room.turn.bucket[..head.len()] != head { self.room.turn.bucket.fill(0); self.room.turn.bucket[..head.len()].copy_from_slice(&head); self.send(&id, base.as_ref())?; }",
         of("optional_nwi1_refusals_cuts_and_all_zero_buckets_keep_history_working"),
         "must not overwrite unexpected/future NWI1"),
        (overlay, "total_ok && (ps != 0 || ws != 0) && ps <= cap && ws <= cap",
         "total_ok && ps <= cap && ws <= cap",
         of("optional_nwi1_refusals_cuts_and_all_zero_buckets_keep_history_working"),
         "all-zero v3 must not write NWI1"),
        (exchange, "&& !matches!(L::status(failure), Some(408 | 429)),",
         "&& true,",
         of("optional_nwi1_refusals_cuts_and_all_zero_buckets_keep_history_working"),
         "transient 429 on NWI1 create must not report synced"),
        (overlay, "if origin == ImportOrigin::CrossPoint { return false; }",
         "if origin != ImportOrigin::CrossInk { return false; }",
         of("optional_nwi1_refusals_cuts_and_all_zero_buckets_keep_history_working"),
         "Both origin must deliver CrossInk buckets"),
        (overlay, "if peer_import {\n            if let Some(b) = self.import_buckets() { out = b.weekdays(); }\n        } else {",
         "if false && peer_import {\n            if let Some(b) = self.import_buckets() { out = b.weekdays(); }\n        } else {",
         of("crossink_v3_buckets_sync_to_clean_and_third_readers_with_idempotent_resync_and_recovery"),
         "peer weekdays must ignore smaller local copy"),
        (overlay, "if out == [0; 7] {\n                if let Some(b) = self.peer_buckets_for(history) { out = b.weekdays(); }\n            }",
         "if false && out == [0; 7] {\n                if let Some(b) = self.peer_buckets_for(history) { out = b.weekdays(); }\n            }",
         of("optional_nwi1_refusals_cuts_and_all_zero_buckets_keep_history_working"),
         "bucketless reader with identical import must use preserved peer weekdays"),
        (overlay, "if out == [0; 4] {\n            if let Some(b) = self.peer_buckets_for(history) {",
         "if false && out == [0; 4] {\n            if let Some(b) = self.peer_buckets_for(history) {",
         of("optional_nwi1_refusals_cuts_and_all_zero_buckets_keep_history_working"),
         "bucketless reader with identical import must use preserved peer periods"),
        (overlay, "None => ([0; 4], 0, history.origin != ImportOrigin::CrossPoint),",
         "None => ([0; 4], 0, false),",
         of("crossink_v3_buckets_sync_to_clean_and_third_readers_with_idempotent_resync_and_recovery"),
         "absent peer CrossInk buckets must suppress CrossInk note"),
        (exchange, "Outcome::Refused | Outcome::Rotation => true,",
         "Outcome::Refused => true,",
         of("optional_nwi1_refusals_cuts_and_all_zero_buckets_keep_history_working"),
         "the history was not confirmed"),
        (exchange, "if bytes[..8] != IMPORT_MAGIC { return Ok(None); }",
         "if false && bytes[..8] != IMPORT_MAGIC { return Ok(None); }",
         of("crossink_v3_buckets_sync_to_clean_and_third_readers_with_idempotent_resync_and_recovery"),
         "bad NWI1 magic must fail closed"),
        (exchange, "Ok(ImportBuckets::decode(&bytes[8..], import).filter(|b| b.tag(import) == tag))",
         "Ok(ImportBuckets::decode(&bytes[8..], import))",
         of("crossink_v3_buckets_sync_to_clean_and_third_readers_with_idempotent_resync_and_recovery"),
         "NWI1 payload with mismatched tag must fail closed"),
        # The shared table of books.
        (table, "if speaker.fresh || !ends {", "if speaker.fresh {",
         of("books::a_book_marked_unread_leaves_every_newt_and_can_be_finished_again"), "after session 7"),
        (books, "speaker.before |= u32::from(", "speaker.before |= 0 * u32::from(",
         of("books::a_copied_card_counts_its_books_once_and_takes_back_its_own"), "a former origin's finish stayed"),
        (books, "self.work.spoken = spoken;", "let _ = spoken;",
         of("books::a_book_on_two_newts_counts_once"), "a book on two Newts"),
        (table, "all - i32::from(row.marks & mine != 0)", "all",
         of("books::a_book_on_two_newts_counts_once"), "a book on two Newts"),
        (exchange, "if self.work.spoken & 1 << index != 0 {", "if self.work.spoken != 0 {",
         of("books::finishes_from_older_firmware_still_count"), "a count without its book"),
        (table, "if known(day) { day } else { DAY_UNDATED }", "if known(day) { day } else { 9831 }",
         of("books::a_newt_without_the_books_counts_what_another_started_and_finished"), "books without a day"),
        (scan, " || facts.first_day == DAY_UNDATED)", ")",
         of("books::a_newt_without_the_books_counts_what_another_started_and_finished"), "books without a day"),
        (scan, "self.finished_elsewhere(finished);", "",
         of("books::a_newt_without_the_books_counts_what_another_started_and_finished"), "another Newt's books"),
        (table, "{ row.marks |= IMPORTED; }", "{}",
         of("books::a_book_finished_before_newt_stays_out_of_every_count"), "finished before Newt"),
        (books, " && self.table().valid())", ")", unusable, "magic: reported as synced"),
        (books, "Err(error) if Self::optional_refused(&error) => return Ok(false),", "",
         unusable, "sealed bytes: the counts alone"),
        (books, "self.work.used >= Books::count(tag) && ", "",
         unusable, "missing: reported as synced"),
        (books, "        self.work.whole = false;\n        self.read_copy();", "        self.read_copy();",
         unusable, "magic: reported as synced"),
        (books, "let mut live = held[0] != tag\n", "let mut live = true || held[0] != tag\n",
         of("books::repeat_syncs_of_books_read_one_record_and_write_nothing"), "an idle Sync read the table"),
        (table, "u32::from(row != was) << (n / ROWS)", "u32::from(!speaker.fresh || row != was) << (n / ROWS)",
         of("books::repeat_syncs_of_books_read_one_record_and_write_nothing"), "nothing new still read the table"),
        (copy, "books.digest() == tag", "tag != 0",
         of("books::a_damaged_copy_on_the_card_is_not_shown_and_comes_back"), "an older page was shown"),
        (copy, "_ => whole = false,", "_ => {}",
         of("books::a_card_that_cannot_read_its_books_says_so_and_takes_nothing_back"),
         "books it could not read were reported synced"),
        (books, "Err(error) if Self::optional_refused(&error) => return Ok(self.keep_books()),",
         "Err(error) if Self::optional_refused(&error) => {}",
         unusable, "refused write: reported as synced"),
        (books, "Err(error) => return Err(error),\n                }",
         "Err(_) => {}\n                }",
         of("books::a_table_that_changed_underneath_is_not_written_over"), "a lost race was reported synced"),
        (table, " && row.marks >> DATED_BY < ORIGINS", "", unusable, "bad row: reported as synced"),
        (books, "self.work.used >= Books::count(tag)", "(self.work.used != 0 || tag == 0)",
         of("books::a_table_that_lost_a_later_part_is_left_alone"), "a table without its end was reported synced"),
        (books, "copy::BEGUN, page) != Some(!tag)", "copy::BEGUN, page) == Some(tag)",
         of("books::a_finish_from_a_cut_sync_is_taken_back"), "the finish of a cut Sync came back"),
        (books, "copy::BEGUN, !tag).is_ok()", "copy::BEGUN, tag).is_ok()",
         of("books::a_finish_from_a_cut_sync_is_taken_back"), "the cut is still not settled"),
        (books, "fresh: self.table().spoken() & 1 << me == 0", "fresh: self.work.row(me).is_none()",
         of("books::a_moved_card_takes_back_its_own_when_the_first_table_was_refused"),
         "the retry left the former origin's finish"),
        (copy, 'name: "newt-hub.nht"', 'name: "newt-hub.nhe"', of("books::files_beside_the_copy_stay_as_they_are"),
         "the enrollment was written over"),
        (exchange, "        self.store_books();\n", "        self.store_books();\n        if self.work.books[0] == 0 { return Err(Outcome::Unconfirmed); }\n",
         of("books::files_beside_the_copy_stay_as_they_are"), "the months stopped with the books"),
        (table, "{ row == Row::default() }", "{ true }", unusable, "finish without a book: reported as synced"),
        (table, "\n                    && self.find(row.key) == Some((n, true))", "", unusable, "book twice: reported as synced"),
        (table, "if speaker.fresh { mine | speaker.before } else { mine }", "mine",
         of("books::a_copied_card_counts_its_books_once_and_takes_back_its_own"), "a former origin's finish stayed"),
        (table, " && row.marks & IMPORTED == 0", "",
         of("books::a_book_finished_before_newt_stays_out_of_every_count"), "finished before Newt and again"),
        (exchange, "        if self.work.spoken & 1 << index != 0 { out.bucket_seconds[2..].copy_from_slice(&counts); }", "        if self.work.spoken & 1 << index != 0 { out.bucket_seconds[..2].fill(0); }",
         of("books::a_copy_on_older_firmware_adds_no_finish_twice"), "a copy on older firmware, early false, 8"),
        (books, "looks == 0 || ", "", of("books::a_hub_that_shows_an_old_table_ends_the_sync"),
         "the Sync does not end"),
        (table, "        self.spoken() & !FINISHED == 0\n", "        true\n", unusable,
         "unknown origin: reported as synced"),
        (books, " && finished >= ledger.books_finished().into()", "",
         of("books::a_finish_whose_book_is_lost_stays_in_the_count"), "a finish without its book, repaired false"),
        (books, "facts.end_day != DAY_UNKNOWN && ", "",
         of("books::a_finish_whose_book_is_lost_stays_in_the_count"), "a finish without its book, repaired true"),
        (books, "if !all { spoken &= !speaker.before; }", "if !all {}",
         of("books::a_moved_card_that_lost_a_book_hides_no_finish"), "a moved card without all its books"),
        (books, "if !all { spoken &= !speaker.before; }", "spoken &= !speaker.before; if !all {}",
         of("books::a_moved_card_takes_back_its_own_when_the_first_table_was_refused"),
         "the retry left the former origin's finish"),
        (books, "get32(&self.work.summary, TAG), parts(", "self.work.books[0], parts(",
         of("books::an_older_copy_hides_no_newer_finish_without_the_table"), "an older copy beside newer rows"),
        (copy, " && books.valid()", "",
         of("books::a_damaged_copy_on_the_card_is_not_shown_and_comes_back"), "a newer copy was shown"),
        (books, "else { return (false, 0); };\n            speaker", "else { continue; };\n            speaker",
         of("books::a_lookup_that_fails_once_leaves_no_former_finish"), "failed and the finish stayed"),
    ]


def one_book_controls(rust):
    """One book's pass over the fake Hub: the roster's catch-up and when it
    asks the whole chain, the successor's signature, a write whose reply was
    lost, what Sync sends after a Stay, and the roster read that counts
    after a save."""
    one_book = rust / "native-storage/src/hub_one_book.rs"
    one_pass = rust / "core/src/hub_pass.rs"
    rules = rust / "core/src/hub_rules.rs"
    # The pinned crate's copy, beside the checkout's, where the signature is checked.
    verified = rust.parents[2] / "protocol/crates/hub-protocol/src/roster.rs"
    fake_hub = rust / "native-storage/tests/hub_rules/one_book.rs"

    def of(case):
        return "hub_rules", "one_book::" + case

    genesis = of("a_genesis_after_an_adopted_head_is_refused")
    whole = of("a_refused_suffix_asks_the_whole_chain_and_freezes_only_on_another_history")
    unconfirmed = of("a_roster_save_that_may_be_on_the_card_is_unconfirmed")
    retry = of("a_write_whose_reply_was_lost_is_settled_and_offered_as_written")
    stayed = of("a_stay_is_not_asked_again_until_a_newer_record")
    older = of("an_older_reading_record_is_never_sent_over_a_stay")
    unfound = of("a_place_this_reader_cannot_find_is_never_written_over")
    both = of("two_readers_who_both_stay_are_each_asked_once")
    back = of("a_reader_who_goes_back_sends_the_earlier_place")
    jump = of("a_jump_with_no_page_read_is_sent")
    only = of("only_a_refused_suffix_asks_the_whole_chain")
    parent = of("a_wrong_parent_suffix_asks_the_whole_chain_once")
    ten = of("the_whole_chain_is_asked_only_up_to_ten_saved_versions")
    signed = of("a_successor_is_adopted_only_with_its_authoritys_signature")
    again = of("a_whole_chain_read_is_not_asked_again")
    r3_resend = of("r3_kept_successor_is_resent_until_hub_advances_and_survives_forged_receipt")
    r3_bounds = of("r3_never_resends_when_two_behind_not_authority_or_after_forget")
    recovered = of("rollback::a_recovered_earlier_place_is_offered_the_hubs_and_never_sent")
    offline = of("rollback::a_later_place_reopened_without_a_turn_is_sent")
    vouched = of("rollback::an_earlier_place_is_sent_once_the_reader_vouches_for_it")
    unsent = of("rollback::an_unsent_press_vouches_only_for_its_own_place")
    roster = rust / "core/src/hub_roster_state.rs"
    issued = "issued.borrow().contains(&(*public, *digest, *signature))"
    slots = rust / "core/src/hub_slots.rs"
    reread = ("hub_roster_state", "a_read_after_a_save_is_that_save_only_where_it_chose")
    elsewhere = ("hub_roster_state", "another_roster_where_a_mirrored_freeze_ended_is_not_that_freeze")
    mirror = ("hub_roster_state", "a_mirror_holds_only_the_bytes_its_first_slot_confirmed")
    built = ("hub_roster_state", "a_change_is_built_only_on_the_bytes_its_slot_confirmed")
    unproven = "        if last && source.is_some_and(|from| read.finish() != *from.sum) {\n            return None;\n        }\n"
    chose = "self.chosen == Some(wrote.slot) && self.slots[wrote.slot].is_some_and(|intact| intact.sum == wrote.sum)"
    return [
        (one_book, "                _ => return Err(Outcome::Refused),\n            }\n            has_more = page.has_more;",
         "                _ => {}\n            }\n            has_more = page.has_more;", genesis, "a suffix came with a genesis"),
        (one_book, "if let Some(chain) = saved {\n                        fallback_whole = Some(chain);\n                        // Break out of this block to drop `room` borrow before `whole_chain`.\n                        break 'page;\n                    }",
         "if let Some(_chain) = saved {\n                        return Err(Outcome::Link(failure));\n                    }", whole, "the same chain proves nothing"),
        (one_book, "Some(row) if row != head => return Err(freeze(card, &sealed.collection, stored, work)),",
         "Some(row) if row != head => return Err(Outcome::Refused),", whole, "another history"),
        (one_book, "Saved::Unconfirmed => Outcome::Unconfirmed,", "Saved::Unconfirmed => Outcome::Unsaved,",
         unconfirmed, "an unsynced save"),
        (one_book, "        Ok(()) => Outcome::Frozen,\n        Err(outcome) => outcome,",
         "        Ok(()) | Err(_) => Outcome::Frozen,", unconfirmed, "a freeze that did not sync"),
        (one_pass, "            live.version.digest == own.digest\n                ||",
         "            false\n                ||", retry, "the live upload settles"),
        # A lost reply asked again: the Hub refuses it, and it still counts.
        (one_book, "                    Ok(Err(failure)) => return Outcome::Link(failure),\n",
         "                    Ok(Err(_)) => { let _ = sign.post(link, RECORD_CAS, &request, turn.bucket, "
         "&mut body[..], &mut reply[..]); }\n", retry, "the upload was sent again"),
        # Sync sends a place the reader moved to, and nothing older than the mark.
        (rules, "(1..1 << 31).contains(&record.sequence.wrapping_sub(mark.sequence))", "true", older,
         "the older record was sent"),
        (rules, "since(record, &mark.record) && (", "(", older, "the older record was sent after the answer"),
        (rules, "let owed = sends(&settled.record, self.book.parts().mark.as_ref());", "let owed = true;", unfound, "B's place was written over A's"),
        (rules, "let owed = sends(&settled.record, self.book.parts().mark.as_ref());", "let owed = true;", both, "asks of A and B"),
        (rules, "record.locator != mark.record.locator", "order(&record.locator) > order(&mark.record.locator)",
         back, "offered its own last place"),
        (one_pass, "!since(record, &mark.record))",
         "!since(record, &mark.record) || crate::hub_rules::order(&record.locator) < "
         "crate::hub_rules::order(&mark.record.locator))", stayed, "asked again after going back"),
        (rules, "Some(mark) => since(", "Some(mark) => record.forward_pages > 0 && since(", jump,
         "the jump was not sent"),
        # A restored earlier place needs this open's move or an earlier press;
        # a later one never does.
        (rules, " && (vouched || !earlier(&record, mark))", "", recovered,
         "a recovered checkpoint replaced the Hub place"),
        (one_pass, "behind(record, mark) || unvouched", "behind(record, mark)", recovered,
         "the Hub's place is not offered again"),
        (rules, "(vouched || !earlier(&record, mark))", "(vouched || mark.is_none())", offline,
         "the place read offline was not sent"),
        (rules, "passage.record.locator == record.locator && since(&record, &passage.record)",
         "passage.record == record", vouched, "the vouched earlier place was not sent"),
        (rules, "passage.record.locator == record.locator && since(&record, &passage.record)",
         "since(&record, &passage.record)", unsent, "another earlier place rode the press's vouch"),
        (rules, "let vouched = settled.navigated ||", "let vouched =", back, "offered its own last place"),
        (one_book, "Err(failure) if L::status(&failure) == Some(REFUSED) && first_page => {",
         "Err(failure) if L::status(&failure).is_some() && first_page => {", only, "a busy Hub asked the whole chain"),
        (one_book, "let length = link.post(CHALLENGE, &service.ask(), bucket).map_err(|failure| {\n"
         "            if L::status(&failure) == Some(REFUSED) { Outcome::UnknownNewt } else { Outcome::Link(failure) }\n"
         "        })?;",
         "let length = match link.post(CHALLENGE, &service.ask(), bucket) { Ok(length) => length, "
         "Err(failure) => return Ok(Err(failure)) };", only, "a failed challenge asked the whole chain"),
        (one_book, "Successor::Refused if saved.is_some() && first_page => {\n                        fallback_whole = Some(chain);\n                    }",
         "Successor::Refused if saved.is_some() && first_page => return Err(Outcome::Refused),", parent,
         "did not ask the whole chain once"),
        # A refusal in a chain read from genesis asks it again.
        (one_book, "Successor::Refused if saved.is_some() && first_page => {\n                        fallback_whole = Some(chain);\n                    }\n                    Successor::Refused => return Err(Outcome::Refused),",
         "Successor::Refused => { fallback_whole = Some(chain); }", again,
         "another parent: roster reads"),
        (one_book, "Outcome::Refused if saved.is_some() && first_page => {",
         "Outcome::Refused => {", again,
         "a tampered signature: roster reads"),
        # Cutover journal authentication applies before either publish or recovery.
        (rust / "native-storage/src/hub_removal/upgrade.rs",
         "    if !authentic { return None; }",
         "    if false && !authentic { return None; }",
         of("suite2::kind8_upgrade_with_recovery_paper_code_reentry_and_cold_boot_resume"),
         "substituted tag: publish"),
        ([(rust / "native-storage/src/hub_removal/upgrade.rs",
           "        if signature == &UNSIGNED { return None; }", ""),
          (rust / "native-storage/src/hub_removal/upgrade.rs",
           " || sig == &super::UNSIGNED", "")],
         None, None,
         of("suite2::kind8_upgrade_with_recovery_paper_code_reentry_and_cold_boot_resume"),
         "prepared relabelled signed: publish"),
        (rust / "native-storage/src/hub_removal/upgrade.rs",
         "newt_hub_protocol::ecdsa::verify::<P>(public, expected_head, sig) == Ok(true)",
         "{ let _ = (public, sig); true }",
         of("suite2::kind8_upgrade_with_recovery_paper_code_reentry_and_cold_boot_resume"),
         "already adopted: substituted signature: publish"),
        # Suite 2 pagination & downgrade-refusal negative controls.
        (rust.parents[2] / "protocol/crates/hub-protocol/src/client/roster.rs",
         "    if has_more && left == 0 {\n        return Err(Error::Invalid);\n    }",
         "    if false && has_more && left == 0 {\n        return Err(Error::Invalid);\n    }",
         of("suite2::paginated_roster_read_refuses_empty_has_more_loop_and_oversized_page"),
         "empty has_more=1 must stop immediately without looping"),
        (one_book, "            if page.remaining() > 1 {\n                return Err(Outcome::Refused);\n            }",
         "            if false && page.remaining() > 1 {\n                return Err(Outcome::Refused);\n            }",
         of("suite2::paginated_roster_read_refuses_empty_has_more_loop_and_oversized_page"),
         ">1 item page must fail closed"),
        ([(one_book, "                    if sealed.version == 0 && (state.suite() < min_suite || state.min_suite() < min_suite) {\n                        return Err(Outcome::Refused);\n                    }\n                    let change = Change::begin",
           "                    if false && sealed.version == 0 && (state.suite() < min_suite || state.min_suite() < min_suite) {\n                        return Err(Outcome::Refused);\n                    }\n                    let change = Change::begin"),
          (one_book, "                    if state.checkpoint().version >= sealed.version\n                        && (state.suite() < min_suite || state.min_suite() < min_suite)\n                    {\n                        return Err(Outcome::Refused);\n                    }\n                    let head = successor.head()",
           "                    if false && state.checkpoint().version >= sealed.version\n                        && (state.suite() < min_suite || state.min_suite() < min_suite)\n                    {\n                        return Err(Outcome::Refused);\n                    }\n                    let head = successor.head()"),
          (one_book, "                    } else if room.verified.as_ref().is_none_or(|s| s.suite() < min_suite || s.min_suite() < min_suite) {\n                        return Err(Outcome::Refused);\n                    }",
           "                    } else if false && room.verified.as_ref().is_none_or(|s| s.suite() < min_suite || s.min_suite() < min_suite) {\n                        return Err(Outcome::Refused);\n                    }")],
         None, None,
         of("suite2::suite2_min_suite_refuses_suite1_roster_and_suite1_wrap_while_v1_keeps_compatibility"),
         "min_suite=2 must refuse Suite 1 roster"),
        ([(one_book, "    if roster.suite() < min_suite || roster.min_suite() < min_suite {\n        return Err(());\n    }",
           "    if false && (roster.suite() < min_suite || roster.min_suite() < min_suite) {\n        return Err(());\n    }"),
          (one_book, "    if verified_wrap.suite().map_err(|_| ())? < min_suite {\n        return Err(());\n    }",
           "    if false && verified_wrap.suite().map_err(|_| ())? < min_suite {\n        return Err(());\n    }")],
         None, None,
         of("suite2::suite2_min_suite_refuses_suite1_roster_and_suite1_wrap_while_v1_keeps_compatibility"),
         "min_suite=2 must refuse classical Suite 1 wrap in open_epoch"),
        # R3 negative controls: removing keep-wraps, the exactly-one-behind guard,
        # the parent-authority guard, or dropping Role::Kept on an unsigned receipt must fail.
        (roster, "Role::Staged if heads == [chain.staged_head] => StepEdit::MarkKept,",
         "Role::Staged if heads == [chain.staged_head] => StepEdit::Clear,", r3_resend,
         "adopting staged S1 keeps wraps"),
        (one_book, "if u16::from(hub_version) + 1 == u16::from(saved.version())",
         "if u16::from(hub_version) < u16::from(saved.version())", r3_bounds,
         "two behind must stop before reading kept pieces"),
        (one_book, "&& hub_authority == Some(sign.credentials.device)",
         "&& true", r3_bounds,
         "non-authority must refuse"),
        ([(roster, "Roster::Known(chain) => chain.role == Role::Joining,",
           "Roster::Known(chain) => matches!(chain.role, Role::Joining | Role::Kept),"),
          (one_book, "    saved: &Chain,\n    stored: &Stored,\n    room: &mut Network<'_>,",
           "    saved: &Chain,\n    stored: &mut Stored,\n    room: &mut Network<'_>,"),
          (one_book, "        Ok(client::Outcome::Committed(head)) if head == *saved.head() => Ok(*saved),",
           "        Ok(client::Outcome::Committed(head)) if head == *saved.head() => {\n"
           "            let change = Change::settle(stored.roster()).ok_or(Outcome::Refused)?;\n"
           "            save(card, saved.collection(), stored, &change, work, "
           "#[cfg(feature = \"hub-adoption-bench\")] false)?;\n"
           "            Ok(*saved)\n"
           "        }")],
         None, None, r3_resend, "unsigned Committed receipt must not drop Role::Kept"),
        # The successor's signature: not checked, or checked over its parent's head.
        (verified, "if !(self.p256.verify)(&signer.signing, &head,", "if false && !(self.p256.verify)(&signer.signing, &head,",
         signed, "a tampered signature"),
        (verified, "if !(self.p256.verify)(&signer.signing, &head,", "if !(self.p256.verify)(&signer.signing, &parent.head,",
         signed, "the authority's signature"),
        # The fake Hub's signatures stand for the curve's only if each binds its key and its head.
        (fake_hub, issued, "issued.borrow().iter().any(|(_, head, issued)| (head, issued) == (digest, signature))",
         signed, "another member's key"),
        (fake_hub, issued, "issued.borrow().iter().any(|(key, _, issued)| (key, issued) == (public, signature))",
         signed, "a replayed signature"),
        (one_book, "if saved.version() > WHOLE_CHAIN {", "if saved.version() >= WHOLE_CHAIN {", ten,
         "10 saved versions"),
        (one_book, "if saved.version() > WHOLE_CHAIN {", "if saved.version() > WHOLE_CHAIN + 1 {", ten,
         "11 saved versions"),
        # The reread holds the save only on the slot it chose, with its checksum.
        (slots, chose, "self.chosen == Some(wrote.slot) && self.slots[wrote.slot].is_some()", elsewhere,
         "another roster where the Freeze ended"),
        (slots, chose, "self.slots[wrote.slot].is_some_and(|intact| intact.sum == wrote.sum)", reread,
         "a later save beside it"),
        (slots, "        wrote = Wrote { slot: 1 - target.slot, sum: copy.sum };\n", "", reread,
         "mirrored: the save's own record"),
        # A copy's source bytes are not checked against their slot's checksum.
        (slots, unproven, "", mirror, "the mirror is the Freeze"),
        (slots, unproven, "", built, "a Freeze, the newest body, once: the card holds the clean save"),
    ]

def manifest_controls(rust):
    live = rust / "native-storage/src/hub_live.rs"
    protocol = rust.parents[2] / "protocol/crates/hub-protocol/src"

    def case(name):
        return "hub_rules", "one_book::manifest::" + name

    return [
        (live,
         "row(card, stored, roster, previous)?.ok_or(Outcome::Refused)?;",
         "row::<L::Failure, N>(card, stored, roster, previous).map_err(|_| Outcome::Refused)?.ok_or(Outcome::Refused)?;",
         case("an_unreadable_rotation_parent_is_retryable"), "right: (Unsaved, 0)"),
        (protocol / "client/merkle.rs", "witness.row.book() != book || !witness.verify(root)",
         "witness.row.book() != book", case("a_migration_requires_its_inclusion_proof"), "right: (Refused, 1)"),
        (protocol / "client/merkle.rs", "right.is_some_and(|w| !w.verify(root))", "false",
         case("hub_absence_requires_authenticated_adjacent_neighbors"), "corrupt neighbor"),
        (protocol / "merkle.rs", "l.checked_add(1) == Some(r) && before < book && book < after",
         "l < r && before < book && book < after",
         case("hub_absence_requires_authenticated_adjacent_neighbors"), "nonconsecutive neighbors"),
        (live, "None | Some(408 | 429 | 500..=599) => Outcome::Unsaved",
         "None | Some(408 | 429 | 500..=599) => Outcome::Refused",
         case("withheld_migration_and_unavailable_evidence_are_distinct"), "right: (Unsaved, 1)"),
    ]


def stay_controls(rust):
    """The demo's Stay: its offer closes only on a saved answer, and after an
    unconfirmed one nothing more is answered."""
    dispatch = rust / "reader-ui/src/dispatch.rs"
    stay = ("dispatch_hub", "stay_closes_the_offer_only_once_its_save_is_on_the_card")
    after = ("dispatch_hub", "after_an_unconfirmed_stay_nothing_is_answered_until_the_card_is_read_again")
    told = "an unconfirmed Stay is never shown as saved, nor as unsaved"
    return [
        (dispatch, "            ui.panel = ReaderPanel::StayUnconfirmed;\n", "", stay, told),
        (dispatch, "Some(Answered::Saved(Saved::Saved(())) | Answered::Ready) => {",
         "Some(Answered::Saved(Saved::Saved(()) | Saved::Unconfirmed) | Answered::Ready) => {", stay, told),
        (dispatch, "Action::Activate if ui.panel == ReaderPanel::StayUnconfirmed => {",
         "Action::Activate if false => {", after, "Activate closes it"),
        (dispatch, "let rows = if ui.panel == ReaderPanel::Offer { 2 } else { 1 };",
         "let rows = if ui.panel == ReaderPanel::Offer { 2 } else { 2 };", after, "Next answers an offer"),
    ]


def desk_controls(rust):
    """A sitting's moves, the lent layout and the frame's return."""
    desk = rust / "core/src/hub_desk.rs"
    one_pass = rust / "core/src/hub_pass.rs"
    loan = rust / "native-storage/src/hub_loan.rs"
    records = rust / "native-storage/src/hub_records.rs"
    restored = rust / "reader-ui/src/restored_loan.rs"
    slots = rust / "core/src/hub_slots.rs"
    lent = rust / "salamander/sdk-heap/src/lent.rs"

    def of(case):
        return "hub_rules", "desk::" + case

    sends = of("a_turn_sends_only_the_envelope_it_saved")
    once = of("a_saved_upload_is_sent_once_as_it_is")
    opened = of("a_turn_uses_only_a_record_that_opened")
    go = of("go_ends_exactly_the_offer_it_was_asked_about")
    stay = of("stay_answers_only_the_offer_it_was_asked_about")
    prompt = of("a_prompt_retires_an_offer_of_the_shown_place")
    press = of("a_press_saves_the_shown_place_once")
    again = of("a_turn_reads_again_after_the_cipher")
    reread = of("another_devices_upload_ends_and_the_hub_is_read_again")
    reread_once = of("the_hub_is_read_again_once_in_a_pass")
    layout = of("the_loan_holds_every_part_apart")
    value = of("a_lent_value_fits_wherever_the_loan_starts_and_leaves_zeros")
    back = "restored_loan", "every_way_out_of_the_loan_restores_the_page"
    same_offer = "        Asked::new(wire, offer, rival) == *asked\n"
    any_offer = "        let _ = (wire, offer, rival);\n        true\n"
    return [
        # Nothing more is decided over the reply that ended another reader's upload.
        (desk, "            if clears {", "            if false {", reread, "right: Again"),
        (one_pass, "fn clears(&self) -> bool {\n        matches!(self, Self::Dropped)\n    }",
         "fn clears(&self) -> bool {\n        false\n    }", reread, "right: Again"),
        # Once in a pass: a second one stays on the card.
        (one_pass, "if self.cleared { Next::Done(Ended::Unsettled) } else { Next::Save(Edit::Dropped) };",
         "Next::Save(Edit::Dropped);", reread_once, "right: Done(Unsettled)"),
        (desk, "                pass.cleared();\n", "", reread_once, "right: Done(Unsettled)"),
        # Only an end that held is the pass's one.
        (desk, "            if let Err(unsaved) = self.save(held, sector).held() {\n                return Sat::Ended(Turn::Unsaved(unsaved));",
         "            if clears {\n                pass.cleared();\n            }\n"
         "            if let Err(unsaved) = self.save(held, sector).held() {\n                return Sat::Ended(Turn::Unsaved(unsaved));",
         reread, "the end that did not hold was counted"),
        # Go ends the offer that was asked about, and takes a place already there.
        (desk, "asked.place.is_none_or(|place| place.text_model != text_model)\n            || ", "", go,
         "foreign model cannot land"),
        (desk, "there @ Held::Change(_) => return *self = there,", "Held::Change(_) => return,", go,
         "left: Refused"),
        (desk, same_offer, any_offer, go, "another offer"),
        (desk, same_offer, any_offer, stay, "another offer"),
        (desk, same_offer, "        let _ = (wire, rival);\n        offer.version.digest == asked.offer\n", stay, "another place"),
        (desk, same_offer, "        let _ = rival;\n        Asked::new(wire, offer, asked.rival) == *asked\n", stay, "a rival"),
        (desk, same_offer,
         "        Asked { gap: asked.gap, ..Asked::new(wire, offer, rival) } == *asked\n", stay, "a gap"),
        (desk, "Held::Change(_) => Prompted::Retired(self.save(&mut held, room.sector)),",
         "Held::Change(_) => Prompted::Nothing,", prompt, "right: Retired"),
        (desk, "Press::Ready(_) => return true,", "Press::Ready(_) => {}", press, "right: Ready"),
        (rust / "core/src/hub_rules.rs", "Progress { session_milliseconds: 0, counting_model: 0, ..record }",
         "durable(record)", press, "bound model-2"),
        # A turn saves before it sends, and sends what it saved, once.
        (desk, "            _ => {}\n        }\n        None",
         "            _ => {}\n        }\n        matches!(out, Out::Saved(_)).then_some(Sat::Ended(Turn::Send { length: 641, base: None }))",
         sends, "right: Parts"),
        # How a save ended leaves the turn as it was.
        (slots, "Self::Unconfirmed => Err(Saved::Unconfirmed),", "Self::Unconfirmed => Err(Saved::NotSaved),",
         sends, "right: Unsaved(Unconfirmed)"),
        (slots, "Self::NotSaved => Err(Saved::NotSaved),", "Self::NotSaved => Err(Saved::Unconfirmed),",
         sends, "right: Unsaved(NotSaved)"),
        (desk, "return Sat::Ended(Turn::Unsaved(unsaved));",
         "let _ = unsaved;\n                return Sat::Ended(Turn::Unsaved(Saved::NotSaved));",
         sends, "right: Unsaved(Unconfirmed)"),
        (desk, "out.copy_from_slice(envelope);", "", once, "assertion `left == right` failed"),
        (one_pass, "self.sent = Some(send.digest);", "", once, "sent twice"),
        (desk, "Record::Rotation => Err(Turn::Rotation),", "Record::Rotation => Err(Turn::Refused),",
         opened, "right: Rotation"),
        (desk, "                        return Turn::Refused;\n", "                        return Turn::Done(Ended::Current);\n",
         opened, "it did not open"),
        # What the cipher sealed is saved only over the record that asked for it.
        (desk, "self.place(&seal.plan()) != *place || ", "",
         again, "another place"),
        (desk, "                let out = Out::Sealed { place: self.place(&plan), envelope };",
         "                let out = Out::Sealed { place: [0; 32], envelope };", again, "the same"),
        # Nor is another upload sent, counted as sent, or left as if it were.
        (desk, "            Out::Saved(_) | Out::Sealed { .. } => return Turn::Unsealed,",
         "            Out::Saved(_) | Out::Sealed { .. } => {}", again, "another upload"),
        (desk, "            Out::Saved(_) | Out::Sealed { .. } => return Turn::Unsealed,",
         "            Out::Saved(_) | Out::Sealed { .. } => {\n                pass.sent(send);\n                return Turn::Unsealed;\n            }",
         again, "another upload: counted as sent"),
        (records, "u8::try_from(version).ok()?", "version as u8",
         of("a_heads_row_comes_from_the_roster_that_was_read"), "a version that wraps"),
        # No way out of a sitting leaves a place in plain text, and no loan
        # goes back with anything in it.
        (desk, "self.prefix.zeroize();", "", opened, "left the record"),
        (desk, "self.prefix.zeroize();", "", prompt, "a sitting was not wiped"),
        (desk, "        self.sector.zeroize();", "", opened, "left a sector"),
        (desk, "        self.sector.zeroize();", "", press, "a sitting was not wiped"),
        (desk, "self.bucket.zeroize();", "", opened, "Refused left the opened record"),
        (desk, "rest.zeroize();", "", once, "left an envelope"),
        (desk, "self.envelope.get_mut(self.upload..)", "self.envelope.get_mut(..0)", sends, "left an envelope"),
        (desk, "room.upload = length;", "", sends, "not the sealed envelope"),
        (desk, "room.upload = length;", "room.upload = length + 1;", once, "left an envelope"),
        (loan, "self.0.zeroize();", "", once, "the network loan was not wiped"),
        (loan, "self.0.zeroize();", "", stay, "the reading loan was not wiped"),
        (lent, "write_volatile(MaybeUninit::new(0)) };", "write_volatile(*byte) };", value, "the value was not wiped"),
        (lent, "if bytes.len() < lent_size::<T>() {", "if false {", value, "a byte short"),
        # The loan fits, and every part of it is there.
        (loan, "RECORD_BODY + BUCKET + MAX_ORDINARY_ENVELOPE + REPLY;", "RECORD_BODY + MAX_ORDINARY_ENVELOPE + REPLY;", layout,
         "the network layout does not fit"),
        (loan, "MAX_ORDINARY_ENVELOPE + REPLY;", "MAX_ORDINARY_ENVELOPE + REPLY + 1;", layout, "outside the loan"),
        (loan, "REPLY: usize = 24 * 1024;", "REPLY: usize = 24 * 1024 + 1;", layout, "right: 45032"),
        # The page is back after every loan, whole.
        (restored, "native, FRAME_BYTES, orientation)", "native, 4096, orientation)", back, "a page after a loan"),
        (restored, "let result = panel.with_parse(operation);",
         "let result = panel.with_parse(operation);\n    if result.is_err() {\n        return Ok(result);\n    }", back,
         "a page without a loan"),
        (restored, "Ok(false) => Err(Status::IoError),\n        Err(status) => Err(status),",
         "Ok(false) | Err(_) => Ok(result),", back, "a page that is not there"),
        # Nothing of the loan outlives it: the example must not compile.
        (restored, "|loan| &loan[0]);\n///     first.ok()?.ok().copied()", "|loan| loan[0]);\n///     first.ok()?.ok()",
         ("doc", r"\S*restored_loan.rs - .* - compile fail"), "marked `compile_fail`"),
    ]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("hub_source", type=Path)
    parser.add_argument("scratch_root", type=Path)
    parser.add_argument("cases", nargs="*", help="only the controls of these test cases")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    toolchain = root / ".toolchain/rust"
    with tempfile.TemporaryDirectory(prefix="hub-record-controls-", dir=args.scratch_root) as directory:
        tree = Path(directory)
        fw = tree / "worktrees/firmware"
        hub = tree / "protocol"
        listed = (controls(fw / "rust") + rule_controls(fw / "rust") + desk_controls(fw / "rust")
                  + reading_controls(fw / "rust") + one_book_controls(fw / "rust") + stats_controls(fw / "rust")
                  + history_controls(fw / "rust")
                  + manifest_controls(fw / "rust") + stay_controls(fw / "rust"))
        known = {control[3][1] for control in listed}
        unknown = sorted(set(args.cases) - known)
        if unknown:
            parser.error(f"unknown control cases: {', '.join(unknown)}; "
                         f"known cases: {', '.join(sorted(known))}")
        shutil.copytree(root / "rust", fw / "rust", ignore=shutil.ignore_patterns("target"))
        hub.mkdir()
        for name in ("Cargo.toml", "Cargo.lock"):
            shutil.copyfile(args.hub_source / name, hub / name)
        shutil.copytree(args.hub_source / "crates", hub / "crates")
        env = {**os.environ, "RUSTC": str(toolchain / "toolchain/bin/rustc"),
               "RUSTDOC": str(toolchain / "toolchain/bin/rustdoc"),
               "CARGO_NET_OFFLINE": "true", "CARGO_HOME": str(toolchain / "cargo-home")}
        hub_workspace.configure(root, fw / "rust", env, protocol_copy=hub)

        def run(harness, *rest):
            ui = harness in ("restored_loan", "doc", "dispatch_hub")
            package = (["newt-reader-ui", "--features", "hub-demo"] if harness == "dispatch_hub"
                       else ["newt-reader-ui"] if ui else ["newt-native-storage", "--features", "hub"])
            target = [f"--{harness}"] if harness in ("doc", "lib") else ["--test", harness]
            if harness == "core_off":
                package, target = ["newt-core"], ["--lib"]
            return subprocess.run(
                [str(toolchain / "toolchain/bin/cargo"), "test", "--offline", "--locked",
                 "--manifest-path", str(fw / "rust/Cargo.toml"), "--target-dir", str(tree / "target"),
                 "-p", *package, *target, *rest],
                cwd=fw, env=env, capture_output=True, text=True,
            )

        missed = []
        # Focused runs must still catch stale mutation anchors in the same suite.
        for entry in listed:
            edits = entry[0] if isinstance(entry[0], list) else [(entry[0], entry[1], entry[2])]
            for path, old, _ in edits:
                if path.read_text().count(old) != 1:
                    raise RuntimeError(f"{path.name}: expected exactly one mutation anchor {old!r}")
        for harness in ("core_off", "hub_book_state", "hub_roster_state", "hub_cutover", "hub_rules", "restored_loan", "doc", "dispatch_hub"):
            clean = run(harness)
            if clean.returncode != 0:
                raise RuntimeError(f"{harness} fails unbroken\n{clean.stdout}\n{clean.stderr}")
        if args.cases:
            listed = [control for control in listed if control[3][1] in args.cases]
        for entry in listed:
            edits = entry[0] if isinstance(entry[0], list) else [(entry[0], entry[1], entry[2])]
            (harness, case), assertion = entry[3], entry[4]
            originals = {}
            for path, _, _ in edits:
                if path not in originals:
                    originals[path] = path.read_text()
            try:
                for path, old, new in edits:
                    path.write_text(path.read_text().replace(old, new))
                # An example has no name to select, and the first must still pass.
                result = run(harness) if harness == "doc" else run(harness, case, "--", "--exact")
            finally:
                for path, text in originals.items():
                    path.write_text(text)
            # A control that does not compile proves nothing.
            caught = (re.search(rf"^test {case} \.\.\. FAILED$", result.stdout, re.MULTILINE)
                      and assertion in result.stdout)
            label_path, label_old, _ = edits[-1]
            print("PASS" if caught else "MISS", f"{label_path.name}: {case}: {label_old.strip()[:70]!r}", flush=True)
            if not caught:
                missed.append((label_path.name, label_old, case, assertion, result.stdout[-900:], result.stderr[-1200:]))
        for miss in missed:
            print(*miss, sep="\n", flush=True)
        if missed:
            raise SystemExit(f"{len(missed)} of {len(listed)} controls missed")
        print(f"PASS: {len(listed)} controls")


if __name__ == "__main__":
    main()
