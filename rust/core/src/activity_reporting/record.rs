// SPDX-License-Identifier: MIT
//! newt_act v1. Unlike durable::RecordStore's FNV records this uses CRC32
//! and overwrites the previous peer with a verified tombstone on decline.
use super::{Consent, State, valid};
use crate::durable::{Backend, BlobRead, Commit, StorageOpen, Transaction, commit_bytes};
use crate::wire::{crc32, get32, put32};

const NAMESPACE: &str = "newt_act";
const KEYS: [&str; 2] = ["a", "b"];
type Bytes = [u8; 64];

fn encode(state: &State, sequence: u32) -> Bytes {
    let mut bytes = [0; 64];
    bytes[..4].copy_from_slice(b"NWAC");
    put32(&mut bytes, 4, 1);
    put32(&mut bytes, 8, sequence);
    bytes[12] = state.consent as u8;
    bytes[13] = u8::from(state.internal) | (u8::from(state.undated) << 1)
        | (u8::from(state.consent == Consent::Yes && state.has_secret()) << 2);
    bytes[14..16].copy_from_slice(&state.latest.to_le_bytes());
    put32(&mut bytes, 16, state.pending);
    for (pair, value) in bytes[20..26].chunks_exact_mut(2).zip(state.sent) {
        pair.copy_from_slice(&value.to_le_bytes());
    }
    bytes[26..28].copy_from_slice(&state.enabled_since.to_le_bytes());
    bytes[28..44].copy_from_slice(&state.secret);
    bytes[44..46].copy_from_slice(&state.server_day.to_le_bytes());
    let crc = crc32(&bytes[..60]);
    put32(&mut bytes, 60, crc);
    bytes
}

fn decode(bytes: &Bytes) -> Option<State> {
    if &bytes[..4] != b"NWAC" || get32(bytes, 4) != 1 || get32(bytes, 60) != crc32(&bytes[..60]) {
        return None;
    }
    let internal = bytes[13] & 1 != 0;
    let consent = match bytes[12] {
        0 => Consent::Unset,
        1 => Consent::No,
        2 => Consent::Yes,
        _ => return None,
    };
    if consent != Consent::Yes {
        return (bytes[13] <= 1 && bytes[14..60] == [0; 46])
            .then_some(State { consent, internal, ..State::default() });
    }
    let word = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
    let state = State {
        consent, internal,
        undated: bytes[13] & 2 != 0,
        latest: word(14),
        pending: get32(bytes, 16),
        sent: [word(20), word(22), word(24)],
        enabled_since: word(26),
        secret: bytes[28..44].try_into().ok()?,
        server_day: word(44),
    };
    let has_secret = state.has_secret();
    if bytes[13] & !3 != (u8::from(has_secret) << 2) || bytes[46..60] != [0; 14]
        || (!has_secret && (state.sent != [0; 3] || state.server_day != 0))
        || (state.enabled_since != 0 && !valid(state.enabled_since))
        || (state.server_day != 0 && !valid(state.server_day))
        || (state.pending == 0 && state.latest != 0)
        || (state.pending != 0 && (!valid(state.latest) || state.pending & 1 == 0
            || state.enabled_since == 0 || state.latest < state.enabled_since
            || 31 - state.pending.leading_zeros() > u32::from(state.latest - state.enabled_since)))
    {
        return None;
    }
    Some(state)
}

#[derive(Default)]
struct Current {
    state: State,
    sequence: u32,
    slot: usize,
    mirrored: bool,
}

fn read(store: &mut impl Backend) -> Option<Current> {
    let mut current: Option<Current> = None;
    for (slot, key) in KEYS.iter().enumerate() {
        let mut bytes = [0; 64];
        match store.read_blob(key, &mut bytes) {
            BlobRead::Missing => continue,
            BlobRead::Failed => return None,
            BlobRead::Present(n) => {
                if n > bytes.len() || (n >= 8 && &bytes[..4] == b"NWAC" && get32(&bytes, 4) != 1) {
                    return None;
                }
                if n != bytes.len() { continue; }
            }
        }
        let Some(state) = decode(&bytes) else { continue };
        let sequence = get32(&bytes, 8);
        let mut mirrored = false;
        if let Some(old) = &current {
            match sequence.wrapping_sub(old.sequence) {
                0 if state != old.state => return None,
                0 => mirrored = true,
                0x8000_0000 => return None,
                0x8000_0001.. => continue,
                _ => {}
            }
        }
        current = Some(Current { state, sequence, slot, mirrored });
    }
    Some(current.unwrap_or_default())
}

fn snapshot(store: &mut impl Backend) -> Option<Current> {
    match store.begin(NAMESPACE, true) {
        StorageOpen::Missing => Some(Current::default()),
        StorageOpen::Opened => read(Transaction(store).0),
        _ => None,
    }
}

pub(super) fn load(store: &mut impl Backend) -> Option<State> {
    Some(snapshot(store)?.state)
}

pub(super) enum Edit { Skip, Save, Refuse }

pub(super) fn change(store: &mut impl Backend, edit: impl FnOnce(&mut State) -> Edit) -> Commit {
    let Some(mut entry) = snapshot(store) else { return Commit::Unconfirmed };
    let before = entry.state.clone();
    match edit(&mut entry.state) {
        Edit::Skip => return Commit::Saved,
        Edit::Refuse => return Commit::Unconfirmed,
        Edit::Save => {}
    }
    let declining = entry.state.consent == Consent::No;
    if before == entry.state && (!declining || entry.mirrored)
        && store.readback_durable() {
        return Commit::Saved;
    }
    if store.begin(NAMESPACE, false) != StorageOpen::Opened {
        return Commit::Unconfirmed;
    }
    let tx = Transaction(store);
    let Some(current) = read(tx.0) else { return Commit::Unconfirmed };
    if current.sequence != entry.sequence || current.state != before {
        return Commit::Unconfirmed;
    }
    let mut scratch = [0; 64];
    let bytes = encode(&entry.state, entry.sequence.wrapping_add(1));
    if commit_bytes(tx.0, KEYS[current.slot ^ 1], &bytes, &mut scratch) != Commit::Saved {
        return Commit::Unconfirmed;
    }
    if declining {
        return commit_bytes(tx.0, KEYS[current.slot], &bytes, &mut scratch);
    }
    Commit::Saved
}
