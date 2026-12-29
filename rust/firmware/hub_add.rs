// SPDX-License-Identifier: MIT
//! The main Newt stages a signed enrollment before releasing it to the Hub.
use super::*;
use newt_core::{
    hub_roster_state::{MAX_BODY_V2, MAX_SUCCESSOR_V2, MAX_WRAP, Role},
    hub_wire::Wire,
};
use newt_hub_protocol::{
    ecdsa::P256Port,
    roster::{P256, VerifiedRoster, signed_successor},
    wire::{Codec, Name, Suite, V1Bounds},
};
use newt_native_storage::hub_wire::HubWire;
use newt_sdk_heap::{lent_size, with_lent};

// The add runs in phases so that no network call sits below one large frame.
// All large Suite 2 buffers (parent CBOR, ML-KEM scratch, signed successor,
// wrap) live strictly in lent framebuffers with zero heap allocation across TLS.
#[inline(never)]
pub(super) fn run(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>,
) -> SetupResult<MembershipNotice> {
    let (identity, min_suite) = saved_credentials_with_suite(state, &mut ui.bus.board, NOT_READY)?;
    let checkpoint = state.main_checkpoint(&mut ui.bus.board, &identity, frame)
        .ok_or(b"Only your main Newt can add Newts.".as_slice())?;
    let active_suite = main_suite(state, &mut ui.bus.board, &checkpoint, min_suite, frame)
        .ok_or(UNCONFIRMED)?;
    if let Some(blocked) = cutover::allows_add(state, &mut ui.bus.board, &checkpoint, &identity.device, frame) {
        return Err(blocked);
    }
    if let Some(recovered) = settle_staged(ui, state, view, frame, sdk, events, &identity, min_suite, &checkpoint)? {
        return Ok(recovered);
    }
    // Borrowed in place: a moved copy would double this frame under commit.
    match pair(ui, state, view, frame, sdk, events, &identity, &checkpoint, active_suite) {
        Ok((ref mut compared, ref proofs, _)) =>
            commit(ui, state, view, frame, sdk, events, &identity, min_suite, &checkpoint, compared, proofs),
        Err(reason) => Err(reason),
    }
}

#[inline(never)]
fn main_suite(
    state: &mut State, board: &mut Board<'_>, checkpoint: &Checkpoint, min_suite: Suite, frame: &mut Frame,
) -> Option<Suite> {
    let (head, scratch) = frame.split_first_chunk_mut::<MAX_BODY_V2>()?;
    let len = state.main_head(board, checkpoint, head, scratch)?;
    let (suite, roster_min) = HubWire.suites(&head[..len])?;
    (suite >= min_suite && roster_min >= min_suite).then_some(suite)
}

// Settles an earlier add's staged or kept successor directly from SD card
// inside `online(...)`, with zero heap allocation across TLS.
#[inline(never)]
fn settle_staged(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, identity: &DeviceCredentials,
    min_suite: Suite, checkpoint: &Checkpoint,
) -> SetupResult<Option<MembershipNotice>> {
    match state.add_role(&mut ui.bus.board, &checkpoint.collection, frame).ok_or(UNCONFIRMED)? {
        Role::None => Ok(None),
        Role::Kept => {
            ensure_kept(ui, state, view, frame, sdk, events, identity, min_suite, checkpoint)?;
            Ok(None)
        }
        Role::Staged => recover(ui, state, view, frame, sdk, events, identity, min_suite, checkpoint).map(Some),
        Role::Frozen | Role::Joining => Err(UNCONFIRMED),
    }
}

// Opens the code, shows it and runs the comparison and confirmations.
#[inline(never)]
fn pair(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, identity: &DeviceCredentials,
    checkpoint: &Checkpoint, suite: Suite,
) -> SetupResult<(exchange::Compared, exchange::Proofs, NetworkEntropy<Reserve>)> {
    let began = ui.bus.board.millis();
    let mut opened = Err(WIFI_FAILED);
    if let Some(reason) = discard(ui, view, frame, events) { return Err(reason); }
    network(ui, state, view, frame, sdk, events, NetworkScreen::Cancellable(CONTACTING_HUB), &mut |board, frame, joined, cancelled, duty, _| {
        opened = exchange::open(board, frame, joined, duty, identity, &checkpoint.collection, cancelled);
    })?;
    let attempt = if let Some(opened) = opened? {
        pair_code::show(ui, frame, events.control, opened.code)?;
        Some(exchange::Attempt { id: opened.attempt, began })
    } else {
        None
    };
    compare_pair(ui, state, view, frame, sdk, events, identity,
        &checkpoint.collection, exchange::PeerSide::Main(*checkpoint, suite), attempt)
}

// Builds and stages the Suite 2 signed successor + wrap directly to SD card
// with TLS closed (zero heap), then publishes Step 11 + commit on the same
// Wi-Fi join so pairing avoids an extra tear-down/rejoin cycle.
#[inline(never)]
fn commit(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, identity: &DeviceCredentials,
    min_suite: Suite, checkpoint: &Checkpoint,
    compared: &mut exchange::Compared, proofs: &exchange::Proofs,
) -> SetupResult<MembershipNotice> {
    paint(ui, frame, FINISHING, false);
    let mut staged: Option<(Hash, Hash)> = None;
    let mut committed = Err(WIFI_FAILED);
    let pass = network_reconnect(ui, state, view, frame, sdk, events, &mut |board, frame, joined, _, duty, facts| {
        let (head, core) = match staged {
            Some(built) => built,
            None => match build_and_stage(board, frame, joined, facts, identity, min_suite, checkpoint, compared) {
                Ok(built) => { staged = Some(built); built }
                // `NO_ENTROPY` fires only before staging if the link dropped before build.
                Err(err) => { committed = Err(err); return err != NO_ENTROPY; }
            },
        };
        let publication = exchange::Publication { compared, proofs, core };
        committed = match exchange::publish(board, frame, joined, duty, facts, identity, publication) {
            Ok(done) if done == head => Ok(head),
            Ok(_) => Err(exchange::ADD_UNCONFIRMED),
            // `NO_ENTROPY` fires only on `publish`'s first line if the link dropped
            // during staging, before the transcript is released or any request is sent.
            Err(err) if err == NO_ENTROPY => { committed = Err(err); return false; }
            Err(err) => Err(err),
        };
        true
    });
    let map_err = |err| if staged.is_some() { staged_notice(err) } else { err };
    pass.map_err(map_err)?;
    let head = committed.map_err(map_err)?;
    adopt_staged(ui, state, frame, checkpoint, head)?;
    Ok(MembershipNotice {
        success: CONNECTED,
        pending: b"Your Newts are connected. Stats couldn't be confirmed. Choose Sync in the reading menu.",
    })
}

#[inline(never)]
fn adopt_staged(
    ui: &mut ModeUi<'_>, state: &mut State, frame: &mut Frame, checkpoint: &Checkpoint, head: Hash,
) -> SetupResult<()> {
    let (signed, rest) = frame.split_first_chunk_mut::<MAX_SUCCESSOR_V2>().ok_or(exchange::ADD_UNCONFIRMED)?;
    let (wrap, scratch) = rest.split_first_chunk_mut::<MAX_WRAP>().ok_or(exchange::ADD_UNCONFIRMED)?;
    let Some(crate::update_state::PendingAdd::Staged(signed_len)) =
        state.staged_add(&mut ui.bus.board, &checkpoint.collection, signed, wrap, scratch)
    else {
        return Err(exchange::ADD_UNCONFIRMED);
    };
    // `adopt_enrollment` checks that this body hashes to the committed head.
    let body = HubWire.successor(&signed[..signed_len]).ok_or(exchange::ADD_UNCONFIRMED)?;
    let first = u8::try_from(checkpoint.version).map_err(|_| exchange::ADD_UNCONFIRMED)?;
    if !state.adopt_enrollment(&mut ui.bus.board, &checkpoint.collection, None,
        first, &[head], body, 0, scratch)
    {
        return Err(exchange::ADD_UNCONFIRMED);
    }
    Ok(())
}

const WRONG_HUB_STAGED: &[u8] = b"Couldn't verify Newt Hub. The other Newt may have been added.";

fn staged_notice(error: &'static [u8]) -> &'static [u8] {
    if error == WRONG_HUB {
        WRONG_HUB_STAGED
    } else if error == UNCONFIRMED || error == exchange::ABANDONED {
        exchange::ADD_UNCONFIRMED
    } else {
        error
    }
}

#[inline(never)]
pub(super) fn ensure_kept(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, identity: &DeviceCredentials,
    min_suite: Suite, checkpoint: &Checkpoint,
) -> SetupResult<bool> {
    let mut confirmed = Err(WIFI_FAILED);
    network(ui, state, view, frame, sdk, events, NetworkScreen::Status(CONTACTING_HUB), &mut |board, frame, joined, _, duty, facts| {
        confirmed = exchange::confirm_kept(board, frame, joined, duty, facts, identity, min_suite, checkpoint);
    }).map_err(staged_notice)?;
    confirmed.map_err(staged_notice)
}

#[inline(never)]
fn recover(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, identity: &DeviceCredentials, min_suite: Suite,
    checkpoint: &Checkpoint,
) -> SetupResult<MembershipNotice> {
    let mut recovered = Err(WIFI_FAILED);
    network(ui, state, view, frame, sdk, events, NetworkScreen::Status(FINISHING), &mut |board, frame, joined, _, duty, facts| {
        recovered = exchange::recover_add(board, frame, joined, duty, facts, identity, min_suite, checkpoint);
    }).map_err(staged_notice)?;
    let head = recovered.map_err(staged_notice)?;
    adopt_staged(ui, state, frame, checkpoint, head)?;
    Ok(MembershipNotice {
        success: b"Check Sync on the Newt you were adding.",
        pending: b"Check Sync on the Newt you were adding. Stats couldn't be confirmed. Choose Sync in the reading menu.",
    })
}

/// Read and verify the parent roster body from `newt-hub.nhr` into `parent_buf`.
/// Out of line so its SD locals never sit under the wrap's sealing
/// (`tools/rust_open_stack.py` checks the linked frames and call order).
#[inline(never)]
fn read_parent_roster(
    io: &newt_native_io::UiIo,
    facts: &mut newt_native_storage::reading_state::StateFacts,
    at: &Checkpoint,
    loan: &mut [u8],
    parent_buf: &mut [u8],
) -> SetupResult<usize> {
    use newt_core::hub_roster_state::{self as roster_state, PART, Piece, Read as RosterRead, Roster};
    use newt_core::hub_slots::SECTOR;
    use newt_native_storage::{hub_records::RecordFile, reading_state::FIRMWARE_STATE};

    let (part, rest) = loan.split_first_chunk_mut::<PART>().ok_or(NOT_READY)?;
    let sector = rest.first_chunk_mut::<SECTOR>().ok_or(NOT_READY)?;
    let mut work = roster_state::Work { part, sector };
    let mut native = io.port();
    let mut file = RecordFile::roster(&mut native, facts, FIRMWARE_STATE).ok_or(UNCONFIRMED)?;
    let RosterRead::Roster(stored) = roster_state::read(&mut file, &HubWire, &at.collection, &mut work) else {
        return Err(UNCONFIRMED);
    };
    let Roster::Known(chain) = stored.roster() else { return Err(UNCONFIRMED); };
    if chain.head() != &at.head || u64::from(chain.version()) != at.version {
        return Err(UNCONFIRMED);
    }
    let head_bytes = roster_state::piece::<_, HubWire>(&mut file, &stored, Piece::Newest, &mut work)
        .ok_or(UNCONFIRMED)?;
    let len = head_bytes.len();
    parent_buf.get_mut(..len).ok_or(UNCONFIRMED)?.copy_from_slice(head_bytes);
    Ok(len)
}

/// Stage the signed successor and wrap to `newt-hub.nhr` and verify the readback.
/// Out of line for the same reason as `read_parent_roster`.
#[inline(never)]
fn stage_signed_successor(
    io: &newt_native_io::UiIo,
    facts: &mut newt_native_storage::reading_state::StateFacts,
    collection: &Hash,
    loan: &mut [u8],
    signed: &[u8],
    wrap: &[u8],
) -> SetupResult<()> {
    use newt_core::hub_roster_state::{self as roster_state, Change, PART, Read as RosterRead};
    use newt_core::hub_slots::{SECTOR, Saved};
    use newt_native_storage::{hub_records::RecordFile, reading_state::FIRMWARE_STATE};

    let (part, rest) = loan.split_first_chunk_mut::<PART>().ok_or(NOT_READY)?;
    let sector = rest.first_chunk_mut::<SECTOR>().ok_or(NOT_READY)?;
    let mut work = roster_state::Work { part, sector };
    let mut native = io.port();
    let mut file = RecordFile::roster(&mut native, facts, FIRMWARE_STATE).ok_or(UNCONFIRMED)?;
    let RosterRead::Roster(stored) = roster_state::read(&mut file, &HubWire, collection, &mut work) else {
        return Err(UNCONFIRMED);
    };
    let wraps = [wrap];
    let change = Change::stage(&HubWire, stored.roster(), signed, &wraps)
        .ok_or(UNCONFIRMED)?;
    let Saved::Saved(wrote) = roster_state::save::<_, HubWire>(&mut file, &stored, &change, work.sector) else {
        return Err(UNCONFIRMED);
    };
    let RosterRead::Roster(again) = roster_state::read(&mut file, &HubWire, collection, &mut work) else {
        return Err(UNCONFIRMED);
    };
    if !again.holds(wrote) || newt_native_io::close_lost() {
        return Err(UNCONFIRMED);
    }
    Ok(())
}

/// Build the Suite 1 / Suite 2 `kind = 1` add successor + wrap over lent
/// framebuffers (`frame` + `panel.with_parse`, ZERO heap, TLS CLOSED) and
/// stage both durably to `newt-hub.nhr`.
#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit split framebuffer slices")]
fn build_and_stage(
    board: &mut Board<'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts,
    facts: &mut newt_native_storage::reading_state::StateFacts,
    credentials: &DeviceCredentials, min_suite: Suite, checkpoint: &Checkpoint,
    compared: &exchange::Compared,
) -> SetupResult<(Hash, Hash)> {
    use newt_core::hub_roster_state::PART;
    use newt_core::hub_slots::SECTOR;

    const ROSTER_SLOT: usize = lent_size::<VerifiedRoster>();
    const _: () = assert!(
        MAX_BODY_V2 + ROSTER_SLOT + MAX_BODY_V2 + MAX_WRAP + MAX_SUCCESSOR_V2 <= newt_core::frame::FRAME_BYTES
    );
    const _: () = assert!(xwing::SCRATCH_MIN_RAW <= newt_core::frame::FRAME_BYTES);
    const _: () = assert!(PART + SECTOR <= newt_core::frame::FRAME_BYTES);

    let p256 = P256::of::<SdkP256>();
    let codec = Codec::new(&V1Bounds, SdkP256::point);
    let mut entropy = hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
    let keys = credentials.keys.as_ref().ok_or(NOT_READY)?;
    let at = compared.checkpoint;
    if at != *checkpoint {
        return Err(exchange::ABANDONED);
    }
    let start = exchange::compared_start(&codec, compared)?;
    let main = start.named(Name::PeerA).map_err(|_| exchange::ABANDONED)?.encoded();
    let joiner = start.named(Name::PeerB).map_err(|_| exchange::ABANDONED)?.encoded();

    let frame_wipe = WipeSlice(frame);
    board.with_reader_io(|panel, io| panel.with_parse(|loan| {
        let loan_wipe = WipeSlice(loan);
        let (parent_buf, frame_rest) = frame_wipe.0.split_first_chunk_mut::<MAX_BODY_V2>().ok_or(NOT_READY)?;
        let parent_len = read_parent_roster(io, facts, &at, loan_wipe.0, parent_buf)?;
        loan_wipe.0.zeroize();

        let parent_cbor = &parent_buf[..parent_len];
        let (roster_slot, frame_rest) = frame_rest.split_first_chunk_mut::<ROSTER_SLOT>().ok_or(NOT_READY)?;
        let (body_out, frame_rest) = frame_rest.split_first_chunk_mut::<MAX_BODY_V2>().ok_or(NOT_READY)?;
        let (wrap_out, frame_rest) = frame_rest.split_first_chunk_mut::<MAX_WRAP>().ok_or(NOT_READY)?;
        let signed_out = frame_rest.first_chunk_mut::<MAX_SUCCESSOR_V2>().ok_or(NOT_READY)?;

        let (signed_len, wrap_len, head, core) = with_lent(roster_slot, |slot| {
            if at.version == 0 {
                VerifiedRoster::genesis_into(slot, p256, &at.collection, parent_cbor)
            } else {
                VerifiedRoster::from_body_into(slot, p256, &at, parent_cbor)
            }.map_err(|_| UNCONFIRMED)?;
            let roster = slot.as_mut().ok_or(UNCONFIRMED)?;
            if roster.suite() < min_suite
                || roster.min_suite() < min_suite
                || roster.suite() != compared.selected_suite
            {
                return Err(exchange::ABANDONED);
            }
            if !roster.lists(main).map_err(|_| exchange::ABANDONED)? {
                return Err(exchange::ABANDONED);
            }
            let added = {
                let xwing_scratch = WipeSlice(&mut loan_wipe.0[..newt_native_storage::hub_loan::REPLY]);
                roster.add_device_with_parent(
                    parent_cbor, joiner, &mut entropy, (&keys.id, &keys.content),
                    xwing_scratch.0, (body_out, wrap_out),
                ).map_err(|_| exchange::ABANDONED)?
            };
            let hash = sha256(added.body);
            let signature = ecdsa::sign::<SdkP256>(&credentials.secrets.signing, &hash, &mut entropy)
                .map_err(|_| exchange::ABANDONED)?;
            let signed = signed_successor(added.body, &signature, signed_out).map_err(|_| NOT_READY)?;
            roster.advance_in_place(signed).map_err(|_| exchange::ABANDONED)?;
            Ok((signed.len(), added.wrap.len(), roster.checkpoint().head, roster.core_hash().ok_or(UNCONFIRMED)?))
        }).ok_or(NOT_READY)??;

        stage_signed_successor(
            io, facts, &at.collection, loan_wipe.0,
            &signed_out[..signed_len], &wrap_out[..wrap_len],
        )?;
        Ok((head, core))
    })).map_err(|_| NOT_READY)?.map_err(|_| NOT_READY)?
}
