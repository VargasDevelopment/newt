// SPDX-License-Identifier: MIT

//! Device removal (`kind = 2`) over the shared crash-safe `hub_cutover` engine.
use super::*;
use super::cutover::{
    Buffers, CutoverCopy, assemble_and_freeze, credentials_with_suite, cutover_state,
    read_journal, resume_signed,
    restore, run_passes, sign_draft, stage_and_freeze,
};
use newt_core::{
    hub_cutover::{Phase, STATE_BYTES},
    hub_roster_state::MAX_BODY_V2,
};
use newt_hub_protocol::{
    device::seal::CUTOVER_RECORD,
    roster::{P256, VerifiedRoster},
    wire::{Codec, Form, MAX_DEVICES, Name, Suite, V1Bounds},
};
use newt_native_storage::{
    hub_one_book::removal::{CutoverKind, Removal},
    hub_wire::HubWire,
};
use newt_sdk_heap::{Bytes, lent_size, with_lent};

const REMOVE_COPY: CutoverCopy = CutoverCopy {
    prepare: REMOVAL_PREPARING,
    staging: REMOVAL_STAGING,
    finishing: REMOVAL_FINISHING,
    retry: REMOVAL_UNCONFIRMED,
    stopped: REMOVAL_STOPPED,
    roster_changed: REMOVAL_ROSTER_CHANGED,
    refused: REMOVAL_REFUSED,
    add_pending: REMOVAL_ADD_PENDING,
    other_pending: UPGRADE_PENDING,
    main_required: MAIN_REMOVES,
    done: REMOVED,
};

pub(crate) fn run(
    ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>,
    frame: &mut Frame, sdk: &mut Sdk, events: &mut Events<'_, '_>, retry: u8,
) -> ! {
    run_passes(
        ui, state, view, frame, sdk, events, retry, REMOVAL_UNCONFIRMED,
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
) -> SetupResult<Option<Notice>> {
    if state.hub_status(&mut ui.bus.board) != (Status::Active { enabled: true }) {
        return Err(REMOVAL_NEEDS_SYNC);
    }
    let (credentials, min_suite) = credentials_with_suite(state, &mut ui.bus.board).ok_or(REMOVAL_UNCONFIRMED)?;
    let (phase, payload_len, _) = cutover_state(state, &mut ui.bus.board, frame).ok_or(REMOVAL_UNCONFIRMED)?;

    // `Phase::Signed` and `Phase::Prepared` work strictly over lent framebuffers
    // (`frame` offline, `panel.with_parse` online) — ZERO `24 KiB` heap across TLS!
    if let Phase::Signed(len) = phase {
        let done = resume_signed(
            ui, state, view, frame, sdk, events, &credentials, min_suite, CutoverKind::Remove,
            len, &REMOVE_COPY,
        )?;
        return finish_stats(ui, state, view, frame, sdk, events, MembershipNotice {
            success: done.ok_or(REMOVAL_UNCONFIRMED)?,
            pending: REMOVED_NO_STATS,
        }).map(Some);
    }

    let Some(at) = state.main_checkpoint(&mut ui.bus.board, &credentials, frame) else {
        return Err(REMOVE_COPY.main_required);
    };
    if let Phase::Prepared(len) = phase {
        let target = read_journal(state, &mut ui.bus.board, frame)
            .filter(|stored| stored.phase() == Phase::Prepared(len))
            .and_then(|stored| stored.target().copied()).ok_or(REMOVAL_UNCONFIRMED)?;
        if target == credentials.device {
            return Err(UPGRADE_PENDING);
        }
        let removal = plan_from_card(state, &mut ui.bus.board, &at, min_suite, target, frame);
        let removal = removal.as_ref().ok_or(REMOVAL_UNCONFIRMED)?;
        return sign_draft(ui, state, view, frame, sdk, events, &credentials, removal, len, &REMOVE_COPY)
            .map(|()| None).ok_or(REMOVAL_UNCONFIRMED);
    }

    // Staging keeps only the journal's progress prefix (`~808 B`) + sealed key (`75 B`) on heap.
    let capacity = STATE_BYTES.max(payload_len);
    let mut memory = Bytes::try_new(capacity + CUTOVER_RECORD).ok_or(REMOVAL_UNCONFIRMED)?;
    let (package, rest) = memory.as_mut().split_at_mut(capacity);
    let key = rest.first_chunk_mut::<CUTOVER_RECORD>().ok_or(REMOVAL_UNCONFIRMED)?;
    let mut work = Buffers { key, package };
    // Bind the journal once and borrow it: unwrapping by value keeps a second
    // copy in this frame under the whole staging chain.
    let mut stored = restore(state, &mut ui.bus.board, &mut work, frame);
    let stored = stored.as_mut().ok_or(REMOVAL_UNCONFIRMED)?;
    if !matches!(stored.phase(), Phase::Empty | Phase::Staging) {
        return Ok(None);
    }

    let target = match stored.target() {
        Some(target) if *target == credentials.device => return Err(UPGRADE_PENDING),
        Some(target) => *target,
        None => choose_target(ui, state, view, frame, events, &at)?,
    };
    let removal = plan_from_card(state, &mut ui.bus.board, &at, min_suite, target, frame);
    let removal = removal.as_ref().ok_or(REMOVAL_UNCONFIRMED)?;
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
    if at.version == 0 { return Err(NONE_PAIRED); }
    let (body_buf, scratch) = frame.split_first_chunk_mut::<MAX_BODY_V2>().ok_or(REMOVAL_UNCONFIRMED)?;
    let size = state.main_head(board, at, body_buf, scratch).ok_or(REMOVAL_UNCONFIRMED)?;
    let current = &body_buf[..size];
    let codec = Codec::new(&V1Bounds, |_| Ok(true));
    let body = codec.decode(Form::SignedBody, current).map_err(|_| REMOVAL_UNCONFIRMED)?;
    let core = codec.decode(Form::Core, body.field(0).map_err(|_| REMOVAL_UNCONFIRMED)?.encoded()).map_err(|_| REMOVAL_UNCONFIRMED)?;
    let mut choices = [Choice { id: [0; 16], tag: 0 }; MAX_DEVICES];
    let mut count = 0;
    for member in core.named(Name::Devices).map_err(|_| REMOVAL_UNCONFIRMED)?.items().map_err(|_| REMOVAL_UNCONFIRMED)? {
        let member = codec.decode(Form::Device, member.map_err(|_| REMOVAL_UNCONFIRMED)?.encoded()).map_err(|_| REMOVAL_UNCONFIRMED)?;
        let id = member.named(Name::Id).and_then(|field| field.bytes()).map_err(|_| REMOVAL_UNCONFIRMED)?
            .try_into().map_err(|_| REMOVAL_UNCONFIRMED)?;
        let (tag, main) = HubWire.device_tag(current, &id).ok_or(REMOVAL_UNCONFIRMED)?;
        if main { continue; }
        *choices.get_mut(count).ok_or(REMOVAL_UNCONFIRMED)? = Choice { id, tag };
        count += 1;
    }
    if count == 0 { return Err(NONE_PAIRED); }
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
    let choice = choices[..count].iter().copied().find(|c| c.id == target).ok_or(REMOVAL_UNCONFIRMED)?;
    confirm_legacy_recovery(ui, view, frame, events, choice)
}

fn choose(
    ui: &mut ModeUi<'_>, view: &UpdateView<'_>, frame: &mut Frame, events: &mut Events<'_, '_>,
    choices: &[Choice],
) -> SetupResult<[u8; 16]> {
    discard(ui, view, frame, events);
    let mut focus = 0;
    let mut confirmation = false;
    let mut started = ui.bus.board.millis();
    paint_choice(ui, frame, events.control, choices, focus, confirmation)?;
    while ui.bus.board.millis().wrapping_sub(started) < update_mode::INACTIVITY_MS {
        let mut synthetic = false;
        ui.poll(view, Some(frame), events).map_err(|_| REMOVAL_UNCONFIRMED)?;
        let before = ui.generation();
        let buttons = HubButtons::Remove { focus, count: choices.len(), confirmation };
        let changed = match ui.next_hub_action(view, frame, events, &mut synthetic, |index| {
            let index = usize::from(index);
            if confirmation || index >= choices.len() { return false; }
            focus = index;
            true
        }).map_err(|_| REMOVAL_UNCONFIRMED)?.and_then(|input| buttons.action(input))
        {
            Some(Action::Activate) if confirmation => return Ok(choices[focus].id),
            Some(Action::Activate) => {
                if choices.iter().filter(|member| member.tag == choices[focus].tag).count() > 1 {
                    return Err(SAME_TAG);
                }
                confirmation = true;
                true
            }
            Some(Action::Back | Action::Sleep) => return Err(REMOVAL_CANCELLED),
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
    Err(REMOVAL_CANCELLED)
}

#[inline(never)]
fn confirm_legacy_recovery(
    ui: &mut ModeUi<'_>, view: &UpdateView<'_>, frame: &mut Frame, events: &mut Events<'_, '_>,
    choice: Choice,
) -> SetupResult<()> {
    discard(ui, view, frame, events);
    let label = device_label(choice.tag);
    let started = ui.bus.board.millis();
    ui.with_hub_parts(events.control, |board, parts| parts.paint_legacy_recovery(board, frame, &label)).map_err(|_| REMOVAL_UNCONFIRMED)?;
    while ui.bus.board.millis().wrapping_sub(started) < update_mode::INACTIVITY_MS {
        let mut synthetic = false;
        ui.poll(view, Some(frame), events).map_err(|_| REMOVAL_UNCONFIRMED)?;
        let before = ui.generation();
        match ui.next_hub_action(view, frame, events, &mut synthetic, |_| false).map_err(|_| REMOVAL_UNCONFIRMED)?
            .and_then(|input| HubButtons::LegacyRecovery.action(input))
        {
            Some(Action::Activate) => return Ok(()),
            Some(Action::Back | Action::Sleep) => return Err(REMOVAL_PENDING),
            _ => {}
        }
        ui.render_returned(synthetic, before);
        app_power::delay_ms(10);
    }
    Err(REMOVAL_PENDING)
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
        .map_err(|_| REMOVAL_UNCONFIRMED)
}
