// SPDX-License-Identifier: MIT

//! Where the Hub's buffers are: in the display frame both boots lend between
//! draws. Nothing here is static or on a stack, and nothing outlives the loan:
//! every byte of it is wiped before the frame goes back, whatever ended it.
use newt_core::frame::FRAME_BYTES;
use newt_core::hub_book_state::PREFIX;
use newt_core::hub_desk::{BUCKET, BookRoom, Sitting, SittingStorage, TurnRoom};
use newt_core::hub_roster_state::{PART, Part, Work};
use newt_core::hub_slots::SECTOR;
use newt_hub_protocol::client::{CHALLENGE_REPLY, MAX_ORDINARY_ENVELOPE, RECORD_BODY};
use newt_hub_protocol::roster::VerifiedRoster;
use newt_sdk_heap::{lent_size, with_lent};
use zeroize::Zeroize;

/// About ten full v1 successors, or one Suite 2 successor; also reused between
/// HTTP turns for removal assembly and ML-KEM scratch.
pub const REPLY: usize = 24 * 1024;
/// One verified roster, wherever the loan starts.
pub const ROSTER: usize = lent_size::<VerifiedRoster>();
pub const READING: usize = PREFIX + SECTOR + PART;
pub const NETWORK: usize =
    READING + SECTOR + ROSTER + RECORD_BODY + BUCKET + MAX_ORDINARY_ENVELOPE + REPLY;

const _: () = assert!(NETWORK <= FRAME_BYTES && READING <= FRAME_BYTES);
const _: () = assert!(CHALLENGE_REPLY <= BUCKET && BUCKET == newt_hub_protocol::wire::RECORD_BUCKET);
const _: () = assert!(MAX_ORDINARY_ENVELOPE == newt_core::hub_book_state::Envelope::MAX);

/// The whole lent frame. Returning it would set it white, but a compiler may
/// drop a store that nothing reads.
struct Loan<'a>(&'a mut [u8]);
impl Drop for Loan<'_> {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// The reading boot's lent buffers: one book's record plus one roster part for
/// the gate read, all inside the display frame loan (0 B static/heap delta).
pub struct ReadingRoom<'a> {
    pub book: BookRoom<'a>,
    pub part: &'a mut Part,
}

/// The reading boot's buffers: one book's record and roster part. None: they do not fit.
pub fn reading<R>(loan: &mut [u8], sit: impl FnOnce(ReadingRoom<'_>) -> R) -> Option<R> {
    let loan = Loan(loan);
    let (prefix, rest) = loan.0.split_first_chunk_mut()?;
    let (sector, rest) = rest.split_first_chunk_mut()?;
    let (part, _) = rest.split_first_chunk_mut()?;
    Some(sit(ReadingRoom { book: BookRoom { prefix, sector }, part }))
}

/// The network boot's buffers, for one pass over one book.
pub struct Network<'a> {
    pub turn: TurnRoom<'a>,
    pub roster: Work<'a>,
    /// The one verified roster, built in place.
    pub verified: &'a mut Option<VerifiedRoster>,
    pub body: &'a mut [u8; RECORD_BODY],
    pub reply: &'a mut [u8; REPLY],
    /// The rest of the frame, for one step to take and put back. Empty where
    /// the caller of [`network_with`] holds it.
    pub spare: &'a mut [u8],
}

/// HTTP uses the body between turns. While the card is open it holds the
/// sitting instead, and the typed loan clears it before HTTP can use it again.
pub struct SittingBody<'a>(pub &'a mut [u8; RECORD_BODY]);

const _: () = assert!(lent_size::<Sitting<'static>>() <= RECORD_BODY);

impl SittingStorage for SittingBody<'_> {
    fn with_sitting<'a, R>(&mut self, sit: impl FnOnce(&mut Option<Sitting<'a>>) -> R) -> Option<R> {
        with_lent(self.0, sit)
    }
}

/// None: they do not fit, and nothing ran.
pub fn network<R>(loan: &mut [u8], pass: impl FnOnce(&mut Network<'_>) -> R) -> Option<R> {
    lend(loan, |mut room, rest| {
        room.spare = rest;
        pass(&mut room)
    })
}

pub fn network_with<R>(loan: &mut [u8], pass: impl FnOnce(&mut Network<'_>, &mut [u8]) -> R) -> Option<R> {
    lend(loan, |mut room, rest| pass(&mut room, rest))
}

#[inline(always)]
fn lend<R>(loan: &mut [u8], pass: impl for<'a> FnOnce(Network<'a>, &'a mut [u8]) -> R) -> Option<R> {
    let loan = Loan(loan);
    let (prefix, rest) = loan.0.split_first_chunk_mut()?;
    let (sector, rest) = rest.split_first_chunk_mut()?;
    let (part, rest) = rest.split_first_chunk_mut()?;
    let (roster_sector, rest) = rest.split_first_chunk_mut()?;
    let (verified, rest) = rest.split_first_chunk_mut::<ROSTER>()?;
    let (body, rest) = rest.split_first_chunk_mut()?;
    let (bucket, rest) = rest.split_first_chunk_mut()?;
    let (envelope, rest) = rest.split_first_chunk_mut()?;
    let (reply, rest) = rest.split_first_chunk_mut()?;
    with_lent(verified, |verified| {
        pass(Network {
            turn: TurnRoom::new(BookRoom { prefix, sector }, bucket, envelope),
            roster: Work { part, sector: roster_sector },
            verified,
            body,
            reply,
            spare: &mut [],
        }, rest)
    })
}
