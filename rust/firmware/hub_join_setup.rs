// SPDX-License-Identifier: MIT
//! The joiner gets a scoped relay grant only after its identity is durable.
use super::*;
use newt_hub_protocol::device::{activation::BEFORE_JOIN, pairing::Possession};
use newt_sdk_heap::Fixed;
use newt_core::hub_roster_state::{JOIN_PREFIX, MAX_JOIN_RECORD_V2, join_transcript};

enum Claim {
    Ready(Hash),
    Refresh { grant: [u8; 16], reserved: NetworkEntropy<Reserve> },
}

struct Ready {
    credentials: Fixed<DeviceCredentials>,
    attempt: Hash,
    relay_id: [u8; 16],
    checkpoint: Checkpoint,
    began: u32,
    proof: Option<Possession>,
}

impl Ready {
    fn join(&self) -> exchange::JoinAttempt {
        exchange::JoinAttempt {
            attempt: self.attempt,
            relay_id: self.relay_id,
            checkpoint: self.checkpoint,
            began: self.began,
        }
    }
}

// Both menu choices can resume a pending join without a file.
pub(super) enum Source<'a> {
    Setup(Option<&'a Setup<'a>>),
    Code,
}

pub(super) fn run(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, source: Source<'_>, status: Status,
) -> SetupResult<&'static [u8]> {
    let delivery = match source {
        Source::Setup(file) => file,
        Source::Code => None,
    };
    let ready = match status {
        Status::Pending { attempt, .. } => match resume(ui, state, view, frame, sdk, events, delivery, &attempt)? {
            Some(ready) => ready,
            None => begin(ui, state, view, frame, sdk, events, delivery, Status::Joining)?,
        },
        _ => begin(ui, state, view, frame, sdk, events, delivery, status)?,
    };
    let screen = match source {
        Source::Setup(_) => NetworkScreen::FinishJoin(&ready.credentials.origin),
        Source::Code => NetworkScreen::Cancellable(WAITING_MAIN_FINISH),
    };
    finish(ui, state, view, frame, sdk, events, &ready, delivery, screen)
}

#[inline(never)]
pub(super) fn run_with_code(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, status: Status,
) -> SetupResult<&'static [u8]> {
    let began = ui.bus.board.millis();
    let pending = if let Status::Pending { attempt, .. } = status {
        let saved = saved_credentials(state, &mut ui.bus.board, UNCONFIRMED)?;
        if !public::official(&saved) {
            drop(saved);
            return run(ui, state, view, frame, sdk, events, Source::Code, status);
        }
        let mut probe = Err(WIFI_FAILED);
        network(ui, state, view, frame, sdk, events, NetworkScreen::Status(CONTACTING_HUB), &mut |board, frame, joined, _, duty, _| {
            probe = probe_pending(board, frame, joined, duty, &saved);
        })?;
        if probe?.is_none() {
            drop(saved);
            return run(ui, state, view, frame, sdk, events, Source::Code, status);
        }
        Some((attempt, saved))
    } else {
        if !matches!(status, Status::Off | Status::Joining) { return Err(UNCONFIRMED); }
        None
    };
    let code = pair_code::enter(ui, view, frame, events, began)?;
    paint(ui, frame, PREPARING, false);
    if status == Status::Off {
        state.clean_before_setup(&mut ui.bus.board, frame).map_err(|_| UNCONFIRMED)?;
    }
    let (pending_attempt, mut credentials) = if let Some((attempt, saved)) = pending {
        (Some(attempt), saved)
    } else if status == Status::Joining {
        (None, official_setup_identity(state, &mut ui.bus.board, frame, status)?)
    } else {
        (None, stage_code_identity(ui, state, view, frame, sdk, events)?)
    };
    let mut redeemed = Err(WIFI_FAILED);
    if let Some(reason) = discard(ui, view, frame, events) { return Err(reason); }
    network(ui, state, view, frame, sdk, events, NetworkScreen::Cancellable(CONNECTING_MAIN), &mut |board, frame, joined, cancelled, duty, _| {
        redeemed = if let Some(input) = cancelled() {
            Err(input.notice())
        } else if exchange::remaining(began, board.millis()) == 0 {
            Err(exchange::EXPIRED)
        } else {
            redeem_routing_code(board, frame, joined, duty, &credentials, code, began, cancelled)
        };
    })?;
    let (redeemed, mut reserved) = redeemed?;
    let scratch = frame.first_chunk_mut::<ACTIVATION_BYTES>().ok_or(NOT_READY)?;
    let replacement = redeemed.grant;
    let previous = &credentials.grant;
    let write = if let Some(attempt) = &pending_attempt {
        BootstrapWrite::RestartPending { attempt, previous, replacement }
    } else {
        BootstrapWrite::RefreshJoin { previous, replacement }
    };
    confirm_write(state.write_bootstrap(&mut ui.bus.board, sdk, scratch, &mut reserved, write))?;
    credentials.grant = redeemed.grant;
    let attempt = exchange::Attempt { id: redeemed.attempt, began };
    let ready = finish_comparison(ui, state, view, frame, sdk, events, credentials, redeemed.collection, Some(attempt))?;
    finish(ui, state, view, frame, sdk, events, &ready, None, NetworkScreen::Cancellable(WAITING_MAIN_FINISH))
}

#[inline(never)]
fn official_setup_identity(
    state: &mut State, board: &mut Board<'_>, frame: &mut Frame, status: Status,
) -> SetupResult<Fixed<DeviceCredentials>> {
    let scratch = frame.first_chunk_mut::<ACTIVATION_BYTES>().ok_or(NOT_READY)?;
    let saved = state.load_setup_identity(board, scratch, status)
        .filter(public::official).ok_or(UNCONFIRMED)?;
    Fixed::try_new(saved).ok_or(NOT_READY)
}

#[inline(never)]
fn stage_code_identity(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>,
) -> SetupResult<Fixed<DeviceCredentials>> {
    let mut fresh = Err(WIFI_FAILED);
    network(ui, state, view, frame, sdk, events, NetworkScreen::Keep, &mut |_, _, joined, _, _, _| {
        fresh = (|| {
            let entropy = &mut hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
            let credentials = DeviceCredentials::new(
                newt_core::hub_time::OFFICIAL_ORIGIN, newt_hub_protocol::device::credentials::Trust::Ca,
                sample_id(entropy)?, sample_id(entropy)?, new_secrets(entropy)?, BEFORE_JOIN,
            ).map_err(|_| NOT_READY)?;
            Ok((Fixed::try_new(credentials).ok_or(NOT_READY)?, Reserve::sample(entropy)?))
        })();
    })?;
    let (credentials, mut reserved) = fresh?;
    let scratch = frame.first_chunk_mut::<ACTIVATION_BYTES>().ok_or(NOT_READY)?;
    confirm_write(state.write_bootstrap(&mut ui.bus.board, sdk, scratch, &mut reserved,
        BootstrapWrite::StageJoin(&credentials)))?;
    Ok(credentials)
}

#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "borrow the live ports before redeeming the code")]
fn redeem_routing_code(
    board: &mut Board<'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts, duty: &HubDuty<'_>,
    credentials: &DeviceCredentials, code: u32, began: u32, cancelled: &dyn Fn() -> Option<Interruption>,
) -> SetupResult<(client::pairing::Redeemed, NetworkEntropy<Reserve>)> {
    let entropy = &mut hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
    let mut clock = HubClock(board.monotonic_clock());
    let mut reply = [0; 69];
    let len = board.with_reader_io(|panel, _| panel.with_parse(|loan| {
        let loan = WipeSlice(loan);
        let (packet_buf, rest) = loan.0.split_at_mut_checked(DESCRIPTOR_BYTES_V2 + 16).ok_or(NOT_READY)?;
        let (desc_buf, rest) = rest.split_at_mut_checked(DESCRIPTOR_BYTES_V2).ok_or(NOT_READY)?;
        let (wrap_key, arena) = rest.split_first_chunk_mut::<{ xwing::PK_LEN }>().ok_or(NOT_READY)?;
        // Derive Suite 2 X-Wing descriptor strictly BEFORE opening TLS (`with_hub_https`).
        let desc_len = device_descriptor_for_suite(
            desc_buf, &credentials.device, &credentials.secrets, false, Suite::V2, entropy, wrap_key, arena,
        )?;
        let request = client::pairing::redeem_code(code, &desc_buf[..desc_len], packet_buf)
            .map_err(|_| NOT_READY)?;
        if let Some(input) = cancelled() { return Err(input.notice()); }
        update_https::with_hub_https(frame, duty, |http| {
            let budget = exchange::remaining(began, clock.millis()).min(CLAIM_MS);
            if budget == 0 { return Err(exchange::EXPIRED); }
            http.limit(budget, &mut clock);
            http.hub_pass(&credentials.origin, &credentials.trust, &mut clock,
                |pass| pass.post("/v1/pairing/redeem", request, &mut reply))
                .and_then(core::convert::identity).map_err(|error| match error {
                HubFailure::Status(403, _) => b"Code unavailable. Check it or get a new code.".as_slice(),
                HubFailure::Deadline if exchange::remaining(began, clock.millis()) == 0 => exchange::EXPIRED,
                other => notice(other),
            })
        })
    })).map_err(|_| NOT_READY)?.map_err(|_| NOT_READY)??;
    let redeemed = client::pairing::Redeemed::decode(&reply[..len]).map_err(|_| UNCONFIRMED)?;
    Ok((redeemed, Reserve::sample(entropy)?))
}

#[inline(never)]
fn begin(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, delivery: Option<&Setup<'_>>, status: Status,
) -> SetupResult<Fixed<Ready>> {
    let mut credentials = load_or_stage(ui, state, view, frame, sdk, events, delivery, status)?;
    #[cfg(feature = "dev-usb")]
    trace_contact(ui, &credentials, delivery);
    let mut redeemed = Err(WIFI_FAILED);
    network(ui, state, view, frame, sdk, events, NetworkScreen::Contact(&credentials.origin), &mut |board, frame, joined, _, duty, _| {
        redeemed = redeem(board, frame, joined, duty, &credentials, delivery, status == Status::Joining);
    })?;
    let collection = match redeemed? {
        Claim::Ready(collection) => collection,
        Claim::Refresh { grant, mut reserved } => {
            let scratch = frame.first_chunk_mut::<ACTIVATION_BYTES>().ok_or(NOT_READY)?;
            confirm_write(state.write_bootstrap(&mut ui.bus.board, sdk, scratch, &mut reserved,
                BootstrapWrite::RefreshJoin { previous: &credentials.grant, replacement: grant }))?;
            credentials.grant = grant;
            let mut retried = Err(WIFI_FAILED);
            network(ui, state, view, frame, sdk, events, NetworkScreen::Contact(&credentials.origin), &mut |board, frame, joined, _, duty, _| {
                retried = redeem(board, frame, joined, duty, &credentials, delivery, false);
            })?;
            let Claim::Ready(collection) = retried? else { return Err(UNCONFIRMED) };
            collection
        }
    };
    if !newt_core::frame::INPUT_CAPS.touch_first() {
        ui.with_hub_parts(events.control, |board, parts| parts.paint_hub_wait(board, frame, WAITING_FOR_MAIN, None))
            .map_err(|_| NOT_READY)?;
    }
    finish_comparison(ui, state, view, frame, sdk, events, credentials, collection, None)
}

#[inline(never)]
fn finish_comparison(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, credentials: Fixed<DeviceCredentials>,
    collection: Hash, attempt: Option<exchange::Attempt>,
) -> SetupResult<Fixed<Ready>> {
    // Staging runs in its own frame, so its temporaries are not live under
    // the comparison's TLS handshakes.
    match compare_pair(ui, state, view, frame, sdk, events, &credentials,
        &collection, exchange::PeerSide::Join, attempt)
    {
        Ok(paired) => stage_ready(ui, state, frame, sdk, credentials, collection, attempt, paired),
        Err(reason) => Err(reason),
    }
}

#[inline(never)]
fn stage_ready(
    ui: &mut ModeUi<'_>, state: &mut State, frame: &mut Frame, sdk: &mut Sdk,
    credentials: Fixed<DeviceCredentials>, collection: Hash, attempt: Option<exchange::Attempt>,
    (compared, proofs, mut reserved): (exchange::Compared, exchange::Proofs, NetworkEntropy<Reserve>),
) -> SetupResult<Fixed<Ready>> {
    let (checkpoint, began) = (compared.checkpoint, compared.began);
    let (mut transcript, mut len) = compared.into_transcript().ok_or(NOT_READY)?;
    if let Some(route) = attempt {
        let bytes = transcript.as_mut();
        if len + JOIN_PREFIX > bytes.len() { return Err(NOT_READY); }
        bytes.copy_within(..len, JOIN_PREFIX);
        bytes[0] = 0xff;
        bytes[1..JOIN_PREFIX].copy_from_slice(&route.id);
        len += JOIN_PREFIX;
    }
    let join_bytes = &transcript.as_ref()[..len];
    let (relay_id, _) = join_transcript(join_bytes).ok_or(UNCONFIRMED)?;
    let local_attempt = sha256(join_bytes);
    if !state.stage_join(&mut ui.bus.board, &collection, join_bytes, frame) {
        return Err(UNCONFIRMED);
    }
    // Join record is now durable on SD (`Piece::Join`); drop the 3.6 KiB heap
    // buffer before `finish()` starts TLS enrollment!
    drop(transcript);
    let [_, proof] = proofs.possession;
    let ready = Fixed::try_new(Ready {
        relay_id: relay_id.unwrap_or(credentials.grant),
        credentials,
        attempt: local_attempt,
        checkpoint,
        began,
        proof: Some(proof),
    })
    .ok_or(NOT_READY)?;
    let scratch = frame.first_chunk_mut::<ACTIVATION_BYTES>().ok_or(NOT_READY)?;
    confirm_write(state.write_bootstrap(&mut ui.bus.board, sdk, scratch, &mut reserved,
        BootstrapWrite::PinJoin { grant: &ready.credentials.grant, checkpoint, attempt: local_attempt }))?;
    Ok(ready)
}

#[inline(never)]
fn load_or_stage(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, delivery: Option<&Setup<'_>>, status: Status,
) -> SetupResult<Fixed<DeviceCredentials>> {
    if status == Status::Joining {
        let scratch = frame.first_chunk_mut::<ACTIVATION_BYTES>().ok_or(NOT_READY)?;
        let credentials = state.load_setup_identity(&mut ui.bus.board, scratch, status).ok_or(UNCONFIRMED)?;
        Fixed::try_new(credentials).ok_or(NOT_READY)
    } else {
        let delivery = delivery.filter(|setup| setup.purpose() == Purpose::Join).ok_or(NEED_FILE)?;
        let mut fresh = Err(WIFI_FAILED);
        network(ui, state, view, frame, sdk, events, NetworkScreen::Status(PREPARING), &mut |_, _, joined, _, _, _| {
            fresh = (|| {
                let entropy = &mut hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
                let device = sample_id(entropy)?;
                let grant = grant_from_file(&device, delivery.invite());
                if grant == [0; 16] { return Err(NOT_READY); }
                let credentials = DeviceCredentials::new(
                    delivery.origin(), delivery.trust(), device, grant,
                    new_secrets(entropy)?, BEFORE_JOIN,
                ).map_err(|_| NOT_READY)?;
                Ok((Fixed::try_new(credentials).ok_or(NOT_READY)?, Reserve::sample(entropy)?))
            })();
        })?;
        let (credentials, mut reserved) = fresh?;
        let scratch = frame.first_chunk_mut::<ACTIVATION_BYTES>().ok_or(NOT_READY)?;
        confirm_write(state.write_bootstrap(&mut ui.bus.board, sdk, scratch, &mut reserved,
            BootstrapWrite::StageJoin(&credentials)))?;
        Ok(credentials)
    }
}

#[inline(never)]
fn resume(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, delivery: Option<&Setup<'_>>, attempt: &Hash,
) -> SetupResult<Option<Fixed<Ready>>> {
    let credentials = saved_credentials(state, &mut ui.bus.board, UNCONFIRMED)?;
    let checkpoint = credentials.checkpoint;
    if let Some(file) = matching_file(delivery, &credentials) {
        let replacement = grant_from_file(&credentials.device, file.invite());
        if replacement != credentials.grant {
            let mut probe = Err(WIFI_FAILED);
            network(ui, state, view, frame, sdk, events, NetworkScreen::Contact(&credentials.origin), &mut |board, frame, joined, _, duty, _| {
                probe = probe_pending(board, frame, joined, duty, &credentials);
            })?;
            if let Some(mut reserved) = probe? {
                let scratch = frame.first_chunk_mut::<ACTIVATION_BYTES>().ok_or(NOT_READY)?;
                let update = BootstrapWrite::RestartPending {
                    attempt, previous: &credentials.grant, replacement,
                };
                confirm_write(state.write_bootstrap(&mut ui.bus.board, sdk, scratch, &mut reserved, update))?;
                return Ok(None);
            }
        }
    }
    let relay_id = {
        let (join_buf, rest) = frame.split_first_chunk_mut::<MAX_JOIN_RECORD_V2>().ok_or(NOT_READY)?;
        let len = state.resume_join(&mut ui.bus.board, &checkpoint.collection, attempt, join_buf, rest)
            .ok_or(UNCONFIRMED)?;
        let (relay_id, _) = join_transcript(&join_buf[..len]).ok_or(UNCONFIRMED)?;
        relay_id.unwrap_or(credentials.grant)
    };
    let began = ui.bus.board.millis();
    Fixed::try_new(Ready { credentials, attempt: *attempt, relay_id, checkpoint, began, proof: None })
        .map(Some).ok_or(UNCONFIRMED)
}

#[inline(never)]
fn probe_pending(
    board: &mut Board<'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts, duty: &HubDuty<'_>, credentials: &DeviceCredentials,
) -> SetupResult<Option<NetworkEntropy<Reserve>>> {
    let entropy = &mut hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
    let mut clock = HubClock(board.monotonic_clock());
    update_https::with_hub_https(frame, duty, |http| match reconcile(http, &mut clock, credentials, entropy) {
        Ok(collection) if collection == credentials.checkpoint.collection => Ok(None),
        Err(HubFailure::Status(403, _)) => Ok(Some(Reserve::sample(entropy)?)),
        Err(error) => Err(notice(error)),
        Ok(_) => Err(UNCONFIRMED),
    })
}

#[inline(never)]
fn finish(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, ready: &Ready,
    delivery: Option<&Setup<'_>>, screen: NetworkScreen<'_>,
) -> SetupResult<&'static [u8]> {
    let credentials = &ready.credentials;
    let join = ready.join();

    let mut enrolled = Err(WIFI_FAILED);
    network(ui, state, view, frame, sdk, events, screen, &mut |board, frame, joined, cancelled, duty, facts| {
        enrolled = exchange::enroll(board, frame, joined, duty, facts, credentials, &join, ready.proof.as_ref(), cancelled);
    })?;
    let exchange::Enrolled { checkpoint, core, keys, suite, min_suite, mut reserved } = enrolled?;
    if !state.save_public_identity(sdk, credentials, checkpoint.collection) { return Err(UNCONFIRMED); }
    let attempt = ready.attempt;
    let scratch = frame.first_chunk_mut::<ACTIVATION_BYTES>().ok_or(NOT_READY)?;
    confirm_write(state.write_bootstrap(&mut ui.bus.board, sdk, scratch, &mut reserved,
        BootstrapWrite::Enroll {
            checkpoint, attempt, core, keys,
            suite: JournalSuite { suite: suite as u8, min_suite: min_suite as u8 },
        }))?;
    if !state.finish_enrollment(&mut ui.bus.board, &checkpoint.collection, frame) { return Err(UNCONFIRMED); }
    if let Some(file) = matching_file(delivery, credentials)
        .filter(|file| grant_from_file(&credentials.device, file.invite()) == credentials.grant)
        && !state.remove_setup_card(&mut ui.bus.board, &sha256(file.invite())) {
        return Ok(b"Added. You can remove the used Sync file from the card.");
    }
    Ok(CONNECTED)
}

#[inline(never)]
fn redeem(
    board: &mut Board<'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts, duty: &HubDuty<'_>,
    credentials: &DeviceCredentials, delivery: Option<&Setup<'_>>, resumed: bool,
) -> SetupResult<Claim> {
    let entropy = &mut hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
    let mut clock = HubClock(board.monotonic_clock());
    board.with_reader_io(|panel, _| panel.with_parse(|loan| {
        let loan = WipeSlice(loan);
        let (packet_buf, rest) = loan.0.split_at_mut_checked(DESCRIPTOR_BYTES_V2 + 64).ok_or(NOT_READY)?;
        let (desc_buf, rest) = rest.split_at_mut_checked(DESCRIPTOR_BYTES_V2).ok_or(NOT_READY)?;
        let (wrap_key, arena) = rest.split_first_chunk_mut::<{ xwing::PK_LEN }>().ok_or(NOT_READY)?;
        if resumed {
            let reconciled = update_https::with_hub_https(frame, duty, |http| {
                match reconcile(http, &mut clock, credentials, entropy) {
                    Ok(collection) => {
                        if cancel_stale(http, &mut clock, credentials, &collection, entropy, packet_buf)? {
                            return Err(NEED_FILE);
                        }
                        Ok(Some(collection))
                    }
                    Err(HubFailure::Status(403, _)) => Ok(None),
                    Err(error) => Err(notice(error)),
                }
            })?;
            if let Some(collection) = reconciled {
                return ready(collection);
            }
        }
        let file = matching_file(delivery, credentials)
            .ok_or(if delivery.is_none() && public::official(credentials) { NOT_READY } else { NEED_FILE })?;
        let grant = grant_from_file(&credentials.device, file.invite());
        if grant != credentials.grant {
            return Ok(Claim::Refresh { grant, reserved: Reserve::sample(entropy)? });
        }
        // Derive Suite 2 X-Wing descriptor strictly BEFORE opening TLS (`with_hub_https`).
        let desc_len = device_descriptor_for_suite(
            desc_buf, &credentials.device, &credentials.secrets, false, Suite::V2, entropy, wrap_key, arena,
        )?;
        let request = client::setup_request(file.invite(), &credentials.grant, &desc_buf[..desc_len], packet_buf)
            .map_err(|_| NOT_READY)?;
        let mut reply = [0; 35];
        let len = update_https::with_hub_https(frame, duty, |http| {
            post_sync_file(http, &mut clock, credentials, Purpose::Join, request, &mut reply)
        })?;
        ready(client::setup_collection(&reply[..len]).map_err(|_| UNCONFIRMED)?)
    })).map_err(|_| NOT_READY)?.map_err(|_| NOT_READY)?
}

#[inline(never)]
fn cancel_stale(
    http: &mut Https<'_>, clock: &mut HubClock, credentials: &DeviceCredentials,
    collection: &Hash, entropy: &mut NetworkEntropy<impl TryCryptoRng>,
    reply: &mut [u8],
) -> SetupResult<bool> {
    use newt_hub_protocol::client::pairing::{self, PairingRequest};

    // A Joining journal can only restart an exchange that has not released
    // its step 2. A received hello (up to 1,411 B for Suite 2) is an earlier
    // boot's ephemeral identity.
    let mut bytes = [0; Body::OVERHEAD + 24];
    let attempt = &credentials.grant;
    let mut link = SignedLink { http, clock, credentials, collection, began: None };
    let mut read = PairingRequest::Relay { attempt, step: 2, message: None }
        .body(&mut bytes).map_err(|_| UNCONFIRMED)?;
    let len = link.call(&mut read, reply, entropy).map_err(notice)?;
    if pairing::relay_message(&reply[..len]).map_err(|_| UNCONFIRMED)?.is_none() { return Ok(false); }
    let mut cancel = PairingRequest::Cancel(attempt).body(&mut bytes).map_err(|_| UNCONFIRMED)?;
    let len = link.call(&mut cancel, reply, entropy).map_err(notice)?;
    if reply[..len] == [0xf6] { Ok(true) } else { Err(UNCONFIRMED) }
}

fn ready(collection: Hash) -> SetupResult<Claim> {
    if collection == [0; 32] { Err(UNCONFIRMED) } else { Ok(Claim::Ready(collection)) }
}

fn matching_file<'a>(delivery: Option<&'a Setup<'a>>, credentials: &DeviceCredentials) -> Option<&'a Setup<'a>> {
    delivery.filter(|setup| setup.purpose() == Purpose::Join
        && setup.origin() == credentials.origin.as_str() && setup.trust() == credentials.trust)
}
