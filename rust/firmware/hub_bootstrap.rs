// SPDX-License-Identifier: MIT
//! Initial setup runs only in its own boot. The two Wi-Fi joins leave a
//! verified radio-off boundary on either side of the Hub's claim.
#![forbid(unsafe_code)]

use crate::{app_image::Events, app_power, hub_buttons::HubButtons, hub_entropy, hub_p256::SdkP256,
    update_boot::UpdateModeRequest, update_https::{self, Https, HubDuty, hub::HubFailure}, update_mode,
    update_native::Sdk, update_radio::{JoinDuty, JoinPorts}, update_runtime::{FlashFence, UpdateView},
    update_state::{State, BootstrapWrite}, update_ui::ModeUi};
use newt_c3_board::{Board, MonotonicClock};
use newt_core::{app::Action, frame::Frame, hub_roster_state::MAX_GENESIS_V2,
    update_online::{Clock, Http}, wifi_network_store::workflow::WifiChoice};
use newt_hub_protocol::{Encoder, client::{self, Body, Challenge, Request, Service},
    crypto::{NetworkEntropy, RadioEntropy, TryCryptoRng, TryRng, hmac_sha256, sha256, wrap_public, xwing},
    device::{activation::{ACTIVATION_BYTES, Outcome, Refusal, Status}, credentials::{CollectionKeys, DeviceCredentials, DeviceSecrets, Origin}},
    ecdsa, record::{Hash, initial_keys},
    roster::{Checkpoint, encode_device, encode_genesis},
    wire::{Codec, Suite, V1Bounds}};
use newt_native_storage::{hub_setup::{self, Purpose, Setup}, hub_store::{JournalSuite, SUITE_2}};
use newt_phased_reader::phase_storage::BuildLoan;
use zeroize::{Zeroize, Zeroizing};

#[path = "hub_join_setup.rs"]
mod join;
#[path = "hub_pair_exchange.rs"]
mod exchange;
#[path = "hub_add.rs"]
mod add;
#[path = "hub_public_setup.rs"]
mod public;
#[path = "hub_pair_code.rs"]
mod pair_code;
#[path = "hub_cutover.rs"]
pub(crate) mod cutover;
#[path = "hub_remove.rs"]
pub(crate) mod remove;
#[path = "hub_upgrade.rs"]
pub(crate) mod upgrade;

const NEED_FILE: &[u8] = b"Copy a new Sync file from Newt Hub to the card.";
const NO_WIFI: &[u8] = b"Sync needs Wi-Fi. Add a network in Settings.";
const WIFI_FAILED: &[u8] = b"Couldn't join Wi-Fi.";
const PREPARING: &[u8] = b"Preparing secure setup...";
const MAIN_EXPIRED: &[u8] = b"Pairing timed out. Choose Add another Newt to try again.";
const CONNECTING_WIFI: &[u8] = b"Connecting to Wi-Fi...";
const CONTACTING_HUB: &[u8] = b"Contacting Newt Hub...";
const CONNECTING_MAIN: &[u8] = b"Connecting to your main Newt...";
const WAITING_FOR_MAIN: &[u8] = b"Now choose Add another Newt on your main Newt.";
const WAITING_MAIN_FINISH: &[u8] = b"Waiting for your main Newt...";
const WAITING_OTHER_FINISH: &[u8] = b"Waiting for the other Newt...";
const FINISHING: &[u8] = b"Finishing setup...";
const DIFFERENT: &[u8] = b"The numbers didn't match. Try pairing again.";
const CANCELLING: &[u8] = b"Cancelling pairing...";
const NETWORK: &[u8] = b"Couldn't reach Newt Hub.";
const WRONG_HUB: &[u8] = b"Couldn't verify Newt Hub. Nothing was sent.";
const UNCONFIRMED: &[u8] = b"Setup couldn't be confirmed. Try Set up again.";
const NOT_READY: &[u8] = b"Sync couldn't be set up.";
const NO_ENTROPY: &[u8] = b"Couldn't start secure setup. Try again.";
const NO_IDENTITY: &[u8] = b"Couldn't finish setup on this Newt. Try again.";

type SetupResult<T> = Result<T, &'static [u8]>;
const CLAIM_MS: u32 = 10_000;

struct WipeSlice<'a>(&'a mut [u8]);
impl Drop for WipeSlice<'_> {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}
const POWER_CANCEL: &[u8] = b"This Newt went to sleep. Try pairing again.";
#[derive(Clone, Copy, PartialEq, Eq)]
enum Interruption {
    Back,
    Power,
}

impl Interruption {
    fn notice(self) -> &'static [u8] {
        match self { Self::Back => exchange::CANCELLED, Self::Power => POWER_CANCEL }
    }
}

const CONNECTED: &[u8] = b"Your Newts are connected. To sync, choose Sync in the reading menu.";

pub(crate) fn run(ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, file_free_join: bool,
) -> ! {
    let status = state.hub_status(&mut ui.bus.board);
    let main = status == (Status::Active { enabled: true });
    if !main && !file_free_join {
        paint(ui, frame, b"Setting up Sync...", false);
    }
    let result = if main && !file_free_join {
        add::run(ui, state, view, frame, sdk, events).and_then(|done| {
            finish_stats(ui, state, view, frame, sdk, events, done)
        })
    } else if file_free_join {
        join::run_with_code(ui, state, view, frame, sdk, events, status)
    } else {
        setup(ui, state, view, frame, sdk, events, status)
    };
    if matches!(result, Err(reason) if reason == POWER_CANCEL)
        || discard(ui, view, frame, events) == Some(POWER_CANCEL)
    {
        update_mode::leave(ui, view, Some(frame), sdk, events, "Newt");
    }
    let message = match result {
        Err(reason) if main && reason == exchange::EXPIRED => MAIN_EXPIRED,
        Ok(message) | Err(message) => message,
    };
    result_card(ui, view, frame, sdk, events, message, None)
}

pub(crate) fn details(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>,
) -> ! {
    let message = if state.restore_public_identity(&mut ui.bus.board, sdk, frame) {
        b"Newt details restored.".as_slice()
    } else {
        b"Newt details couldn't be restored.".as_slice()
    };
    result_card(ui, view, frame, sdk, events, message, None)
}

pub(crate) fn forget(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>,
) -> ! {
    let message = if state.forget_sync(&mut ui.bus.board, sdk, frame) {
        b"Sync forgotten. Your places stay on this Newt.".as_slice()
    } else {
        b"Forget couldn't be confirmed. Try again before setting up Sync.".as_slice()
    };
    result_card(ui, view, frame, sdk, events, message, None)
}

/// Done opens `again` when given, or else Settings, where the reader chose
/// this. Back, Home, Sleep and the timeout leave for Home.
fn result_card(
    ui: &mut ModeUi<'_>, view: &mut UpdateView<'_>, frame: &mut Frame, sdk: &mut Sdk,
    events: &mut Events<'_, '_>, message: &'static [u8], again: Option<UpdateModeRequest>,
) -> ! {
    if sdk.flash_fenced_for_wifi() { update_mode::leave(ui, view, Some(frame), sdk, events, "Newt"); }
    discard(ui, view, frame, events);
    paint(ui, frame, message, true);
    ui.publish_hub_touch(events.control);
    let mut last_press = ui.bus.board.millis();
    while ui.bus.board.millis().wrapping_sub(last_press) < update_mode::INACTIVITY_MS {
        let mut synthetic = false;
        if ui.poll(view, Some(frame), events).is_err() { break; }
        match ui.next_hub_action(view, frame, events, &mut synthetic, |_| false) {
            Ok(Some((Action::Activate, _))) => {
                let _ = crate::update_boot::request(&mut ui.bus.board, again.unwrap_or(UpdateModeRequest::SettingsAfterHub));
                break;
            }
            Ok(Some((Action::Back | Action::Sleep, _))) | Err(_) => break,
            Ok(Some(_)) => {
                last_press = ui.bus.board.millis();
                ui.render_returned(synthetic, ui.generation());
            }
            Ok(None) => app_power::delay_ms(10),
        }
    }
    update_mode::leave(ui, view, Some(frame), sdk, events, "Newt")
}

fn paint(ui: &mut ModeUi<'_>, frame: &mut Frame, message: &[u8], done: bool) {
    if ui.with_parts(|board, parts| parts.paint_hub_setup(board, frame, message, done)).is_err() {
        app_power::stop();
    }
}

fn discard(ui: &mut ModeUi<'_>, view: &UpdateView<'_>, frame: &Frame,
    events: &mut Events<'_, '_>,
) -> Option<&'static [u8]> {
    let mut synthetic = false;
    let mut reason = None;
    while let Ok(Some((action, _))) = ui.next_hub_action(view, frame, events, &mut synthetic, |_| false) {
        match action {
            Action::Sleep => reason = Some(POWER_CANCEL),
            Action::Back if reason.is_none() => reason = Some(exchange::CANCELLED),
            _ => {}
        }
        ui.render_returned(synthetic, ui.generation());
    }
    reason
}

// Keep the retry instruction with the outcome that determines it. A
// recovered Add still needs the reader to check the joining Newt.
struct MembershipNotice {
    success: &'static [u8],
    pending: &'static [u8],
}

// The membership change is durable before this optional pass. Reopen the
// journal so removal always uses the newly adopted epoch keys.
#[inline(never)]
fn finish_stats(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, MembershipNotice { success, pending }: MembershipNotice,
) -> SetupResult<&'static [u8]> {
    use newt_native_storage::{hub_one_book::{Card, maintain_directory}, reading_state::FIRMWARE_STATE};
    let (credentials, suite) = saved_credentials_with_suite(state, &mut ui.bus.board, pending)?;
    if suite < Suite::V2 { return Ok(success); }
    let mut confirmed = false;
    network_reconnect(ui, state, view, frame, sdk, events, &mut |board, frame, joined, _, duty, facts| {
        let mut offered = false;
        let result = cutover::online(board, frame, joined, duty, &credentials, |link, io, room, _, entropy| {
            offered = true;
            let mut native = io.port();
            let mut card = Card {
                native: &mut native, facts, state: FIRMWARE_STATE, lost: newt_native_io::close_lost,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            maintain_directory::<_, _, SdkP256, _>(link, &mut card, &credentials, room, entropy).ok()
        });
        match result {
            Ok(Some(())) => { confirmed = true; true }
            // Retry only if entropy or TCP/TLS connect failed before any HTTP request was offered.
            Ok(None) if !offered => false,
            Err(HubFailure::Connect | HubFailure::Closed | HubFailure::Deadline | HubFailure::Transport)
                if !offered => false,
            _ => true,
        }
    }).map_err(|_| pending)?;
    if confirmed { Ok(success) } else { Err(pending) }
}

#[inline(never)]
fn setup(ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, status: Status,
) -> SetupResult<&'static [u8]> {
    #[cfg(feature = "dev-usb")]
    trace_card(ui, state, status);
    let mut file = Zeroizing::new([0; hub_setup::MAX_BYTES + 1]);
    let delivery = match state.setup_card(&mut ui.bus.board, &mut file) {
        Ok(setup) => Some(setup),
        Err(hub_setup::ReadError::Missing) => None,
        Err(_) if status == Status::Off => return Err(NEED_FILE),
        Err(_) => None,
    };
    if status == Status::Off
        && let Err(refusal) = state.clean_before_setup(&mut ui.bus.board, frame) {
        confirm_write(refusal.into())?;
    }
    if matches!(status, Status::Joining | Status::Pending { .. }) || (status == Status::Off
        && delivery.as_ref().is_some_and(|setup| setup.purpose() == Purpose::Join))
    {
        return join::run(ui, state, view, frame, sdk, events, join::Source::Setup(delivery.as_ref()), status);
    }
    let done = setup_first(ui, state, view, frame, sdk, events, delivery.as_ref(), status)?;
    finish_stats(ui, state, view, frame, sdk, events, done)
}

#[inline(never)]
fn setup_first(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, delivery: Option<&Setup<'_>>, status: Status,
) -> SetupResult<MembershipNotice> {
    let mut genesis_buf = Some(newt_sdk_heap::Bytes::try_new(MAX_GENESIS_V2).ok_or(NOT_READY)?);
    let (credentials, genesis_len, genesis_suite) = match status {
        Status::Off => {
            let delivery = delivery.filter(|delivery| delivery.purpose() == Purpose::First);
            let mut enrollment = if delivery.is_none() {
                Some(newt_sdk_heap::Bytes::try_new(newt_native_storage::hub_enrollment::MAX_REQUEST)
                    .ok_or(NOT_READY)?)
            } else {
                None
            };
            let mut prepared = Err(WIFI_FAILED);
            network(ui, state, view, frame, sdk, events, NetworkScreen::Status(PREPARING), &mut |_, frame, joined, _, _, _| {
                prepared = (|| {
                    let entropy = &mut hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
                    let gbuf = genesis_buf.as_mut().ok_or(NOT_READY)?;
                    let (credentials, g_len) = fresh(delivery, entropy, frame, gbuf.as_mut())?;
                    let request_len = if let Some(buf) = enrollment.as_mut() {
                        let out = buf.as_mut().first_chunk_mut().ok_or(NOT_READY)?;
                        public::signed(&credentials, &gbuf.as_ref()[..g_len], entropy, frame, out)?
                    } else { 0 };
                    Ok((credentials, g_len, Reserve::sample(entropy)?, request_len))
                })();
            })?;
            let (credentials, g_len, mut prepared, request_len) = prepared?;
            if let Some(buf) = enrollment.as_ref()
                && request_len != 0
                && !state.save_enrollment_request(&mut ui.bus.board, sdk,
                    &buf.as_ref()[..request_len], frame)
            {
                return Err(UNCONFIRMED);
            }
            drop(enrollment);
            let scratch = frame.first_chunk_mut::<ACTIVATION_BYTES>().ok_or(NOT_READY)?;
            // Fresh public-beta genesis always pins Suite 2 (`suite = 2, min_suite = 2`).
            confirm_write(state.write_bootstrap(&mut ui.bus.board, sdk, scratch, &mut prepared,
                BootstrapWrite::Stage(&credentials,
                    JournalSuite { suite: SUITE_2, min_suite: SUITE_2 })))?;
            (credentials, g_len, Suite::V2)
        }
        Status::Bootstrap => {
            let mut nhj_suite = None;
            let creds = state.load_bootstrap_with_suite(
                &mut ui.bus.board,
                frame.first_chunk_mut::<ACTIVATION_BYTES>().ok_or(NOT_READY)?,
                &mut nhj_suite,
            ).ok_or(UNCONFIRMED)?;
            let nhj_suite = nhj_suite.ok_or(UNCONFIRMED)?;
            let suite = Suite::from_u64(u64::from(nhj_suite.suite)).map_err(|_| UNCONFIRMED)?;
            if nhj_suite.suite < nhj_suite.min_suite || (suite == Suite::V1 && nhj_suite.min_suite >= SUITE_2) {
                return Err(UNCONFIRMED);
            }
            (newt_sdk_heap::Fixed::try_new(creds).ok_or(NOT_READY)?, 0, suite)
        }
        _ => return Err(NOT_READY),
    };
    let credentials = &*credentials;
    let collection = &credentials.checkpoint.collection;
    let genesis_len = if status == Status::Bootstrap {
        let gbuf = genesis_buf.as_mut().ok_or(NOT_READY)?;
        if let Some(len) = state.read_bootstrap_roster(&mut ui.bus.board, gbuf.as_mut(), collection, frame) {
            len
        } else {
            let mut built = Err(WIFI_FAILED);
            network(ui, state, view, frame, sdk, events, NetworkScreen::Status(PREPARING), &mut |_, frame, joined, _, _, _| {
                built = (|| {
                    let entropy = &mut hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
                    genesis_bytes_for_suite(
                        credentials.device, &credentials.secrets, genesis_suite, entropy, frame, gbuf.as_mut(),
                    )
                })();
            })?;
            built?
        }
    } else {
        genesis_len
    };
    {
        let genesis = &genesis_buf.as_ref().ok_or(NOT_READY)?.as_ref()[..genesis_len];
        if sha256(genesis) != *collection
            || !state.save_bootstrap_roster(&mut ui.bus.board, genesis, collection, frame)
        {
            return Err(UNCONFIRMED);
        }
    }
    // Load any confirmed public enrollment request only for the official profile
    // (including resumed Status::Bootstrap even if an unrelated sync file sits on
    // the card), and drop whichever heap buffer is unused before claim() so live
    // enrollment bytes across TLS are limited to the request or the genesis.
    let mut enrollment = if public::official(credentials) {
        Some(newt_sdk_heap::Bytes::try_new(newt_native_storage::hub_enrollment::MAX_REQUEST)
            .ok_or(NOT_READY)?)
    } else {
        None
    };
    let request_len = enrollment.as_mut().and_then(|buf| {
        let genesis = &genesis_buf.as_ref()?.as_ref()[..genesis_len];
        state.load_enrollment_request(&mut ui.bus.board, buf.as_mut(), frame)
            .filter(|len| public::matches(credentials, genesis, &buf.as_ref()[..*len], frame))
    });
    if request_len.is_some() {
        genesis_buf = None;
    } else {
        enrollment = None;
    }
    #[cfg(feature = "dev-usb")]
    trace_contact(ui, credentials, delivery);
    let mut claimed = Err(WIFI_FAILED);
    network(ui, state, view, frame, sdk, events, NetworkScreen::Contact(&credentials.origin), &mut |board, frame, joined, _, duty, _| {
        let req = enrollment.as_ref().zip(request_len).map(|(buf, len)| &buf.as_ref()[..len]);
        let genesis = genesis_buf.as_ref().map_or(&[][..], |b| &b.as_ref()[..genesis_len]);
        claimed = claim(board, frame, joined, duty, credentials, genesis,
            delivery, status == Status::Bootstrap, req);
    })?;
    drop(enrollment);
    drop(genesis_buf);
    let (confirmed, used, mut reserved) = claimed?;
    paint(ui, frame, FINISHING, false);
    if !state.save_public_identity(sdk, credentials, confirmed) { return Err(UNCONFIRMED); }
    let scratch = frame.first_chunk_mut::<ACTIVATION_BYTES>().ok_or(NOT_READY)?;
    let write = BootstrapWrite::Activate { grant: &credentials.grant, confirmed: &confirmed };
    confirm_write(state.write_bootstrap(&mut ui.bus.board, sdk, scratch, &mut reserved, write))?;
    if let Some(used) = used
        && !state.remove_setup_card(&mut ui.bus.board, &used) {
        return Err(b"Sync is on. You can remove the used Sync file from the card.");
    }
    Ok(MembershipNotice {
        success: b"Sync is on. This is your main Newt. Only it can add or remove Newts. To sync, choose Sync in the reading menu.",
        pending: b"Sync is on. Only this main Newt can add or remove Newts. Stats couldn't be confirmed. Choose Sync in the reading menu.",
    })
}

/// What setup starts from. It reads the file itself, so that setup's own code
/// is the same in an image without DEV USB.
#[cfg(feature = "dev-usb")]
#[inline(never)]
fn trace_card(ui: &mut ModeUi<'_>, state: &mut State, status: Status) {
    use core::fmt::Write;
    use newt_native_storage::hub_state_probe::{card_word, status_word};
    let mut file = Zeroizing::new([0; hub_setup::MAX_BYTES + 1]);
    let read = state.setup_card(&mut ui.bus.board, &mut file);
    let _ = writeln!(ui.bus.log, "Newt Hub setup: status={} card={}", status_word(status), card_word(&read));
}

/// Which Hub setup is about to reach. A saved origin wins over the file's.
#[cfg(feature = "dev-usb")]
fn trace_contact(ui: &mut ModeUi<'_>, credentials: &DeviceCredentials, delivery: Option<&Setup<'_>>) {
    use core::fmt::Write;
    let saved = credentials.origin.as_str();
    let file = delivery.map_or("none", |file| if file.origin() == saved { "same" } else { "other" });
    let _ = writeln!(ui.bus.log, "Newt Hub setup: contact={saved} file={file}");
}

fn confirm_write(outcome: Outcome) -> SetupResult<()> {
    match outcome {
        Outcome::Saved => Ok(()),
        Outcome::Refused(Refusal::WarnSoleAuthority) =>
            Err(b"Forget Sync on this Newt before setting up again."),
        _ => Err(UNCONFIRMED),
    }
}

// Only the credentials remain live across the network calls. Opening them
// needs temporary copies, but this frame returns before any network call.
#[inline(never)]
fn saved_credentials(
    state: &mut State, board: &mut Board<'_>, unopened: &'static [u8],
) -> SetupResult<newt_sdk_heap::Fixed<DeviceCredentials>> {
    newt_sdk_heap::Fixed::try_new(state.hub_credentials(board).map_err(|_| unopened)?).ok_or(NOT_READY)
}

#[inline(never)]
fn saved_credentials_with_suite(
    state: &mut State, board: &mut Board<'_>, unopened: &'static [u8],
) -> SetupResult<(newt_sdk_heap::Fixed<DeviceCredentials>, Suite)> {
    let mut nhj_suite = None;
    let creds = newt_sdk_heap::Fixed::try_new(
        state.hub_credentials_with_suite(board, &mut nhj_suite).map_err(|_| unopened)?,
    ).ok_or(NOT_READY)?;
    let min_suite = nhj_suite
        .and_then(|s| Suite::from_u64(u64::from(s.min_suite)).ok())
        .ok_or(unopened)?;
    Ok((creds, min_suite))
}

#[inline(never)]
fn compare_pair(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, identity: &DeviceCredentials, collection: &Hash,
    side: exchange::PeerSide, attempt: Option<exchange::Attempt>,
) -> SetupResult<(exchange::Compared, exchange::Proofs, NetworkEntropy<Reserve>)> {
    let mut comparison = Err(WIFI_FAILED);
    let screen = if newt_core::frame::INPUT_CAPS.touch_first() && matches!(side, exchange::PeerSide::Join) {
        NetworkScreen::Cancellable(if attempt.is_none() { WAITING_FOR_MAIN } else { CONTACTING_HUB })
    } else {
        NetworkScreen::KeepCancellable(CONTACTING_HUB)
    };
    network(ui, state, view, frame, sdk, events, screen, &mut |board, frame, joined, cancelled, duty, _| {
        comparison = exchange::compare(board, frame, joined, duty, identity, collection, side, attempt, cancelled);
    })?;
    let mut compared = comparison?;
    if let Err(reason) = choose_same(ui, view, frame, events, compared.confirmation.digits(), compared.began) {
        compared.release_transcript();
        if (reason == exchange::CANCELLED || reason == DIFFERENT)
            && exchange::remaining(compared.began, ui.bus.board.millis()) != 0
        {
            // The picker must not stay up while Wi-Fi rejoins to cancel. A
            // failed paint must not stop the cancel the other Newt waits on.
            let _ = ui.with_parts(|board, parts| parts.paint_hub_progress(board, frame, CANCELLING, false));
            network(ui, state, view, frame, sdk, events, NetworkScreen::Keep, &mut |board, frame, joined, _, duty, _| {
                let _ = exchange::cancel(board, frame, joined, duty, identity, collection, &compared.attempt);
            })?;
        }
        return Err(reason);
    }
    let role = match side {
        exchange::PeerSide::Main(..) => newt_hub_protocol::device::pairing::Role::Inviter,
        exchange::PeerSide::Join => newt_hub_protocol::device::pairing::Role::Joiner,
    };
    let mut proofs = Err(WIFI_FAILED);
    // The confirmed comparison stays up while this waits on the other reader.
    network(ui, state, view, frame, sdk, events, NetworkScreen::KeepCancellable(WAITING_OTHER_FINISH), &mut |board, frame, joined, cancelled, duty, _| {
        proofs = (|| {
            let proofs = exchange::confirm(board, frame, joined, duty, identity, &mut compared, role, cancelled)?;
            let mut entropy = hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
            Ok((proofs, Reserve::sample(&mut entropy)?))
        })();
    })?;
    let (proofs, reserved) = proofs?;
    Ok((compared, proofs, reserved))
}

fn choose_same(
    ui: &mut ModeUi<'_>, view: &UpdateView<'_>, frame: &mut Frame, events: &mut Events<'_, '_>,
    digits: [u16; 3], began: u32,
) -> SetupResult<()> {
    // An Activate carried over from code entry may never select Same.
    let mut same = false;
    ui.with_hub_parts(events.control, |board, parts| parts.paint_hub_comparison(board, frame, digits, Some(same), true))
        .map_err(|_| NOT_READY)?;
    if let Some(reason) = discard(ui, view, frame, events) { return Err(reason); }
    while exchange::remaining(began, ui.bus.board.millis()) != 0 {
        let mut synthetic = false;
        ui.poll(view, Some(frame), events).map_err(|_| NOT_READY)?;
        let before = ui.generation();
        if exchange::remaining(began, ui.bus.board.millis()) == 0 { break; }
        let buttons = HubButtons::Compare(Some(same));
        match ui.next_hub_action(view, frame, events, &mut synthetic, |index| {
            if index > 1 { return false; }
            same = index == 0;
            true
        }).map_err(|_| NOT_READY)?.and_then(|input| buttons.action(input))
        {
            Some(action @ (Action::Activate | Action::Back | Action::Sleep)) => {
                let chosen = match action {
                    // Painted before Wi-Fi joins and TLS borrows the frame. The
                    // confirmation then honors only Back and Power.
                    Action::Activate if same => ui.with_hub_parts(events.control, |board, parts|
                        parts.paint_hub_comparison(board, frame, digits, None, false)).map_err(|_| NOT_READY),
                    Action::Sleep => Err(POWER_CANCEL),
                    Action::Activate => Err(DIFFERENT),
                    _ => Err(exchange::CANCELLED),
                };
                ui.render_returned(synthetic, before);
                return chosen;
            }
            Some(action @ (Action::Previous | Action::Next)) => {
                same = action == Action::Previous;
                ui.with_hub_parts(events.control, |board, parts| parts.paint_hub_comparison(board, frame, digits, Some(same), false))
                    .map_err(|_| NOT_READY)?;
            }
            Some(_) => {}
            None => app_power::delay_ms(10),
        }
        ui.render_returned(synthetic, before);
    }
    Err(exchange::EXPIRED)
}

#[derive(Clone, Copy)]
enum NetworkScreen<'a> {
    Keep,
    Status(&'a [u8]),
    Contact(&'a Origin),
    FinishJoin(&'a Origin),
    Cancellable(&'a [u8]),
    /// Preserve a code or comparison already on-screen if Back is still live.
    KeepCancellable(&'a [u8]),
}

const RECONNECT_ATTEMPTS: usize = 3;
const RECONNECT_BACKOFF_MS: u32 = 500;
// Exceeds one 20 s `JOIN_TIMEOUT_MS` so a single DHCP/join timeout still gets
// one retry, while two consecutive timeouts stop cleanly.
const RECONNECT_BUDGET_MS: u32 = 25_000;

/// Bounded retry for a non-cancellable Wi-Fi join immediately after another
/// join tore down. Holds the current screen (`NetworkScreen::Keep`) and retries
/// only while `work` has not marked the pass done (either `JoinDuty::Online`
/// never ran or `work` returned `false` before offering any HTTP request) and
/// `network_ui` left the radio cleanly off.
#[inline(never)]
fn network_reconnect(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>,
    work: &mut dyn FnMut(&mut Board<'_>, &mut Frame, &mut dyn OnlinePorts, &dyn Fn() -> Option<Interruption>, &HubDuty<'_>, &mut newt_native_storage::reading_state::StateFacts) -> bool,
) -> SetupResult<()> {
    let began = ui.bus.board.millis();
    for attempt in 0..RECONNECT_ATTEMPTS {
        if attempt > 0 {
            app_power::delay_ms(RECONNECT_BACKOFF_MS << (attempt - 1));
        }
        let mut done = false;
        network_ui(ui, state, view, frame, sdk, events, NetworkScreen::Keep, &mut |board, _, frame, joined, cancelled, duty, facts| {
            done = work(board, frame, joined, cancelled, duty, facts);
        })?;
        if done || ui.bus.board.millis().wrapping_sub(began) >= RECONNECT_BUDGET_MS {
            return Ok(());
        }
    }
    Ok(())
}

#[inline(never)]
fn network(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, screen: NetworkScreen<'_>,
    work: &mut dyn FnMut(&mut Board<'_>, &mut Frame, &mut dyn OnlinePorts, &dyn Fn() -> Option<Interruption>, &HubDuty<'_>, &mut newt_native_storage::reading_state::StateFacts),
) -> SetupResult<()> {
    network_ui(ui, state, view, frame, sdk, events, screen, &mut |board, _, frame, joined, cancelled, duty, facts| {
        work(board, frame, joined, cancelled, duty, facts);
    })
}

#[inline(never)]
fn network_ui(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, frame: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, screen: NetworkScreen<'_>,
    work: &mut dyn FnMut(&mut Board<'_>, &mut crate::update_ui::Parts<'_, '_>, &mut Frame, &mut dyn OnlinePorts, &dyn Fn() -> Option<Interruption>, &HubDuty<'_>, &mut newt_native_storage::reading_state::StateFacts),
) -> SetupResult<()> {
    let mut network = WifiChoice::default();
    state.restore(&mut ui.bus.board, &mut network, Some(&mut view.password), sdk);
    if !network.saved { return Err(NO_WIFI); }
    // Keep one touch generation through association and the pass so Back
    // pressed while Wi-Fi joins is still valid when the pass checks it.
    let touch_first = newt_core::frame::INPUT_CAPS.touch_first();
    let (wait, progress, origin) = match screen {
        NetworkScreen::Cancellable(message) if touch_first => (Some(message), None, None),
        NetworkScreen::KeepCancellable(message) if touch_first && !ui.publishes_hub_back() => (Some(message), None, None),
        NetworkScreen::Status(message) | NetworkScreen::Cancellable(message) => (None, Some(message), None),
        NetworkScreen::Contact(origin) => (None, Some(CONTACTING_HUB), Some(origin)),
        NetworkScreen::FinishJoin(origin) if touch_first => (Some(WAITING_MAIN_FINISH), None, Some(origin)),
        NetworkScreen::FinishJoin(origin) => (None, Some(WAITING_MAIN_FINISH), Some(origin)),
        NetworkScreen::Keep | NetworkScreen::KeepCancellable(_) => (None, None, None),
    };
    if progress.is_some() {
        paint(ui, frame, CONNECTING_WIFI, false);
    }
    if let Some(message) = wait {
        ui.with_hub_parts(events.control, |board, parts| parts.paint_hub_wait(board, frame, message, origin))
            .map_err(|_| NOT_READY)?;
    }
    let floor = state.hub_floor();
    let hub_duty = HubDuty::new(floor.as_ref());
    let cancellable = matches!(screen, NetworkScreen::Cancellable(_) | NetworkScreen::FinishJoin(_));
    let private = newt_device_ui::update::update_frame_private(view);
    let report = ui.with_parts(|board, parts| sdk.with_join(|ports| {
        hub_entropy::join(&network, &mut view.password, ports, &mut |joined, duty| match duty {
            JoinDuty::Started => {}
            JoinDuty::Wait => {
                app_power::delay_ms(10);
                #[cfg(feature = "dev-usb")]
                { parts.joining = true; }
                if parts.poll_ready(board, private, Some(frame), events).is_err() { app_power::stop(); }
            }
            JoinDuty::Online => {
                // This paint finishes before online work can lend the frame to TLS.
                if let Some(message) = progress
                    && parts.paint_hub_online(board, frame, message, origin, cancellable).is_err()
                {
                    app_power::stop();
                }
                #[cfg(feature = "hub-adoption-bench")]
                parts.trace_hub_bench("setup-joined");
                // The relay waits under the code or the confirmed comparison,
                // which offer only Back. A queued Confirm belongs to the
                // previous screen, while Back still cancels.
                let back = events.control.back_button();
                let queue = core::cell::RefCell::new(&mut *events.queue);
                // The online pass borrows the pixels, but cancellation can still
                // resolve Back against the already published prompt.
                let touch = core::cell::RefCell::new(parts.take_hub_touch());
                let cancelled = || {
                    use newt_input_policy::Button;
                    use newt_input_policy::touch_dispatch::PanelAction;
                    let mut queue = queue.borrow_mut();
                    // A navigation press can land after the discard and hide a
                    // Back or Power behind it, so retire it and look again.
                    // Only this loop takes from the queue, so the head it peeks
                    // stays put. What remains is Power, Back, the open's
                    // cancel-Back past Power, or a DEV ticket, which cannot be
                    // retired without its bridge and so cancels.
                    let button = loop {
                        queue.discard_navigation(back);
                        let Some(button) = queue.peek_button() else {
                            let action = touch.borrow_mut().get()?.take(|| queue.try_receive_panel())?;
                            return match action {
                                PanelAction::Home => Some(Interruption::Back),
                                PanelAction::Tap(tap) if tap.action == Action::Back => Some(Interruption::Back),
                                _ => None,
                            };
                        };
                        if !queue.physical_at_head() || button == back as u8 || button >= Button::Power as u8 {
                            break button;
                        }
                    };
                    Some(if button == Button::Power as u8 { Interruption::Power } else { Interruption::Back })
                };
                work(board, parts, frame, joined, &cancelled, &hub_duty, state.hub_facts());
                parts.restore_hub_touch(touch.into_inner());
                #[cfg(feature = "hub-adoption-bench")]
                parts.trace_hub_bench("setup-duty");
            }
        })
    }));
    #[cfg(feature = "hub-adoption-bench")]
    ui.with_parts(|_, parts| parts.trace_hub_bench("setup-stopped"));
    if !report.run.off || sdk.flash_fenced_for_wifi() { return Err(UNCONFIRMED); }
    crate::update_network_clock::apply_hub(
        &mut ui.bus.board, &mut ui.bus.log, hub_duty.network_time(),
        report.run.off, sdk.flash_fenced_for_wifi(),
    );
    if !state.save_hub_floor(floor.as_ref()) { return Err(UNCONFIRMED); }
    Ok(())
}

pub(crate) trait OnlinePorts: JoinPorts + hub_entropy::PowerSave {}
impl<T: JoinPorts + hub_entropy::PowerSave> OnlinePorts for T {}

#[inline(never)]
fn claim(board: &mut Board<'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts, duty: &HubDuty<'_>,
    credentials: &DeviceCredentials, genesis: &[u8], delivery: Option<&Setup<'_>>, resumed: bool,
    enrollment: Option<&[u8]>,
) -> SetupResult<(Hash, Option<Hash>, NetworkEntropy<Reserve>)> {
    let entropy = &mut hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
    let collection = credentials.checkpoint.collection;
    let reserved = Reserve::sample(entropy)?;
    let delivery = delivery.filter(|setup| setup.purpose() == Purpose::First
        && setup.origin() == credentials.origin.as_str()
        && setup.trust() == credentials.trust);
    let known_delivery = delivery
        .filter(|setup| grant_from_file(&credentials.device, setup.invite()) == credentials.grant)
        .map(|setup| sha256(setup.invite()));
    let mut clock = HubClock(board.monotonic_clock());
    update_https::with_hub_https(frame, duty, |http| {
        if let Some(request) = enrollment {
            return public::enroll(http, &mut clock, credentials, request, entropy)
                .map(|found| (found, None, reserved));
        }
        if resumed {
            match reconcile(http, &mut clock, credentials, entropy) {
                Ok(found) if found == collection => return Ok((found, known_delivery, reserved)),
                Err(HubFailure::Status(403, _)) => {}
                Err(error) => return Err(notice(error)),
                _ => return Err(UNCONFIRMED),
            }
        }
        let delivery = delivery.ok_or(if public::official(credentials) { UNCONFIRMED } else { NEED_FILE })?;
        board.with_reader_io(|panel, _| panel.with_parse(|scratch| {
            let packet = WipeSlice(scratch.get_mut(..MAX_GENESIS_V2 + 52).ok_or(NOT_READY)?);
            let request = client::setup_request(delivery.invite(), &credentials.grant, genesis, packet.0)
                .map_err(|_| NOT_READY)?;
            let mut reply = [0; 35];
            let len = post_sync_file(http, &mut clock, credentials, Purpose::First, request, &mut reply)?;
            let confirmed = client::setup_collection(&reply[..len]).map_err(|_| UNCONFIRMED)?;
            if confirmed != collection { return Err(UNCONFIRMED); }
            Ok((confirmed, Some(sha256(delivery.invite())), reserved))
        })).map_err(|_| NOT_READY)?.map_err(|_| NOT_READY)?
    })
}

fn reconcile(http: &mut Https<'_>, clock: &mut HubClock, credentials: &DeviceCredentials,
    entropy: &mut NetworkEntropy<impl TryCryptoRng>,
) -> Result<Hash, HubFailure> {
    let mut bytes = [0; Body::OVERHEAD + 1];
    let mut body = Body::new(&Request::SetupReconcile, &mut bytes).map_err(|_| HubFailure::Transport)?;
    let mut reply = [0; 35];
    let mut link = SignedLink { http, clock, credentials, collection: &credentials.checkpoint.collection, began: None };
    let len = link.call(&mut body, &mut reply, entropy).map_err(|error| {
        if error == HubFailure::ChallengeRefused { HubFailure::Status(403, false) } else { error }
    })?;
    client::setup_collection(&reply[..len]).map_err(|_| HubFailure::Transport)
}

struct SignedLink<'a, 'frame> {
    http: &'a mut Https<'frame>,
    clock: &'a mut HubClock,
    credentials: &'a DeviceCredentials,
    collection: &'a Hash,
    began: Option<u32>,
}

impl SignedLink<'_, '_> {
    #[inline(never)]
    fn call(
        &mut self, body: &mut Body<'_>, reply: &mut [u8], entropy: &mut NetworkEntropy<impl TryCryptoRng>,
    ) -> Result<usize, HubFailure> {
        let service = Service { origin: self.credentials.origin.as_str(), grant: &self.credentials.grant,
            collection: self.collection };
        let mut path = [0; 32];
        path[..4].copy_from_slice(b"/v1/");
        let suffix = body.operation().suffix().as_bytes();
        let route = 4 + suffix.len();
        path.get_mut(4..route).ok_or(HubFailure::Url)?.copy_from_slice(suffix);
        let path = core::str::from_utf8(&path[..route]).map_err(|_| HubFailure::Url)?;
        let mut challenge = [0; client::CHALLENGE_REPLY];
        let len = self.post("/v1/challenge", &service.ask(), &mut challenge).map_err(|error| {
            if matches!(error, HubFailure::Status(403, _)) { HubFailure::ChallengeRefused } else { error }
        })?;
        // The challenge TLS connection has returned the frame before signing.
        let challenge = Challenge::decode(&challenge[..len]).map_err(|_| HubFailure::Transport)?;
        let request = body.sign_p256::<SdkP256>(&service, challenge, &self.credentials.secrets.service, entropy)
            .map_err(|_| HubFailure::Transport)?;
        self.post(path, request, reply)
    }

    fn post(&mut self, path: &str, body: &[u8], reply: &mut [u8]) -> Result<usize, HubFailure> {
        let budget = match self.began {
            Some(began) => exchange::remaining(began, self.clock.millis()).min(CLAIM_MS),
            None => CLAIM_MS,
        };
        if budget == 0 { return Err(HubFailure::Deadline); }
        self.http.limit(budget, self.clock);
        self.http.hub_pass(&self.credentials.origin, &self.credentials.trust, self.clock,
            |pass| pass.post(path, body, reply))?
    }
}

#[inline(never)]
fn post_sync_file(http: &mut Https<'_>, clock: &mut HubClock, credentials: &DeviceCredentials,
    purpose: Purpose, body: &[u8], reply: &mut [u8],
) -> SetupResult<usize> {
    let path = match purpose {
        Purpose::First => "/v1/setup/first",
        Purpose::Join => "/v1/setup/join",
    };
    http.limit(CLAIM_MS, clock);
    http.hub_pass(&credentials.origin, &credentials.trust, clock, |pass| pass.post(path, body, reply))
        .and_then(core::convert::identity).map_err(|error| match error {
            HubFailure::Status(403, _) => NEED_FILE,
            other => notice(other),
        })
}

fn notice(error: HubFailure) -> &'static [u8] {
    match error {
        HubFailure::Trust(_) => WRONG_HUB,
        HubFailure::OfficialTrust => b"Couldn't verify Newt Hub. Check for a Newt update or try again later.",
        HubFailure::Status(403, _) | HubFailure::ChallengeRefused => UNCONFIRMED,
        HubFailure::Status(503, _) => b"Newt Hub isn't available right now. Try again later.",
        HubFailure::Status(429, _) => b"Too many tries. Wait a moment and try again.",
        HubFailure::Deadline => b"Connection to Newt Hub timed out. Try again.",
        HubFailure::Connect | HubFailure::Closed | HubFailure::Transport =>
            b"Couldn't connect to Newt Hub. Check your Wi-Fi and try again.",
        HubFailure::Unverified => b"Couldn't verify a secure connection to Newt Hub.",
        _ => NETWORK,
    }
}

#[inline(never)]
fn fresh(
    delivery: Option<&Setup<'_>>,
    entropy: &mut NetworkEntropy<impl TryCryptoRng>,
    scratch: &mut [u8],
    genesis: &mut [u8],
) -> SetupResult<(newt_sdk_heap::Fixed<DeviceCredentials>, usize)> {
    let secrets = new_secrets(entropy)?;
    let device = sample_id(entropy)?;
    let grant = match delivery {
        Some(delivery) => grant_from_file(&device, delivery.invite()),
        None => sample_id(entropy)?,
    };
    if grant == [0; 16] { return Err(NOT_READY); }
    let genesis_len = genesis_bytes_for_suite(device, &secrets, Suite::V2, entropy, scratch, genesis)?;
    let credentials = finish_fresh(delivery, entropy, secrets, device, grant, &genesis[..genesis_len])?;
    Ok((credentials, genesis_len))
}

#[inline(never)]
fn finish_fresh(
    delivery: Option<&Setup<'_>>,
    entropy: &mut NetworkEntropy<impl TryCryptoRng>,
    secrets: DeviceSecrets,
    device: [u8; 16],
    grant: [u8; 16],
    genesis: &[u8],
) -> SetupResult<newt_sdk_heap::Fixed<DeviceCredentials>> {
    let hash = sha256(genesis);
    let at = Checkpoint { collection: hash, head: hash, version: 0, epoch: 0 };
    let (origin, trust) = delivery.map(|setup| (setup.origin(), setup.trust()))
        .unwrap_or((newt_core::hub_time::OFFICIAL_ORIGIN, newt_hub_protocol::device::credentials::Trust::Ca));
    let mut credentials = DeviceCredentials::new(origin, trust, device, grant, secrets, at)
        .map_err(|_| NOT_READY)?;
    let keys = initial_keys(&*sample(entropy)?, &hash).map_err(|_| NOT_READY)?;
    credentials.keys = Some(CollectionKeys { content: keys.content, id: keys.id });
    newt_sdk_heap::Fixed::try_new(credentials).ok_or(NOT_READY)
}

#[inline(never)]
fn genesis_bytes_for_suite(
    device: [u8; 16],
    secrets: &DeviceSecrets,
    suite: Suite,
    entropy: &mut NetworkEntropy<impl TryCryptoRng>,
    scratch: &mut [u8],
    output: &mut [u8],
) -> SetupResult<usize> {
    let scratch = WipeSlice(scratch);
    let (desc_buf, rest) = scratch.0.split_at_mut_checked(DESCRIPTOR_BYTES_V2).ok_or(NOT_READY)?;
    let (wrap_key, arena) = rest.split_first_chunk_mut::<{ xwing::PK_LEN }>().ok_or(NOT_READY)?;
    let desc_len = device_descriptor_for_suite(
        desc_buf, &device, secrets, true, suite, entropy, wrap_key, arena,
    )?;
    let codec = Codec::new(&V1Bounds, <SdkP256 as newt_hub_protocol::ecdsa::P256Port>::point);
    let min_suite = match suite {
        Suite::V1 => Suite::V1,
        Suite::V2 => Suite::V2,
    };
    let encoded = encode_genesis(&codec, suite, min_suite, &desc_buf[..desc_len], output)
        .map_err(|_| NO_IDENTITY)?;
    Ok(encoded.len())
}

// Encoded descriptor sizes: V1 (32 B X25519) = 187 B; V2 (1,216 B X-Wing) = 1,372 B.
const DESCRIPTOR_BYTES_V2: usize = 1_372;

#[inline(never)]
fn device_descriptor_for_suite(
    output: &mut [u8],
    device: &[u8; 16],
    secrets: &DeviceSecrets,
    main: bool,
    suite: Suite,
    entropy: &mut NetworkEntropy<impl TryCryptoRng>,
    wrap_key: &mut [u8; xwing::PK_LEN],
    arena: &mut [u8],
) -> SetupResult<usize> {
    let signing = ecdsa::public_key::<SdkP256>(&secrets.signing, entropy).map_err(|_| NO_IDENTITY)?;
    let service = ecdsa::public_key::<SdkP256>(&secrets.service, entropy).map_err(|_| NO_IDENTITY)?;
    let codec = Codec::new(&V1Bounds, <SdkP256 as newt_hub_protocol::ecdsa::P256Port>::point);
    let role = if main { 1 } else { 2 };
    let encoded = match suite {
        Suite::V1 => {
            let wrap = wrap_public(&secrets.wrap);
            encode_device(&codec, device, role, &signing, &service, &wrap, output)
                .map_err(|_| NO_IDENTITY)?
        }
        Suite::V2 => {
            let arena = WipeSlice(arena);
            xwing::public_key_into(&secrets.wrap, wrap_key, arena.0).map_err(|_| NO_IDENTITY)?;
            let encoded = encode_device(&codec, device, role, &signing, &service, wrap_key, output);
            wrap_key.zeroize();
            encoded
                .map_err(|_| NO_IDENTITY)?
        }
    };
    Ok(encoded.len())
}

fn new_secrets(entropy: &mut NetworkEntropy<impl TryCryptoRng>) -> SetupResult<DeviceSecrets> {
    Ok(DeviceSecrets { signing: sample(entropy)?, service: sample(entropy)?, wrap: sample(entropy)? })
}

fn sample(entropy: &mut NetworkEntropy<impl TryCryptoRng>) -> SetupResult<Zeroizing<[u8; 32]>> {
    entropy.key().map_err(|_| NO_ENTROPY)
}

// The grant is unpredictable before the reader generates its random device ID.
// Binding it to the file lets a resumed claim delete the same file only.
fn grant_from_file(device: &[u8; 16], invite: &Hash) -> [u8; 16] {
    let digest = hmac_sha256(invite, device);
    let mut grant = [0; 16];
    grant.copy_from_slice(&digest[..16]);
    grant
}

fn sample_id(entropy: &mut NetworkEntropy<impl TryCryptoRng>) -> SetupResult<[u8; 16]> {
    let id = *sample(entropy)?.first_chunk::<16>().ok_or(NOT_READY)?;
    if id == [0; 16] { Err(NOT_READY) } else { Ok(id) }
}

pub(crate) struct Reserve { fresh: Zeroizing<[u8; 44]>, used: usize }
impl Reserve {
    // A new local sealing key and one nonce, pre-drawn exclusively from hardware
    // `RadioEntropy` while the radio is connected. Compile-time bound prevents
    // any deterministic or non-TRNG source from ever feeding production seals.
    pub(crate) fn sample<'a, P: hub_entropy::PowerSave + ?Sized>(
        entropy: &mut NetworkEntropy<RadioEntropy<hub_entropy::JoinedRadio<'a, P>>>,
    ) -> SetupResult<NetworkEntropy<Self>>
    where
        RadioEntropy<hub_entropy::JoinedRadio<'a, P>>: TryCryptoRng,
    {
        let mut fresh = Zeroizing::new([0; 44]);
        fresh[..32].copy_from_slice(&*sample(entropy)?);
        fresh[32..].copy_from_slice(&sample(entropy)?[..12]);
        Ok(NetworkEntropy::from_ready_source(Self { fresh, used: 0 }))
    }
}

impl TryRng for Reserve {
    type Error = core::fmt::Error;
    fn try_next_u32(&mut self) -> Result<u32, Self::Error> { Err(core::fmt::Error) }
    fn try_next_u64(&mut self) -> Result<u64, Self::Error> { Err(core::fmt::Error) }
    fn try_fill_bytes(&mut self, output: &mut [u8]) -> Result<(), Self::Error> {
        let end = self.used.checked_add(output.len()).ok_or(core::fmt::Error)?;
        let input = self.fresh.get_mut(self.used..end).ok_or(core::fmt::Error)?;
        output.copy_from_slice(input);
        input.zeroize();
        self.used = end;
        Ok(())
    }
}
impl TryCryptoRng for Reserve {}

struct HubClock(MonotonicClock);
impl Clock for HubClock {
    fn millis(&mut self) -> u32 { self.0.millis() }
}
