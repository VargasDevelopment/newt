// SPDX-License-Identifier: MIT
//! Daily counters overlap lifetime time. Only union civil days into the
//! selected reader's bitmap. Uploaded seconds acknowledge the same reading.
use super::io::{read_entry, visit_files};
use super::qualified::newer;
use super::{Files, ImportResult};
use crate::crossink_stats::decode_cross_ink_global;
use crate::reading_stats::STREAK_SECONDS;
use crate::stats_clock::{STATS_LAST_DAY, days_from_civil, days_in_month};
use crate::wire::{fnv1a, get32, put32};
use core::ffi::CStr;

// Imported bitmap bits count directly toward Newt's streak.
fn streak_day(seconds: u32) -> bool {
    seconds >= u32::from(STREAK_SECONDS)
}

fn digits(bytes: &[u8]) -> Option<u32> {
    bytes.iter().try_fold(0, |n, b| b.is_ascii_digit().then(|| n * 10 + u32::from(b - b'0')))
}

fn month(bytes: &[u8; 264], first: u32, count: usize) -> Option<(u32, u32)> {
    if bytes[..4] != [2, b'D', b'R', 0] || get32(bytes, 4) != first
        || fnv1a(&bytes[..260]) != get32(bytes, 260)
    {
        return None;
    }
    let mut days = 0;
    for i in 0..31 {
        let seconds = get32(bytes, 12 + i * 8);
        if get32(bytes, 16 + i * 8) > seconds || (i >= count && seconds != 0) {
            return None;
        }
        if streak_day(seconds) {
            days |= 1 << i;
        }
    }
    Some((get32(bytes, 8), days))
}

fn legacy_day(name: &[u8]) -> Option<u32> {
    let name = name.strip_suffix(b".bak").or_else(|| name.strip_suffix(b".tmp")).unwrap_or(name);
    let n = name.strip_suffix(b".bin")?;
    if n.len() != 5 { return None; }
    digits(n).filter(|&d| d <= u32::from(STATS_LAST_DAY))
}

#[inline(never)]
pub(super) fn enrich<F: Files>(
    files: &mut F, dir: &CStr, global: &mut [u8], cancelled: &mut dyn FnMut() -> bool,
) -> Result<(), ImportResult> {
    let mut history = decode_cross_ink_global(global).ok_or(ImportResult::Unavailable)?;
    visit_files(files, dir, cancelled, |files, name| {
        if let Some(day) = legacy_day(name) {
            let mut b = [0; 13];
            if read_entry(files, dir.to_bytes(), name, &mut b)? == 13 && b[0] == 1
                && streak_day(get32(&b, 1)) && get32(&b, 5) <= get32(&b, 1)
                && crate::wire::fnv1a_seeded(&b[..9], 2_166_136_261 ^ day) == get32(&b, 9)
            {
                history.mark(day);
            }
            return Ok(());
        }
        if name.len() != 13 || name[4] != b'-' || !matches!(&name[7..], b".a.bin" | b".b.bin") {
            return Ok(());
        }
        let (Some(year @ 2000..=2099), Some(m @ 1..=12)) = (digits(&name[..4]), digits(&name[5..7])) else {
            return Ok(());
        };
        let first = (days_from_civil(year as u16, m as u8, 1) - days_from_civil(2000, 1, 1)) as u32;
        let count = days_in_month((year * 12 + m - 1) as u16);
        let mut file = *b"0000-00.a.bin";
        file[..7].copy_from_slice(&name[..7]);
        let mut chosen = None;
        for slot in [b'a', b'b'] {
            file[8] = slot;
            let mut bytes = [0; 264];
            let n = read_entry(files, dir.to_bytes(), &file, &mut bytes)?;
            // The a entry handles both slots when present.
            if slot == b'a' && name[8] == b'b' && n != 0 { return Ok(()); }
            if n == bytes.len() && let Some((generation, days)) = month(&bytes, first, count)
                && chosen.is_none_or(|(old, _)| newer(generation, old))
            {
                chosen = Some((generation, days));
            }
        }
        if let Some((_, mut days)) = chosen {
            while days != 0 {
                history.mark(first + days.trailing_zeros());
                days &= days - 1;
            }
        }
        Ok(())
    })?;
    put32(global, 61, history.newest_day);
    global[65..157].copy_from_slice(&history.days);
    Ok(())
}
