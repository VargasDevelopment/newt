// SPDX-License-Identifier: MIT
//! The Hub's TLS verify callback, without the SDK. mbedTLS reports each
//! certificate with its flags, from the top of the chain down to the leaf
//! (depth 0). The bundle wrapper checks each certificate first. Official CA
//! mode can anchor the top certificate by its exact bundled subject and key.
//! The leaf then goes to the caller's decision, which alone accepts an endpoint.
#![forbid(unsafe_code)]

// mbedTLS's values; the native callback asserts that they match its headers.
pub const EXPIRED: u32 = 0x01;
pub const CN_MISMATCH: u32 = 0x04;
pub const NOT_TRUSTED: u32 = 0x08;
pub const FUTURE: u32 = 0x0200;
/// The bundle wrapper found no anchor through the SDK issuer check or the
/// official CA mode's top-certificate identity check.
pub const NOT_ANCHORED: i32 = -0x2700;
/// Refuses without asking when the decision cannot be reached.
pub const FATAL: i32 = -0x3000;

/// What the handshake established about the endpoint's leaf certificate.
pub struct Seen<'a> {
    pub chain: bool,
    pub hostname: bool,
    /// SubjectPublicKeyInfo DER, never empty.
    pub leaf_spki: &'a [u8],
}

/// One handshake's certificates so far.
#[derive(Default)]
pub struct Chain {
    problems: u32,
    accepted: bool,
}

impl Chain {
    /// One certificate, in mbedTLS's callback contract: a nonzero return
    /// aborts the handshake, and so does any flag left set.
    pub fn certificate(&mut self, depth: i32, flags: &mut u32, spki: &[u8],
        bundle: impl FnOnce(&mut u32) -> i32, decide: impl FnOnce(Seen<'_>) -> bool,
    ) -> i32 {
        self.accepted = false;
        if depth < 0 {
            return FATAL;
        }
        // The reader has no trusted time, so the decision treats dates as
        // unchecked. The identity anchor acts only on an exact NOT_TRUSTED.
        *flags &= !(EXPIRED | FUTURE);
        match bundle(flags) {
            0 => {}
            // A pin needs no anchor. The flag stays, so a CA decision sees it.
            NOT_ANCHORED => *flags |= NOT_TRUSTED,
            error => return error,
        }
        if depth != 0 {
            self.problems |= *flags;
            *flags = 0;
            return 0;
        }
        self.accepted = !spki.is_empty() && decide(Seen {
            chain: (self.problems | (*flags & !CN_MISMATCH)) == 0,
            hostname: *flags & CN_MISMATCH == 0,
            leaf_spki: spki,
        });
        *flags = if self.accepted { 0 } else { NOT_TRUSTED };
        0
    }

    /// The leaf was decided last, and accepted.
    pub fn accepted(&self) -> bool {
        self.accepted
    }
}
