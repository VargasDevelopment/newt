// SPDX-License-Identifier: MIT
//! A clockless date bound for the official Hub's authenticated leaf.
#![forbid(unsafe_code)]

use core::cell::Cell;
use crate::durable::{Backend, BlobRead, Commit, StorageOpen, commit_bytes};

const DAY: u64 = 86_400;
const MAX_TIME: u64 = 253_402_300_799; // 9999-12-31 23:59:59 UTC
pub const FLOOR_KEY: &str = "official_time";
pub const OFFICIAL_ORIGIN: &str = "https://hub.readnewt.com";
pub const OFFICIAL_HOST: &str = "hub.readnewt.com";

/// Convert the SDK's parsed UTC fields without normalizing invalid dates.
pub fn timestamp([year, month, day, hour, minute, second]: [i32; 6]) -> Option<u64> {
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month)
        || !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=59).contains(&second)
    {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 => 28 + i32::from(leap),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=days).contains(&day) { return None; }
    let day = crate::stats_clock::days_from_civil(year as u16, month as u8, day as u8);
    Some(day as u64 * DAY + (hour * 3600 + minute * 60 + second) as u64)
}

pub fn build_date(date: &str) -> Option<u64> {
    let (year, rest) = date.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    if (year.len(), month.len(), day.len()) != (4, 2, 2) { return None; }
    timestamp([year.parse().ok()?, month.parse().ok()?, day.parse().ok()?, 0, 0, 0])
}

#[derive(Clone, Copy)]
pub struct Validity {
    pub not_before: u64,
    pub not_after: u64,
}

/// Only the official origin uses this floor. A radio duty stages increases
/// in RAM and commits the high-water mark after its flash fence is down.
pub struct Floor {
    initial: u64,
    seen: Cell<u64>,
}

impl Floor {
    pub fn load(store: &mut impl Backend, namespace: &str, build: u64) -> Option<Self> {
        let mut bytes = [0; 16];
        let saved = match store.begin(namespace, true) {
            StorageOpen::Opened => {
                let read = store.read_blob(FLOOR_KEY, &mut bytes);
                store.end();
                match read {
                    BlobRead::Present(16) => decode(&bytes),
                    BlobRead::Present(_) | BlobRead::Missing => None,
                    BlobRead::Failed => return None,
                }
            }
            StorageOpen::Missing | StorageOpen::Damaged => None,
            StorageOpen::Failed => return None,
        };
        Some(Self::restore(build, saved))
    }

    pub fn persist(&self, store: &mut impl Backend, namespace: &str) -> bool {
        let Some(stamp) = self.pending() else { return true; };
        if store.begin(namespace, false) != StorageOpen::Opened { return false; }
        let saved = commit_bytes(store, FLOOR_KEY, &encode(stamp), &mut [0; 16]) == Commit::Saved;
        store.end();
        saved
    }

    pub fn restore(build: u64, stored: Option<u64>) -> Self {
        let initial = build.max(stored.filter(|stamp| *stamp <= MAX_TIME).unwrap_or(0));
        Self { initial, seen: Cell::new(initial) }
    }

    pub fn allows(&self, leaf: Validity) -> bool {
        leaf.not_after >= self.seen.get()
            && leaf.not_after.checked_sub(leaf.not_before).is_some_and(|span| span <= 398 * DAY)
    }

    /// Call only after chain, hostname, leaf date and TLS Finished checks.
    pub fn connected(&self, leaf: Validity) {
        self.seen.set(self.seen.get().max(leaf.not_before));
    }

    pub fn pending(&self) -> Option<u64> {
        (self.seen.get() > self.initial).then(|| self.seen.get())
    }
}

pub fn encode(stamp: u64) -> [u8; 16] {
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&stamp.to_le_bytes());
    bytes[8..].copy_from_slice(&(!stamp).to_le_bytes());
    bytes
}

pub fn decode(bytes: &[u8; 16]) -> Option<u64> {
    let (value, check) = bytes.split_first_chunk::<8>()?;
    let value = u64::from_le_bytes(*value);
    (check == (!value).to_le_bytes() && value <= MAX_TIME).then_some(value)
}
