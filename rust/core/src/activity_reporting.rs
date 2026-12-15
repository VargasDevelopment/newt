// SPDX-License-Identifier: MIT
//! Opt-in active-device reporting. UTC days start at 2000-01-01. The only
//! activity input is a live action, never the reader's local history.
use record::Edit;
use crate::durable::{Backend, Commit};
use crate::network_clock::trusted_network_time;
use crate::stats_clock::{STATS_FIRST_DAY, STATS_LAST_DAY};

mod record;
mod payload;
pub use payload::{Build, MAX_BODY, PATH, prepare};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Consent {
    #[default]
    Unset = 0,
    No = 1,
    Yes = 2,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct State {
    consent: Consent,
    internal: bool,
    secret: [u8; 16],
    enabled_since: u16,
    undated: bool,
    latest: u16,
    pending: u32,
    // DAD, WAD and MAD watermarks, in wire order.
    sent: [u16; 3],
    server_day: u16,
}

impl State {
    pub(super) fn has_secret(&self) -> bool {
        self.secret != [0; 16]
    }

    pub(super) fn status(&self) -> ReportingStatus {
        if self.consent != Consent::Yes {
            ReportingStatus::Off
        } else if self.has_secret() {
            ReportingStatus::Ready
        } else {
            ReportingStatus::PendingSecret
        }
    }
}

fn valid(day: u16) -> bool {
    (STATS_FIRST_DAY..=STATS_LAST_DAY).contains(&day)
}

/// Reads the durable consent, returning None if storage could not be read.
pub fn read_consent(store: &mut impl Backend) -> Option<Consent> {
    record::load(store).map(|state| state.consent)
}

/// A failed or unsupported read must never authorize reporting.
pub fn consent(store: &mut impl Backend) -> Consent {
    record::load(store).map_or(Consent::Unset, |state| state.consent)
}

/// Single-read status for an update check. Off/Unset/unreadable storage
/// returns `Off` so an inactive or unreadable record adds zero work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportingStatus {
    Off,
    PendingSecret,
    Ready,
}

pub fn status(store: &mut impl Backend) -> ReportingStatus {
    record::load(store).map_or(ReportingStatus::Off, |state| state.status())
}

/// Only after explicit confirmation. Persists `Yes` with the reporting secret
/// pending (`[0; 16]`); the first Wi-Fi update check provisions it from
/// radio-on hardware entropy before any token is built.
pub fn enable(store: &mut impl Backend, today: Option<u16>) -> Commit {
    if today.is_some_and(|day| !valid(day)) {
        return Commit::Unconfirmed;
    }
    record::change(store, |state| {
        if state.consent != Consent::Yes {
            *state = State {
                consent: Consent::Yes,
                internal: state.internal,
                secret: [0; 16],
                enabled_since: today.unwrap_or_default(),
                ..State::default()
            };
        }
        Edit::Save
    })
}

/// Durably store a radio-on hardware-entropy secret for an enabled device
/// whose secret is still pending, preserving all pending days and
/// `enabled_since`. Rejects an all-zero secret, non-Yes consent, or replacing
/// an already-provisioned secret.
pub fn provision_secret(store: &mut impl Backend, secret: &[u8; 16]) -> Commit {
    if *secret == [0; 16] {
        return Commit::Unconfirmed;
    }
    record::change(store, |state| {
        if state.status() != ReportingStatus::PendingSecret {
            return Edit::Refuse;
        }
        state.secret = *secret;
        Edit::Save
    })
}

/// Both peers must be scrubbed before acknowledging a decline.
pub fn decline(store: &mut impl Backend) -> Commit {
    record::change(store, |state| {
        *state = State { consent: Consent::No, internal: state.internal, ..State::default() };
        Edit::Save
    })
}

/// Call for a page turn, a checkpoint with credited time or an app action.
/// A stopped or untrusted RTC supplies None. Repeated marks coalesce.
pub fn mark(store: &mut impl Backend, today: Option<u16>) -> Commit {
    record::change(store, |state| {
        if state.consent != Consent::Yes {
            return Edit::Skip;
        }
        if today.is_some_and(|day| !valid(day)) {
            return Edit::Skip;
        }
        let Some(day) = today.filter(|_| state.enabled_since != 0) else {
            state.undated = true;
            return Edit::Save;
        };
        if day < state.enabled_since || day <= state.sent[0] {
            return Edit::Skip;
        }
        if day > state.latest {
            state.pending = state.pending.checked_shl(u32::from(day - state.latest)).unwrap_or(0);
            state.latest = day;
        }
        state.pending |= 1u32.checked_shl(u32::from(state.latest - day)).unwrap_or(0);
        Edit::Save
    })
}

/// Server Date and build floor are Unix seconds. RTC seconds come from
/// stats_session_clock's UTC output (epoch 2000), never its local day.
pub struct SyncTime {
    day: u16,
    trust_dates: bool,
}

impl SyncTime {
    pub fn new(server: u32, floor: u32, rtc: Option<u32>) -> Option<Self> {
        const EPOCH: u32 = 946_684_800;
        let seconds = server.checked_sub(EPOCH)?;
        let day = (seconds / 86_400) as u16;
        (trusted_network_time(server, floor) && valid(day)).then_some(Self {
            day,
            trust_dates: rtc.is_some_and(|time| time.abs_diff(seconds) <= 43_200),
        })
    }
}

/// A validated Date can repair local state even when there is no POST.
/// Apply changes only after Wi-Fi teardown. Drop a failed upload's receipt.
#[must_use]
pub enum Plan {
    Idle,
    Reconcile(Receipt),
    Send { len: usize, after_204: Receipt },
}

/// A receipt belongs only to the exact durable state observed during prepare.
pub struct Receipt {
    before: State,
    enabled_since: u16,
    sent: [u16; 3],
    day: u16,
}

impl Receipt {
    pub fn commit(self, store: &mut impl Backend) -> Commit {
        record::change(store, |state| {
            if *state != self.before {
                return Edit::Refuse;
            }
            state.sent = self.sent;
            state.server_day = self.day;
            state.enabled_since = self.enabled_since;
            state.undated = false;
            state.latest = 0;
            state.pending = 0;
            Edit::Save
        })
    }
}
