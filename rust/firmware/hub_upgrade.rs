// SPDX-License-Identifier: MIT

//! Live Suite 1 -> Suite 2 (`kind = 8`) upgrade rotation and paper Recovery
//! Backup code re-entry over the shared crash-safe `hub_cutover` engine.
//! Discriminates an upgrade in `NHC2` by storing `target = credentials.device`.
use super::*;
use super::cutover::{
    Buffers, CutoverCopy, assemble_and_freeze, credentials_with_suite, cutover_state,
    read_saved_plan, resume_signed,
    restore, run_passes, sign_draft, stage_and_freeze,
};
use newt_core::{
    hub_cutover::{Phase, STATE_BYTES},
    hub_roster_state::MAX_BODY_V2,
};
use newt_hub_protocol::{
    backup::ENTRY_LEN,
    device::seal::CUTOVER_RECORD,
    roster::{P256, UpgradePlan, VerifiedRoster},
    wire::Suite,
};
use newt_native_storage::{
    hub_one_book::{
        removal::{
            CutoverKind, Removal,
            upgrade::{self, RosterSummary, SavedParent, UpgradeError},
        },
    },
};
use newt_sdk_heap::{Bytes, lent_size, with_lent};

const RETRY: &[u8] = b"Upgrade couldn't be confirmed. Choose Upgrade Sync security again to finish.";
const STOPPED: &[u8] = b"Upgrade stopped early. Choose Upgrade Sync security again if needed.";
const CANCELLED: &[u8] = b"Sync was not upgraded.";
const IN_PROGRESS: &[u8] = b"Sync upgrade is still in progress. Choose Upgrade Sync security again to finish.";
const ROSTER_CHANGED: &[u8] = b"The list of Newts changed. Sync, then try again.";
const REFUSED: &[u8] = b"Upgrade couldn't start. Nothing changed.";
const REMOVE_PENDING: &[u8] = b"A Newt removal is still pending. Choose Remove a Newt to finish.";
const REMOVE_OTHERS: &[u8] = b"Remove other Newts first, then upgrade Sync and add them again.";
const WRONG_CODE: &[u8] = b"Wrong Recovery Backup code. Nothing changed.";
const ALREADY: &[u8] = b"Sync is already upgraded.";
const DONE: &[u8] = b"Sync security upgraded. Your reading places are now protected.";
const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const GROUPS: usize = 16;

const UPGRADE_COPY: CutoverCopy = CutoverCopy {
    prepare: b"Preparing Sync upgrade...",
    staging: b"Upgrading places on Newt Hub...",
    finishing: b"Finishing Sync upgrade...",
    retry: RETRY,
    stopped: STOPPED,
    roster_changed: ROSTER_CHANGED,
    refused: REFUSED,
    add_pending: b"Finish adding your Newt before upgrading Sync.",
    other_pending: REMOVE_PENDING,
    main_required: b"Only your main Newt can upgrade Sync. Sync first.",
    done: DONE,
};

pub(crate) fn run(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>,
    frame: &mut Frame, sdk: &mut Sdk, events: &mut Events<'_, '_>, retry: u8,
) -> ! {
    run_passes(
        ui, state, view, frame, sdk, events, retry, RETRY,
        crate::update_boot::UpdateModeRequest::HubUpgradeRetry(retry + 1), None, "Upgrade Sync security",
        auto_retry_allowed,
        upgrade,
    )
}

/// Only unattended upgrade phases auto-reboot into `HubUpgradeRetry`. Never
/// auto-retry a pending removal (`target != creds.device`) or a Suite 1
/// collection with a Recovery Backup in `Phase::Staging` (requires paper code).
#[inline(never)]
fn auto_retry_allowed(state: &mut State, board: &mut Board<'_>, frame: &mut Frame) -> bool {
    let Some((phase, _, target)) = cutover_state(state, board, frame) else { return false; };
    if phase == Phase::Empty { return false; }
    let Some((creds, _)) = credentials_with_suite(state, board) else { return false; };
    if target != Some(creds.device) { return false; }
    match phase {
        Phase::Prepared(_) | Phase::Signed(_) => true,
        Phase::Empty => false,
        Phase::Staging => {
            let Some(at) = state.main_checkpoint(board, &creds, frame) else { return false; };
            inspect_roster_offline(state, board, &at, frame)
                .is_some_and(|s| s.suite != Suite::V1 || s.recovery_id.is_none())
        }
    }
}

#[inline(never)]
fn upgrade(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>,
    frame: &mut Frame, sdk: &mut Sdk, events: &mut Events<'_, '_>,
) -> SetupResult<Option<&'static [u8]>> {
    if state.hub_status(&mut ui.bus.board) != (Status::Active { enabled: true }) {
        return Err(b"Turn on Sync before upgrading.");
    }
    let (credentials, min_suite) = credentials_with_suite(state, &mut ui.bus.board).ok_or(RETRY)?;
    let (phase, payload_len, phase_target) = cutover_state(state, &mut ui.bus.board, frame).ok_or(RETRY)?;

    if let Phase::Signed(len) = phase {
        return resume_signed(
            ui, state, view, frame, sdk, events, &credentials, min_suite, CutoverKind::Upgrade,
            len, &UPGRADE_COPY,
        );
    }

    let at = state.main_checkpoint(&mut ui.bus.board, &credentials, frame)
        .ok_or(UPGRADE_COPY.main_required)?;

    if let Phase::Prepared(len) = phase {
        if phase_target != Some(credentials.device) {
            return Err(REMOVE_PENDING);
        }
        return sign_prepared(ui, state, view, frame, sdk, events, &credentials, &at, len);
    }

    let capacity = STATE_BYTES.max(payload_len);
    let mut memory = Bytes::try_new(capacity + CUTOVER_RECORD).ok_or(RETRY)?;
    let (package, rest) = memory.as_mut().split_at_mut(capacity);
    let key = rest.first_chunk_mut::<CUTOVER_RECORD>().ok_or(RETRY)?;
    let mut work = Buffers { key, package };
    // Bind the journal once and borrow it: unwrapping by value keeps a second
    // copy in this frame under the whole staging chain.
    let mut stored = restore(state, &mut ui.bus.board, &mut work, frame);
    let stored = stored.as_mut().ok_or(RETRY)?;
    if !matches!(stored.phase(), Phase::Empty | Phase::Staging) {
        return Ok(None);
    }
    if stored.target().is_some_and(|target| *target != credentials.device) {
        return Err(REMOVE_PENDING);
    }

    let mut rec_v2_pk: Option<Bytes> = None;
    let resumed = stored.phase() == Phase::Staging;
    let planned = plan_rotation(ui, state, view, frame, events, &credentials, min_suite, &at, resumed, &mut rec_v2_pk);
    let removal = match &planned {
        Ok(Some(removal)) => removal,
        Ok(None) => return Ok(Some(ALREADY)),
        Err(err) => return Err(*err),
    };

    stage_and_freeze(
        ui, state, view, frame, sdk, events, &credentials, min_suite, &at, removal,
        credentials.device, &UPGRADE_COPY, &mut work, stored, None,
        &mut |board, frame, joined, facts, inventory, manifest_root, sealing_key, epoch_key| {
            let Some(mut own_v2_pk) = Bytes::try_new(xwing::PK_LEN) else { return false; };
            let Some(out) = own_v2_pk.as_mut().first_chunk_mut::<{ xwing::PK_LEN }>() else { return false; };
            if !derive_own_v2_pk(&credentials.secrets.wrap, frame, out) { return false; }
            let devices = [(&credentials.device, own_v2_pk.as_ref())];
            let plan = UpgradePlan {
                new_suite: Suite::V2,
                new_min_suite: Suite::V2,
                devices: &devices,
                recovery: rec_v2_pk.as_ref().map(Bytes::as_ref),
            };
            assemble_and_freeze(
                board, frame, joined, facts, &credentials, min_suite, removal,
                Some(&plan), inventory, manifest_root, sealing_key, epoch_key,
            )
        },
    )
}

/// Verify and sign a `Prepared` upgrade draft. Out of line so the saved plan
/// does not share the staging path's frame.
#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit signing ports")]
fn sign_prepared(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, credentials: &DeviceCredentials, at: &Checkpoint,
    len: usize,
) -> SetupResult<Option<&'static [u8]>> {
    let removal = read_saved_plan(state, &mut ui.bus.board, SavedParent::Exact(*at), Phase::Prepared(len), CutoverKind::Upgrade, frame);
    let removal = removal.as_ref().ok_or(RETRY)?;
    sign_draft(ui, state, view, frame, sdk, events, credentials, removal, len, &UPGRADE_COPY)?;
    Ok(None)
}

/// Check the roster can upgrade, collect the Recovery Backup key into
/// `rec_v2_pk`, and plan the rotation. `Ok(None)` means Sync is already
/// upgraded. Out of line so the roster summary and key derivation state are
/// not live under staging.
#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit offline upgrade planning ports")]
fn plan_rotation(
    ui: &mut ModeUi<'_>, state: &mut State, view: &UpdateView<'_>, frame: &mut Frame,
    events: &mut Events<'_, '_>, credentials: &DeviceCredentials, min_suite: Suite, at: &Checkpoint,
    resumed: bool, rec_v2_pk: &mut Option<Bytes>,
) -> SetupResult<Option<Removal>> {
    let summary = inspect_roster_offline(state, &mut ui.bus.board, at, frame).ok_or(RETRY)?;
    if summary.suite >= Suite::V2 && summary.min_suite >= Suite::V2 && min_suite >= Suite::V2 {
        return Ok(None);
    }
    if summary.authority_id != credentials.device {
        return Err(b"Only your main Newt can upgrade Sync.");
    }
    if summary.device_count > 1 {
        return Err(REMOVE_OTHERS);
    }

    // `Bytes::try_new` zeroes directly on heap with ZERO 1,216 B stack temporary!
    if summary.recovery_id.is_some() {
        let mut pk = Bytes::try_new(xwing::PK_LEN).ok_or(RETRY)?;
        let out = pk.as_mut().first_chunk_mut::<{ xwing::PK_LEN }>().ok_or(RETRY)?;
        if summary.suite == Suite::V1 {
            enter_and_verify_paper_code(ui, state, view, frame, events, credentials, at, resumed, out)?;
        } else {
            extract_existing_recovery_offline(state, &mut ui.bus.board, at, frame, out)?;
        }
        *rec_v2_pk = Some(pk);
    }

    let mut own_v2_pk = Bytes::try_new(xwing::PK_LEN).ok_or(RETRY)?;
    let out = own_v2_pk.as_mut().first_chunk_mut::<{ xwing::PK_LEN }>().ok_or(RETRY)?;
    if !derive_own_v2_pk(&credentials.secrets.wrap, frame, out) {
        return Err(RETRY);
    }
    plan_upgrade_offline(
        state, &mut ui.bus.board, at, credentials.device, own_v2_pk.as_ref(),
        rec_v2_pk.as_ref().map(Bytes::as_ref), frame,
    ).map(Some)
}

fn upgrade_err(err: UpgradeError) -> &'static [u8] {
    match err {
        UpgradeError::AlreadyUpgraded => ALREADY,
        UpgradeError::PeerUpgradeRequired => REMOVE_OTHERS,
        UpgradeError::WrongPaperCode | UpgradeError::InvalidPaperCode => WRONG_CODE,
        _ => RETRY,
    }
}

#[inline(never)]
fn inspect_roster_offline(
    state: &mut State, board: &mut Board<'_>, at: &Checkpoint, frame: &mut Frame,
) -> Option<RosterSummary> {
    let frame = WipeSlice(frame);
    let (body, scratch) = frame.0.split_first_chunk_mut::<MAX_BODY_V2>()?;
    let size = state.main_head(board, at, body, scratch)?;
    upgrade::roster_summary(&body[..size]).ok()
}

#[inline(never)]
fn derive_own_v2_pk(seed: &[u8; 32], scratch: &mut [u8], out: &mut [u8; xwing::PK_LEN]) -> bool {
    let scratch = WipeSlice(scratch);
    let Ok(pk) = xwing::public_key(seed, scratch.0) else { return false; };
    *out = pk;
    true
}

#[inline(never)]
fn with_verified_roster(
    state: &mut State, board: &mut Board<'_>, at: &Checkpoint, frame: &mut Frame,
    f: &mut dyn FnMut(&VerifiedRoster, &[u8], &mut [u8]),
) -> bool {
    let frame = WipeSlice(frame);
    let Some((body, rest)) = frame.0.split_first_chunk_mut::<MAX_BODY_V2>() else { return false; };
    let Some(size) = state.main_head(board, at, body, rest) else { return false; };
    let current = &body[..size];
    let Some((slot, scratch)) = rest.split_first_chunk_mut::<{ lent_size::<VerifiedRoster>() }>() else { return false; };
    with_lent(slot, |roster| {
        if at.version == 0 {
            VerifiedRoster::genesis_into(roster, P256::of::<SdkP256>(), &at.collection, current).ok()?;
        } else {
            VerifiedRoster::from_body_into(roster, P256::of::<SdkP256>(), at, current).ok()?;
        }
        f(roster.as_ref()?, current, scratch);
        Some(())
    }).flatten().is_some()
}

#[inline(never)]
fn extract_existing_recovery_offline(
    state: &mut State, board: &mut Board<'_>, at: &Checkpoint, frame: &mut Frame,
    out: &mut [u8; xwing::PK_LEN],
) -> SetupResult<()> {
    let mut extracted = None;
    if !with_verified_roster(state, board, at, frame, &mut |roster, current, _| {
        extracted = Some(upgrade::extract_existing_recovery_v2(roster, current, out));
    }) {
        return Err(RETRY);
    }
    extracted.ok_or(RETRY)?.map_err(upgrade_err)
}

#[inline(never)]
fn plan_upgrade_offline(
    state: &mut State, board: &mut Board<'_>, at: &Checkpoint, authority_id: [u8; 16],
    own_v2_pk: &[u8], rec_v2_pk: Option<&[u8]>, frame: &mut Frame,
) -> SetupResult<Removal> {
    let devices = [(&authority_id, own_v2_pk)];
    let mut planned = None;
    if !with_verified_roster(state, board, at, frame, &mut |roster, current, rest| {
        planned = Some(upgrade::plan_upgrade(
            roster, current, authority_id, &devices, rec_v2_pk, rest,
        ));
    }) {
        return Err(RETRY);
    }
    planned.ok_or(RETRY)?.map_err(upgrade_err)
}

#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit paper code verification ports")]
fn enter_and_verify_paper_code(
    ui: &mut ModeUi<'_>, state: &mut State, view: &UpdateView<'_>, frame: &mut Frame,
    events: &mut Events<'_, '_>, credentials: &DeviceCredentials, at: &Checkpoint,
    resumed: bool, out: &mut [u8; xwing::PK_LEN],
) -> SetupResult<()> {
    let cancel_msg = if resumed { IN_PROGRESS } else { CANCELLED };
    let code = enter_paper_code(ui, view, frame, events, cancel_msg)?;
    let mut verified = None;
    let ok = with_verified_roster(state, &mut ui.bus.board, at, frame, &mut |roster, current, scratch| {
        verified = Some(upgrade::verify_and_derive_recovery_v2(
            credentials, roster, current, &code[..], scratch, out,
        ));
    });
    drop(code);
    if !ok { return Err(RETRY); }
    verified.ok_or(RETRY)?.map_err(upgrade_err)
}

#[inline(never)]
fn enter_paper_code(
    ui: &mut ModeUi<'_>, view: &UpdateView<'_>, frame: &mut Frame, events: &mut Events<'_, '_>,
    cancel_msg: &'static [u8],
) -> SetupResult<Zeroizing<[u8; ENTRY_LEN]>> {
    let mut indices = Zeroizing::new([0u8; 95]);
    let mut group = 0usize;
    let mut pos = 0usize;
    let mut bad_group = false;
    let mut first = true;
    discard(ui, view, frame, events);
    let mut started = ui.bus.board.millis();
    loop {
        let glen = if group + 1 == GROUPS { 5 } else { 6 };
        let offset = group * 6;
        let mut chars = Zeroizing::new([b'A'; 6]);
        for i in 0..glen {
            chars[i] = ALPHABET[usize::from(indices[offset + i])];
        }
        let phase = if first {
            crate::update_ui::EditorPaint::Enter
        } else {
            crate::update_ui::EditorPaint::Edit
        };
        ui.paint_hub_paper_code(frame, events.control, phase, group, &chars[..glen], pos, bad_group)
            .map_err(|_| RETRY)?;
        first = false;
        let mut changed = false;
        while !changed && ui.bus.board.millis().wrapping_sub(started) < update_mode::INACTIVITY_MS {
            let mut synthetic = false;
            ui.poll_page(true, Some(frame), events).map_err(|_| RETRY)?;
            let before = ui.generation();
            let buttons = HubButtons::PaperCode { last: group + 1 == GROUPS && pos + 1 == glen };
            if let Some(action) = ui.next_hub_action(view, frame, events, &mut synthetic, |_| false)
                .map_err(|_| RETRY)?.and_then(|input| buttons.action(input))
            {
                started = ui.bus.board.millis();
                bad_group = false;
                match action {
                    Action::Previous => { indices[offset + pos] = (indices[offset + pos] + 31) % 32; changed = true; }
                    Action::Next => { indices[offset + pos] = (indices[offset + pos] + 1) % 32; changed = true; }
                    Action::Activate if pos + 1 < glen => { pos += 1; changed = true; }
                    Action::Activate => {
                        if !upgrade::check_paper_group(group, &indices[offset..offset + glen]) {
                            bad_group = true;
                            changed = true;
                        } else if group + 1 == GROUPS {
                            let mut out = Zeroizing::new([b'-'; ENTRY_LEN]);
                            let mut dst = 0usize;
                            for g in 0..GROUPS {
                                let len = if g + 1 == GROUPS { 5 } else { 6 };
                                for i in 0..len {
                                    out[dst] = ALPHABET[usize::from(indices[g * 6 + i])];
                                    dst += 1;
                                }
                                if g + 1 < GROUPS { dst += 1; }
                            }
                            ui.render_returned(synthetic, before);
                            return Ok(out);
                        } else {
                            group += 1;
                            pos = 0;
                            changed = true;
                        }
                    }
                    Action::Back if pos > 0 => { pos -= 1; changed = true; }
                    Action::Back if group > 0 => { group -= 1; pos = 5; changed = true; }
                    Action::Back | Action::Sleep => { ui.render_returned(synthetic, before); return Err(cancel_msg); }
                    _ => {}
                }
            }
            ui.render_returned(synthetic, before);
            if !changed { app_power::delay_ms(10); }
        }
        if !changed { return Err(cancel_msg); }
    }
}
