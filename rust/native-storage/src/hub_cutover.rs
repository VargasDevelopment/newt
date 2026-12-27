// SPDX-License-Identifier: MIT

//! Durable observations that a frozen removal inventory must account for.
use crate::{Directory, Native};

mod observations_file;
pub use observations_file::{LocalObservations, SORT_OBSERVATION_WORK, SortedObservations, cleanup_observations, sort_observations};
use crate::hub_records::RecordFile;
use crate::hub_wire::HubWire;
use crate::reading_state::StateFacts;
use newt_core::hub_book_state::{self, ObservationError, ObservationWork};
use newt_core::hub_desk::BookRoom;
use newt_core::hub_slots::Hash;
use newt_hub_protocol::{client::cutover::Source, record::book_id};
use newt_sdk_heap::{lent_size, with_lent};

pub const OBSERVATION_WORK: usize = lent_size::<ObservationWork>();

#[derive(Debug, Eq, PartialEq)]
pub enum Failure {
    Io,
    Refused,
}

/// Visit every saved book that belongs to this collection. No card reading
/// failure may turn into a missing observation.
#[inline(never)]
pub fn observations(
    native: &mut (impl Native + Directory), facts: &mut StateFacts, state: &'static str,
    collection: &Hash, id_key: &[u8; 32], room: &mut BookRoom<'_>,
    scratch: &mut [u8], mut observe: impl FnMut(Source) -> Result<(), Failure>,
) -> Result<(), Failure> {
    visit(native, facts, state, collection, id_key, room, scratch, |_, _, read| {
        for source in read.into_iter().flatten() {
            observe(source)?;
        }
        Ok(())
    })
}

#[inline(never)]
fn visit<N: Native + Directory>(
    native: &mut N, facts: &mut StateFacts, state: &'static str, collection: &Hash,
    id_key: &[u8; 32], room: &mut BookRoom<'_>, scratch: &mut [u8],
    mut observe: impl FnMut(&mut N, &mut StateFacts, [Option<Source>; 2]) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let workspace = scratch.get_mut(..OBSERVATION_WORK).ok_or(Failure::Io)?;
    with_lent(workspace, |slot| {
        let work = slot.insert(ObservationWork::default());
        let mut listing = native.open_dir(state).map_err(|_| Failure::Io)?;
        let result = (|| {
            loop {
                // The file handle owns the path before the name buffer is
                // reused to read a sector.
                let name = room.sector.first_chunk_mut::<256>().ok_or(Failure::Io)?;
                let Some(len) = native.read_dir(&mut listing, name).map_err(|_| Failure::Io)? else { break };
                let name = name.get(..len).ok_or(Failure::Io)?;
                if !crate::hub_forget::is_book_record(name) {
                    continue;
                }
                let name = core::str::from_utf8(name).map_err(|_| Failure::Refused)?;
                let mut file = RecordFile::named_book(native, facts, state, name).ok_or(Failure::Refused)?;
                let read = hub_book_state::observation(&mut file, &HubWire, collection, room.prefix, room.sector, work)
                    .map_err(|error| match error {
                        ObservationError::Io => Failure::Io,
                        ObservationError::Refused(_) => Failure::Refused,
                    })?;
                drop(file);
                if let Some(read) = read {
                    let book = book_id(id_key, collection, &read.book);
                    let sources = read.versions.map(|version| version.map(|version| Source {
                        book, revision: version.revision.get(), digest: version.digest,
                    }));
                    observe(native, facts, sources)?;
                }
            }
            Ok(())
        })();
        native.close_dir(listing).map_err(|_| Failure::Io)?;
        result
    }).ok_or(Failure::Io)?
}
