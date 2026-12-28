// SPDX-License-Identifier: MIT

//! The Hub's wire forms for core's card records, from the protocol crate.
use core::num::NonZeroU32;
use newt_core::hub_slots::{Digest, Hash};
use newt_core::hub_wire::{Body, Header, PairStart, Place, Wire, Writer};
use newt_hub_protocol::merkle::Root;
use newt_hub_protocol::record::FileDigest;
use newt_hub_protocol::wire::{Codec, Form, Name, Suite, V1Bounds, View, core_suites, genesis_suites};

#[derive(Default)]
pub struct Sha256(FileDigest);

impl Digest for Sha256 {
    fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    // Out of line so `hub_slots::scan` does not hold a second `FileDigest`
    // temporary on the stack across `SlotFile::read` card calls.
    #[inline(never)]
    fn finish(&mut self) -> Hash {
        core::mem::take(&mut self.0).finish()
    }
}

/// A device's role as the collection's main reader.
const AUTHORITY: u64 = 1;

/// Whether a key is a curve point is for whoever verifies the bytes, before
/// they are saved or used. That check needs memory TLS may hold, and a read
/// that asked for it would take a frozen chain for none.
pub struct HubWire;

pub(crate) enum Manifest {
    Inline,
    Merkle(Root),
}

impl HubWire {
    #[inline(always)]
    fn decode<'b>(&self, form: Form, bytes: &'b [u8]) -> Option<View<'b>> {
        Codec::new(&V1Bounds, |_| Ok(true)).decode(form, bytes).ok()
    }

    pub(crate) fn manifest(&self, signed: &[u8]) -> Option<Manifest> {
        let body = self.decode(Form::SignedBody, self.successor(signed)?)?;
        let manifest = body.field(2).ok()?;
        if manifest.is_null() {
            return None;
        }
        Some(match Root::decode(manifest.encoded()) {
            Ok(root) => Manifest::Merkle(root),
            // The signed body schema accepts only these two manifest forms.
            Err(_) => Manifest::Inline,
        })
    }

    fn device<'b>(&self, bytes: &'b [u8], matches: impl Fn(View<'_>) -> bool) -> Option<View<'b>> {
        if let Some(genesis) = self.decode(Form::Genesis, bytes) {
            let device = self.decode(Form::Device, genesis.named(Name::Initial).ok()?.encoded())?;
            return matches(device).then_some(device);
        }
        let body = self.decode(Form::SignedBody, bytes)?;
        let core = self.decode(Form::Core, body.field(0).ok()?.encoded())?;
        let mut devices = core.named(Name::Devices).ok()?.items().ok()?
            .filter_map(|device| self.decode(Form::Device, device.ok()?.encoded()))
            .filter(|device| matches(*device));
        match (devices.next(), devices.next()) {
            (Some(device), None) => Some(device),
            _ => None,
        }
    }

    /// The four digits identify a device for display. Authorization uses its full ID.
    pub fn device_tag(&self, bytes: &[u8], id: &[u8; 16]) -> Option<(u16, bool)> {
        let device = self.device(bytes, |device| device_id(device).as_ref() == Some(id))?;
        let signing_key = device.named(Name::Signing).ok()?.bytes().ok()?;
        let digest = self.sha256(signing_key);
        let prefix = u32::from_be_bytes(digest[..4].try_into().ok()?);
        Some(((prefix % 10_000) as u16, uint(device, 1)? == AUTHORITY))
    }

    /// The `(suite, min_suite)` of a stored `Genesis` or `SignedBody`.
    pub fn suites(&self, bytes: &[u8]) -> Option<(Suite, Suite)> {
        if let Some(genesis) = self.decode(Form::Genesis, bytes) {
            return genesis_suites(genesis).ok();
        }
        let body = self.decode(Form::SignedBody, bytes)?;
        let core = self.decode(Form::Core, body.field(0).ok()?.encoded())?;
        core_suites(core).ok()
    }
}

fn device_id(device: View<'_>) -> Option<[u8; 16]> {
    device.named(Name::Id).ok()?.bytes().ok()?.try_into().ok()
}

fn hash(view: View<'_>, field: usize) -> Option<Hash> {
    view.field(field).ok()?.bytes().ok()?.try_into().ok()
}

fn uint(view: View<'_>, field: usize) -> Option<u64> {
    view.field(field).ok()?.uint().ok()
}

impl Wire for HubWire {
    type Digest = Sha256;

    fn locator(&self, bytes: &[u8]) -> Option<Place> {
        let locator = self.decode(Form::Locator, bytes)?;
        Some(Place { text_model: uint(locator, 1)?, spine: uint(locator, 2)?, offset: uint(locator, 4)? })
    }

    #[inline(never)]
    fn envelope(&self, bytes: &[u8]) -> Option<Header> {
        let envelope = self.decode(Form::Envelope, bytes)?;
        let header = self.decode(Form::RecordHeader, envelope.field(0).ok()?.encoded())?;
        let binding = header.named(Name::Binding).ok()?.encoded();
        let writer = match self.decode(Form::OrdinaryBinding, binding) {
            Some(writer) => Some(Writer { version: uint(writer, 0)?, head: hash(writer, 1)? }),
            None => None,
        };
        let revision = NonZeroU32::new(u32::try_from(uint(header, 4)?).ok()?)?;
        let predecessor = match header.field(6).ok()?.is_null() {
            true => None,
            false => Some(hash(header, 6)?),
        };
        ((revision == NonZeroU32::MIN) == predecessor.is_none()).then_some(Header {
            collection: hash(header, 2)?,
            book: header.field(3).ok()?.bytes().ok()?.try_into().ok()?,
            revision,
            epoch: uint(header, 5)?,
            predecessor,
            writer,
        })
    }

    fn genesis(&self, bytes: &[u8]) -> bool {
        self.decode(Form::Genesis, bytes).is_some()
    }

    fn body(&self, bytes: &[u8]) -> Option<Body> {
        let body = self.decode(Form::SignedBody, bytes)?;
        let core = self.decode(Form::Core, body.field(0).ok()?.encoded())?;
        let version = uint(core, 5)?;
        let mut issued = [[0; 32]; 2];
        let mut issued_count = 0;
        for commitment in body.named(Name::Commitments).ok()?.items().ok()? {
            let commitment = self.decode(Form::Commitment, commitment.ok()?.encoded())?;
            if uint(commitment, 1)? == version {
                if let Some(slot) = issued.get_mut(issued_count) {
                    *slot = hash(commitment, 2)?;
                }
                issued_count += 1;
            }
        }
        Some(Body {
            collection: hash(core, 2)?,
            parent: hash(core, 3)?,
            kind: uint(core, 4)?,
            version,
            epoch: uint(core, 6)?,
            manifest: !body.field(2).ok()?.is_null(),
            issued,
            issued_count,
        })
    }

    fn authority(&self, bytes: &[u8]) -> Option<[u8; 16]> {
        device_id(self.device(bytes, |device| uint(device, 1) == Some(AUTHORITY))?)
    }

    fn successor<'b>(&self, bytes: &'b [u8]) -> Option<&'b [u8]> {
        Some(self.decode(Form::SignedSuccessor, bytes)?.field(0).ok()?.encoded())
    }

    fn transcript(&self, bytes: &[u8]) -> Option<PairStart> {
        let transcript = self.decode(Form::Transcript, bytes)?;
        let start = self.decode(Form::PairStart, transcript.field(0).ok()?.encoded())?;
        Some(PairStart {
            collection: hash(start, 8)?,
            version: uint(start, 10)?,
            epoch: uint(start, 11)?,
        })
    }

    fn wrap(&self, bytes: &[u8]) -> bool {
        self.decode(Form::Wrap, bytes).is_some()
    }
}

/// Verify the removal through the protocol's authority, transition and
/// commitment checks. The verifier can only advance the exact stored base.
pub struct VerifyRemoval<'a>(pub &'a mut newt_hub_protocol::roster::VerifiedRoster);

impl newt_core::hub_roster_state::VerifyRemoval for VerifyRemoval<'_> {
    fn verify(&mut self, parent: &newt_core::hub_roster_state::Chain, signed: &[u8]) -> bool {
        let current = self.0.checkpoint();
        current.collection == *parent.collection()
            && current.head == *parent.head()
            && current.version == u64::from(parent.version())
            && current.epoch == parent.epoch()
            && self.0.advance_in_place(signed).is_ok()
    }
}
