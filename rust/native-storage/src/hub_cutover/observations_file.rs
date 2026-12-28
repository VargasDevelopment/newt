// SPDX-License-Identifier: MIT

use super::{Failure, OBSERVATION_WORK, visit};
use crate::hub_file::retry;
use crate::reading_state::StateFacts;
use crate::text::Path;
use crate::{Directory, Error, Kind, Native, Open};
use core::fmt::Write;
use newt_core::hub_desk::BookRoom;
use newt_core::hub_observations::{
    Error as SortError, MERGE_BYTES, Merge, MergePosition, Observation, Runs, SORT_BYTES, Sort,
};
use newt_core::hub_slots::Hash;
use newt_hub_protocol::crypto::{hmac_sha256, sha256, verify_hmac_sha256};
use zeroize::Zeroizing;

pub const SORT_OBSERVATION_WORK: usize = SORT_BYTES + OBSERVATION_WORK;
const _: () = assert!(SORT_OBSERVATION_WORK + crate::hub_loan::READING <= newt_core::frame::FRAME_BYTES);

const RAW_ROW: usize = 52;
const TAG_BYTES: usize = 32;
const AUTH_ROW: usize = RAW_ROW + TAG_BYTES;
const WRITE_ROWS: usize = 6;
const MAX_RUNS: usize = MERGE_BYTES / RAW_ROW;
const SCAN_DOMAIN: &[u8; 20] = b"Newt observations/v1";

fn path(state: &str, output: &mut Path) -> crate::Result<()> {
    write!(output, "{state}/newt-hub.nho").map_err(|_| Error::Other)
}

fn prior_path(state: &str, output: &mut Path) -> crate::Result<()> {
    write!(output, "{state}/newt-hub.nhp").map_err(|_| Error::Other)
}

fn manifest_page_path(state: &str, output: &mut Path) -> crate::Result<()> {
    write!(output, "{state}/newt-hub.nhm").map_err(|_| Error::Other)
}

/// Finish, abort, and Forget all confirm that temporary cutover scratch files
/// (`newt-hub.nho`, `newt-hub.nhp`, and `newt-hub.nhm`) are absent.
#[inline(never)]
pub fn cleanup_observations(native: &mut impl Native, state: &str) -> crate::Result<()> {
    let mut name = Path::empty();
    path(state, &mut name)?;
    let nho = unlink(native, &name);
    let mut prior = Path::empty();
    prior_path(state, &mut prior)?;
    let nhp = unlink(native, &prior);
    let mut page = Path::empty();
    manifest_page_path(state, &mut page)?;
    let nhm = unlink(native, &page);
    nho.and(nhp).and(nhm)
}

fn unlink(native: &mut impl Native, name: &str) -> crate::Result<()> {
    match native.unlink(name) {
        Ok(()) | Err(Error::Missing) => {}
        Err(error) => return Err(error),
    }
    match native.stat(name, true) {
        Err(Error::Missing) => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(Error::Other),
    }
}

fn failure(error: SortError) -> Failure {
    match error {
        SortError::Io => Failure::Io,
        SortError::Capacity | SortError::Invalid => Failure::Refused,
    }
}

/// Bind each run's row MAC key to `(id_key, collection, run_index, sha256(run_bytes))`
/// so a stale row from an earlier scan (even after a cold boot whose RAM nonce reset
/// to zero) cannot verify once any observation in that run changed.
fn run_key(id_key: &Hash, collection: &Hash, run_index: u8, run_bytes: &[u8]) -> Hash {
    let content = sha256(run_bytes);
    let mut msg = [0u8; 20 + 32 + 1 + 32];
    msg[..20].copy_from_slice(SCAN_DOMAIN);
    msg[20..52].copy_from_slice(collection);
    msg[52] = run_index;
    msg[53..85].copy_from_slice(&content);
    hmac_sha256(id_key, &msg)
}

fn row_msg(logical_offset: u32, row: &[u8; RAW_ROW]) -> [u8; 4 + RAW_ROW] {
    let mut msg = [0u8; 4 + RAW_ROW];
    msg[..4].copy_from_slice(&logical_offset.to_le_bytes());
    msg[4..].copy_from_slice(row);
    msg
}

fn row_tag(key: &Hash, logical_offset: u32, row: &[u8; RAW_ROW]) -> Hash {
    hmac_sha256(key, &row_msg(logical_offset, row))
}

fn verify_row(key: &Hash, logical_offset: u32, row: &[u8; RAW_ROW], tag: &Hash) -> bool {
    verify_hmac_sha256(key, &row_msg(logical_offset, row), tag)
}

/// This scan's run lengths and content-bound per-run MAC keys never come from
/// disk. Retry and cold boot remove the old file before building new runs.
pub struct SortedObservations {
    runs: Runs,
    run_keys: Zeroizing<[Hash; MAX_RUNS]>,
    run_count: usize,
}

/// Scan offline with a display-frame loan, before borrowing it for TLS.
#[inline(never)]
pub fn sort_observations(
    native: &mut (impl Native + Directory), facts: &mut StateFacts, state: &'static str,
    collection: &Hash, id_key: &Hash, room: &mut BookRoom<'_>, scratch: &mut [u8],
) -> Result<SortedObservations, Failure> {
    let (scratch, observation) = scratch.split_first_chunk_mut::<SORT_BYTES>().ok_or(Failure::Io)?;
    if observation.len() < OBSERVATION_WORK || facts.sync_failed {
        return Err(Failure::Io);
    }
    let fd = open_run(native, state, Open::CreateExclusive).map_err(|_| Failure::Io)?;
    let mut sort = Sort::new(scratch);
    let mut run_keys = Zeroizing::new([[0u8; 32]; MAX_RUNS]);
    let mut run_count = 0usize;
    let mut written_logical = 0u32;
    let scanned = visit(native, facts, state, collection, id_key, room, observation, |native, facts, mut rows| {
        // A settled version and a still-held offer in one .nhb may describe
        // the same observation. Equal revisions with different digests are conflicts.
        if let [Some(settled), Some(offer)] = rows && settled.revision == offer.revision {
            if settled.digest != offer.digest {
                return Err(Failure::Refused);
            }
            rows[1] = None;
        }
        for row in rows.into_iter().flatten() {
            let row = Observation { book: row.book, revision: row.revision, digest: row.digest };
            sort.push(row, |bytes| {
                append(native, facts, fd, bytes, id_key, collection, &mut run_keys, &mut run_count, &mut written_logical)
            }).map_err(failure)?;
        }
        Ok(())
    });
    let result = scanned.and_then(|()| {
        sort.finish(|bytes| {
            append(native, facts, fd, bytes, id_key, collection, &mut run_keys, &mut run_count, &mut written_logical)
        }).map_err(failure)
    });
    let closed = native.close(fd).map_err(|_| Failure::Io);
    let failure = match (result, closed) {
        (Ok(runs), Ok(())) => return Ok(SortedObservations { runs, run_keys, run_count }),
        (Err(failure), _) | (Ok(_), Err(failure)) => failure,
    };
    cleanup_observations(native, state).map_err(|_| Failure::Io)?;
    Err(failure)
}

#[inline(never)]
fn append(
    native: &mut impl Native, facts: &mut StateFacts, fd: i32, bytes: &[u8],
    id_key: &Hash, collection: &Hash,
    run_keys: &mut [Hash; MAX_RUNS], run_count: &mut usize, written_logical: &mut u32,
) -> Result<(), SortError> {
    let (rows, rem) = bytes.as_chunks::<RAW_ROW>();
    if !rem.is_empty() {
        return Err(SortError::Invalid);
    }
    let idx = *run_count;
    let slot = run_keys.get_mut(idx).ok_or(SortError::Capacity)?;
    let key = run_key(id_key, collection, idx as u8, bytes);
    *slot = key;
    *run_count = idx + 1;

    facts.sync_failed = true;
    let mut chunk = [0u8; WRITE_ROWS * AUTH_ROW];
    let mut used = 0usize;
    for row in rows {
        let tag = row_tag(&key, *written_logical, row);
        *written_logical = written_logical.checked_add(RAW_ROW as u32).ok_or(SortError::Capacity)?;
        chunk[used..used + RAW_ROW].copy_from_slice(row);
        chunk[used + RAW_ROW..used + AUTH_ROW].copy_from_slice(&tag);
        used += AUTH_ROW;
        if used == chunk.len() {
            write_all(native, fd, &chunk)?;
            used = 0;
        }
    }
    if used != 0 {
        write_all(native, fd, &chunk[..used])?;
    }
    native.sync(fd).map_err(|_| SortError::Io)?;
    facts.sync_failed = false;
    Ok(())
}

fn write_all(native: &mut impl Native, fd: i32, mut bytes: &[u8]) -> Result<(), SortError> {
    while !bytes.is_empty() {
        let written = retry(|| native.write(fd, bytes)).map_err(|_| SortError::Io)?;
        if written == 0 || written > bytes.len() {
            return Err(SortError::Io);
        }
        bytes = &bytes[written..];
    }
    Ok(())
}

pub struct LocalObservations<'a> {
    fd: i32,
    run_keys: &'a [Hash],
    merge: Merge<'a>,
}

impl SortedObservations {
    fn disk_bytes(&self) -> Option<i64> {
        let rows = u64::from(self.runs.bytes() / RAW_ROW as u32);
        i64::try_from(rows.checked_mul(AUTH_ROW as u64)?).ok()
    }

    /// Borrow the run heads only while reading. The scan token and file are
    /// exclusive to the current removal until its terminal cleanup.
    #[inline(never)]
    pub fn with_local<N: Native, T>(
        &self, native: &mut N, state: &str, scratch: &mut [u8; MERGE_BYTES],
        use_local: impl FnOnce(&mut N, &mut LocalObservations<'_>) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        self.with_local_at(native, state, scratch, None, use_local)
    }

    #[inline(never)]
    pub fn with_local_at<N: Native, T>(
        &self, native: &mut N, state: &str, scratch: &mut [u8; MERGE_BYTES],
        position: Option<MergePosition>,
        use_local: impl FnOnce(&mut N, &mut LocalObservations<'_>) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let expected_size = self.disk_bytes().ok_or(Failure::Refused)?;
        let keys = &self.run_keys[..self.run_count];
        let fd = open_run(native, state, Open::ReadNonblock).map_err(|_| Failure::Io)?;
        let result = (|| {
            let stat = native.fstat(fd).map_err(|_| Failure::Io)?;
            if stat.kind != Kind::Regular || stat.size != expected_size {
                return Err(Failure::Io);
            }
            // Each row carries a 256-bit HMAC under its content-bound run key
            // (`(id_key, collection, run_index, sha256(run_bytes))`) and exact offset,
            // so clean TLS passes resume at O(runs) reads with zero full-file re-reads.
            let merge = self.runs.merge_at(scratch, position, |at, row| {
                read(native, fd, at, row, keys)
            }).map_err(failure)?;
            use_local(native, &mut LocalObservations { fd, run_keys: keys, merge })
        })();
        native.close(fd).map_err(|_| Failure::Io)?;
        result
    }
}

#[inline(never)]
fn open_run(native: &mut impl Native, state: &str, mode: Open) -> crate::Result<i32> {
    let mut name = Path::empty();
    path(state, &mut name)?;
    if matches!(mode, Open::CreateExclusive) {
        unlink(native, &name)?;
    }
    native.open_cstr(name.as_c_str().ok_or(Error::Other)?, mode)
}

impl LocalObservations<'_> {
    pub fn next(&mut self, native: &mut impl Native) -> Result<Option<Observation>, Failure> {
        let keys = self.run_keys;
        self.merge.next(|at, row| read(native, self.fd, at, row, keys)).map_err(failure)
    }

    pub fn position(&self) -> Option<MergePosition> {
        self.merge.position()
    }
}

#[inline(never)]
fn read(
    native: &mut impl Native, fd: i32, at: u32, row: &mut [u8; RAW_ROW], run_keys: &[Hash],
) -> Result<(), SortError> {
    if at % RAW_ROW as u32 != 0 {
        return Err(SortError::Invalid);
    }
    let run_idx = (at as usize) / SORT_BYTES;
    let mac_key = run_keys.get(run_idx).ok_or(SortError::Invalid)?;
    let disk_at = (at / RAW_ROW as u32)
        .checked_mul(AUTH_ROW as u32)
        .ok_or(SortError::Invalid)?;
    if native.seek(fd, disk_at) != Ok(u64::from(disk_at)) {
        return Err(SortError::Io);
    }
    let mut raw = [0u8; AUTH_ROW];
    fill(native, fd, &mut raw)?;
    let (row_bytes, tag_bytes) = raw.split_first_chunk::<RAW_ROW>().ok_or(SortError::Invalid)?;
    let tag: &Hash = tag_bytes.try_into().map_err(|_| SortError::Invalid)?;
    if !verify_row(mac_key, at, row_bytes, tag) {
        return Err(SortError::Invalid);
    }
    row.copy_from_slice(row_bytes);
    Ok(())
}

fn fill(native: &mut impl Native, fd: i32, mut buffer: &mut [u8]) -> Result<(), SortError> {
    while !buffer.is_empty() {
        let count = retry(|| native.read(fd, buffer)).map_err(|_| SortError::Io)?;
        if count == 0 || count > buffer.len() {
            return Err(SortError::Io);
        }
        buffer = &mut buffer[count..];
    }
    Ok(())
}
