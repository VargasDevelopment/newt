// SPDX-License-Identifier: MIT
//! Bounded /activity/v1 JSON. HMAC uses the same fallible one-shot SHA-256
//! port as the rest of the core. No digest is published on provider failure.
use core::{ffi::CStr, fmt::{self, Write}};
use crate::durable::Backend;
use crate::reading_stats_once::Sha256;
use crate::stats_clock::{days_from_civil, stats_date};
use crate::update_manifest::semver2_is_stable;
use crate::update_online::TestBuilds;
use salamander_device::CURRENT;
use super::{Consent, Plan, Receipt, State, SyncTime, record};

pub const PATH: &str = "/activity/v1";
pub const MAX_BODY: usize = 1536;

pub struct Build<'a> {
    pub version: &'a CStr,
    pub id: &'a [u8],
    pub test_builds: TestBuilds,
}

impl Build<'_> {
    fn public(&self) -> bool {
        semver2_is_stable(Some(self.version)) && self.test_builds == TestBuilds::Off
            && self.id.len() == 12 && self.id.iter().all(u8::is_ascii_hexdigit)
    }
}

struct Output<'a> {
    bytes: &'a mut [u8],
    used: usize,
}

impl Write for Output<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let end = self.used + text.len();
        self.bytes.get_mut(self.used..end).ok_or(fmt::Error)?.copy_from_slice(text.as_bytes());
        self.used = end;
        Ok(())
    }
}

fn token(secret: &[u8; 16], message: &[u8], sha: Sha256<'_>) -> Result<[u8; 16], fmt::Error> {
    let mut block = [0x36; 96];
    for (byte, key) in block.iter_mut().zip(secret) { *byte ^= key; }
    block[64..64 + message.len()].copy_from_slice(message);
    let mut digest = [0; 32];
    if !sha(&block[..64 + message.len()], &mut digest) { return Err(fmt::Error); }
    for byte in &mut block[..64] { *byte ^= 0x36 ^ 0x5c; }
    block[64..].copy_from_slice(&digest);
    if !sha(&block, &mut digest) { return Err(fmt::Error); }
    digest[..16].try_into().map_err(|_| fmt::Error)
}

#[derive(Clone, Copy)]
enum Period { Day, Week, Month }

impl Period {
    fn scope(self) -> char {
        match self { Self::Day => 'd', Self::Week => 'w', Self::Month => 'm' }
    }

    fn window(self) -> u16 {
        match self { Self::Day => 14, Self::Week => 28, Self::Month => 31, }
    }

    fn index(self, day: u16) -> u16 {
        match self {
            Self::Day => day,
            Self::Week => (day - 2) / 7, // 2000-W01 began on day 2, a Monday.
            Self::Month => {
                let date = stats_date(day);
                date.year * 12 + u16::from(date.month) - 1
            }
        }
    }

    fn label(self, index: u16, out: &mut Output<'_>) -> fmt::Result {
        match self {
            Self::Day => {
                let date = stats_date(index);
                write!(out, "{:04}-{:02}-{:02}", date.year, date.month, date.day)
            }
            Self::Week => {
                // The Thursday fixes both the ISO year and the ordinal week.
                let thursday = index * 7 + 5;
                let year = stats_date(thursday).year;
                let jan1 = days_from_civil(year, 1, 1) - days_from_civil(2000, 1, 1);
                let week = (i32::from(thursday) - jan1) / 7 + 1;
                write!(out, "{year:04}-W{week:02}")
            }
            Self::Month => write!(out, "{:04}-{:02}", index / 12, index % 12 + 1),
        }
    }

    fn pair(self, index: u16, state: &State, sha: Sha256<'_>, out: &mut Output<'_>) -> fmt::Result {
        let mut input = Output { bytes: &mut [0; 24], used: 0 };
        write!(input, "newt:act:v1:{}:", self.scope())?;
        let start = input.used;
        self.label(index, &mut input)?;
        let message = &input.bytes[..input.used];
        let label = core::str::from_utf8(&message[start..]).map_err(|_| fmt::Error)?;
        write!(out, "[\"{label}\",\"")?;
        for byte in token(&state.secret, message, sha)? { write!(out, "{byte:02x}")?; }
        out.write_str("\"]")
    }
}

impl State {
    fn active(&self, day: u16, time: &SyncTime) -> bool {
        if !time.trust_dates {
            return day == time.day && (self.undated || self.pending != 0);
        }
        if self.undated && day == time.day { return true; }
        let Some(age) = self.latest.checked_sub(day) else { return false };
        age < 32 && self.pending & (1 << age) != 0
    }
}

/// Send only the returned prefix of a Send plan. Never write during preparation.
/// An error (storage, digest or capacity) leaves all pending marks intact.
pub fn prepare(
    store: &mut impl Backend, time: SyncTime, build: Build<'_>, sha: Sha256<'_>, body: &mut [u8],
) -> Result<Plan, fmt::Error> {
    let state = record::load(store).ok_or(fmt::Error)?;
    if state.consent != Consent::Yes || time.day < state.server_day {
        return Ok(Plan::Idle);
    }
    // Only a bad, never-verified RTC can put consent after the server date.
    // A correction admits today's live marks, never earlier history.
    let future_start = time.day < state.enabled_since;
    if future_start && (state.server_day != 0 || time.trust_dates) {
        return Ok(Plan::Idle);
    }
    let anchor = state.enabled_since == 0 || future_start;
    let enabled_since = if anchor { time.day } else { state.enabled_since };
    let traffic = if !state.internal && build.public() { "public" } else { "internal" };
    let mut out = Output { bytes: body, used: 0 };
    let mut sent = state.sent;
    let mut started = false;
    for (period, last) in [Period::Day, Period::Week, Period::Month].into_iter().zip(&mut sent) {
        let mut first = true;
        for day in (time.day - period.window()).max(enabled_since)..=time.day {
            if !state.active(day, &time) { continue; }
            let index = period.index(day);
            if index <= *last || (matches!(period, Period::Month) && index + 1 < period.index(time.day)) {
                continue;
            }
            if !started {
                write!(out, "{{\"v\":1,\"t\":\"{}\",\"c\":\"{traffic}\"", CURRENT.target.identity().id)?;
                started = true;
            }
            if first {
                write!(out, ",\"{}\":[", period.scope())?;
                first = false;
            } else {
                out.write_char(',')?;
            }
            period.pair(index, &state, sha, &mut out)?;
            *last = index;
        }
        if !first { out.write_char(']')?; }
    }
    // Retire expired or already counted marks even on a check with no
    // payload. Otherwise a later RTC failure can date them as new activity.
    if !started && !anchor && !state.undated && state.pending == 0 {
        return Ok(Plan::Idle);
    }
    let receipt = Receipt { before: state, enabled_since, sent, day: time.day };
    if !started { return Ok(Plan::Reconcile(receipt)); }
    out.write_char('}')?;
    Ok(Plan::Send { len: out.used, after_204: receipt })
}
