// SPDX-License-Identifier: MIT

//! External runs of local cutover observations. A scratch file belongs to
//! one scan. Run lengths are kept in RAM so a reboot must rebuild the file.
use crate::hub_slots::Hash;

pub type Book = [u8; 16];
const ROW_BYTES: usize = 52;
type Row = [u8; ROW_BYTES];

const RUN_ROWS: usize = 600;
const MAX_RUNS: usize = 16;
pub const SORT_BYTES: usize = RUN_ROWS * size_of::<Row>();
pub const MERGE_BYTES: usize = MAX_RUNS * size_of::<Row>();

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Observation {
    pub book: Book,
    pub revision: u32,
    pub digest: Hash,
}

impl Observation {
    fn encode(self, row: &mut Row) {
        row[..16].copy_from_slice(&self.book);
        row[16..20].copy_from_slice(&self.revision.to_be_bytes());
        row[20..].copy_from_slice(&self.digest);
    }

    fn decode(row: &Row) -> Self {
        Self {
            book: row.as_chunks::<16>().0[0],
            revision: u32::from_be_bytes(row[16..].as_chunks::<4>().0[0]),
            digest: row[20..].as_chunks::<32>().0[0],
        }
    }
}

fn key(row: &Row) -> &[u8] {
    &row[..20]
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Io,
    Capacity,
    Invalid,
}

pub struct Sort<'a> {
    scratch: &'a mut [u8; SORT_BYTES],
    count: usize,
    rows: usize,
    failed: bool,
}

impl<'a> Sort<'a> {
    pub fn new(scratch: &'a mut [u8; SORT_BYTES]) -> Self {
        Self { scratch, count: 0, rows: 0, failed: false }
    }

    /// The caller must discard the scratch file after any error.
    #[inline(never)]
    pub fn push(
        &mut self, observation: Observation, append: impl FnOnce(&[u8]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Invalid);
        }
        let result = self.add(observation, append);
        self.failed = result.is_err();
        result
    }

    fn add(
        &mut self, observation: Observation, append: impl FnOnce(&[u8]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if self.rows == MAX_RUNS * RUN_ROWS {
            return Err(Error::Capacity);
        }
        if observation.revision == 0 {
            return Err(Error::Invalid);
        }
        let (rows, _) = self.scratch.as_chunks_mut::<ROW_BYTES>();
        observation.encode(&mut rows[self.count]);
        self.count += 1;
        self.rows += 1;
        if self.count == RUN_ROWS {
            self.flush(append)?;
        }
        Ok(())
    }

    #[inline(never)]
    pub fn finish(mut self, append: impl FnOnce(&[u8]) -> Result<(), Error>) -> Result<Runs, Error> {
        if self.failed {
            return Err(Error::Invalid);
        }
        if self.count != 0 {
            self.flush(append)?;
        }
        Ok(Runs(self.rows))
    }

    fn flush(&mut self, append: impl FnOnce(&[u8]) -> Result<(), Error>) -> Result<(), Error> {
        let bytes = &mut self.scratch[..self.count * size_of::<Row>()];
        let (rows, _) = bytes.as_chunks_mut::<ROW_BYTES>();
        sort_rows(rows);
        if rows.windows(2).any(|pair| key(&pair[0]) == key(&pair[1])) {
            return Err(Error::Invalid);
        }
        append(bytes)?;
        self.count = 0;
        Ok(())
    }
}

// Core's slice sort puts temporary rows on the stack. Heap sort keeps all
// rows in the display loan and has constant stack use even on adverse input.
#[inline(never)]
fn sort_rows(rows: &mut [Row]) {
    fn sift_down(rows: &mut [Row], mut root: usize, end: usize) {
        while 2 * root + 1 < end {
            let mut child = 2 * root + 1;
            if child + 1 < end && key(&rows[child]) < key(&rows[child + 1]) {
                child += 1;
            }
            if key(&rows[root]) >= key(&rows[child]) {
                break;
            }
            rows.swap(root, child);
            root = child;
        }
    }

    for root in (0..rows.len() / 2).rev() {
        sift_down(rows, root, rows.len());
    }
    for end in (1..rows.len()).rev() {
        rows.swap(0, end);
        sift_down(rows, 0, end);
    }
}

/// Saved per-run merge position so clean in-RAM TLS passes resume at O(runs)
/// seeks instead of re-reading every previously consumed row from `.nho`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MergePosition {
    cursors: [u16; MAX_RUNS],
    last: Option<(Book, u32)>,
}

impl MergePosition {
    pub const START: Self = Self { cursors: [0; MAX_RUNS], last: None };
}

/// The exact rows written by a completed scan. Each run except the last
/// fills the sort loan, so random reads need no on-card index.
pub struct Runs(usize);

impl Runs {
    pub fn bytes(&self) -> u32 {
        (self.0 * size_of::<Row>()) as u32
    }

    #[inline(never)]
    pub fn merge<'a>(
        &self, scratch: &'a mut [u8; MERGE_BYTES],
        read: impl FnMut(u32, &mut Row) -> Result<(), Error>,
    ) -> Result<Merge<'a>, Error> {
        self.merge_at(scratch, None, read)
    }

    #[inline(never)]
    pub fn merge_at<'a>(
        &self, scratch: &'a mut [u8; MERGE_BYTES], position: Option<MergePosition>,
        mut read: impl FnMut(u32, &mut Row) -> Result<(), Error>,
    ) -> Result<Merge<'a>, Error> {
        let heads = scratch.as_chunks_mut::<ROW_BYTES>().0;
        let runs = self.0.div_ceil(RUN_ROWS);
        let (cursors, last) = match position {
            Some(pos) => (pos.cursors, pos.last),
            None => ([0; MAX_RUNS], None),
        };
        if cursors[runs..].iter().any(|&c| c != 0) {
            return Err(Error::Invalid);
        }
        let rows_in_run = |run: usize| (self.0 - run * RUN_ROWS).min(RUN_ROWS);
        for (run, head) in heads[..runs].iter_mut().enumerate() {
            let cursor = usize::from(cursors[run]);
            let limit = rows_in_run(run);
            if cursor > limit {
                return Err(Error::Invalid);
            }
            if cursor < limit {
                read((run * SORT_BYTES + cursor * size_of::<Row>()) as u32, head)?;
            }
        }
        Ok(Merge {
            heads: &mut heads[..runs],
            cursors,
            rows: self.0,
            last,
            failed: false,
        })
    }
}

pub struct Merge<'a> {
    heads: &'a mut [Row],
    cursors: [u16; MAX_RUNS],
    rows: usize,
    last: Option<(Book, u32)>,
    failed: bool,
}

impl Merge<'_> {
    pub fn position(&self) -> Option<MergePosition> {
        (!self.failed).then_some(MergePosition { cursors: self.cursors, last: self.last })
    }
    /// Ascending book ID, with the two possible local revisions for a book
    /// adjacent in ascending revision order.
    #[inline(never)]
    pub fn next(
        &mut self, read: impl FnOnce(u32, &mut Row) -> Result<(), Error>,
    ) -> Result<Option<Observation>, Error> {
        if self.failed {
            return Err(Error::Invalid);
        }
        let result = self.advance(read);
        self.failed = result.is_err();
        result
    }

    fn advance(
        &mut self, read: impl FnOnce(u32, &mut Row) -> Result<(), Error>,
    ) -> Result<Option<Observation>, Error> {
        let rows_in_run = |run: usize| (self.rows - run * RUN_ROWS).min(RUN_ROWS);
        let Some((run, head)) = self.heads.iter_mut().enumerate()
            .filter(|(run, _)| usize::from(self.cursors[*run]) < rows_in_run(*run))
            .min_by(|(_, a), (_, b)| key(a).cmp(key(b))) else { return Ok(None); };
        let result = Observation::decode(head);
        let current = (result.book, result.revision);
        if result.revision == 0 || self.last.is_some_and(|last| last >= current) {
            return Err(Error::Invalid);
        }
        self.last = Some(current);
        self.cursors[run] += 1;
        let cursor = usize::from(self.cursors[run]);
        if cursor < rows_in_run(run) {
            read((run * SORT_BYTES + cursor * size_of::<Row>()) as u32, head)?;
        }
        Ok(Some(result))
    }
}

const _: () = assert!(SORT_BYTES < crate::frame::FRAME_BYTES);
const _: () = assert!(MERGE_BYTES + size_of::<Merge<'_>>() <= 4096);
