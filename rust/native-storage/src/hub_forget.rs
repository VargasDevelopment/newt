// SPDX-License-Identifier: MIT

//! The order of Forget: the journal first, and the roster only once the
//! journal is durably Off. Only what the journal itself said makes an `Off`.
use newt_core::hub_roster_state::{Forget, Read};
use newt_hub_protocol::device::activation::{
    Activation, ACTIVATION_BYTES, ForgetReport, ForgetRole, Journal, JournalLoad, MAX_JOURNAL,
    Radio, Refusal, Saved, SealingKey, Status, decode_status,
};
use crate::{Directory, Error, Kind, Native, Result as StorageResult, hub_stats::{books, months}};

/// The reader confirmed the warning that Forget can leave the Hub without a main Newt.
#[derive(Debug)]
pub struct Warned;

/// The journal is durably Off.
#[derive(Debug)]
pub struct Off(());

impl Off {
    /// Set up needs it too, to end a Forget that was cut before the roster.
    /// A missing or damaged journal is Off; an unread or newer one is not.
    #[inline(never)]
    pub fn read(journal: &mut impl Journal) -> Option<Self> {
        let mut bytes = [0; MAX_JOURNAL];
        let off = match journal.load(&mut bytes) {
            JournalLoad::Loaded(len) => {
                bytes.get(..len).and_then(decode_status).is_none_or(|(status, _)| status == Status::Off)
            }
            JournalLoad::Empty | JournalLoad::Corrupt => true,
            JournalLoad::Newer | JournalLoad::Failed => false,
        };
        off.then_some(Self(()))
    }

    fn reported(report: &ForgetReport) -> Option<Self> {
        (report.journal == Saved::Saved).then_some(Self(()))
    }
}

/// Turn the journal off and erase the key. Always warned: no card data says
/// safely that this is not the main reader.
pub fn journal<J: Journal, K: SealingKey, S: core::borrow::BorrowMut<[u8; ACTIVATION_BYTES]>>(
    activation: &mut Activation<J, K, S>,
    radio: &mut impl Radio,
    _: &Warned,
) -> Result<(ForgetReport, Option<Off>), Refusal> {
    let role = ForgetRole::AcknowledgedPrivateForget;
    let report = activation.forget(radio, role)?;
    Ok((report, Off::reported(&report)))
}

/// The roster to empty after the journal. None is reported, and never called
/// forgotten.
pub fn roster(_: Off, read: Read, warned: Option<&Warned>) -> Option<Forget> {
    match read {
        Read::Roster(stored) | Read::OtherCollection(stored) => Some(Forget::Stored(stored)),
        Read::Newer(newer) => warned.map(|_| Forget::Newer(newer)),
        Read::Ambiguous | Read::Kept | Read::Failed => None,
    }
}

/// Remove the Hub's book records and what the other Newts read. Only book
/// records live in their namespace. Reopen the listing after every removal so
/// the card's directory cursor cannot skip an entry.
pub fn books(_: &Off, native: &mut (impl Native + Directory), state: &str) -> StorageResult<()> {
    let mut path = [0; 256];
    let offset = state.len().checked_add(1).ok_or(Error::Other)?;
    let end = offset.checked_add(19).ok_or(Error::Other)?;
    let path = path.get_mut(..end).ok_or(Error::Other)?;
    path[..state.len()].copy_from_slice(state.as_bytes());
    path[state.len()] = b'/';
    while next_book(native, state, path, offset)? {
        remove(native, path)?;
    }
    for file in [months::FILE.name, books::FILE.name] {
        let copy = path.get_mut(..offset + file.len()).ok_or(Error::Other)?;
        copy[offset..].copy_from_slice(file.as_bytes());
        remove(native, copy)?;
    }
    Ok(())
}

fn remove(native: &mut impl Native, path: &[u8]) -> StorageResult<()> {
    let file = core::str::from_utf8(path).map_err(|_| Error::Other)?;
    match native.unlink(file) {
        Ok(()) | Err(Error::Missing) => {}
        Err(error) => return Err(error),
    }
    match native.stat(file, true) {
        Err(Error::Missing) => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(Error::Other),
    }
}

pub(crate) fn is_book_record(name: &[u8]) -> bool {
    name.len() == 19
        && name[..2].eq_ignore_ascii_case(b"nh")
        && name[2..15].iter().all(u8::is_ascii_hexdigit)
        && name[15..].eq_ignore_ascii_case(b".nhb")
}

fn next_book(
    native: &mut (impl Native + Directory), state: &str, path: &mut [u8], offset: usize,
) -> StorageResult<bool> {
    let mut listing = match native.open_dir(state) {
        Ok(listing) => listing,
        Err(Error::Missing) => return Ok(false),
        Err(error) => return Err(error),
    };
    let result = (|| {
        while let Some(size) = native.read_dir(&mut listing, &mut path[offset..])? {
            let name = &path[offset..];
            if size != name.len() || !is_book_record(name) {
                continue;
            }
            let file = core::str::from_utf8(path).map_err(|_| Error::Other)?;
            match native.stat(file, true) {
                Ok(stat) if stat.kind == Kind::Regular => return Ok(true),
                Ok(_) | Err(Error::Missing) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(false)
    })();
    native.close_dir(listing)?;
    result
}
