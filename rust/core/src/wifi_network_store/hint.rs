// SPDX-License-Identifier: MIT
//! Disposable last-success Wi-Fi network hint (`newt_net_hint`, 32 B A/B SD record).
//! Holds only the slot index (`0..8`) and the 12 B credential nonce — zero SSID,
//! zero password, zero key. Stale, corrupt, forged, or absent hints grant zero authority.
#![forbid(unsafe_code)]

use crate::durable::{Backend, Codec, Commit, Load, RecordStore, SlotSnapshot};
use crate::reading_state_namespace::WIFI_HINT_NAMESPACE;
use crate::wire::{fnv1a, get32, put32};
use super::NONCE_BYTES;
use super::multi::{SessionCardBackend, WifiCardBackend, WifiSlotIndex};
use super::workflow::{WifiCommit, ports::BackendLoan};

pub const HINT_MAGIC: u32 = u32::from_le_bytes(*b"NWNH");
pub const HINT_VERSION: u32 = 1;
pub const HINT_BYTES: usize = 32;
pub const HINT_NAMESPACE: &str = WIFI_HINT_NAMESPACE;
const _: () = assert!(HINT_BYTES <= 232);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WifiHintTarget {
    pub index: WifiSlotIndex,
    pub nonce: [u8; NONCE_BYTES],
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WifiHint {
    pub target: Option<WifiHintTarget>,
}

impl WifiHint {
    pub const EMPTY: Self = Self { target: None };
    pub const fn some(index: WifiSlotIndex, nonce: [u8; NONCE_BYTES]) -> Self {
        Self { target: Some(WifiHintTarget { index, nonce }) }
    }
}

pub struct WifiHintCodec;

impl WifiHintCodec {
    pub fn known(bytes: &[u8]) -> bool {
        bytes.len() == HINT_BYTES
            && get32(bytes, 0) == HINT_MAGIC
            && get32(bytes, 4) == HINT_VERSION
    }

    pub fn decode_bytes(bytes: &[u8]) -> Option<WifiHint> {
        if !Self::known(bytes) || get32(bytes, HINT_BYTES - 4) != fnv1a(&bytes[..HINT_BYTES - 4]) {
            return None;
        }
        if bytes[14] != 0 || bytes[15] != 0 {
            return None;
        }
        let mut nonce = [0u8; NONCE_BYTES];
        nonce.copy_from_slice(&bytes[16..16 + NONCE_BYTES]);
        match bytes[12] {
            0 => {
                if bytes[13] != 0 || nonce != [0; NONCE_BYTES] {
                    return None;
                }
                Some(WifiHint::EMPTY)
            }
            1 => {
                let index = WifiSlotIndex::new(bytes[13])?;
                Some(WifiHint::some(index, nonce))
            }
            _ => None,
        }
    }

    pub fn encode_bytes(value: WifiHint, sequence: u32, bytes: &mut [u8; HINT_BYTES]) -> bool {
        bytes.fill(0);
        put32(bytes, 0, HINT_MAGIC);
        put32(bytes, 4, HINT_VERSION);
        put32(bytes, 8, sequence);
        if let Some(target) = value.target {
            bytes[12] = 1;
            bytes[13] = target.index.as_u8();
            bytes[16..16 + NONCE_BYTES].copy_from_slice(&target.nonce);
        }
        let checksum = fnv1a(&bytes[..HINT_BYTES - 4]);
        put32(bytes, HINT_BYTES - 4, checksum);
        true
    }
}

impl Codec<HINT_BYTES> for WifiHintCodec {
    type Value = WifiHint;
    const NAMESPACE: &'static str = HINT_NAMESPACE;
    const REPLACE_DAMAGED: bool = true;
    fn known(bytes: &[u8]) -> bool { Self::known(bytes) }
    fn decode(bytes: &[u8]) -> Option<WifiHint> { Self::decode_bytes(bytes) }
    fn encode(value: WifiHint, sequence: u32, bytes: &mut [u8; HINT_BYTES]) -> bool {
        Self::encode_bytes(value, sequence, bytes)
    }
}

pub fn load_wifi_hint(card: &mut dyn Backend) -> Load<WifiHint> {
    RecordStore::<_, WifiHintCodec, HINT_BYTES>::new(&mut BackendLoan::new(card, None)).load()
}

pub fn hint_both_slots_empty(card: &mut dyn Backend) -> bool {
    RecordStore::<_, WifiHintCodec, HINT_BYTES>::new(&mut BackendLoan::new(card, None))
        .load_both_match(WifiHint::EMPTY)
}

/// Write a last-success hint (skips identical durable bytes). A failed hint
/// write is disposable and must never turn a successful join/sync into failure.
pub fn save_wifi_hint(card: &mut dyn WifiCardBackend, target: WifiHintTarget) -> WifiCommit {
    let Some(session) = card.card_session() else {
        return WifiCommit::NotSaved;
    };
    save_wifi_hint_in_session(card, session, target)
}

/// Session-bound variant of `save_wifi_hint`: enforces `expected_session` across
/// `begin`, `put_bytes`, `readback_bytes`, fast-path completion, and fallback verification.
pub fn save_wifi_hint_in_session(
    card: &mut dyn WifiCardBackend,
    expected_session: u64,
    target: WifiHintTarget,
) -> WifiCommit {
    let hint = WifiHint { target: Some(target) };
    let mut wrote = false;
    let mut session_lost = false;
    let saved = {
        let mut session_card =
            SessionCardBackend::new(card, expected_session, &mut wrote, &mut session_lost);
        RecordStore::<_, WifiHintCodec, HINT_BYTES>::new(&mut session_card).save(hint)
    };
    if saved == Commit::Saved {
        if !session_lost && card.card_session() == Some(expected_session) {
            return WifiCommit::Saved;
        }
        return if wrote { WifiCommit::Unconfirmed } else { WifiCommit::NotSaved };
    }
    if !wrote {
        return WifiCommit::NotSaved;
    }
    if session_lost || !card.readback_durable() || card.card_session() != Some(expected_session) {
        return WifiCommit::Unconfirmed;
    }
    let observed = load_wifi_hint(card);
    if card.card_session() != Some(expected_session) {
        return WifiCommit::Unconfirmed;
    }
    match observed {
        Load::Loaded(h) if h == hint => WifiCommit::Saved,
        Load::Loaded(_) => WifiCommit::NotSaved,
        Load::Empty
            if (card.namespace_absent(HINT_NAMESPACE)
                || card.namespace_initialized_empty(HINT_NAMESPACE))
                && card.card_session() == Some(expected_session) =>
        {
            WifiCommit::NotSaved
        }
        _ => WifiCommit::Unconfirmed,
    }
}

/// Mirror canonical empty into both A/B slots of `newt_net_hint` (no-op if
/// positively confirmed absent or clean initialized-empty on a mounted card).
pub fn clear_wifi_hint(card: &mut dyn WifiCardBackend) -> WifiCommit {
    let Some(session) = card.card_session() else {
        return WifiCommit::NotSaved;
    };
    clear_wifi_hint_in_session(card, session, |_| true)
}

/// Session-bound, transaction-checked mirrored clear for `newt_net_hint`.
pub fn clear_wifi_hint_in_session(
    card: &mut dyn WifiCardBackend,
    expected_session: u64,
    allow: impl FnOnce(SlotSnapshot<WifiHint>) -> bool,
) -> WifiCommit {
    if card.card_session() != Some(expected_session) {
        return WifiCommit::NotSaved;
    }
    if !card.readback_durable() {
        return WifiCommit::Unconfirmed;
    }
    match load_wifi_hint(card) {
        Load::Empty => {
            if card.card_session() == Some(expected_session)
                && (card.namespace_absent(HINT_NAMESPACE)
                    || card.namespace_initialized_empty(HINT_NAMESPACE))
                && card.card_session() == Some(expected_session)
            {
                return WifiCommit::Saved;
            }
            return WifiCommit::Unconfirmed;
        }
        Load::Ambiguous | Load::Failed => return WifiCommit::Unconfirmed,
        Load::Loaded(_) | Load::Corrupt => {}
    }
    let mut wrote = false;
    let mut session_lost = false;
    let mut predicate_ran = false;
    let saved = {
        let mut session_card =
            SessionCardBackend::new(card, expected_session, &mut wrote, &mut session_lost);
        RecordStore::<_, WifiHintCodec, HINT_BYTES>::new(&mut session_card)
            .save_mirrored_if(WifiHint::EMPTY, |snap| {
                predicate_ran = true;
                allow(snap)
            })
    };
    if saved == Commit::Saved {
        if !session_lost && card.card_session() == Some(expected_session) {
            return WifiCommit::Saved;
        }
        return if wrote { WifiCommit::Unconfirmed } else { WifiCommit::NotSaved };
    }
    if !wrote {
        // Distinguish explicit predicate rejection (`NotSaved`) from transient
        // open/read/session failure during hint clear (`Unconfirmed`).
        return if predicate_ran && !session_lost {
            WifiCommit::NotSaved
        } else {
            WifiCommit::Unconfirmed
        };
    }
    if session_lost || !card.readback_durable() || card.card_session() != Some(expected_session) {
        return WifiCommit::Unconfirmed;
    }
    if hint_both_slots_empty(card) && card.card_session() == Some(expected_session) {
        WifiCommit::Saved
    } else {
        WifiCommit::Unconfirmed
    }
}

/// Clear `newt_net_hint` if it currently references `index`. Leaves hints for
/// other slots, or a proven-absent/empty hint, untouched.
pub fn invalidate_hint_if_matches(
    card: &mut dyn WifiCardBackend,
    index: WifiSlotIndex,
) -> WifiCommit {
    let Some(session) = card.card_session() else {
        return WifiCommit::NotSaved;
    };
    invalidate_hint_if_matches_in_session(card, session, index)
}

/// Session-bound variant of `invalidate_hint_if_matches`: binds both `expected_session`
/// and the exact matching target inside the clear transaction.
pub fn invalidate_hint_if_matches_in_session(
    card: &mut dyn WifiCardBackend,
    expected_session: u64,
    index: WifiSlotIndex,
) -> WifiCommit {
    if card.card_session() != Some(expected_session) {
        return WifiCommit::NotSaved;
    }
    let loaded = load_wifi_hint(card);
    if card.card_session() != Some(expected_session) {
        return WifiCommit::NotSaved;
    }
    match loaded {
        Load::Loaded(WifiHint { target: Some(target) }) if target.index == index => {
            clear_wifi_hint_in_session(card, expected_session, |snap| {
                snap.current == Some(WifiHint { target: Some(target) })
            })
        }
        Load::Loaded(_) => WifiCommit::Saved,
        Load::Empty => {
            if (card.namespace_absent(HINT_NAMESPACE)
                || card.namespace_initialized_empty(HINT_NAMESPACE))
                && card.card_session() == Some(expected_session)
            {
                WifiCommit::Saved
            } else {
                WifiCommit::Unconfirmed
            }
        }
        Load::Corrupt | Load::Ambiguous | Load::Failed => WifiCommit::Unconfirmed,
    }
}
