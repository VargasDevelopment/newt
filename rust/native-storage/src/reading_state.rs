// SPDX-License-Identifier: MIT

//! SD reading-state backend and namespace router.
//!
//! One 4,096-byte file per namespace, `<State>/<namespace>.nrs` with '_'
//! written as '-'. Sector 0 binds the namespace. Each key (`digest`, `slot0`,
//! `slot1`) owns two sectors holding one 256-byte record copy each. A write
//! goes to the copy that does not hold the key's newest valid record, then
//! fsync; reads return the newest valid copy. A copy failing its CRC reads as
//! absent; an intact record naming another key fails closed.
//!
//! A failed sync may leave bytes in FAT's buffers that read back like synced
//! ones. Before another transaction reads, or a retry picks its write target,
//! a one-byte write in unused sector 7 and a sync force FatFs's
//! modified-handle volume barrier; a clean handle's sync does nothing. So a
//! write never overwrites the only synced copy of an acknowledged value while
//! newer bytes are buffered.
//!
//! Creation fills a fresh O_EXCL temp, syncs, closes and renames it.
//! Statistics live in `<Stats>/`, and a damaged statistics file waits for
//! set_aside or repair_in_place.
use crate::text::Text;
use crate::{Error, Kind, Native, Open, Result};
use newt_sdk_heap::Fixed;
#[path = "active.rs"]
mod active;
use active::Record;
use core::fmt::Write as _;
use newt_core::durable::{Backend, BlobRead, DurableWrite, SLOT_KEYS, StorageOpen};
#[path = "quick_start_namespace.rs"]
mod namespace;
use namespace::{reading_state_namespace, stats_namespace};
use newt_core::reading_stats_store::StatsBackend;
use newt_core::reading_state_namespace::restoration_ack_namespace;
use newt_core::sd_record::{
    FILE_BYTES, HEADER_BYTES, PAYLOAD_BYTES, RECORD_BYTES, SECTOR_BYTES, header, intact, seal, seal_with_model,
};

/// Firmware folders (NEWT_READING_STATE_ROOT "/newt-sd/Newt").
pub const FIRMWARE_STATE: &str = "/newt-sd/Newt/State";
pub const FIRMWARE_STATS: &str = "/newt-sd/Newt/Stats";

#[path = "reading_state/listing.rs"]
mod listing;
pub use listing::MAX_LISTING_ENTRIES;

// The original's `char file[80]` and its `sizeof file+16` side names.
type FileName = Text<80>;

/// The card file holding namespace `name`.
fn file_name<N: Native, M: StateMedium<N>>(name: &str, stats: bool) -> Option<FileName> {
    let mut file = FileName::empty();
    let written = file
        .write_str(if stats { M::STATS } else { M::STATE })
        .is_ok()
        && file.write_char('/').is_ok()
        && name
            .chars()
            .all(|c| file.write_char(if c == '_' { '-' } else { c }).is_ok())
        && file.write_str(".nrs").is_ok();
    written.then_some(file)
}
type SideName = Text<96>;
const KEYS: [&str; 3] = ["digest", SLOT_KEYS[0], SLOT_KEYS[1]];
const ATTEMPTS: u32 = 32;
// Newest-copy results: a copy index, or none (no intact copy), failed (a read
// error or a foreign record), or unknown (not yet seen this transaction).
const NONE: i8 = -1;
const FAILED: i8 = -2;
const UNKNOWN: i8 = -3;
const BARRIER: u32 = (FILE_BYTES - SECTOR_BYTES) as u32;
const _: () = assert!(copy_offset(2, 1) + SECTOR_BYTES as u32 <= BARRIER);

const fn copy_offset(key: usize, copy: usize) -> u32 {
    ((1 + 2 * key + copy) * SECTOR_BYTES) as u32
}

fn field(record: &[u8; RECORD_BYTES], at: usize) -> u32 {
    u32::from_le_bytes([record[at], record[at + 1], record[at + 2], record[at + 3]])
}

/// The selection's owners the store borrows on every operation. STATE and
/// STATS are sibling folders under one root, fixed at compile time.
pub trait StateMedium<N: Native> {
    const STATE: &'static str;
    const STATS: &'static str;
    /// Withdraw only the optional reader Pages lease, through its owner. A
    /// paused producer has already suspended its writer; never abort it here.
    fn release_pages_for_state(&mut self);
    /// Mount, or confirm, the card. State I/O is never cancelled.
    fn mount(&mut self, native: Option<&mut N>) -> bool;
    /// Stable non-zero mount session token that changes whenever the card is
    /// removed, unmounted, or swapped. Defaults to `0` (fail-closed) so media
    /// without explicit mount-session continuity tracking never pass Wi-Fi
    /// continuity barriers.
    #[cfg(feature = "multi-wifi")]
    fn card_session_id(&self) -> u64 {
        0
    }
}

#[path = "reading_state/facts.rs"]
mod facts;
pub use facts::StateFacts;

/// Native calls under the original's errno discipline: every failing call is
/// remembered, including ignored ones, until one of the original's clearing
/// points (mount, a read, a put, each readdir).
struct Io<'s, N> {
    // None: no card, so no native I/O authority. The no-card medium never
    // mounts, so no call gets here; one that did would fail as a missing medium.
    native: Option<&'s mut N>,
    errno: Option<Error>,
}

impl<N> Io<'_, N> {
    fn call<T>(&mut self, call: impl FnOnce(&mut N) -> Result<T>) -> Result<T> {
        let result = match self.native.as_deref_mut() {
            Some(native) => call(native),
            None => Err(Error::Unavailable),
        };
        if let Err(error) = result {
            self.errno = Some(error);
        }
        result
    }
}

/// sd_cache_file_port.h's InterruptedSyscall: at most four calls per run of
/// interruptions; any completed call starts a new run.
struct Interrupted(u32);

impl Interrupted {
    fn retry<T>(&mut self, result: &Result<T>) -> bool {
        match result {
            Ok(_) => {
                self.0 = 0;
                false
            }
            Err(Error::Interrupted) => {
                self.0 += 1;
                self.0 < 4
            }
            Err(_) => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Found {
    Valid,
    Absent,
    Damaged,
    Failed,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Match {
    Damaged,
    Intact,
    Foreign,
}

/// A key's record copy: an intact copy of `name`, damaged (ignored), or
/// intact but foreign.
fn matches(record: &[u8; RECORD_BYTES], name: &str) -> Match {
    if !intact(record, b"NRSK") {
        return Match::Damaged;
    }
    let stored = &record[4..12];
    let stored = &stored[..stored.iter().position(|&b| b == 0).unwrap_or(stored.len())];
    if stored != name.as_bytes() || field(record, 12) > PAYLOAD_BYTES as u32 {
        Match::Foreign
    } else {
        Match::Intact
    }
}

// Header comparison follows the read: the same exact encoded-header compare.
#[inline(never)]
fn matches_header(found: &[u8; RECORD_BYTES], name: &str) -> bool {
    let mut expected = [0; RECORD_BYTES];
    header(&mut expected, name.as_bytes()) && *found == expected
}

fn side_name(file: &str, nonce: u32, suffix: &str) -> Option<SideName> {
    let mut name = SideName::empty();
    write!(name, "{file}.{nonce:08x}.{suffix}").ok()?;
    Some(name)
}

/// Makes every component of the State folder (EEXIST is fine), each of which
/// must then stat as a directory.
fn directory<N: Native>(io: &mut Io<'_, N>, state: &str) -> bool {
    let bytes = state.as_bytes();
    for end in (1..=bytes.len()).filter(|&at| at == bytes.len() || bytes[at] == b'/') {
        let path = &state[..end];
        if matches!(io.call(|n| n.mkdir(path)), Err(error) if error != Error::Exists)
            || !matches!(io.call(|n| n.stat(path, false)), Ok(info) if info.kind == Kind::Directory)
        {
            return false;
        }
    }
    true
}

struct Newest {
    best: i8,
    // The copy whose bytes are in the caller's record.
    loaded: i8,
    generation: u32,
}

impl Record {
    fn allocate<N: Native, M: StateMedium<N>>(name: &str) -> Option<Fixed<Self>> {
        let mut slot = Fixed::try_new(Self::NEW)?;
        slot.path::<N, M>(name).then_some(slot)
    }

    fn path<N: Native, M: StateMedium<N>>(&mut self, name: &str) -> bool {
        self.stats = stats_namespace(name);
        let Some(file) = file_name::<N, M>(name, self.stats) else {
            return false;
        };
        self.file = file;
        true
    }

    fn open<N: Native>(&mut self, io: &mut Io<'_, N>, mode: Open, name: &str) -> Found {
        let fd = match io.call(|n| n.open(&self.file, mode)) {
            Ok(fd) => fd,
            Err(Error::Missing) => return Found::Absent,
            Err(_) => return Found::Failed,
        };
        self.fd = fd;
        let mut found = [0; RECORD_BYTES];
        let Ok(info) = io.call(|n| n.fstat(fd)) else {
            return Found::Failed;
        };
        if info.size == FILE_BYTES as i64 {
            if !self.read_at(io, 0, &mut found) {
                return Found::Failed;
            }
            if matches_header(&found, name) {
                return Found::Valid;
            }
        }
        self.close(io);
        Found::Damaged
    }

    fn read_at<N: Native>(
        &mut self,
        io: &mut Io<'_, N>,
        offset: u32,
        record: &mut [u8; RECORD_BYTES],
    ) -> bool {
        let fd = self.fd;
        if fd < 0 { return false; }
        if io.call(|n| n.seek(fd, offset)) != Ok(u64::from(offset)) {
            return false;
        }
        let mut interrupted = Interrupted(0);
        let mut got = 0;
        while got < RECORD_BYTES {
            let n = io.call(|n| n.read(fd, &mut record[got..]));
            if interrupted.retry(&n) {
                continue;
            }
            match n {
                Ok(n) if n > 0 && n <= RECORD_BYTES - got => got += n,
                _ => return false,
            }
        }
        true
    }

    fn put<N: Native>(
        &mut self,
        io: &mut Io<'_, N>,
        offset: u32,
        record: &[u8; RECORD_BYTES],
    ) -> bool {
        let fd = self.fd;
        if fd < 0 { return false; }
        if io.call(|n| n.seek(fd, offset)) != Ok(u64::from(offset)) {
            return false;
        }
        let mut interrupted = Interrupted(0);
        let mut done = 0;
        while done < RECORD_BYTES {
            let n = io.call(|n| n.write(fd, &record[done..]));
            if interrupted.retry(&n) {
                continue;
            }
            match n {
                Ok(n) if n > 0 && n <= RECORD_BYTES - done => done += n,
                _ => return false,
            }
        }
        true
    }

    /// The newest intact copy of a key. A remembered copy is reread and must
    /// still match, else both copies are scanned; a remembered none came from
    /// a scan of both copies in this transaction and is trusted.
    fn newest<N: Native>(
        &mut self,
        io: &mut Io<'_, N>,
        key: usize,
        name: &str,
        record: &mut [u8; RECORD_BYTES],
    ) -> Newest {
        let mut newest = Newest {
            best: NONE,
            loaded: NONE,
            generation: 0,
        };
        let known = self.known[key];
        if known >= 0 {
            if !self.read_at(io, copy_offset(key, known as usize), record) {
                newest.best = FAILED;
                return newest;
            }
            newest.loaded = known;
            if matches(record, name) == Match::Intact
                && field(record, 16) == self.known_generation[key]
            {
                newest.best = known;
                newest.generation = self.known_generation[key];
                return newest;
            }
        }
        if known == NONE {
            return newest;
        }
        for copy in 0..2 {
            if !self.read_at(io, copy_offset(key, copy), record) {
                newest.best = FAILED;
                return newest;
            }
            newest.loaded = copy as i8;
            let found = matches(record, name);
            if found == Match::Foreign {
                newest.best = FAILED;
                return newest;
            }
            let value = field(record, 16);
            // Signed wrapping order; a tie or a half-range gap keeps copy 0.
            if found == Match::Intact
                && (newest.best < 0 || (value.wrapping_sub(newest.generation) as i32) > 0)
            {
                newest.best = copy as i8;
                newest.generation = value;
            }
        }
        self.known[key] = newest.best;
        self.known_generation[key] = newest.generation;
        newest
    }

    fn read<N: Native>(&mut self, io: &mut Io<'_, N>, key: &str, output: &mut [u8], model: &mut u32) -> BlobRead {
        let mut record = [0; RECORD_BYTES];
        let Some(index) = KEYS.iter().position(|&k| k == key) else {
            return BlobRead::Failed;
        };
        let newest = self.newest(io, index, key, &mut record);
        if newest.best == NONE {
            return BlobRead::Missing;
        }
        // The scan may have ended on the other copy: reread the newest and check it again.
        if newest.best < 0
            || (newest.best != newest.loaded
                && (!self.read_at(io, copy_offset(index, newest.best as usize), &mut record)
                    || matches(&record, key) != Match::Intact
                    || field(&record, 16) != newest.generation))
        {
            return BlobRead::Failed;
        }
        let observed = field(&record, 12) as usize;
        if observed == output.len() && observed != 0 {
            output.copy_from_slice(&record[HEADER_BYTES..HEADER_BYTES + observed]);
        }
        if index != 0 && observed == newt_core::progress::BYTES && !self.stats {
            *model = field(&record, HEADER_BYTES + newt_core::progress::BYTES);
        }
        BlobRead::Present(observed)
    }

    fn write<N: Native>(&mut self, io: &mut Io<'_, N>, key: &str, bytes: &[u8]) -> bool {
        let mut record = [0; RECORD_BYTES];
        let Some(index) = KEYS.iter().position(|&k| k == key) else {
            return false;
        };
        let fd = self.fd;
        if fd < 0 { return false; }
        if bytes.len() > PAYLOAD_BYTES {
            return false;
        }
        let newest = self.newest(io, index, key, &mut record);
        if newest.best == FAILED {
            return false;
        }
        let target = if newest.best == 0 { 1 } else { 0 };
        let generation = if newest.best == NONE {
            1
        } else {
            newest.generation.wrapping_add(1)
        };
        record[HEADER_BYTES..HEADER_BYTES + bytes.len()].copy_from_slice(bytes);
        self.known[index] = UNKNOWN; // until the copy is written and synced
        let model = if !self.stats && index != 0 && bytes.len() == newt_core::progress::BYTES {
            newt_core::progress::COUNTING_MODEL
        } else {
            0
        };
        if !seal_with_model(&mut record, b"NRSK", key.as_bytes(), bytes.len(), generation, model) || !self.put(io, copy_offset(index, target), &record)
            || io.call(|n| n.sync(fd)).is_err()
        {
            return false;
        }
        self.known[index] = target as i8;
        self.known_generation[index] = generation;
        // Leave the header in FAT's sector buffer so read-back comes from the card.
        self.read_at(io, 0, &mut record)
    }

    // ff.c gates sync_fs on FA_MODIFIED and clears it even when sync_fs fails.
    // Dirty the unused sector, never an acknowledged record; this handle's
    // successful sync then drains the volume.
    fn settle<N: Native>(&mut self, io: &mut Io<'_, N>) -> bool {
        self.buffered = true;
        let fd = self.fd;
        if fd < 0 { return false; }
        if io.call(|n| n.seek(fd, BARRIER)) != Ok(u64::from(BARRIER)) {
            return false;
        }
        let mut interrupted = Interrupted(0);
        loop {
            let n = io.call(|n| n.write(fd, &[0]));
            if interrupted.retry(&n) {
                continue;
            }
            if n != Ok(1) {
                return false;
            }
            break;
        }
        if io.call(|n| n.sync(fd)).is_err() {
            return false;
        }
        self.buffered = false;
        true
    }

    // Statistics sit beside State, so once directory() has made the root they
    // need one more level.
    fn folder_ready<N: Native, M: StateMedium<N>>(&self, io: &mut Io<'_, N>) -> bool {
        directory(io, M::STATE)
            && (!self.stats
                || (matches!(io.call(|n| n.mkdir(M::STATS)), Ok(()) | Err(Error::Exists))
                    && matches!(io.call(|n| n.stat(M::STATS, false)), Ok(info) if info.kind == Kind::Directory)))
    }

    /// A fresh O_EXCL temp gets every record written explicitly (header,
    /// empty key copies), so nothing depends on how the file system fills new
    /// clusters. It is synced, closed and renamed into place. Taken names are
    /// skipped; stale temps are never truncated or deleted.
    fn create<N: Native, M: StateMedium<N>>(
        &mut self,
        io: &mut Io<'_, N>,
        facts: &mut StateFacts,
        name: &str,
        damaged: bool,
    ) -> bool {
        let mut temp = SideName::empty();
        if !self.folder_ready::<N, M>(io) {
            return false;
        }
        let mut attempt = 0;
        while attempt < ATTEMPTS && self.fd < 0 {
            let Some(candidate) = side_name(&self.file, facts.next_nonce(), "tmp") else {
                return false;
            };
            temp = candidate;
            match io.call(|n| n.open(&temp, Open::CreateExclusive)) {
                Ok(fd) => self.fd = fd,
                Err(Error::Exists) => {}
                Err(_) => return false,
            }
            attempt += 1;
        }
        let fd = self.fd;
        if fd < 0 { return false; }
        let mut ok;
        {
            let mut record = [0; RECORD_BYTES];
            ok = io.call(|n| n.truncate(fd, FILE_BYTES as u32)).is_ok()
                && matches!(io.call(|n| n.fstat(fd)), Ok(info) if info.size == FILE_BYTES as i64)
                && header(&mut record, name.as_bytes())
                && self.put(io, 0, &record);
            record.fill(0);
            for key in 0..KEYS.len() {
                ok = ok && self.put(io, copy_offset(key, 0), &record)
                    && self.put(io, copy_offset(key, 1), &record);
            }
            ok = ok && io.call(|n| n.sync(fd)).is_ok();
        }
        self.close(io);
        if ok && damaged {
            ok = self.set_aside(io, facts);
        }
        if ok {
            match io.call(|n| n.rename(&temp, &self.file)) {
                Ok(()) => return true,
                Err(Error::Exists | Error::Missing) => {}
                // A rename that failed for another reason may have written the
                // new directory entry already, so that temp is left like any stale one.
                Err(_) => return false,
            }
        }
        let _ = io.call(|n| n.unlink(&temp));
        false
    }

    /// Set the damaged file aside under a name that is not taken; FAT refuses
    /// to rename onto an existing name, so nothing is overwritten.
    fn set_aside<N: Native>(&mut self, io: &mut Io<'_, N>, facts: &mut StateFacts) -> bool {
        for _ in 0..ATTEMPTS {
            let Some(aside) = side_name(&self.file, facts.next_nonce(), "bad") else {
                return false;
            };
            match io.call(|n| n.rename(&self.file, &aside)) {
                Ok(()) | Err(Error::Missing) => return true,
                Err(Error::Exists) => {}
                Err(_) => return false,
            }
        }
        false
    }

    /// Evidence first: the file's bytes go to a fresh O_EXCL ".bad", synced.
    /// Then the file is rewritten in place. The header is invalidated and
    /// synced before any key sector changes, and rewritten last, so a cut
    /// leaves either a damaged file (repaired again) or the complete new one.
    fn repair<N: Native>(
        &mut self,
        io: &mut Io<'_, N>,
        facts: &mut StateFacts,
        name: &str,
        payload: &[u8],
    ) -> bool {
        let mut record = [0; RECORD_BYTES];
        if payload.len() > PAYLOAD_BYTES {
            return false;
        }
        let Ok(fd) = io.call(|n| n.open(&self.file, Open::SourceReadOnly)) else {
            return false;
        };
        self.fd = fd;
        let mut copy = None;
        let mut attempt = 0;
        while attempt < ATTEMPTS && copy.is_none() {
            let Some(aside) = side_name(&self.file, facts.next_nonce(), "bad") else {
                break;
            };
            match io.call(|n| n.open(&aside, Open::CreateExclusiveWriteOnly)) {
                Ok(opened) => copy = Some(opened),
                Err(Error::Exists) => {}
                Err(_) => break,
            }
            attempt += 1;
        }
        let mut ok = copy.is_some();
        if let Some(copy) = copy {
            // One retry budget for the whole copy, as in the original.
            let mut interrupted = Interrupted(0);
            while ok {
                let n = io.call(|n| n.read(fd, &mut record));
                if interrupted.retry(&n) {
                    continue;
                }
                let n = match n {
                    Ok(0) => break,
                    Ok(n) if n <= RECORD_BYTES => n,
                    _ => {
                        ok = false;
                        break;
                    }
                };
                let mut done = 0;
                while ok && done < n {
                    let w = io.call(|x| x.write(copy, &record[done..n]));
                    if interrupted.retry(&w) {
                        continue;
                    }
                    match w {
                        Ok(w) if w > 0 && w <= n - done => done += w,
                        _ => ok = false,
                    }
                }
            }
            ok = ok && io.call(|n| n.sync(copy)).is_ok();
            ok = io.call(|n| n.close(copy)).is_ok() && ok;
        }
        self.close(io);
        if !ok {
            return false;
        }
        let Ok(fd) = io.call(|n| n.open(&self.file, Open::ReadWrite)) else {
            return false;
        };
        self.fd = fd;
        record.fill(0);
        ok = io.call(|n| n.truncate(fd, FILE_BYTES as u32)).is_ok()
            && self.put(io, 0, &record)
            && io.call(|n| n.sync(fd)).is_ok();
        'records: for key in 0..3 {
            for at in 0..2 {
                if !ok {
                    break 'records;
                }
                record.fill(0);
                if key == 1 && at == 0 {
                    record[HEADER_BYTES..HEADER_BYTES + payload.len()].copy_from_slice(payload);
                    ok = seal(
                        &mut record,
                        b"NRSK",
                        SLOT_KEYS[0].as_bytes(),
                        payload.len(),
                        1,
                    );
                }
                ok = ok && self.put(io, copy_offset(key, at), &record);
            }
        }
        ok = ok
            && io.call(|n| n.sync(fd)).is_ok()
            && header(&mut record, name.as_bytes())
            && self.put(io, 0, &record)
            && io.call(|n| n.sync(fd)).is_ok();
        self.close(io);
        ok
    }

    fn close<N: Native>(&mut self, io: &mut Io<'_, N>) {
        if self.fd >= 0 {
            let _ = io.call(|n| n.close(self.fd));
        }
        self.fd = -1;
    }
}

struct SdReadingState<'s, N: Native, M: StateMedium<N>> {
    facts: &'s mut StateFacts,
    medium: &'s mut M,
    io: Io<'s, N>,
    active: Option<Fixed<Record>>,
}

impl<'s, N: Native, M: StateMedium<N>> SdReadingState<'s, N, M> {
    fn parts(&mut self) -> Option<(&mut Record, &mut Io<'s, N>, &mut StateFacts)> {
        let active = self.active.as_deref_mut()?;
        Some((active, &mut self.io, &mut *self.facts))
    }

    // Withdraw the optional Pages lease before EVERY durable read or write.
    fn mounted(&mut self) -> bool {
        self.medium.release_pages_for_state();
        self.facts.unavailable = !self.medium.mount(self.io.native.as_deref_mut());
        self.io.errno = None; // only a failing call after this may classify the medium
        !self.facts.unavailable
    }

    fn fail(&mut self) {
        self.facts.note(self.io.errno);
        self.end();
    }

    fn begin(&mut self, name: &str, readonly: bool) -> StorageOpen {
        self.begin_checked(name, readonly, None)
    }

    fn begin_checked(
        &mut self,
        name: &str,
        readonly: bool,
        expected_session: Option<u64>,
    ) -> StorageOpen {
        self.end();
        if !reading_state_namespace(name) {
            return StorageOpen::Failed;
        }
        if !self.mounted() {
            return if readonly {
                StorageOpen::Missing
            } else {
                StorageOpen::Failed
            };
        }
        #[cfg(feature = "multi-wifi")]
        let session_ok = |medium: &M| {
            expected_session.is_none_or(|expected| {
                let id = medium.card_session_id();
                id != 0 && id == expected
            })
        };
        #[cfg(not(feature = "multi-wifi"))]
        let _ = expected_session;
        #[cfg(feature = "multi-wifi")]
        if !session_ok(self.medium) {
            return StorageOpen::Failed;
        }
        // Wi-Fi restores (read-only opens) must NEVER write to SD: if a prior
        // sync failed and left buffered data, fail closed instead of opening RW
        // to run the modified-handle barrier.
        let wifi_guarded = newt_core::reading_state_namespace::MULTI_WIFI_ENABLED
            && newt_core::reading_state_namespace::wifi_reserved_namespace(name);
        if readonly && self.facts.sync_failed && wifi_guarded {
            return StorageOpen::Failed;
        }
        self.active = Record::allocate::<N, M>(name);
        let Some((active, io, facts)) = self.parts() else {
            return StorageOpen::Failed;
        };
        let mode = if readonly && !facts.sync_failed {
            Open::SourceReadOnly
        } else {
            Open::ReadWrite
        };
        let found = active.open(io, mode, name);
        if found == Found::Valid {
            if facts.sync_failed {
                #[cfg(feature = "multi-wifi")]
                if !session_ok(self.medium) {
                    self.end();
                    return StorageOpen::Failed;
                }
                let Some((active, io, _)) = self.parts() else {
                    return StorageOpen::Failed;
                };
                if !active.settle(io) {
                    self.fail();
                    return StorageOpen::Failed;
                }
                self.facts.sync_failed = false;
            }
            return StorageOpen::Opened;
        }
        if found == Found::Failed {
            self.fail();
            return StorageOpen::Failed;
        }
        let damaged = found == Found::Damaged;
        if damaged && (active.stats || restoration_ack_namespace(name) || wifi_guarded) {
            self.end();
            return StorageOpen::Damaged;
        }
        if readonly {
            self.end();
            return StorageOpen::Missing;
        }
        #[cfg(feature = "multi-wifi")]
        if !session_ok(self.medium) {
            self.end();
            return StorageOpen::Failed;
        }
        let Some((active, io, facts)) = self.parts() else {
            return StorageOpen::Failed;
        };
        if !active.create::<N, M>(io, facts, name, damaged)
            || active.open(io, Open::ReadWrite, name) != Found::Valid
        {
            self.fail();
            return StorageOpen::Failed;
        }
        StorageOpen::Opened
    }

    fn end(&mut self) {
        let Some(mut slot) = self.active.take() else {
            return;
        };
        slot.close(&mut self.io);
    }

    fn read_blob(&mut self, key: &str, output: &mut [u8], model: &mut u32) -> BlobRead {
        let Some((active, io, facts)) = self.parts() else {
            return BlobRead::Failed;
        };
        io.errno = None;
        let result = active.read(io, key, output, model);
        if result == BlobRead::Failed {
            facts.note(io.errno);
        }
        result
    }

    fn put_bytes(&mut self, key: &str, bytes: &[u8]) -> usize {
        let Some((active, io, facts)) = self.parts() else {
            return 0;
        };
        io.errno = None;
        // The write picks its target copy from what it reads: effective barrier first.
        if facts.sync_failed && !active.settle(io) {
            facts.note(io.errno);
            return 0;
        }
        facts.sync_failed = false;
        if active.write(io, key, bytes) {
            return bytes.len();
        }
        facts.note(io.errno);
        facts.sync_failed = true;
        active.buffered = true;
        0
    }

    // A stat, so any open record would stay open.
    fn state_folder(&mut self) -> StorageOpen {
        if !self.mounted() {
            return StorageOpen::Failed;
        }
        match self.io.call(|n| n.stat(M::STATE, false)) {
            Ok(_) => StorageOpen::Opened,
            Err(Error::Missing) => StorageOpen::Missing,
            Err(_) => {
                self.facts.note(self.io.errno);
                StorageOpen::Failed
            }
        }
    }

    /// True only when a mounted card answers that `name` has no file. A
    /// damaged file, which a read-only open reports as Missing, is not absent.
    fn absent(&mut self, name: &str) -> bool {
        file_name::<N, M>(name, stats_namespace(name)).is_some_and(|file| self.file_at(&file) == Some(false))
    }

    /// True only when an open SD transaction's `slot0` and `slot1` copy sectors
    /// are all literally zero (clean post-create state, zero torn NRSK copies).
    /// Leaves the active file handle open.
    #[cfg(feature = "multi-wifi")]
    fn active_copies_all_zero(&mut self) -> bool {
        let Some((active, io, _)) = self.parts() else {
            return false;
        };
        let mut record = [0; RECORD_BYTES];
        for key in 1..KEYS.len() {
            for copy in 0..2 {
                if !active.read_at(io, copy_offset(key, copy), &mut record)
                    || record.iter().any(|&b| b != 0)
                {
                    return false;
                }
            }
        }
        true
    }

    /// True only when a mounted card holds an intact NRS2 file for `name` whose
    /// `slot0` and `slot1` copy sectors are all literally zero (the exact clean
    /// post-`Record::create` state after a power cut before any first payload write).
    #[cfg(feature = "multi-wifi")]
    fn initialized_empty(&mut self, name: &str) -> bool {
        self.end();
        if !reading_state_namespace(name) || !self.mounted() {
            return false;
        }
        self.active = Record::allocate::<N, M>(name);
        let opened = self
            .parts()
            .is_some_and(|(active, io, _)| active.open(io, Open::SourceReadOnly, name) == Found::Valid);
        let all_zero = opened && self.active_copies_all_zero();
        self.end();
        all_zero
    }

    fn remove(&mut self, name: &str) -> bool {
        let Some(file) = file_name::<N, M>(name, stats_namespace(name)) else {
            return false;
        };
        if !self.mounted() {
            return false;
        }
        let removed = matches!(self.io.call(|n| n.unlink(&file)), Ok(()) | Err(Error::Missing));
        if !removed {
            self.facts.note(self.io.errno);
        }
        removed
    }

    /// A mounted card's answer whether a regular file is at `path`. No card,
    /// or a failed read, gives no answer.
    fn file_at(&mut self, path: &str) -> Option<bool> {
        if !self.mounted() {
            return None;
        }
        match self.io.call(|n| n.stat(path, false)) {
            Ok(info) => Some(info.kind == Kind::Regular),
            Err(Error::Missing) => Some(false),
            Err(_) => {
                self.facts.note(self.io.errno);
                None
            }
        }
    }

    fn readback_durable(&self) -> bool {
        self.active.as_ref().is_none_or(|slot| !slot.buffered)
    }

    /// Opens a statistics name for a repair, outside any transaction.
    fn open_stats(&mut self, name: &str) -> bool {
        self.end();
        if !stats_namespace(name) || !self.mounted() {
            return false;
        }
        self.active = Record::allocate::<N, M>(name);
        self.active.is_some()
    }

    fn finish(&mut self, ok: bool) -> bool {
        if !ok {
            self.facts.note(self.io.errno);
            self.facts.sync_failed = true;
        }
        self.end();
        ok
    }

    fn set_aside(&mut self, name: &str) -> bool {
        if !self.open_stats(name) {
            return false;
        }
        let ok = self
            .parts()
            .is_some_and(|(active, io, facts)| active.set_aside(io, facts));
        self.finish(ok)
    }

    fn repair_in_place(&mut self, name: &str, payload: &[u8]) -> bool {
        if !self.open_stats(name) {
            return false;
        }
        let ok = self
            .parts()
            .is_some_and(|(active, io, facts)| active.repair(io, facts, name, payload));
        self.finish(ok)
    }
}

impl<N: Native, M: StateMedium<N>> Drop for SdReadingState<'_, N, M> {
    // Backstop only: the router has already ended any transaction.
    fn drop(&mut self) {
        self.end();
    }
}

/// Reading state and statistics go to SD. Other namespaces use the NVS backend.
/// Beginning a transaction ends any one still open. Build it inside the UI I/O
/// scope, or with new_unmounted while Board has no card; `facts` outlives
/// every scope of the boot and passes from one router to the next.
pub struct ReadingStateRouter<'s, L: Backend, N: Native, M: StateMedium<N>> {
    nvs: L,
    state: SdReadingState<'s, N, M>,
    routed: bool,
}

impl<'s, L: Backend, N: Native, M: StateMedium<N>> ReadingStateRouter<'s, L, N, M> {
    /// Exact physical transaction allocation, for host/target layout witnesses.
    pub const ACTIVE_BYTES: usize = core::mem::size_of::<Record>();
    pub const ACTIVE_ALIGN: usize = core::mem::align_of::<Record>();

    pub fn new(nvs: L, facts: &'s mut StateFacts, medium: &'s mut M, native: &'s mut N) -> Self {
        Self::with(nvs, facts, medium, Some(native))
    }

    /// No card, so no native I/O: `medium` must answer every mount false.
    /// Reading state and statistics then fail as the original's unmounted
    /// store does; other namespaces stay plain NVS. Nothing reads or writes
    /// on construction.
    pub fn new_unmounted(nvs: L, facts: &'s mut StateFacts, medium: &'s mut M) -> Self {
        Self::with(nvs, facts, medium, None)
    }

    fn with(
        nvs: L,
        facts: &'s mut StateFacts,
        medium: &'s mut M,
        native: Option<&'s mut N>,
    ) -> Self {
        Self {
            nvs,
            state: SdReadingState {
                facts,
                medium,
                io: Io {
                    native,
                    errno: None,
                },
                active: None,
            },
            routed: false,
        }
    }

    /// Whether the card holds Newt's State folder: Missing only when a
    /// mounted card answers that it does not.
    pub fn state_folder(&mut self) -> StorageOpen {
        self.end();
        self.state.state_folder()
    }

    /// Whether a mounted card answers that reading-state `namespace` has no
    /// file. Load reports a damaged file as Empty too; this tells them apart.
    pub fn absent(&mut self, namespace: &str) -> bool {
        self.end();
        reading_state_namespace(namespace) && self.state.absent(namespace)
    }

    /// Remove reading-state `namespace`'s file. True once a mounted card
    /// answers that it holds none.
    pub fn remove(&mut self, namespace: &str) -> bool {
        self.end();
        reading_state_namespace(namespace) && self.state.remove(namespace)
    }

    /// A mounted card's answer whether a regular file, such as a book, is at
    /// card `path`. No card, or a failed read, gives no answer.
    pub fn file_at(&mut self, path: &str) -> Option<bool> {
        self.end();
        self.state.file_at(path)
    }
}

impl<L: Backend, N: Native, M: StateMedium<N>> Backend for ReadingStateRouter<'_, L, N, M> {
    fn begin(&mut self, namespace: &str, readonly: bool) -> StorageOpen {
        self.end();
        self.routed = reading_state_namespace(namespace);
        if !self.routed {
            if newt_core::reading_state_namespace::MULTI_WIFI_ENABLED
                && newt_core::reading_state_namespace::wifi_reserved_namespace(namespace)
            {
                return StorageOpen::Failed;
            }
            return self.nvs.begin(namespace, readonly);
        }
        self.state.begin(namespace, readonly)
    }

    fn end(&mut self) {
        if !self.routed {
            self.nvs.end();
            return;
        }
        self.state.end();
        self.routed = false;
    }

    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead {
        if !self.routed {
            return self.nvs.read_blob(key, output);
        }
        self.state.read_blob(key, output, &mut 0)
    }

    fn read_progress(&mut self, key: &str, output: &mut [u8], model: &mut u32) -> BlobRead {
        *model = 0;
        if !self.routed {
            return self.nvs.read_blob(key, output);
        }
        self.state.read_blob(key, output, model)
    }

    fn progress_write_model(&self) -> u32 {
        if self.routed { newt_core::progress::COUNTING_MODEL } else { 0 }
    }

    fn put_bytes(&mut self, permit: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        if !self.routed {
            return self.nvs.put_bytes(permit, key, bytes);
        }
        self.state.put_bytes(key, bytes)
    }

    // Only the active SD transaction's buffered bytes are unconfirmed; opening
    // another SD transaction first settles them.
    fn readback_durable(&self) -> bool {
        self.state.readback_durable()
    }
}

impl<L: Backend, N: Native, M: StateMedium<N>> StatsBackend for ReadingStateRouter<'_, L, N, M> {
    fn reading_state_unavailable(&self) -> bool {
        self.state.facts.unavailable
    }

    fn set_aside(&mut self, name: &str) -> bool {
        self.end();
        self.state.set_aside(name)
    }

    fn repair_in_place(&mut self, name: &str, payload: &[u8]) -> bool {
        self.end();
        self.state.repair_in_place(name, payload)
    }
}

impl<L: Backend, N: Native, M: StateMedium<N>> Drop for ReadingStateRouter<'_, L, N, M> {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(feature = "multi-wifi")]
impl<L: Backend, N: Native, M: StateMedium<N>>
    newt_core::wifi_network_store::multi::WifiCardBackend for ReadingStateRouter<'_, L, N, M>
{
    fn card_session(&mut self) -> Option<u64> {
        // Probe SD state folder via `state.state_folder()` without closing any
        // open SD record transaction, so continuity can be verified inside active writes.
        if matches!(self.state.state_folder(), StorageOpen::Opened | StorageOpen::Missing) {
            let id = self.state.medium.card_session_id();
            (id != 0).then_some(id)
        } else {
            None
        }
    }

    fn namespace_absent(&mut self, namespace: &str) -> bool {
        self.absent(namespace)
    }

    fn namespace_initialized_empty(&mut self, namespace: &str) -> bool {
        self.end();
        reading_state_namespace(namespace) && self.state.initialized_empty(namespace)
    }

    fn active_copies_all_zero(&mut self) -> bool {
        self.routed && self.state.active_copies_all_zero()
    }

    fn begin_in_session(
        &mut self,
        namespace: &str,
        readonly: bool,
        expected_session: u64,
    ) -> StorageOpen {
        self.end();
        self.routed = reading_state_namespace(namespace);
        if !self.routed {
            return StorageOpen::Failed;
        }
        self.state.begin_checked(namespace, readonly, Some(expected_session))
    }
}

// The fixtures use part of the model the protocol driver shares.
#[cfg(test)]
#[path = "../../tests/sd_reading_state/fixtures.rs"]
mod fixtures;
#[cfg(test)]
#[allow(dead_code)]
#[path = "../../tests/sd_reading_state/model.rs"]
mod model;
