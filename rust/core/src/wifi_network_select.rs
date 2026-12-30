// SPDX-License-Identifier: MIT
//! One authorized network operation. The caller captures start_ms before storage,
//! validates the hint against the authenticated record, and owns all radio I/O.
#![forbid(unsafe_code)]

use core::cmp::Reverse;

pub const MAX_SCAN_RECORDS: u16 = 64;
const MEMBERS: usize = 8;

#[derive(Clone, Copy)]
pub struct Saved {
    pub index: u8,
    pub ssid: [u8; 32],
    pub ssid_len: u8,
    pub secured: bool,
    pub conflicting: bool,
}

impl Saved {
    fn name(&self) -> Option<&[u8]> {
        let name = self.ssid.get(..usize::from(self.ssid_len))?;
        (!name.is_empty() && !name.contains(&0)).then_some(name)
    }

    fn usable(&self, saved: &[Saved]) -> bool {
        let Some(name) = self.name() else { return false };
        usize::from(self.index) < MEMBERS && !self.conflicting
            && saved.iter().filter(|m| m.index == self.index || m.name() == Some(name)).count() == 1
    }
}

#[derive(Clone, Copy)]
pub enum Purpose {
    Manual,
    Test(u8),
    Headless { outer_ms: u32 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    NoAp,
    WrongPassword,
    Disconnected,
    NoAddress,
    Timeout,
    Cancelled,
    Driver,
    Service,
    Teardown,
}

/// A phase starts before station setup. Check the remaining window after
/// each SDK call and before waiting, associating or starting online work.
#[derive(Clone, Copy)]
pub struct Window {
    pub start_ms: u32,
    pub limit_ms: u32,
}

impl Window {
    pub fn remaining(self, now: u32) -> u32 {
        self.limit_ms.saturating_sub(now.wrapping_sub(self.start_ms))
    }

    fn phase(self, now: u32, limit_ms: u32) -> Result<Self, Failure> {
        if limit_ms == 0 || self.remaining(now) < limit_ms {
            return Err(Failure::Timeout);
        }
        Ok(Self { start_ms: now, limit_ms })
    }
}

pub struct Report {
    pub result: Result<(), Failure>,
    /// Includes driver deinit, config wipe and observer/event loop cleanup.
    pub clean_teardown: bool,
    pub fenced: bool,
}

impl Report {
    fn checked(self) -> Result<(), Failure> {
        if !self.clean_teardown || self.fenced {
            return Err(Failure::Teardown);
        }
        self.result
    }
}

/// Each call owns a fresh station through teardown. Revalidate the selected
/// credential and enforce its security class even on a direct join. After an
/// address, run online work at most once and report all service errors as Service.
pub trait Radio {
    fn millis(&self) -> u32;
    fn join(&mut self, member: &Saved, window: Window) -> Report;
    fn scan(&mut self, window: Window, candidates: &mut Candidates<'_>) -> Report;
}

/// Streaming maximum over all BSSIDs is the maximum of each SSID's best
/// signal. No AP table or display-row limit enters the decision.
pub struct Candidates<'a> {
    saved: &'a [Saved],
    attempted: Option<u8>,
    last_success: Option<u8>,
    heard: u16,
    best: Option<(&'a Saved, i32)>,
}

impl Candidates<'_> {
    fn eligible(&self, member: &Saved) -> bool {
        member.secured && Some(member.index) != self.attempted && member.usable(self.saved)
    }

    pub fn observe(&mut self, ssid: &[u8], rssi: i32, secured: bool) {
        if self.heard >= MAX_SCAN_RECORDS { return; }
        self.heard += 1;
        let Some(member) = self.saved.iter().find(|m| m.name() == Some(ssid)
            && m.secured == secured && self.eligible(m)) else { return };
        let rank = |m: &Saved, signal| (signal, Some(m.index) == self.last_success, Reverse(m.index));
        if self.best.is_none_or(|(old, signal)| rank(member, rssi) > rank(old, signal)) {
            self.best = Some((member, rssi));
        }
    }
}

/// No retry loop. Only a clean pre-address miss has a path to discovery.
/// Manual reserves 1 s for cleanup. Headless reserves 1.5 s online + 0.5 s
/// cleanup inside the caller's outer deadline (normally 4.5 s).
pub fn select(
    radio: &mut impl Radio, start_ms: u32, purpose: Purpose,
    saved: &[Saved], last_success: Option<u8>, scan_first: bool,
) -> Result<u8, Failure> {
    if saved.len() > MEMBERS { return Err(Failure::NoAp); }
    let (limit_ms, direct_ms, scan_ms, alternate_ms) = match purpose {
        Purpose::Headless { outer_ms } => (outer_ms.min(5_000).saturating_sub(2_000), 1_000, 600, 900),
        Purpose::Manual | Purpose::Test(_) => (19_000, 6_000, 3_000, 10_000),
    };
    let deadline = Window { start_ms, limit_ms };
    let first = saved.iter().filter(|m| m.usable(saved) && match purpose {
        Purpose::Test(index) => m.index == index,
        Purpose::Headless { .. } => m.secured,
        Purpose::Manual => true,
    }).min_by_key(|m| (Some(m.index) != last_success, m.index)).ok_or(Failure::NoAp)?;

    let pinned = matches!(purpose, Purpose::Test(_));
    let direct = pinned || !scan_first;
    let mut candidates = Candidates {
        saved, last_success, attempted: direct.then_some(first.index), heard: 0, best: None,
    };
    let fallback = !pinned && saved.iter().any(|m| candidates.eligible(m));
    let miss = if direct {
        let now = radio.millis();
        let budget = if !fallback && !matches!(purpose, Purpose::Headless { .. }) {
            deadline.remaining(now)
        } else { direct_ms };
        let result = radio.join(first, deadline.phase(now, budget)?).checked();
        match result {
            Err(error @ (Failure::NoAp | Failure::Disconnected | Failure::WrongPassword
                | Failure::NoAddress | Failure::Timeout)) if fallback => error,
            _ => return result.map(|()| first.index),
        }
    } else if fallback {
        Failure::NoAp
    } else {
        return Err(Failure::NoAp);
    };
    let scan = deadline.phase(radio.millis(), scan_ms)?;
    radio.scan(scan, &mut candidates).checked()?;
    let now = radio.millis();
    if scan.remaining(now) == 0 { return Err(Failure::Timeout); }
    let (next, _) = candidates.best.ok_or(miss)?;
    radio.join(next, deadline.phase(now, alternate_ms)?).checked()?;
    Ok(next.index)
}

#[cfg(test)]
#[path = "wifi_network_select/tests.rs"]
mod tests;
