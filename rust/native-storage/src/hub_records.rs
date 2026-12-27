// SPDX-License-Identifier: MIT

//! The Hub's record files on the card: `<State>/nh<13 hex of the raw digest>.nhb`
//! for a book and `<State>/newt-hub.nhr` for the roster (both provisional).
//! The slots and their rules are core's; the file technique is `hub_file`'s.
//! Both sizes are frozen, and a larger file is never written.
use crate::Native;
use crate::reading_state::StateFacts;
use crate::hub_file::{CardFile, FileOpen};
use newt_core::hub_slots::{Begin, Hash, SECTOR, Sector, SlotFile};
use newt_core::{hub_book_state, hub_roster_state};
use newt_core::hub_desk::Records;
use newt_core::hub_roster_state::{Stored, heads};
use crate::hub_wire::HubWire;

const _: () = assert!(SECTOR == crate::hub_file::SECTOR);

pub struct RecordFile<'n, N: Native> {
    file: CardFile<'n, N>,
    #[cfg(feature = "hub-adoption-bench")]
    marker: Option<&'n mut dyn FnMut()>,
}

impl<'n, N: Native> RecordFile<'n, N> {
    fn from_file(file: CardFile<'n, N>) -> Self {
        Self {
            file,
            #[cfg(feature = "hub-adoption-bench")]
            marker: None,
        }
    }

    #[cfg(feature = "hub-adoption-bench")]
    pub(crate) fn before_second_write(&mut self, marker: &'n mut dyn FnMut()) {
        self.marker = Some(marker);
    }

    /// The book's record under `state`. Nothing touches the card yet.
    pub fn book(native: &'n mut N, facts: &'n mut StateFacts, state: &'static str, digest: &Hash) -> Option<Self> {
        let [a, b, c, d, e, f, g, ..] = *digest;
        let number = u64::from_be_bytes([0, a, b, c, d, e, f, g]) >> 4;
        let name = format_args!("nh{number:013x}.nhb");
        CardFile::new(native, facts, state, name, hub_book_state::FILE_BYTES).map(Self::from_file)
    }

    pub(crate) fn named_book(
        native: &'n mut N, facts: &'n mut StateFacts, state: &'static str, name: &str,
    ) -> Option<Self> {
        CardFile::new(native, facts, state, format_args!("{name}"), hub_book_state::FILE_BYTES).map(Self::from_file)
    }

    /// The pending removal under `state`.
    pub fn cutover(native: &'n mut N, facts: &'n mut StateFacts, state: &'static str) -> Option<Self> {
        let name = format_args!("newt-hub.nhc");
        CardFile::with_legacy(
            native,
            facts,
            state,
            name,
            newt_core::hub_cutover::FILE_BYTES,
            newt_core::hub_cutover::V1_FILE_BYTES,
        )
        .map(Self::from_file)
    }

    /// The roster's record under `state`. Nothing touches the card yet.
    pub fn roster(native: &'n mut N, facts: &'n mut StateFacts, state: &'static str) -> Option<Self> {
        let name = format_args!("newt-hub.nhr");
        CardFile::with_legacy(
            native,
            facts,
            state,
            name,
            hub_roster_state::FILE_BYTES,
            hub_roster_state::V1_FILE_BYTES,
        )
        .map(Self::from_file)
    }
}

impl<N: Native> SlotFile for RecordFile<'_, N> {
    fn begin(&mut self, write: bool) -> Begin {
        match self.file.begin(!write) {
            FileOpen::Ready => Begin::Ready,
            FileOpen::Missing | FileOpen::WrongSize => Begin::Missing,
            FileOpen::Kept => Begin::Kept,
            FileOpen::Failed => Begin::Failed,
        }
    }

    fn end(&mut self) {
        self.file.end();
    }

    fn read(&mut self, sector: usize, output: &mut Sector) -> bool {
        self.file.read((sector * SECTOR) as u32, output)
    }

    fn make(&mut self, zeros: &Sector) -> bool {
        self.file.make(zeros)
    }

    fn write(&mut self, sector: usize, bytes: &Sector) -> bool {
        let written = self.file.write((sector * SECTOR) as u32, bytes);
        #[cfg(feature = "hub-adoption-bench")]
        if written && self.marker.is_some() {
            if !self.file.commit() {
                return false;
            }
            if let Some(marker) = self.marker.take() {
                marker();
            }
        }
        written
    }

    fn commit(&mut self) -> bool {
        self.file.commit()
    }

    fn durable(&self) -> bool {
        self.file.durable()
    }

    fn sectors(&self) -> usize {
        self.file.sectors()
    }
}

/// One book's record and the chain's heads, each opened for its one use.
pub struct CardRecords<'n, N: Native> {
    pub native: &'n mut N,
    pub facts: &'n mut StateFacts,
    pub state: &'static str,
    /// The raw digest of the book's file.
    pub digest: &'n Hash,
    /// The roster that was read, and a buffer to read its heads again.
    pub roster: Option<(&'n Stored, &'n mut Sector)>,
}

impl<N: Native> Records for CardRecords<'_, N> {
    fn book(&mut self) -> Option<impl SlotFile> {
        RecordFile::book(self.native, self.facts, self.state, self.digest)
    }

    /// Out of line: the read's buffers are in no frame of the pass's.
    #[inline(never)]
    fn row(&mut self, version: u64) -> Option<Hash> {
        let (stored, sector) = self.roster.as_mut()?;
        let mut file = RecordFile::roster(self.native, self.facts, self.state)?;
        let mut head = [[0; 32]];
        heads::<_, HubWire>(&mut file, stored, u8::try_from(version).ok()?, &mut head, sector)
            .then_some(head[0])
            .filter(|head| *head != [0; 32])
    }
}
