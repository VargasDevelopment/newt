// SPDX-License-Identifier: MIT

//! The file technique every Hub record file uses: a frozen size whose last
//! sector is a barrier, writes that count only after fsync, and reads that
//! never trust bytes a failed sync may have left in FAT's buffers.
//!
//! A failed sync may leave bytes in FAT's buffers that read back like synced
//! ones, in this file or another: the buffers are the volume's. So the fact
//! that unsynced bytes may exist is the boot's, shared with the reading-state
//! store (`StateFacts`). It is set before anything is written, and only a
//! successful sync clears it. While it is set no file opens to be read, and a
//! write first settles it: a one-byte barrier write in the last sector and a
//! sync. Read-back first reads the barrier sector, so the record comes from
//! the card rather than FAT's buffer.
//!
//! Opening changes nothing, for a write too. A missing file is made, a smaller
//! one replaced and an earlier failure settled only to write, once
//! the caller has judged what was there.
//!
//! Creation writes zeros from offset 0 and never extends with truncate, so no
//! reused cluster can show an old record.
use crate::reading_state::StateFacts;
use crate::text::Text;
use crate::{Error, Kind, Native, Open, Result};

pub(crate) const SECTOR: usize = 512;

pub(crate) type FileName = Text<80>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FileOpen {
    Ready,
    Missing,
    /// A read-only open of a smaller file, which a writable one starts again.
    WrongSize,
    /// Larger, or not a file: its owner may be a newer firmware.
    Kept,
    Failed,
}

/// The open file, if any.
#[derive(Clone, Copy)]
enum Session {
    Closed,
    Reading(i32),
    /// Writable and unchanged. What it reads may be unsynced, so it is only
    /// to compare: the first write settles it.
    Judging(i32),
    /// Writable legacy-sized file awaiting in-place extension (`make`) before
    /// any v2 write. Existing bytes `[0..legacy)` stay untouched.
    Legacy(i32),
    /// Writable, and reads as zeros until the first write makes it so: not
    /// there, or (open) smaller.
    Absent(Option<i32>),
    /// Unsynced writes are under way.
    Writing(i32),
    /// Changed. Anything unsynced is settled before a read or a write.
    Changed(i32),
}

pub(crate) struct CardFile<'n, N: Native> {
    native: &'n mut N,
    facts: &'n mut StateFacts,
    state: &'static str,
    file: FileName,
    total_sectors: u16,
    legacy_sectors: u16,
    current_sectors: u16,
    session: Session,
}

impl<'n, N: Native> CardFile<'n, N> {
    fn build(
        native: &'n mut N,
        facts: &'n mut StateFacts,
        state: &'static str,
        name: core::fmt::Arguments<'_>,
        total_sectors: u16,
        legacy_sectors: u16,
    ) -> Option<Self> {
        let mut file = FileName::empty();
        core::fmt::Write::write_fmt(&mut file, format_args!("{state}/{name}")).ok()?;
        Some(Self {
            native,
            facts,
            state,
            file,
            total_sectors,
            legacy_sectors,
            current_sectors: total_sectors,
            session: Session::Closed,
        })
    }

    /// `<state>/<name>` of exactly `bytes` on a mounted card. Nothing touches
    /// the card until `begin`.
    #[inline(always)]
    pub(crate) fn new(
        native: &'n mut N,
        facts: &'n mut StateFacts,
        state: &'static str,
        name: core::fmt::Arguments<'_>,
        bytes: usize,
    ) -> Option<Self> {
        if bytes == 0 || bytes % SECTOR != 0 {
            return None;
        }
        let total = u16::try_from(bytes / SECTOR).ok()?;
        Self::build(native, facts, state, name, total, 0)
    }

    /// `<state>/<name>` of `bytes`, transparently opening an existing legacy
    /// file in `[legacy_bytes..bytes)` and extending it in place without
    /// touching `[0..legacy_bytes)`. `legacy_bytes` must include a trailing
    /// barrier sector (`>= 2 * SECTOR`) so `make()` can settle without touching
    /// legacy slot bytes.
    #[inline(always)]
    pub(crate) fn with_legacy(
        native: &'n mut N,
        facts: &'n mut StateFacts,
        state: &'static str,
        name: core::fmt::Arguments<'_>,
        bytes: usize,
        legacy_bytes: usize,
    ) -> Option<Self> {
        if legacy_bytes < 2 * SECTOR || legacy_bytes >= bytes || legacy_bytes % SECTOR != 0 || bytes % SECTOR != 0 {
            return None;
        }
        let total = u16::try_from(bytes / SECTOR).ok()?;
        let legacy = u16::try_from(legacy_bytes / SECTOR).ok()?;
        Self::build(native, facts, state, name, total, legacy)
    }

    fn bytes(&self) -> usize {
        usize::from(self.total_sectors) * SECTOR
    }

    fn legacy_bytes(&self) -> Option<usize> {
        (self.legacy_sectors != 0).then(|| usize::from(self.legacy_sectors) * SECTOR)
    }

    /// Whole sectors currently present in the open file.
    pub(crate) fn sectors(&self) -> usize {
        usize::from(self.current_sectors)
    }

    /// Whether the card holds every byte written to it.
    pub(crate) fn durable(&self) -> bool {
        !self.facts.sync_failed
    }

    /// Open, changing nothing. Fails to read while bytes may be unsynced.
    pub(crate) fn begin(&mut self, readonly: bool) -> FileOpen {
        self.end();
        if readonly && !self.durable() {
            return FileOpen::Failed;
        }
        let opened = self.open(readonly);
        if opened != FileOpen::Ready {
            self.end();
        }
        opened
    }

    pub(crate) fn end(&mut self) {
        let session = core::mem::replace(&mut self.session, Session::Closed);
        self.current_sectors = self.total_sectors;
        let fd = match session {
            Session::Closed => None,
            Session::Absent(fd) => fd,
            Session::Reading(fd)
            | Session::Judging(fd)
            | Session::Legacy(fd)
            | Session::Writing(fd)
            | Session::Changed(fd) => Some(fd),
        };
        if let Some(fd) = fd {
            // A failed close loses no write that counted: one counts only once
            // it is synced and read back, and FatFs has nothing left to sync
            // then; one not yet synced has already marked the boot
            // (`sync_failed`). The card's own latch (newt_native_io::close_lost)
            // keeps it: the reading room drops what the sit did as not
            // confirmed, and lends nothing more in this boot.
            let _ = self.native.close(fd);
        }
    }

    #[inline(always)]
    pub(crate) fn read(&mut self, offset: u32, output: &mut [u8]) -> bool {
        match self.session {
            Session::Closed => false,
            Session::Absent(_) => {
                output.fill(0);
                true
            }
            Session::Reading(fd) | Session::Judging(fd) | Session::Legacy(fd) | Session::Writing(fd) => {
                self.read_exact(fd, offset, output)
            }
            Session::Changed(fd) => self.settled(fd) && self.read_exact(fd, offset, output),
        }
    }

    /// Write without syncing, a file that is there. Settles an earlier failed
    /// sync first, so a retry never overwrites the only synced copy while newer
    /// bytes are unsynced.
    pub(crate) fn write(&mut self, offset: u32, input: &[u8]) -> bool {
        let fd = match self.session {
            Session::Closed | Session::Reading(_) | Session::Absent(_) | Session::Legacy(_) => return false,
            Session::Writing(fd) => fd,
            Session::Judging(fd) | Session::Changed(fd) => {
                if !self.settled(fd) {
                    return false;
                }
                fd
            }
        };
        self.facts.sync_failed = true;
        let written = self.write_exact(fd, offset, input);
        self.session = if written { Session::Writing(fd) } else { Session::Changed(fd) };
        written
    }

    /// Sync, then evict the written sectors from FAT's buffer before read-back.
    pub(crate) fn commit(&mut self) -> bool {
        let Session::Writing(fd) = self.session else {
            return false;
        };
        self.session = Session::Changed(fd);
        self.sync(fd) && self.read_exact(fd, self.barrier(), &mut [0])
    }

    /// The only way to clear the fact.
    fn sync(&mut self, fd: i32) -> bool {
        let synced = self.native.sync(fd).is_ok();
        if synced {
            self.facts.sync_failed = false;
        }
        synced
    }

    fn barrier(&self) -> u32 {
        (self.bytes() - SECTOR) as u32
    }

    fn at(&mut self, fd: i32, offset: u32) -> bool {
        self.native.seek(fd, offset) == Ok(u64::from(offset))
    }

    fn read_exact(&mut self, fd: i32, offset: u32, output: &mut [u8]) -> bool {
        if !self.at(fd, offset) {
            return false;
        }
        let mut got = 0;
        while got < output.len() {
            match retry(|| self.native.read(fd, &mut output[got..])) {
                Ok(n) if n > 0 && n <= output.len() - got => got += n,
                _ => return false,
            }
        }
        true
    }

    fn write_exact(&mut self, fd: i32, offset: u32, input: &[u8]) -> bool {
        if !self.at(fd, offset) {
            return false;
        }
        let mut done = 0;
        while done < input.len() {
            match retry(|| self.native.write(fd, &input[done..])) {
                Ok(n) if n > 0 && n <= input.len() - done => done += n,
                _ => return false,
            }
        }
        true
    }

    /// Nothing is unsynced, by FatFs's modified-handle volume barrier if need
    /// be: dirty the last sector, sync.
    fn settled(&mut self, fd: i32) -> bool {
        if self.durable() {
            return true;
        }
        self.session = Session::Changed(fd);
        self.write_exact(fd, self.barrier(), &[0]) && self.sync(fd)
    }

    fn folder(&mut self) -> bool {
        let state = self.state;
        let bytes = state.as_bytes();
        (1..=bytes.len())
            .filter(|&at| at == bytes.len() || bytes[at] == b'/')
            .all(|end| {
                // Every prefix fits because the full record path fit at construction.
                let Some(prefix) = FileName::from_str(&state[..end]) else { return false; };
                let Some(path) = prefix.as_c_str() else { return false; };
                matches!(self.native.mkdir_cstr(path), Ok(()) | Err(Error::Exists))
                    && matches!(self.native.stat_cstr(path, false), Ok(info) if info.kind == Kind::Directory)
            })
    }

    /// Whether a write would make the file first.
    pub(crate) fn absent(&self) -> bool {
        matches!(self.session, Session::Absent(_))
    }

    /// Make an absent file, whole and zero from offset 0, and sync, or extend a
    /// legacy-sized file from `legacy` to `bytes` without touching `[0..legacy)`.
    /// The zeros are the caller's: a sector of them is a lot of stack this deep.
    pub(crate) fn make(&mut self, zeros: &[u8; SECTOR]) -> bool {
        if let Session::Legacy(fd) = self.session {
            let Some(legacy) = self.legacy_bytes() else {
                self.end();
                return false;
            };
            if !self.durable()
                && (!self.write_exact(fd, (legacy - SECTOR) as u32, &[0]) || !self.sync(fd))
            {
                self.end();
                return false;
            }
            self.facts.sync_failed = true;
            if !self.extend(fd, legacy, zeros) {
                self.end();
                return false;
            }
            self.current_sectors = self.total_sectors;
            self.session = Session::Changed(fd);
            return true;
        }
        let Session::Absent(wrong) = self.session else {
            return true;
        };
        self.facts.sync_failed = true;
        let made = match wrong {
            Some(fd) => Some(fd),
            None if self.folder() => self.open_file(Open::CreateExclusive).ok(),
            None => None,
        };
        // The session owns it from here, so a failure closes it.
        self.session = Session::Absent(made);
        let Some(fd) = made.filter(|&fd| self.zero(fd, zeros)) else {
            self.end();
            return false;
        };
        self.current_sectors = self.total_sectors;
        self.session = Session::Changed(fd);
        true
    }

    fn extend(&mut self, fd: i32, legacy: usize, zeros: &[u8; SECTOR]) -> bool {
        (legacy / SECTOR..usize::from(self.total_sectors))
            .all(|i| self.write_exact(fd, (i * SECTOR) as u32, zeros))
            && matches!(self.native.fstat(fd), Ok(info) if info.size == self.bytes() as i64)
            && self.sync(fd)
    }

    fn zero(&mut self, fd: i32, zeros: &[u8; SECTOR]) -> bool {
        self.native.truncate(fd, 0).is_ok()
            && (0..usize::from(self.total_sectors)).all(|i| self.write_exact(fd, (i * SECTOR) as u32, zeros))
            && matches!(self.native.fstat(fd), Ok(info) if info.size == self.bytes() as i64)
            && self.sync(fd)
    }

    /// Borrow the stored terminated path without a native path scratch copy.
    fn open_file(&mut self, mode: Open) -> Result<i32> {
        let path = self.file.as_c_str().ok_or(Error::Other)?;
        self.native.open_cstr(path, mode)
    }

    fn open(&mut self, readonly: bool) -> FileOpen {
        let mode = if readonly { Open::ReadNonblock } else { Open::ReadWrite };
        let fd = match self.open_file(mode) {
            Ok(fd) => fd,
            Err(Error::Missing) if readonly => return FileOpen::Missing,
            Err(Error::Missing) => {
                self.current_sectors = self.total_sectors;
                self.session = Session::Absent(None);
                return FileOpen::Ready;
            }
            Err(_) => return FileOpen::Failed,
        };
        self.session = if readonly { Session::Reading(fd) } else { Session::Judging(fd) };
        let Ok(info) = self.native.fstat(fd) else {
            return FileOpen::Failed;
        };
        let wanted = self.bytes() as i64;
        if info.kind != Kind::Regular || info.size > wanted {
            return FileOpen::Kept;
        }
        if info.size != wanted {
            if let Some(legacy) = self.legacy_bytes() && info.size >= legacy as i64 && info.size < wanted {
                self.current_sectors = (info.size as usize / SECTOR) as u16;
                if !readonly {
                    self.session = Session::Legacy(fd);
                }
                return FileOpen::Ready;
            }
            if readonly {
                return FileOpen::WrongSize;
            }
            self.current_sectors = self.total_sectors;
            self.session = Session::Absent(Some(fd));
            return FileOpen::Ready;
        }
        self.current_sectors = self.total_sectors;
        FileOpen::Ready
    }
}

impl<N: Native> Drop for CardFile<'_, N> {
    fn drop(&mut self) {
        self.end();
    }
}

pub(crate) fn retry<T>(mut call: impl FnMut() -> Result<T>) -> Result<T> {
    // native_io's InterruptedSyscall rule: at most four calls per run.
    let mut result = call();
    for _ in 1..4 {
        if !matches!(result, Err(Error::Interrupted)) {
            break;
        }
        result = call();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub_enrollment::{FILE_BYTES as NHE2_BYTES, V1_FILE_BYTES as NHE1_BYTES};
    use crate::{Error, Kind, Native, Open, Result, Stat};
    use newt_core::hub_cutover::{FILE_BYTES as NHC2_BYTES, V1_FILE_BYTES as NHC1_BYTES};
    use newt_core::hub_roster_state::{FILE_BYTES as NHR2_BYTES, V1_FILE_BYTES as NHR1_BYTES};

    struct FixedSizeFile {
        size: i64,
        writes: usize,
        truncates: usize,
        unlinks: usize,
    }

    impl Native for FixedSizeFile {
        fn open(&mut self, _: &str, _: Open) -> Result<i32> { Ok(7) }
        fn close(&mut self, _: i32) -> Result<()> { Ok(()) }
        fn read(&mut self, _: i32, _: &mut [u8]) -> Result<usize> { Err(Error::Other) }
        fn write(&mut self, _: i32, _: &[u8]) -> Result<usize> { self.writes += 1; Err(Error::Other) }
        fn seek(&mut self, _: i32, _: u32) -> Result<u64> { Ok(0) }
        fn truncate(&mut self, _: i32, _: u32) -> Result<()> { self.truncates += 1; Err(Error::Other) }
        fn sync(&mut self, _: i32) -> Result<()> { Ok(()) }
        fn fstat(&mut self, _: i32) -> Result<Stat> {
            Ok(Stat { kind: Kind::Regular, size: self.size, inode: 0, device: 0, seconds: 0, nanos: 0 })
        }
        fn stat(&mut self, _: &str, _: bool) -> Result<Stat> {
            Ok(Stat { kind: Kind::Regular, size: self.size, inode: 0, device: 0, seconds: 0, nanos: 0 })
        }
        fn mkdir(&mut self, _: &str) -> Result<()> { Ok(()) }
        fn unlink(&mut self, _: &str) -> Result<()> { self.unlinks += 1; Err(Error::Other) }
        fn rename(&mut self, _: &str, _: &str) -> Result<()> { Err(Error::Other) }
        fn next_nonce(&mut self) -> u32 { 1 }
    }

    /// Explicit v1 downgrade negative control: prove old v1 `CardFile::new`
    /// (with fixed v1 file size and no legacy allowance) returns `FileOpen::Kept`
    /// non-destructively (zero writes, zero truncates, zero unlinks) when
    /// opening `NHR2` (68,096 B), `NHC2` (57,856 B), or `NHE2` (4,608 B) files!
    #[test]
    fn old_v1_card_file_refuses_nhr2_nhc2_and_nhe2_with_file_open_kept() {
        let cases = [
            ("newt-hub.nhr", NHR1_BYTES, NHR2_BYTES),
            ("newt-hub.nhc", NHC1_BYTES, NHC2_BYTES),
            ("newt-hub.nhe", NHE1_BYTES, NHE2_BYTES),
        ];
        for (name, v1_bytes, v2_bytes) in cases {
            assert!(v2_bytes > v1_bytes, "{name}: v2 must exceed v1 for FileOpen::Kept");
            for readonly in [true, false] {
                let mut native = FixedSizeFile {
                    size: v2_bytes as i64,
                    writes: 0,
                    truncates: 0,
                    unlinks: 0,
                };
                let mut facts = StateFacts::new();
                {
                    let v1 = CardFile::new(&mut native, &mut facts, "/sd/Newt/State", format_args!("{name}"), v1_bytes);
                    assert!(v1.is_some());
                    if let Some(mut v1) = v1 {
                        assert_eq!(v1.begin(readonly), FileOpen::Kept, "{name} readonly={readonly} must return Kept");
                    }
                }
                assert_eq!(native.writes, 0, "{name}: v1 must never write");
                assert_eq!(native.truncates, 0, "{name}: v1 must never truncate");
                assert_eq!(native.unlinks, 0, "{name}: v1 must never unlink");
            }
        }
    }
}
