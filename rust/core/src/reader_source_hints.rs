//! Verified book-source change hints wire format and policy. MIT.
//! Callers keep route, FilePort and live verification.
#![forbid(unsafe_code)]
use crate::wire::{crc32, get32, put32};

pub type Digest = [u8; 32];
/// NTSH0002 binds the full 32-byte route key alongside the 32-byte book digest
/// so lossy 8.3 `.SHN` filenames never grant source-hint identity.
pub const WIRE_BYTES: usize = 104;
pub const SCHEMA: u32 = 2;
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SourceChangeHints { pub bytes: u64, pub modified: i64 }
impl SourceChangeHints {
    pub fn valid(self) -> bool { self.bytes != 0 && self.bytes <= 64 * 1024 * 1024 && self.modified > 0 }
}
fn get64(wire: &[u8], at: usize) -> u64 { u64::from(get32(wire, at)) | (u64::from(get32(wire, at + 4)) << 32) }
fn put64(wire: &mut [u8], at: usize, value: u64) { put32(wire, at, value as u32); put32(wire, at + 4, (value >> 32) as u32); }

/// Public save's validity guard and zero-initialized wire, including 100..103.
/// Refusal leaves the caller's previous wire intact; no storage is attempted.
pub fn encode(route: &Digest, digest: &Digest, hints: SourceChangeHints, wire: &mut [u8; WIRE_BYTES]) -> bool {
    if !hints.valid() { return false; }
    wire.fill(0);
    wire[..8].copy_from_slice(b"NTSH0002");
    put32(wire, 8, SCHEMA); put32(wire, 12, WIRE_BYTES as u32);
    put64(wire, 16, hints.bytes); put64(wire, 24, hints.modified as u64);
    wire[32..64].copy_from_slice(digest);
    wire[64..96].copy_from_slice(route);
    let checksum = crc32(&wire[..96]); put32(wire, 96, checksum);
    true
}

/// Exact private decoder ordering, not the FilePort recorded/load wrapper.
/// Negative/unreadable/wrong extents or route-key mismatch reject before any
/// caller output changes.
pub fn decode_into(wire: Option<&[u8]>, length: i64, expected_route: &Digest, expected: Option<&Digest>, digest: Option<&mut Digest>, hints: &mut SourceChangeHints) -> bool {
    if length != WIRE_BYTES as i64 { return false; }
    let Some(wire) = wire.filter(|wire| wire.len() >= WIRE_BYTES) else { return false };
    if &wire[..8] != b"NTSH0002" || get32(wire, 8) != SCHEMA || get32(wire, 12) != WIRE_BYTES as u32 ||
        get32(wire, 96) != crc32(&wire[..96]) || get32(wire, 100) != 0 ||
        wire[64..96] != expected_route[..] ||
        expected.is_some_and(|expected| wire[32..64] != expected[..]) { return false; }
    if let Some(digest) = digest { digest.copy_from_slice(&wire[32..64]); }
    let modified = get64(wire, 24);
    if modified > i64::MAX as u64 { return false; }
    *hints = SourceChangeHints { bytes: get64(wire, 16), modified: modified as i64 };
    hints.valid()
}
/// Recorded-mode decode only. Root keeps public read/reset/stage/fresh/close.
pub fn decode_recorded(wire: Option<&[u8]>, length: i64, expected_route: &Digest, digest: &mut Digest, hints: &mut SourceChangeHints) -> bool {
    decode_into(wire, length, expected_route, None, Some(digest), hints)
}
pub fn decode_expected(wire: Option<&[u8]>, length: i64, expected_route: &Digest, expected: &Digest, hints: &mut SourceChangeHints) -> bool {
    decode_into(wire, length, expected_route, Some(expected), None, hints)
}
/// The recorded() result is a required caller fact, never a freshness default.
/// Digest was already exposed by recorded() before this equality decision.
pub fn verified_source_digest(recorded_ok: bool, recorded: SourceChangeHints, current: SourceChangeHints) -> bool {
    recorded_ok && recorded == current
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ntsh0002_route_key_collision_is_refused() {
        let route_a = [0x42u8; 32];
        let mut route_b = route_a;
        route_b[31] ^= 1; // Same 40-bit 8.3 stem, distinct full route key.
        let digest = [0x99u8; 32];
        let hints = SourceChangeHints { bytes: 12345, modified: 1700000000 };
        let mut wire = [0u8; WIRE_BYTES];
        assert!(encode(&route_a, &digest, hints, &mut wire));

        let mut got_digest = [0u8; 32];
        let mut got_hints = SourceChangeHints::default();
        assert!(decode_recorded(Some(&wire), WIRE_BYTES as i64, &route_a, &mut got_digest, &mut got_hints));
        assert_eq!(got_digest, digest);
        assert_eq!(got_hints, hints);

        // Colliding 8.3 stem with different byte 31 MUST fail closed without mutating outputs.
        let mut untouched_digest = [0x11u8; 32];
        let mut untouched_hints = SourceChangeHints { bytes: 7, modified: 8 };
        assert!(!decode_recorded(
            Some(&wire),
            WIRE_BYTES as i64,
            &route_b,
            &mut untouched_digest,
            &mut untouched_hints,
        ));
        assert_eq!(untouched_digest, [0x11u8; 32]);
        assert_eq!(untouched_hints, SourceChangeHints { bytes: 7, modified: 8 });
        assert!(!decode_expected(Some(&wire), WIRE_BYTES as i64, &route_b, &digest, &mut untouched_hints));
    }

    #[test]
    fn ntsh0001_legacy_payload_is_refused() {
        let route = [0x55u8; 32];
        let mut legacy = [0u8; 72];
        legacy[..8].copy_from_slice(b"NTSH0001");
        put32(&mut legacy, 8, 1);
        put32(&mut legacy, 12, 72);
        put64(&mut legacy, 16, 4096);
        put64(&mut legacy, 24, 1700000000);
        legacy[32..64].copy_from_slice(&[0xaa; 32]);
        let crc = crc32(&legacy[..64]);
        put32(&mut legacy, 64, crc);
        let mut got_digest = [0u8; 32];
        let mut got_hints = SourceChangeHints::default();
        assert!(!decode_recorded(Some(&legacy), 72, &route, &mut got_digest, &mut got_hints));
    }
}
