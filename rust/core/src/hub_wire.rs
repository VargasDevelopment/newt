// SPDX-License-Identifier: MIT

//! What the Hub's card records must know about the Hub's wire forms. Core has
//! no dependencies, so the storage crate answers from the protocol crate.
use crate::hub_slots::{Digest, Hash};
use core::num::NonZeroU32;

/// The facts of a canonical signed body.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Body {
    pub collection: Hash,
    pub parent: Hash,
    pub kind: u64,
    pub version: u64,
    pub epoch: u64,
    pub manifest: bool,
    /// The wrap digests this version issues, in order: the first two.
    pub issued: [Hash; 2],
    pub issued_count: usize,
}

/// The facts of the pair start in a canonical transcript.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PairStart {
    pub collection: Hash,
    /// The roster's when the pairing began.
    pub version: u64,
    pub epoch: u64,
}

/// Where a locator points, in its own text model.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Place {
    pub text_model: u64,
    pub spine: u64,
    pub offset: u64,
}

/// The roster version that wrote a record, and its head.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Writer {
    pub version: u64,
    pub head: Hash,
}

/// The facts of an envelope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Header {
    pub collection: Hash,
    pub book: [u8; 16],
    pub revision: NonZeroU32,
    pub epoch: u64,
    pub predecessor: Option<Hash>,
    /// None: a migration binding.
    pub writer: Option<Writer>,
}

/// Each answers for the exact canonical encoding of one form, else none.
pub trait Wire {
    type Digest: Digest;

    fn locator(&self, bytes: &[u8]) -> Option<Place>;
    fn envelope(&self, bytes: &[u8]) -> Option<Header>;
    fn genesis(&self, bytes: &[u8]) -> bool;
    fn body(&self, bytes: &[u8]) -> Option<Body>;
    /// The main reader's device ID in a genesis or a signed body.
    fn authority(&self, bytes: &[u8]) -> Option<[u8; 16]>;
    /// The signed body inside a signed successor.
    fn successor<'b>(&self, bytes: &'b [u8]) -> Option<&'b [u8]>;
    fn transcript(&self, bytes: &[u8]) -> Option<PairStart>;
    fn wrap(&self, bytes: &[u8]) -> bool;

    fn sha256(&self, bytes: &[u8]) -> Hash {
        let mut sha = Self::Digest::default();
        sha.update(bytes);
        sha.finish()
    }
}
