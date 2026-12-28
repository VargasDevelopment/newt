// SPDX-License-Identifier: MIT

//! Shared crash-safe `NHC2` cutover engine (`Staging -> Prepared -> Signed ->
//! Publish`) used by both `kind = 2` device removal (`hub_remove`) and
//! `kind = 8` Suite 1 -> Suite 2 upgrade (`hub_upgrade`).
//!
//! One-way dependency: this module never imports `hub_remove` or `hub_upgrade`;
//! callers pass their progress and retry copy via `CutoverCopy`.
use super::*;
use newt_core::{
    hub_cutover::{self as journal, Frontier, Inventory, MAX_PACKAGE, Phase, STATE_BYTES, Work},
    hub_roster_state::Role,
    hub_slots::{Saved, SECTOR},
};
use newt_hub_protocol::{
    client::cutover::SavedCommit,
    crypto::RadioEntropy,
    device::seal::{CUTOVER_RECORD, open_cutover_key, seal_cutover_key},
    roster::P256,
    wire::Suite,
};
use newt_native_storage::{
    hub_cutover::cleanup_observations,
    hub_loan,
    hub_one_book::{
        Card,
        removal::{self, CutoverKind, LocalScan, PassCursor, Removal, upgrade::{self, SavedParent}},
    },
    hub_wire::Sha256,
    reading_state::FIRMWARE_STATE,
};
use newt_sdk_heap::Fixed;

const MAX_STALLED_PASSES: usize = 4;
const PROGRESS_PAINT_STEP: u32 = 256;

pub(super) struct Buffers<'a> {
    pub(super) key: &'a mut [u8; CUTOVER_RECORD],
    pub(super) package: &'a mut [u8],
}

pub(super) struct CutoverCopy {
    pub(super) prepare: &'static [u8],
    pub(super) staging: &'static [u8],
    pub(super) finishing: &'static [u8],
    pub(super) retry: &'static [u8],
    pub(super) stopped: &'static [u8],
    pub(super) roster_changed: &'static [u8],
    pub(super) refused: &'static [u8],
    pub(super) add_pending: &'static [u8],
    pub(super) other_pending: &'static [u8],
    pub(super) main_required: &'static [u8],
    pub(super) done: &'static [u8],
}

#[cfg(feature = "sim-trace")]
pub(super) fn trace(ui: &mut ModeUi<'_>, phase: &str) {
    use core::fmt::Write;
    let _ = writeln!(ui.bus.log, "Newt Hub cutover: {phase}");
    ui.trace_stack();
}

#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "shared cutover retry/result driver")]
pub(super) fn run_passes(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>,
    frame: &mut Frame, sdk: &mut Sdk, events: &mut Events<'_, '_>,
    retry: u8, retry_msg: &'static [u8], retry_req: crate::update_boot::UpdateModeRequest,
    again: Option<crate::update_boot::UpdateModeRequest>, label: &'static str,
    auto_retry_allowed: fn(&mut State, &mut Board<'_>, &mut Frame) -> bool,
    step: fn(
        &mut ModeUi<'_>, &mut State, &mut UpdateView<'_>,
        &mut Frame, &mut Sdk, &mut Events<'_, '_>,
    ) -> SetupResult<Option<&'static [u8]>>,
) -> ! {
    // `Ok(None)` ends a call at a durable phase change: a finished Signed
    // package or a frozen Prepared draft. The next call resumes from the card,
    // as a reboot would, with a buffer sized for the new phase. A fresh open
    // may first spend a call on the cleanup below.
    let mut result = Ok(None);
    for _ in 0..4 {
        result = step(ui, state, view, frame, sdk, events);
        // A fresh open of a screen that Done reopens cleans up a cutover this
        // Newt already adopted and goes on. A retry ends with the cleanup.
        if again.is_some() && retry == 0 && matches!(result, Err(message) if core::ptr::eq(message, CLEANED)) {
            result = Ok(None);
        }
        if !matches!(result, Ok(None)) { break; }
    }
    let result = result.and_then(|done| done.ok_or(retry_msg));
    #[cfg(feature = "sim-trace")]
    {
        ui.trace_stack();
        let _ = ui.trace_heap(label);
    }
    if retry < 3 && result == Err(retry_msg) && auto_retry_allowed(state, &mut ui.bus.board, frame) {
        app_power::delay_ms(1000 << retry);
        if crate::update_boot::request(&mut ui.bus.board, retry_req).is_ok() {
            update_mode::leave(ui, view, Some(frame), sdk, events, label);
        }
    }
    // Done after a finished cutover, or one stopped early, may open its
    // screen again; never after a failure, a changed roster or a cleanup.
    let again = again.filter(|_| result.is_ok());
    result_card(ui, view, frame, sdk, events, match result {
        Ok(message) | Err(message) => message,
    }, again)
}

/// Staging outcome shared by the network sessions of [`stage_and_freeze`].
struct Staging {
    staged: removal::Stage,
    /// Staging started from an empty journal and no pass has returned
    /// `Continue` yet, so a refusal can still end the cutover cleanly.
    pass_fresh: bool,
    frozen_draft: bool,
    aborted: bool,
}

#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "shared staging and freeze state machine")]
pub(super) fn stage_and_freeze(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, credentials: &DeviceCredentials,
    min_suite: Suite, at: &Checkpoint, removal: &Removal, target: [u8; 16],
    copy: &CutoverCopy, work: &mut Buffers<'_>, stored: &mut journal::Stored,
    mut confirm_legacy: Option<&mut dyn FnMut(&mut ModeUi<'_>, &mut State, &UpdateView<'_>, &mut Frame, &mut Events<'_, '_>) -> SetupResult<()>>,
    assemble: &mut dyn FnMut(
        &mut Board<'_>, &mut Frame, &mut dyn OnlinePorts,
        &mut newt_native_storage::reading_state::StateFacts,
        &Inventory, &Hash, &Hash, &Hash,
    ) -> bool,
) -> SetupResult<Option<&'static [u8]>> {
    let fresh = stored.phase() == Phase::Empty;
    check_enrollment(ui, state, view, frame, sdk, events, credentials, min_suite, at, fresh, copy)?;
    let id_key = &credentials.keys.as_ref().ok_or(copy.retry)?.id;
    // Borrow the scan in place: unwrapping it by value would hold two copies
    // of this frame's largest value across the network session.
    let local = scan_local_offline(state, &mut ui.bus.board, &at.collection, id_key, frame, fresh, stored);
    let local = local.as_ref().ok_or(copy.retry)?;
    if fresh && matches!(local, LocalScan::Refused) {
        return Err(copy.refused);
    }
    let sealing_key = state.cutover_key(sdk).ok_or(copy.retry)?;
    if fresh {
        prepare_fresh(ui, state, view, frame, sdk, events, &sealing_key, removal, target, copy, work, stored)?;
    }
    #[cfg(feature = "sim-trace")]
    trace(ui, "key saved");
    let key = open_cutover_key(&sealing_key, &at.collection, &removal.intent, &removal.core, work.key)
        .map_err(|_| copy.retry)?;

    let allow_legacy = confirm_legacy.is_some();
    let mut staging = Staging { staged: removal::Stage::Retry, pass_fresh: fresh, frozen_draft: false, aborted: false };
    paint(ui, frame, copy.staging, false);
    network_ui(ui, state, view, frame, sdk, events, NetworkScreen::Keep, &mut |board, parts, frame, joined, _, floor, facts| {
        stage_online(
            board, parts, frame, joined, floor, facts, credentials, min_suite, removal, &key,
            work.package, stored, local, allow_legacy, &mut staging,
        );
        if let removal::Stage::ReadyToAssemble { inventory, manifest_root } = &staging.staged {
            // TLS is CLOSED (`online(...)` returned and reclaimed `tls_frame`).
            staging.frozen_draft = assemble(
                board, frame, joined, facts, inventory, manifest_root, &sealing_key, &key,
            );
        }
    }).map_err(|_| copy.retry)?;

    if matches!(staging.staged, removal::Stage::LegacyFenceCheck)
        && let Some(confirm) = confirm_legacy.as_deref_mut()
    {
        confirm(ui, state, view, frame, events)?;
        paint(ui, frame, b"Checking previous removal...", false);
        staging.staged = removal::Stage::Retry;
        staging.aborted = false;
        network(ui, state, view, frame, sdk, events, NetworkScreen::Keep, &mut |board, frame, joined, _, floor, facts| {
            recover_legacy_online(
                board, frame, joined, floor, facts, credentials, min_suite, removal, &key, stored, &mut staging,
            );
        }).map_err(|_| copy.retry)?;
    }

    match staging.staged {
        removal::Stage::ReadyToAssemble { .. } if staging.frozen_draft => {}
        removal::Stage::AlreadyAborted | removal::Stage::RestartRequired => {
            if !state.cutover_finished(&mut ui.bus.board) { return Err(copy.retry); }
            return Ok(Some(copy.stopped));
        }
        removal::Stage::RosterChanged => {
            if !state.cutover_finished(&mut ui.bus.board) { return Err(copy.retry); }
            // Only a Sync reads the new roster, so Done must not reopen this list.
            return Err(copy.roster_changed);
        }
        removal::Stage::Abort(_) if staging.aborted => {
            if !state.cutover_finished(&mut ui.bus.board) { return Err(copy.retry); }
            return Ok(Some(copy.stopped));
        }
        removal::Stage::Refused if staging.pass_fresh => {
            if !state.cutover_finished(&mut ui.bus.board) { return Err(copy.retry); }
            return Err(copy.refused);
        }
        removal::Stage::BeginRefused => {
            if !state.cutover_finished(&mut ui.bus.board) { return Err(copy.retry); }
            return Err(copy.refused);
        }
        _ => return Err(copy.retry),
    };
    #[cfg(feature = "sim-trace")]
    trace(ui, "records staged");
    let _ = cleanup_observations_offline(&mut ui.bus.board);
    Ok(None)
}

/// Seal the epoch key for a fresh cutover, write the `Prepared` key record,
/// and reload `stored` from the card. Out of line so the reload's temporaries
/// are not live during staging and assembly.
#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit fresh cutover ports")]
fn prepare_fresh(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, sealing_key: &Hash, removal: &Removal,
    target: [u8; 16], copy: &CutoverCopy, work: &mut Buffers<'_>, stored: &mut journal::Stored,
) -> SetupResult<()> {
    paint(ui, frame, copy.prepare, false);
    let mut sealed = false;
    network(ui, state, view, frame, sdk, events, NetworkScreen::Keep, &mut |_, _, joined, _, _, _| {
        sealed = seal(joined, sealing_key, removal, work.key).is_some();
    })?;
    if !sealed { return Err(copy.retry); }
    let wrote = state.cutover(&mut ui.bus.board, |file| {
        match journal::prepare::<_, Sha256>(file, stored, &target, work.key, frame.first_chunk_mut()?) {
            Saved::Saved(wrote) => Some(wrote), _ => None,
        }
    }).ok_or(copy.retry)?;
    *stored = restore(state, &mut ui.bus.board, work, frame)
        .filter(|restored| restored.holds(wrote))
        .ok_or(copy.retry)?;
    Ok(())
}

/// Run TLS staging passes until the draft is ready to assemble or staging
/// stops, leaving the outcome in `staging.staged`. Out of line so the pass
/// cursor and progress state are not live during draft assembly.
#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit staging network ports")]
fn stage_online(
    board: &mut Board<'_>, parts: &mut crate::update_ui::Parts<'_, '_>, frame: &mut Frame,
    joined: &mut dyn OnlinePorts, floor: Option<&Floor>,
    facts: &mut newt_native_storage::reading_state::StateFacts,
    credentials: &DeviceCredentials, min_suite: Suite, removal: &Removal, key: &Hash,
    package: &mut [u8], stored: &mut journal::Stored, local: &LocalScan, allow_legacy: bool,
    staging: &mut Staging,
) {
    let mut cursor: Option<PassCursor> = None;
    let mut last_painted = 0u32;
    let mut prev_progress: Option<(u32, u32, u8)> = None;
    let mut stalled_passes = 0usize;
    let mut closing_probes = 0u8;
    loop {
        let pass_fresh = staging.pass_fresh;
        let pass = online(board, frame, joined, floor, credentials, |link, io, room, scratch, entropy| {
            let mut native = io.port();
            let mut card = Card {
                native: &mut native, facts, state: FIRMWARE_STATE,
                lost: newt_native_io::close_lost,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            // Write the outcome in place: returning it through `online` copies it
            // into every frame on the way out.
            staging.staged = removal::stage_batches::<_, _, SdkP256, _>(
                link, &mut card, credentials, min_suite, removal, key,
                room, scratch, package, entropy, stored, pass_fresh, local, &mut cursor,
            );
            Some(())
        });
        use crate::update_https::hub::HubFailure;
        match pass {
            Ok(Some(())) => {}
            Err(HubFailure::Trust(_) | HubFailure::OfficialTrust | HubFailure::Unverified) => {
                staging.staged = removal::Stage::Refused;
            }
            _ => staging.staged = removal::Stage::Retry,
        }
        match staging.staged {
            removal::Stage::Continue { staged: done, total } => {
                staging.pass_fresh = false;
                let progress = Some(cursor.as_ref().map_or((done, 0, 0), PassCursor::progress));
                if progress > prev_progress {
                    prev_progress = progress;
                    stalled_passes = 0;
                } else {
                    stalled_passes += 1;
                    if stalled_passes >= MAX_STALLED_PASSES {
                        staging.staged = removal::Stage::Retry;
                        return;
                    }
                }
                if done < total && (done.saturating_sub(last_painted) >= PROGRESS_PAINT_STEP
                    || (last_painted == 0 && done >= 64))
                {
                    let mut message = [0u8; 49];
                    let text = newt_device_ui::format_sync_progress(done, total, &mut message);
                    let _ = parts.paint_hub_progress(board, frame, text, true);
                    last_painted = done;
                }
            }
            removal::Stage::ProbeFence if stored.is_frontier() => {
                for _ in 0..2 {
                    let probed = online(board, frame, joined, floor, credentials, |link, io, room, scratch, entropy| {
                        let mut native = io.port();
                        let mut card = Card {
                            native: &mut native, facts, state: FIRMWARE_STATE,
                            lost: newt_native_io::close_lost,
                            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
                        };
                        staging.staged = removal::probe_unfenced::<_, _, SdkP256, _>(
                            link, &mut card, credentials, min_suite, removal, room, scratch, entropy,
                        );
                        Some(())
                    });
                    if !matches!(probed, Ok(Some(()))) {
                        staging.staged = removal::Stage::Retry;
                    }
                    if !matches!(staging.staged, removal::Stage::ProbeFence) {
                        return;
                    }
                }
                staging.staged = removal::Stage::Retry;
                return;
            }
            removal::Stage::ProbeFence if allow_legacy => {
                closing_probes += 1;
                if closing_probes >= 2 {
                    staging.staged = removal::Stage::LegacyFenceCheck;
                    return;
                }
            }
            removal::Stage::Abort(fence) => {
                staging.aborted = abort_online(board, frame, joined, floor, credentials, removal, &fence, stored);
                return;
            }
            _ => return,
        }
    }
}

/// Recover a confirmed legacy inline fence and begin its abort, leaving the
/// outcome in `staging`.
#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit legacy recovery network ports")]
fn recover_legacy_online(
    board: &mut Board<'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts, floor: Option<&Floor>,
    facts: &mut newt_native_storage::reading_state::StateFacts,
    credentials: &DeviceCredentials, min_suite: Suite, removal: &Removal, key: &Hash,
    stored: &mut journal::Stored, staging: &mut Staging,
) {
    let mut cursor: Option<PassCursor> = None;
    let mut legacy_progress: Option<(u32, u32, u8)> = None;
    loop {
        let recovered = online(board, frame, joined, floor, credentials, |link, io, room, scratch, entropy| {
            let mut native = io.port();
            let mut card = Card {
                native: &mut native, facts, state: FIRMWARE_STATE,
                lost: newt_native_io::close_lost,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            staging.staged = removal::recover_legacy_fence::<_, _, SdkP256, _>(
                link, &mut card, credentials, min_suite, removal, key, room, scratch, entropy, stored,
                &mut cursor,
            );
            Some(())
        });
        if !matches!(recovered, Ok(Some(()))) {
            staging.staged = removal::Stage::Retry;
        }
        if matches!(staging.staged, removal::Stage::Continue { .. }) {
            let progress = Some(cursor.as_ref().map_or((0, 0, 0), PassCursor::progress));
            if progress > legacy_progress {
                legacy_progress = progress;
                continue;
            }
            staging.staged = removal::Stage::Retry;
        }
        break;
    }
    if matches!(staging.staged, removal::Stage::LegacyBeginReady) {
        let began = online(board, frame, joined, floor, credentials, |link, io, room, scratch, entropy| {
            let mut native = io.port();
            let mut card = Card {
                native: &mut native, facts, state: FIRMWARE_STATE,
                lost: newt_native_io::close_lost,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            staging.staged = removal::begin_legacy_recovery::<_, _, SdkP256, _>(
                link, &mut card, credentials, min_suite, removal, key, room, scratch, entropy, stored,
            );
            Some(())
        });
        if !matches!(began, Ok(Some(()))) {
            staging.staged = removal::Stage::Retry;
        }
    }
    if let removal::Stage::Abort(fence) = staging.staged {
        staging.aborted = abort_online(board, frame, joined, floor, credentials, removal, &fence, stored);
    }
}

#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "shared cutover abort network call")]
fn abort_online(
    board: &mut Board<'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts,
    floor: Option<&Floor>, credentials: &DeviceCredentials, removal: &Removal,
    fence: &Hash, stored: &journal::Stored,
) -> bool {
    online(board, frame, joined, floor, credentials, |link, _, room, scratch, entropy| {
        removal::abort::<_, SdkP256, _>(link, credentials, entropy, removal, fence, room, scratch, stored)
    }).is_ok_and(|aborted| aborted.is_some())
}

/// Assemble the unsigned `CutoverCommit` draft (`kind = 2` removal when
/// `upgrade_plan` is `None`, or `kind = 8` Suite 2 upgrade when `Some(plan)`)
/// with TLS closed and freeze it directly into `NHC2` on SD card using lent
/// `frame` + `panel.with_parse` (ZERO heap).
#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit split framebuffer slices")]
pub(super) fn assemble_and_freeze(
    board: &mut Board<'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts,
    facts: &mut newt_native_storage::reading_state::StateFacts,
    credentials: &DeviceCredentials, min_suite: Suite, removal: &Removal,
    upgrade_plan: Option<&newt_hub_protocol::roster::UpgradePlan<'_>>,
    inventory: &Inventory, manifest_root: &Hash, sealing_key: &Hash, epoch_key: &Hash,
) -> bool {
    let Ok(mut entropy) = hub_entropy::open(joined) else { return false; };
    board.with_reader_io(|panel, io| panel.with_parse(|loan| {
        let loan = WipeSlice(loan);
        let mut native = io.port();
        let mut card = Card {
            native: &mut native, facts, state: FIRMWARE_STATE,
            lost: newt_native_io::close_lost,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        let draft_len = match upgrade_plan {
            None => removal::assemble_commit::<_, SdkP256, _>(
                &mut card, credentials, min_suite, removal, inventory, manifest_root,
                epoch_key, &mut entropy, frame, loan.0,
            ),
            Some(plan) => removal::upgrade::assemble_upgrade_commit::<_, SdkP256, _>(
                &mut card, credentials, min_suite, removal, plan, inventory, manifest_root,
                epoch_key, &mut entropy, frame, loan.0,
            ),
        };
        let Some(draft_len) = draft_len else { return false; };
        freeze_draft(&mut card, frame, &loan.0[..draft_len], removal, inventory, sealing_key, epoch_key)
    })).ok().and_then(Result::ok).unwrap_or(false)
}

/// Check `draft` against the staged frontier root and freeze it into `NHC2`.
/// Out of line so the journal and frontier state are not live while
/// assembly seals the rotation's wraps.
#[inline(never)]
fn freeze_draft(
    card: &mut Card<'_, newt_native_io::OsNative<'_>>, frame: &mut Frame, draft: &[u8],
    removal: &Removal, inventory: &Inventory, sealing_key: &Hash, epoch_key: &Hash,
) -> bool {
    let tag = removal::draft_tag(sealing_key, epoch_key, draft);
    let Some((frontier_bytes, rest)) = frame.split_first_chunk_mut::<STATE_BYTES>() else { return false; };
    let Some((key_tmp, rest)) = rest.split_first_chunk_mut::<CUTOVER_RECORD>() else { return false; };
    let Some(sector) = rest.first_chunk_mut::<SECTOR>() else { return false; };
    let Some(mut file) = newt_native_storage::hub_records::RecordFile::cutover(
        card.native, card.facts, FIRMWARE_STATE,
    ) else {
        return false;
    };
    let mut work = Work { sector, key: key_tmp, package: frontier_bytes };
    let Some(mut persisted) = journal::read::<_, Sha256>(&mut file, &mut work) else { return false; };
    let mac = removal::FrontierMac(epoch_key);
    let Some(frontier) = Frontier::resume(&mut persisted, frontier_bytes, inventory, &mac) else { return false; };
    let Some(root) = frontier.root::<Sha256>() else { return false; };
    if !removal::draft_matches_root(P256::of::<SdkP256>(), draft, removal, inventory.count, &root) {
        return false;
    }
    frontier.freeze::<_, Sha256>(&mut file, draft, &tag, sector).held().is_ok() && !(card.lost)()
}

#[inline(never)]
pub(super) fn scan_local_offline(
    state: &mut State, board: &mut Board<'_>, collection: &Hash, id_key: &Hash, frame: &mut Frame,
    fresh: bool, stored: &journal::Stored,
) -> Option<LocalScan> {
    let facts = state.hub_facts();
    let scanned = board.with_reader_io(|_, io| {
        let mut native = io.port();
        let mut card = Card {
            native: &mut native, facts, state: FIRMWARE_STATE,
            lost: newt_native_io::close_lost,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        removal::scan_local(&mut card, collection, id_key, frame, fresh, stored)
    });
    scanned.ok()?.ok()
}

#[inline(never)]
pub(super) fn cleanup_observations_offline(board: &mut Board<'_>) -> bool {
    board.with_reader_io(|_, io| cleanup_observations(&mut io.port(), FIRMWARE_STATE))
        .is_ok_and(|result| result.is_ok())
}

#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit enrollment pre-check ports")]
pub(super) fn check_enrollment(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, credentials: &DeviceCredentials,
    min_suite: Suite, at: &Checkpoint, fresh: bool, copy: &CutoverCopy,
) -> SetupResult<()> {
    match state.add_role(&mut ui.bus.board, &at.collection, frame).ok_or(copy.retry)? {
        Role::Staged => Err(copy.add_pending),
        Role::Kept if fresh => {
            super::add::ensure_kept(ui, state, view, frame, sdk, events, credentials, min_suite, at)
                .map(|_| ())
        }
        Role::None | Role::Kept => Ok(()),
        Role::Frozen | Role::Joining => Err(copy.retry),
    }
}

#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "offline draft verification and signing")]
pub(super) fn sign_draft(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, credentials: &DeviceCredentials,
    removal: &Removal, len: usize, copy: &CutoverCopy,
) -> SetupResult<()> {
    let (stored, offset, digest) = {
        let mut stored = in_frame(frame, |work| {
            state.cutover(&mut ui.bus.board, |file| journal::read::<_, Sha256>(file, work))
        }).ok_or(copy.retry)?;
        if !stored.can_sign() {
            let wrote = state.cutover(&mut ui.bus.board, |file| {
                journal::mirror_package::<_, Sha256>(file, &stored, frame.first_chunk_mut()?).held().ok()
            }).ok_or(copy.retry)?;
            stored = in_frame(frame, |work| {
                state.cutover(&mut ui.bus.board, |file| journal::read::<_, Sha256>(file, work))
            }).filter(|restored| restored.holds(wrote)).ok_or(copy.retry)?;
        }
        if !stored.can_sign() || stored.phase() != Phase::Prepared(len) || newt_native_io::close_lost() {
            return Err(copy.retry);
        }
        let sealing_key = state.cutover_key(sdk).ok_or(copy.retry)?;
        let (offset, digest) = in_frame(frame, |work| {
            let restored = state.cutover(&mut ui.bus.board, |file| journal::read::<_, Sha256>(file, work))?;
            if restored.phase() != Phase::Prepared(len) { return None; }
            let epoch_key = open_cutover_key(&sealing_key, &removal.parent.collection, &removal.intent, &removal.core, work.key).ok()?;
            if !removal::authentic_draft(&sealing_key, &epoch_key, &work.package[..len], restored.tag()) {
                return None;
            }
            removal::draft_signature(P256::of::<SdkP256>(), &work.package[..len], removal)
        }).ok_or(copy.retry)?;
        drop(sealing_key);
        frame.zeroize();
        (stored, offset, digest)
    };
    #[cfg(feature = "sim-trace")]
    trace(ui, "draft saved");
    let mut signature = None;
    paint(ui, frame, copy.finishing, false);
    network(ui, state, view, frame, sdk, events, NetworkScreen::Keep, &mut |_, _, joined, _, _, _| {
        if let Ok(mut entropy) = hub_entropy::open(joined) {
            signature = ecdsa::sign::<SdkP256>(&credentials.secrets.signing, &digest, &mut entropy).ok();
        }
    }).map_err(|_| copy.retry)?;
    let signature = signature.ok_or(copy.retry)?;
    #[cfg(feature = "sim-trace")]
    trace(ui, "successor signed");
    let wrote = state.cutover(&mut ui.bus.board, |file| {
        journal::sign::<_, Sha256>(file, &stored, offset, &signature, frame.first_chunk_mut()?).held().ok()
    }).ok_or(copy.retry)?;
    let confirmed = in_frame(frame, |work| {
        state.cutover(&mut ui.bus.board, |file| journal::read::<_, Sha256>(file, work))
    }).filter(|restored| restored.holds(wrote) && restored.phase() == Phase::Signed(len));
    if confirmed.is_none() || newt_native_io::close_lost() {
        return Err(copy.retry);
    }
    Ok(())
}

#[inline(never)]
pub(super) fn seal(joined: &mut dyn OnlinePorts, nvs: &Hash, removal: &Removal, output: &mut [u8; CUTOVER_RECORD]) -> Option<()> {
    let mut entropy = hub_entropy::open(joined).ok()?;
    let key = sample(&mut entropy).ok()?;
    seal_cutover_key(&mut entropy, nvs, &removal.parent.collection, &removal.intent, &removal.core, &key, output).ok()
}

pub(super) fn restore(state: &mut State, board: &mut Board<'_>, work: &mut Buffers<'_>, frame: &mut [u8]) -> Option<journal::Stored> {
    let sector = frame.first_chunk_mut()?;
    let mut work = Work { sector, key: work.key, package: work.package };
    state.cutover(board, |file| journal::read::<_, Sha256>(file, &mut work))
}

pub(super) fn in_frame<T>(scratch: &mut [u8], read: impl FnOnce(&mut Work<'_>) -> Option<T>) -> Option<T> {
    let mut read = Some(read);
    let mut out = None;
    in_frame_dyn(scratch, &mut |work| {
        if let Some(read) = read.take() {
            out = read(work);
        }
    });
    out
}

#[inline(never)]
fn in_frame_dyn(scratch: &mut [u8], read: &mut dyn FnMut(&mut Work<'_>)) {
    let scratch = WipeSlice(scratch);
    let Some((package, rest)) = scratch.0.split_first_chunk_mut::<MAX_PACKAGE>() else { return; };
    let Some((key, rest)) = rest.split_first_chunk_mut::<CUTOVER_RECORD>() else { return; };
    let Some(sector) = rest.first_chunk_mut::<SECTOR>() else { return; };
    read(&mut Work { sector, key, package });
}

#[inline(never)]
fn read_signed_header(
    state: &mut State, board: &mut Board<'_>, frame: &mut Frame, len: usize,
) -> Option<([u8; 16], Checkpoint)> {
    in_frame(frame, |work| {
        let stored = state.cutover(board, |file| journal::read::<_, Sha256>(file, work))?;
        if stored.phase() != Phase::Signed(len) { return None; }
        Some((*stored.target()?, saved_checkpoint(&work.package[..len])?))
    })
}

#[inline(never)]
pub(super) fn read_saved_plan(
    state: &mut State, board: &mut Board<'_>, anchor: SavedParent,
    expected: Phase, kind: CutoverKind, frame: &mut Frame,
) -> Option<Removal> {
    let (Phase::Prepared(len) | Phase::Signed(len)) = expected else { return None; };
    let plan = in_frame(frame, |work| {
        let stored = state.cutover(board, |file| journal::read::<_, Sha256>(file, work))?;
        if stored.phase() != expected { return None; }
        let target = *stored.target()?;
        let p256 = P256::of::<SdkP256>();
        let package = work.package.get(..len)?;
        upgrade::plan_from_saved(p256, package, anchor, target, kind, &mut [0; 128])
    })?;
    (!newt_native_io::close_lost()).then_some(plan)
}

/// The end of an attempt over a cutover this Newt had already adopted: an
/// `Err`, so Done leaves for Settings, though nothing failed. A static, so
/// [`run_passes`] knows it by address.
static CLEANED: &[u8] = b"Check Sync on your Newts.";

#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "shared Signed-phase routing and firmware ports")]
pub(super) fn resume_signed(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, credentials: &DeviceCredentials, min_suite: Suite,
    kind: CutoverKind, len: usize, copy: &CutoverCopy,
) -> SetupResult<Option<&'static [u8]>> {
    let (target, child) = read_signed_header(state, &mut ui.bus.board, frame, len).ok_or(copy.retry)?;
    let upgrade = target == credentials.device;
    if credentials.checkpoint == child && (!upgrade || min_suite >= Suite::V2) {
        // Cleanup ends a retry; a fresh open goes on (see `run_passes`). The
        // header alone cannot prove what changed.
        return if state.cutover_finished(&mut ui.bus.board) {
            Err(CLEANED)
        } else {
            Err(copy.retry)
        };
    }
    if upgrade != (kind == CutoverKind::Upgrade) {
        return Err(copy.other_pending);
    }
    let anchor = if credentials.checkpoint.epoch.checked_add(1) == Some(child.epoch)
        && state.roster_at_checkpoint(&mut ui.bus.board, &child, frame)
    {
        SavedParent::Journal(credentials.checkpoint)
    } else {
        SavedParent::Exact(state.main_checkpoint(&mut ui.bus.board, credentials, frame).ok_or(copy.main_required)?)
    };
    let removal = read_saved_plan(state, &mut ui.bus.board, anchor, Phase::Signed(len), kind, frame)
        .ok_or(copy.retry)?;
    publish_and_adopt_cutover(ui, state, view, frame, sdk, events, credentials, min_suite, &removal, len, copy)?;
    Ok(Some(copy.done))
}

#[inline(never)]
pub(super) fn cutover_state(
    state: &mut State, board: &mut Board<'_>, scratch: &mut [u8],
) -> Option<(Phase, usize, Option<[u8; 16]>)> {
    in_frame(scratch, |work| {
        state.cutover(board, |file| journal::read::<_, Sha256>(file, work))
            .map(|stored| (stored.phase(), stored.progress_len(), stored.target().copied()))
    })
}

pub(crate) fn finish_before_forget(state: &mut State, board: &mut Board<'_>, scratch: &mut [u8]) -> bool {
    in_frame(scratch, |work| {
        Some(match state.cutover(board, |file| journal::read::<_, Sha256>(file, work))?.phase() {
            Phase::Empty => true,
            Phase::Signed(len) => {
                let authored = saved(&work.package[..len])?.checkpoint().ok()?;
                state.hub_credentials(board).ok()?.checkpoint == authored && state.cutover_finished(board)
            }
            Phase::Staging | Phase::Prepared(_) => false,
        })
    }).unwrap_or(false)
}

/// Returns `None` when Add is allowed, or the user-facing blocking message when
/// a removal or Sync upgrade is still pending in `NHC2`.
#[inline(never)]
pub(super) fn allows_add(
    state: &mut State, board: &mut Board<'_>, at: &Checkpoint, device: &[u8; 16], frame: &mut Frame,
) -> Option<&'static [u8]> {
    const REMOVE_BLOCK: &[u8] = b"Finish removing the Newt before adding one.";
    const UPGRADE_BLOCK: &[u8] = b"Finish upgrading Sync before adding a Newt.";
    in_frame(frame, |work| {
        let stored = state.cutover(board, |file| journal::read::<_, Sha256>(file, work))?;
        let blocked = if stored.target() == Some(device) { UPGRADE_BLOCK } else { REMOVE_BLOCK };
        Some(match stored.phase() {
            Phase::Empty => None,
            Phase::Staging | Phase::Prepared(_) => Some(blocked),
            Phase::Signed(len) => {
                let authored = saved(&work.package[..len])?.checkpoint().ok()?;
                if *at == authored && state.cutover_finished(board) { None } else { Some(blocked) }
            }
        })
    }).unwrap_or(Some(REMOVE_BLOCK))
}

#[inline(never)]
fn ensure_mirrored_signed(
    state: &mut State, board: &mut Board<'_>, frame: &mut Frame, len: usize, copy: &CutoverCopy,
) -> SetupResult<()> {
    let mut stored = in_frame(frame, |work| {
        state.cutover(board, |file| journal::read::<_, Sha256>(file, work))
    }).ok_or(copy.retry)?;
    if !stored.can_publish() {
        let wrote = state.cutover(board, |file| {
            match journal::mirror_package::<_, Sha256>(file, &stored, frame.first_chunk_mut()?) {
                Saved::Saved(wrote) => Some(wrote), _ => None,
            }
        }).ok_or(copy.retry)?;
        stored = in_frame(frame, |work| {
            state.cutover(board, |file| journal::read::<_, Sha256>(file, work))
        }).filter(|restored| restored.holds(wrote)).ok_or(copy.retry)?;
    }
    if !stored.can_publish() || stored.phase() != Phase::Signed(len) || newt_native_io::close_lost() {
        return Err(copy.retry);
    }
    Ok(())
}

#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit firmware cutover publish ports")]
fn publish_and_adopt_cutover(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, credentials: &DeviceCredentials,
    min_suite: Suite, removal: &Removal, len: usize, copy: &CutoverCopy,
) -> SetupResult<()> {
    ensure_mirrored_signed(state, &mut ui.bus.board, frame, len, copy)?;
    #[cfg(feature = "sim-trace")]
    trace(ui, "commit package saved");
    let mut committed = None;
    let sealing_key = state.cutover_key(sdk).ok_or(copy.retry)?;
    paint(ui, frame, copy.finishing, false);
    network(ui, state, view, frame, sdk, events, NetworkScreen::Keep, &mut |board, frame, joined, _, floor, facts| {
        let Ok(mut entropy) = hub_entropy::open(joined) else { return; };
        let mut clock = HubClock(board.monotonic_clock());
        let posted: Result<Option<Hash>, crate::update_https::hub::HubFailure> = update_https::with_hub_https(frame, floor, |http| {
            http.limit(90_000, &mut clock);
            http.hub_pass(&credentials.origin, &credentials.trust, &mut clock, |link| {
                link.open()?;
                let worked = board.with_reader_io(|panel, io| panel.with_parse(|loan| {
                    let mut native = io.port();
                    let mut card = Card {
                        native: &mut native, facts, state: FIRMWARE_STATE,
                        lost: newt_native_io::close_lost,
                        #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
                    };
                    removal::publish_from_card::<_, _, SdkP256, _>(
                        link, &mut card, credentials, min_suite, &sealing_key, removal, len, loan, &mut entropy,
                    )
                }));
                Ok(worked.ok().and_then(Result::ok).flatten())
            })?
        });
        if let Ok(Some(head)) = posted {
            committed = Reserve::sample(&mut entropy).ok().map(|reserve| (head, reserve));
        }
    }).map_err(|_| copy.retry)?;
    let (head, mut reserve) = committed.ok_or(copy.retry)?;
    #[cfg(feature = "sim-trace")]
    trace(ui, "commit reply");
    let facts = state.hub_facts();
    let (keys, suite, floor) = ui.bus.board.with_reader_io(|panel, io| panel.with_parse(|loan| {
        let mut native = io.port();
        let mut card = Card {
            native: &mut native, facts, state: FIRMWARE_STATE,
            lost: newt_native_io::close_lost,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        removal::upgrade::adopt_committed_cutover::<_, SdkP256>(
            &mut card, credentials, &sealing_key, removal, len, &head, min_suite, loan,
        )
    })).ok().and_then(Result::ok).flatten().ok_or(copy.retry)?;
    let next_suite = JournalSuite { suite: suite as u8, min_suite: floor as u8 };
    if !matches!(state.save_epoch(&mut ui.bus.board, sdk, frame, &mut reserve, keys, next_suite), Outcome::Saved)
        || !state.cutover_finished(&mut ui.bus.board)
    {
        return Err(copy.retry);
    }
    Ok(())
}

#[inline(never)]
pub(super) fn credentials_with_suite(state: &mut State, board: &mut Board<'_>) -> Option<(Fixed<DeviceCredentials>, Suite)> {
    let mut nhj_suite = None;
    let creds = Fixed::try_new(state.hub_credentials_with_suite(board, &mut nhj_suite).ok()?)?;
    let min_suite = Suite::from_u64(u64::from(nhj_suite?.min_suite)).ok()?;
    Some((creds, min_suite))
}

#[inline(never)]
pub(super) fn saved_checkpoint(package: &[u8]) -> Option<Checkpoint> {
    saved(package)?.checkpoint().ok()
}

pub(super) fn saved(package: &[u8]) -> Option<SavedCommit<'_>> {
    SavedCommit::decode(P256::of::<SdkP256>(), package).ok()
}

pub(super) fn online<'a, T>(
    board: &mut Board<'_>, frame: &mut Frame, joined: &'a mut (dyn OnlinePorts + 'a),
    floor: Option<&Floor>, credentials: &DeviceCredentials,
    duty: impl FnOnce(
        &mut crate::update_https::hub::HubPass<'_>, &newt_native_io::UiIo,
        &mut hub_loan::Network<'_>, &mut [u8],
        &mut NetworkEntropy<RadioEntropy<hub_entropy::JoinedRadio<'a, dyn OnlinePorts + 'a>>>,
    ) -> Option<T>,
) -> Result<Option<T>, crate::update_https::hub::HubFailure> {
    let mut duty = Some(duty);
    let mut out = None;
    online_dyn(board, frame, joined, floor, credentials, &mut |link, io, room, scratch, entropy| {
        if let Some(duty) = duty.take() {
            out = duty(link, io, room, scratch, entropy);
        }
    })?;
    Ok(out)
}

#[inline(never)]
fn online_dyn<'a>(
    board: &mut Board<'_>, frame: &mut Frame, joined: &'a mut (dyn OnlinePorts + 'a),
    floor: Option<&Floor>, credentials: &DeviceCredentials,
    duty: &mut dyn FnMut(
        &mut crate::update_https::hub::HubPass<'_>, &newt_native_io::UiIo,
        &mut hub_loan::Network<'_>, &mut [u8],
        &mut NetworkEntropy<RadioEntropy<hub_entropy::JoinedRadio<'a, dyn OnlinePorts + 'a>>>,
    ),
) -> Result<(), crate::update_https::hub::HubFailure> {
    let Ok(mut entropy) = hub_entropy::open(joined) else { return Ok(()); };
    let mut clock = HubClock(board.monotonic_clock());
    update_https::with_hub_https(frame, floor, |http| {
        http.limit(90_000, &mut clock);
        http.hub_pass(&credentials.origin, &credentials.trust, &mut clock, |link| {
            // TLS needs its deepest stack during the opening handshake. Do
            // that before lending the card and allocating the staging frames.
            link.open()?;
            let _ = board.with_reader_io(|panel, io| panel.with_parse(|loan| {
                hub_loan::network_with(loan, |room, scratch| duty(link, io, room, scratch, &mut entropy))
            }));
            Ok(())
        })?
    })
}
