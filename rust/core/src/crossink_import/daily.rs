// SPDX-License-Identifier: MIT
//! Daily counters overlap lifetime time. Only union civil days into the
//! selected reader's bitmap. Uploaded seconds acknowledge the same reading.
use super::qualified::{newer, read, visit};
use super::{Files, ImportResult};
use crate::reading_stats::CROSS_INK_HISTORY_DAYS as DAYS;
use crate::stats_clock::{STATS_LAST_DAY, days_from_civil, days_in_month};
use crate::wire::{fnv1a, get32, put32};
use core::ffi::CStr;

fn mark(global: &mut [u8], day: u32) {
    let anchor = get32(global, 61);
    if day > anchor {
        let shift = (day - anchor) as usize;
        for i in (0..DAYS).rev() {
            let mask = 1 << (i % 8);
            let lit = i >= shift && global[65 + (i - shift) / 8] & (1 << ((i - shift) % 8)) != 0;
            let byte = &mut global[65 + i / 8];
            *byte = (*byte & !mask) | if lit { mask } else { 0 };
        }
        put32(global, 61, day);
    }
    let back = anchor.saturating_sub(day) as usize;
    if back < DAYS {
        global[65 + back / 8] |= 1 << (back % 8);
    }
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
        if seconds != 0 {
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
    visit(files, dir, cancelled, |files, name| {
        if let Some(day) = legacy_day(name) {
            let mut b = [0; 13];
            if read(files, dir, name, &mut b)? == 13 && b[0] == 1
                && get32(&b, 1) != 0 && get32(&b, 5) <= get32(&b, 1)
                && crate::wire::fnv1a_seeded(&b[..9], 2_166_136_261 ^ day) == get32(&b, 9)
            {
                mark(global, day);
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
            let n = read(files, dir, &file, &mut bytes)?;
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
                mark(global, first + days.trailing_zeros());
                days &= days - 1;
            }
        }
        Ok(())
    })
}
