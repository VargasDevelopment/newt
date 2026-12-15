// SPDX-License-Identifier: MIT
//! Share activity on the device: the reader's answer and read-day marks. The
//! Update check sends the report (update_online_runtime). All state is the
//! `newt_act` NVS record; nothing here writes the card or turns on Wi-Fi.
#![forbid(unsafe_code)]
use crate::{
    home_startup::{CardPort, HomeRuntime},
    nvs::{self, NvsBlobBackend},
    stats_clock::read_stats_session_clock,
};
use core::fmt::Write;
use newt_core::{
    activity_reporting::{self as act, Consent},
    durable::Commit,
};

/// stats_session_clock's UTC seconds (from 2000; 0 when untrusted) as a day.
pub fn utc_day(utc: u32) -> Option<u16> { (utc != 0).then_some((utc / 86_400) as u16) }

/// Reads the durable consent, returning None if storage could not be read.
/// UI surfaces must use this so read failures never masquerade as Off/Unset.
pub fn read_consent<N: nvs::Native>(nvs: &mut N) -> Option<Consent> { act::read_consent(&mut NvsBlobBackend::new(nvs)) }

/// Count today as a read day. Off costs one record read and no clock read.
/// A failed mark loses only that day's count; reading goes on.
#[inline(never)]
pub fn mark<N: nvs::Native>(nvs: &mut N, utc: impl FnOnce() -> u32) {
    let mut store = NvsBlobBackend::new(nvs);
    if act::consent(&mut store) == Consent::Yes {
        let _ = act::mark(&mut store, utc_day(utc()));
    }
}

impl<L: Write, N: nvs::Native, P: CardPort> HomeRuntime<'_, L, N, P> {
    /// Quick Start and Settings both answer here. Yes keeps an existing Yes,
    /// or starts fresh with new secret bytes; No scrubs the secret and every
    /// pending day from both peers before it reports saved.
    pub fn choose_activity(&mut self, yes: bool) -> Commit {
        if !yes { return act::decline(&mut NvsBlobBackend::new(&mut self.nvs)); }
        let mut secret = [0; 16];
        let mut hardware = self.bus.board.hardware_reader();
        for word in secret.chunks_exact_mut(4) {
            let Ok(random) = hardware.random_word() else { return Commit::Unconfirmed };
            word.copy_from_slice(&random.to_le_bytes());
        }
        let mut utc = 0;
        read_stats_session_clock(&mut self.bus.board, self.clock.zone(), Some(&mut utc));
        act::enable(&mut NvsBlobBackend::new(&mut self.nvs), utc_day(utc), secret)
    }
}
