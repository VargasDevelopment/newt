// SPDX-License-Identifier: MIT

//! Device removal (`kind = 2`) over the shared crash-safe `hub_cutover` engine.
use super::*;
use super::cutover::{
    Buffers, CutoverCopy, assemble_and_freeze, credentials_with_suite, cutover_state,
    in_frame, resume_signed,
    restore, run_passes, sign_draft, stage_and_freeze,
};
use newt_core::{
    hub_cutover::{self as journal, Phase, STATE_BYTES},
    hub_roster_state::MAX_BODY_V2,
};
use newt_hub_protocol::{
    device::seal::CUTOVER_RECORD,
    roster::{P256, VerifiedRoster},
    wire::{Codec, Form, MAX_DEVICES, Name, Suite, V1Bounds},
};
use newt_native_storage::{
    hub_one_book::removal::{CutoverKind, Removal},
    hub_wire::{HubWire, Sha256},
};
use newt_sdk_heap::{Bytes, lent_size, with_lent};

const RETRY: &[u8] = b"Removal couldn't be confirmed. Choose Remove a Newt again to finish.";
const STOPPED: &[u8] = b"Removal stopped early. Choose Remove a Newt again if needed.";
const LEGACY_PENDING: &[u8] = b"Previous removal is still pending. Choose Remove a Newt again to finish.";
const ROSTER_CHANGED: &[u8] = b"The list of Newts changed. Sync to update it.";
const REFUSED: &[u8] = b"Removal couldn't start. The other Newt's access didn't change.";
const UPGRADE_PENDING: &[u8] = b"Sync upgrade is in progress. Choose Upgrade Sync security to finish.";
const DONE: &[u8] = b"Newt removed.";

const REMOVE_COPY: CutoverCopy = CutoverCopy {
    prepare: b"Preparing to remove the Newt...",
    staging: b"Updating places on Newt Hub...",
    finishing: b"Finishing removal...",
    retry: RETRY,
    stopped: STOPPED,
    roster_changed: ROSTER_CHANGED,
    refused: REFUSED,
    add_pending: b"Finish adding your Newt before removing one.",
    other_pending: UPGRADE_PENDING,
    main_required: b"Only your main Newt can remove Newts. Sync first.",
    done: DONE,
};

pub(crate) fn run(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>,
    frame: &mut Frame, sdk: &mut Sdk, events: &mut Events<'_, '_>, retry: u8,
) -> ! {
    run_passes(
        ui, state, view, frame, sdk, events, retry, RETRY,
        crate::update_boot::UpdateModeRequest::HubRemoveRetry(retry + 1),
        Some(crate::update_boot::UpdateModeRequest::HubRemove), "Remove a Newt",
        auto_retry_allowed,
        remove,
    )
}

#[inline(never)]
fn auto_retry_allowed(state: &mut State, board: &mut Board<'_>, frame: &mut Frame) -> bool {
    let Some((phase, _, target)) = cutover_state(state, board, frame) else { return false; };
    if phase == Phase::Empty { return false; }
    let Some((creds, _)) = credentials_with_suite(state, board) else { return false; };
    target != Some(creds.device)
}

#[inline(never)]
fn remove(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>,
    frame: &mut Frame, sdk: &mut Sdk, events: &mut Events<'_, '_>,
) -> SetupResult<Option<&'static [u8]>> {
    if state.hub_status(&mut ui.bus.board) != (Status::Active { enabled: true }) {
        return Err(b"Turn on Sync before removing a Newt.");
    }
    let (credentials, min_suite) = credentials_with_suite(state, &mut ui.bus.board).ok_or(RETRY)?;
    let (phase, payload_len, _) = cutover_state(state, &mut ui.bus.board, frame).ok_or(RETRY)?;

    // `Phase::Signed` and `Phase::Prepared` work strictly over lent framebuffers
    // (`frame` offline, `panel.with_parse` online) — ZERO `24 KiB` heap across TLS!
    if let Phase::Signed(len) = phase {
        let done = resume_signed(
            ui, state, view, frame, sdk, events, &credentials, min_suite, CutoverKind::Remove,
            len, &REMOVE_COPY,
        )?;
        return finish_stats(ui, state, view, frame, sdk, events, MembershipNotice {
            success: done.ok_or(RETRY)?,
            pending: b"Newt removed. Stats couldn't be confirmed. Choose Sync in the reading menu.",
        }).map(Some);
    }

    let at = state.main_checkpoint(&mut ui.bus.board, &credentials, frame)
        .ok_or(REMOVE_COPY.main_required)?;
    if let Phase::Prepared(len) = phase {
        let target = in_frame(frame, |work| {
            let stored = state.cutover(&mut ui.bus.board, |file| journal::read::<_, Sha256>(file, work))?;
            (stored.phase() == Phase::Prepared(len)).then(|| stored.target().copied()).flatten()
        }).ok_or(RETRY)?;
        if target == credentials.device {
            return Err(UPGRADE_PENDING);
        }
        let removal = plan_from_card(state, &mut ui.bus.board, &at, min_suite, target, frame);
        let removal = removal.as_ref().ok_or(RETRY)?;
        sign_draft(ui, state, view, frame, sdk, events, &credentials, removal, len, &REMOVE_COPY)?;
        return Ok(None);
    }

    // Staging keeps only the journal's progress prefix (`~808 B`) + sealed key (`75 B`) on heap.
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

    let target = match stored.target() {
        Some(target) if *target == credentials.device => return Err(UPGRADE_PENDING),
        Some(target) => *target,
        None => choose_target(ui, state, view, frame, events, &at)?,
    };
    let removal = plan_from_card(state, &mut ui.bus.board, &at, min_suite, target, frame);
    let removal = removal.as_ref().ok_or(RETRY)?;
    let mut confirm = |ui: &mut ModeUi<'_>, state: &mut State, view: &UpdateView<'_>,
        frame: &mut Frame, events: &mut Events<'_, '_>| {
        confirm_legacy_target(ui, state, view, frame, events, &at, target)
    };
    stage_and_freeze(
        ui, state, view, frame, sdk, events, &credentials, min_suite, &at, removal, target,
        &REMOVE_COPY, &mut work, stored, Some(&mut confirm),
        &mut |board, frame, joined, facts, inventory, manifest_root, sealing_key, epoch_key| {
            assemble_and_freeze(
                board, frame, joined, facts, &credentials, min_suite, removal,
                None, inventory, manifest_root, sealing_key, epoch_key,
            )
        },
    )
}

#[inline(never)]
fn plan_from_card(
    state: &mut State, board: &mut Board<'_>, at: &Checkpoint, min_suite: Suite,
    target: [u8; 16], frame: &mut Frame,
) -> Option<Removal> {
    let (current, scratch) = frame.split_first_chunk_mut::<MAX_BODY_V2>()?;
    let size = state.main_head(board, at, current, scratch)?;
    plan(at, min_suite, target, &current[..size], scratch)
}

#[inline(never)]
fn plan(at: &Checkpoint, min_suite: Suite, target: [u8; 16], current: &[u8], frame: &mut [u8]) -> Option<Removal> {
    let (work, rest) = frame.split_first_chunk_mut::<{ lent_size::<VerifiedRoster>() }>()?;
    with_lent(work, |roster| {
        VerifiedRoster::from_body_into(roster, P256::of::<SdkP256>(), at, current).ok()?;
        let roster = roster.as_ref()?;
        if roster.suite() < min_suite || roster.min_suite() < min_suite {
            return None;
        }
        Removal::new_with_parent(roster, current, target, rest)
    }).flatten()
}

#[derive(Clone, Copy)]
struct Choice { id: [u8; 16], tag: u16 }

#[inline(never)]
fn read_choices(
    state: &mut State, board: &mut Board<'_>, at: &Checkpoint, frame: &mut Frame,
) -> SetupResult<([Choice; MAX_DEVICES], usize)> {
    if at.version == 0 { return Err(b"No other Newts are paired."); }
    let (body_buf, scratch) = frame.split_first_chunk_mut::<MAX_BODY_V2>().ok_or(RETRY)?;
    let size = state.main_head(board, at, body_buf, scratch).ok_or(RETRY)?;
    let current = &body_buf[..size];
    let codec = Codec::new(&V1Bounds, |_| Ok(true));
    let body = codec.decode(Form::SignedBody, current).map_err(|_| RETRY)?;
    let core = codec.decode(Form::Core, body.field(0).map_err(|_| RETRY)?.encoded()).map_err(|_| RETRY)?;
    let mut choices = [Choice { id: [0; 16], tag: 0 }; MAX_DEVICES];
    let mut count = 0;
    for member in core.named(Name::Devices).map_err(|_| RETRY)?.items().map_err(|_| RETRY)? {
        let member = codec.decode(Form::Device, member.map_err(|_| RETRY)?.encoded()).map_err(|_| RETRY)?;
        let id = member.named(Name::Id).and_then(|field| field.bytes()).map_err(|_| RETRY)?
            .try_into().map_err(|_| RETRY)?;
        let (tag, main) = HubWire.device_tag(current, &id).ok_or(RETRY)?;
        if main { continue; }
        *choices.get_mut(count).ok_or(RETRY)? = Choice { id, tag };
        count += 1;
    }
    if count == 0 { return Err(b"No other Newts are paired."); }
    Ok((choices, count))
}

#[inline(never)]
fn choose_target(
    ui: &mut ModeUi<'_>, state: &mut State, view: &UpdateView<'_>,
    frame: &mut Frame, events: &mut Events<'_, '_>, at: &Checkpoint,
) -> SetupResult<[u8; 16]> {
    let (choices, count) = read_choices(state, &mut ui.bus.board, at, frame)?;
    choose(ui, view, frame, events, &choices[..count])
}

#[inline(never)]
fn confirm_legacy_target(
    ui: &mut ModeUi<'_>, state: &mut State, view: &UpdateView<'_>,
    frame: &mut Frame, events: &mut Events<'_, '_>, at: &Checkpoint, target: [u8; 16],
) -> SetupResult<()> {
    let (choices, count) = read_choices(state, &mut ui.bus.board, at, frame)?;
    let choice = choices[..count].iter().copied().find(|c| c.id == target).ok_or(RETRY)?;
    confirm_legacy_recovery(ui, view, frame, events, choice)
}

fn choose(
    ui: &mut ModeUi<'_>, view: &UpdateView<'_>, frame: &mut Frame, events: &mut Events<'_, '_>,
    choices: &[Choice],
) -> SetupResult<[u8; 16]> {
    const CANCELLED: &[u8] = b"No Newt removed.";
    discard(ui, view, frame, events);
    let mut focus = 0;
    let mut confirmation = false;
    let mut started = ui.bus.board.millis();
    paint_choice(ui, frame, events.control, choices, focus, confirmation)?;
    while ui.bus.board.millis().wrapping_sub(started) < update_mode::INACTIVITY_MS {
        let mut synthetic = false;
        ui.poll(view, Some(frame), events).map_err(|_| RETRY)?;
        let before = ui.generation();
        let buttons = HubButtons::Remove { focus, count: choices.len(), confirmation };
        let changed = match ui.next_hub_action(view, frame, events, &mut synthetic, |index| {
            let index = usize::from(index);
            if confirmation || index >= choices.len() { return false; }
            focus = index;
            true
        }).map_err(|_| RETRY)?.and_then(|input| buttons.action(input))
        {
            Some(Action::Activate) if confirmation => return Ok(choices[focus].id),
            Some(Action::Activate) => {
                if choices.iter().filter(|member| member.tag == choices[focus].tag).count() > 1 {
                    return Err(b"Two Newts have the same tag, so it isn't safe to pick one. Removal is unavailable.");
                }
                confirmation = true;
                true
            }
            Some(Action::Back | Action::Sleep) => return Err(CANCELLED),
            Some(Action::Previous) => { focus -= 1; true }
            Some(Action::Next) => { focus += 1; true }
            _ => false,
        };
        if changed {
            paint_choice(ui, frame, events.control, choices, focus, confirmation)?;
            started = ui.bus.board.millis();
        }
        ui.render_returned(synthetic, before);
        if !changed { app_power::delay_ms(10); }
    }
    Err(CANCELLED)
}

#[inline(never)]
fn confirm_legacy_recovery(
    ui: &mut ModeUi<'_>, view: &UpdateView<'_>, frame: &mut Frame, events: &mut Events<'_, '_>,
    choice: Choice,
) -> SetupResult<()> {
    discard(ui, view, frame, events);
    let label = device_label(choice.tag);
    let started = ui.bus.board.millis();
    ui.with_hub_parts(events.control, |board, parts| parts.paint_legacy_recovery(board, frame, &label)).map_err(|_| RETRY)?;
    while ui.bus.board.millis().wrapping_sub(started) < update_mode::INACTIVITY_MS {
        let mut synthetic = false;
        ui.poll(view, Some(frame), events).map_err(|_| RETRY)?;
        let before = ui.generation();
        match ui.next_hub_action(view, frame, events, &mut synthetic, |_| false).map_err(|_| RETRY)?
            .and_then(|input| HubButtons::LegacyRecovery.action(input))
        {
            Some(Action::Activate) => return Ok(()),
            Some(Action::Back | Action::Sleep) => return Err(LEGACY_PENDING),
            _ => {}
        }
        ui.render_returned(synthetic, before);
        app_power::delay_ms(10);
    }
    Err(LEGACY_PENDING)
}

fn device_label(tag: u16) -> [u8; 9] {
    let mut label = *b"Newt 0000";
    label[5..].copy_from_slice(&newt_device_ui::sync_digits(tag));
    label
}

fn paint_choice(
    ui: &mut ModeUi<'_>, frame: &mut Frame, control: &newt_input_policy::UiControl<'_>, choices: &[Choice], focus: usize, confirmation: bool,
) -> SetupResult<()> {
    let mut labels = [[0; 9]; MAX_DEVICES];
    for (label, choice) in labels.iter_mut().zip(choices) {
        *label = device_label(choice.tag);
    }
    ui.with_hub_parts(control, |board, parts| parts.paint_remove(board, frame, &labels[..choices.len()], focus, confirmation))
        .map_err(|_| RETRY)
}
