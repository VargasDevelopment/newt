// SPDX-License-Identifier: MIT
//! Opt-in bench-only USB SD maintenance (`SDLS`, `SDGET`, `SDRM`) over the
//! `dev-usb` bridge's cancellable lease, sharing `dev_put`'s wire, session,
//! syntax, admission, and temporary heap-loan boundaries.
use core::ffi::CStr;
use core::fmt::{self, Write as _};

use crate::dev_put::syntax::{digest_hex, number, Cursor, HEX};
use crate::dev_put::{
    Busy, End, ExitReason, Facts, Observation, Session, Wire, IDLE_MS, MEMORY_BYTES, PATH_BYTES,
};
use crate::update_online::Hash;
use crate::wire::crc32;

const OLD_BACKUP: &CStr = c"/newt-sd/NEWT.OLD";
const COMMIT_MARKER: &CStr = c"/newt-sd/NEWT.MRK";

/// Complete admission facts for `SDMAINT` (Home, ready display, writes allowed,
/// no active book/open, and no physical button or held-touch takeover).
#[derive(Clone, Copy, Debug)]
pub struct AdmitFacts {
    pub writes_allowed: bool,
    pub display_ready: bool,
    pub physical_takeover: bool,
    pub put: Facts,
}

/// Admits `SDMAINT` only on a settled Home screen with no physical takeover
/// and all `dev_put` admission preconditions met.
pub fn admit(facts: AdmitFacts) -> Result<(), Busy> {
    if !facts.writes_allowed || !facts.display_ready || facts.physical_takeover {
        return Err(Busy::NotHome);
    }
    crate::dev_put::admit(facts.put)
}

#[path = "dev_sd_maint/policy.rs"]
pub mod policy;
pub use policy::{
    LsDir, PathError, GET_CHUNK_BYTES, MAX_GET_BYTES, MAX_LS_ENTRIES, MAX_LS_NAME_BYTES,
    MAX_LS_SCAN, MAX_REL_PATH_BYTES,
};

pub const LINE_BYTES: usize = 2048;
pub const REPLY_BYTES: usize = 512;
/// Per-operation device deadlines, strictly below the host CLI timeouts (15/20/30 s)
/// so slow-card operations abort cleanly before the host gives up.
pub const LS_DEADLINE_MS: u32 = 12_000;
pub const GET_DEADLINE_MS: u32 = 16_000;
pub const RM_DEADLINE_MS: u32 = 25_000;
const SCRATCH_BYTES: usize = MEMORY_BYTES - LINE_BYTES - REPLY_BYTES;
const DIR_NAME_BYTES: usize = 256;
const RM_HASH_CHUNK_BYTES: usize = 512;
const STALL_MS: u32 = 1_000;

pub const BANNER: &str = "SDMAINT line=2048 chunk=200 max_get=65536 max_ls=512 path=hex";

// Compile-time framing and scratch-carving proofs (zero large stack buffers).
const _: () = assert!(SCRATCH_BYTES >= MAX_REL_PATH_BYTES + PATH_BYTES + RM_HASH_CHUNK_BYTES);
const _: () = assert!(SCRATCH_BYTES >= DIR_NAME_BYTES + PATH_BYTES + MAX_LS_NAME_BYTES * 2);
const _: () = assert!(SCRATCH_BYTES >= GET_CHUNK_BYTES + GET_CHUNK_BYTES * 2);
// Longest SDLS_ITEM line: "!N1 <10> <10> <10> SDLS_ITEM size=<20> name=<400> *<8>\n" = 489 <= 512.
const _: () = assert!(4 + 32 + 16 + 20 + 6 + MAX_LS_NAME_BYTES * 2 + 11 <= REPLY_BYTES);
// Longest SDGET_DATA line: "!N1 <10> <10> <10> SDGET_DATA 65536 <400> *<8>\n" = 464 <= 512.
const _: () = assert!(4 + 32 + 17 + GET_CHUNK_BYTES * 2 + 11 <= REPLY_BYTES);
// Longest SDRM command: "N1 <10> <10> <10> SDRM <1004> <64>" = 1110 <= 2048.
const _: () = assert!(3 + 33 + 5 + MAX_REL_PATH_BYTES * 2 + 1 + 64 <= LINE_BYTES);

/// Synchronous stat result on the mounted card (without following links).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stat {
    Missing,
    File(u64),
    Folder,
    Other,
}

/// Synchronous card operations for SD maintenance. Only one directory is ever
/// open at a time, and every exit closes any open file or directory.
pub trait MaintCard {
    fn stat(&mut self, path: &CStr) -> Result<Stat, i32>;
    fn open_read(&mut self, path: &CStr) -> Result<i32, i32>;
    fn read(&mut self, fd: i32, out: &mut [u8]) -> Result<usize, i32>;
    fn close(&mut self, fd: i32) -> Result<(), i32>;
    fn remove(&mut self, path: &CStr) -> Result<(), i32>;
    fn open_dir(&mut self, path: &CStr) -> Result<(), i32>;
    /// Reads the next entry name into `out`, returning `Ok(Some(full_len))`
    /// (which may exceed `out.len()` if truncated) or `Ok(None)` at end.
    fn read_dir(&mut self, out: &mut [u8]) -> Result<Option<usize>, i32>;
    fn close_dir(&mut self) -> Result<(), i32>;
}

/// Runs one `SDMAINT` lease using the caller's temporary `MEMORY_BYTES` block.
/// Every exit closes any open file or directory before returning.
pub fn run(
    session: Session,
    memory: &mut [u8; MEMORY_BYTES],
    wire: &mut dyn Wire,
    card: &mut dyn MaintCard,
    hash: &mut dyn Hash,
) -> End {
    let (line, rest) = memory.split_at_mut(LINE_BYTES);
    let (reply, scratch) = rest.split_at_mut(REPLY_BYTES);
    let mut lease = Lease {
        session,
        line,
        reply,
        scratch,
        wire,
        card,
        hash,
        open_fd: None,
        dir_open: false,
    };
    let end = lease.serve();
    lease.discard();
    end
}

struct Lease<'a> {
    session: Session,
    line: &'a mut [u8],
    reply: &'a mut [u8],
    scratch: &'a mut [u8],
    wire: &'a mut dyn Wire,
    card: &'a mut dyn MaintCard,
    hash: &'a mut dyn Hash,
    open_fd: Option<i32>,
    dir_open: bool,
}

#[derive(Clone, Copy)]
enum Verb {
    SdLs,
    SdGet,
    SdRm,
}

struct Request {
    boot: u32,
    session: u32,
    id: u32,
    verb: Verb,
    arguments: (usize, usize),
}

enum Refused {
    Arguments,
    Name,
    Forbidden,
    Digest,
    Missing,
    Target,
    TooLarge,
    SizeMismatch,
    Hash,
    HashMismatch,
    Card(&'static str, i32),
    Recovery(&'static str, i32),
    RemoveUncertain(&'static str, i32),
    Abandoned(&'static str),
    Reply,
}

impl From<PathError> for Refused {
    fn from(error: PathError) -> Self {
        match error {
            PathError::Invalid => Self::Name,
            PathError::Forbidden => Self::Forbidden,
        }
    }
}

impl Lease<'_> {
    fn serve(&mut self) -> End {
        let id = self.session.request;
        if !self.send(id, format_args!("{BANNER}")) {
            return End::Cancelled;
        }
        let length = match self.read_line() {
            Ok(length) => length,
            Err(end) => return end,
        };
        let request = match self.parse(length) {
            Ok(request) => request,
            Err(end) => return end,
        };
        let id = request.id;
        self.session.request = id;
        self.wire.observe(Observation::Request(id));
        let result = match request.verb {
            Verb::SdLs => self.sd_ls(request.arguments),
            Verb::SdGet => self.sd_get(request.arguments),
            Verb::SdRm => self.sd_rm(request.arguments),
        };
        match result {
            Ok(()) => {
                self.wire.observe(Observation::Exit(ExitReason::Done));
                End::Kept { last_id: id }
            }
            Err(Refused::Reply) => End::Cancelled,
            Err(Refused::Abandoned(reason)) => {
                self.best_effort(reason);
                End::Cancelled
            }
            Err(refused) => {
                self.wire.observe(Observation::Exit(ExitReason::Refused));
                self.refuse(id, &refused);
                End::Kept { last_id: id }
            }
        }
    }

    fn read_line(&mut self) -> Result<usize, End> {
        let mut length = 0;
        let mut activity = self.wire.now();
        loop {
            let byte = self.wire.read_byte();
            if byte < 0 || byte == i32::from(b'\n') {
                if let Some(reason) = self.abandoned(activity) {
                    self.best_effort(reason);
                    return Err(End::Cancelled);
                }
            }
            if byte < 0 {
                self.wire.pause();
                continue;
            }
            if byte == i32::from(b'\n') {
                return Ok(length);
            }
            if !(32..=126).contains(&byte) || length == self.line.len() {
                self.best_effort("line");
                return Err(End::Cancelled);
            }
            if length == 0 {
                activity = self.wire.now();
            }
            self.line[length] = byte as u8;
            length += 1;
        }
    }

    fn abandoned(&mut self, activity: u32) -> Option<&'static str> {
        let idle = self.wire.now().wrapping_sub(activity) >= IDLE_MS;
        self.interruption().or(idle.then_some("timeout"))
    }

    fn op_interruption(&mut self, started: u32, deadline_ms: u32) -> Option<&'static str> {
        let elapsed = self.wire.now().wrapping_sub(started) >= deadline_ms;
        self.interruption().or(elapsed.then_some("timeout"))
    }

    fn parse(&mut self, length: usize) -> Result<Request, End> {
        let line = &self.line[..length];
        if line == b"N1 HELLO" {
            self.wire.observe(Observation::Exit(ExitReason::Hello));
            return Err(End::Hello);
        }
        let Some(request) = parse_request(line) else {
            self.best_effort("syntax");
            return Err(End::Cancelled);
        };
        if request.boot != self.session.boot || request.session != self.session.session {
            self.best_effort("session");
            return Err(End::Cancelled);
        }
        if request.id <= self.session.request {
            self.best_effort("stale-id");
            return Err(End::Cancelled);
        }
        Ok(request)
    }

    fn interruption(&mut self) -> Option<&'static str> {
        if self.wire.physical_input() {
            return Some("physical-input");
        }
        if !self.wire.connected() {
            return Some("disconnected");
        }
        None
    }

    fn sd_ls(&mut self, arguments: (usize, usize)) -> Result<(), Refused> {
        let started = self.wire.now();
        let dir = {
            let text = core::str::from_utf8(&self.line[arguments.0..arguments.1])
                .map_err(|_| Refused::Name)?;
            let mut tokens = text.split(' ');
            let (Some(encoded), None) = (tokens.next(), tokens.next()) else {
                return Err(Refused::Arguments);
            };
            let rel = policy::decode_rel_hex(encoded, &mut self.scratch[..MAX_REL_PATH_BYTES])
                .ok_or(Refused::Name)?;
            policy::validate_ls_dir(rel)?
        };
        let dir_path = dir.card_path();
        match self.card.stat(dir_path).map_err(|code| Refused::Card("stat", code))? {
            Stat::Missing => {
                if let Some(reason) = self.op_interruption(started, LS_DEADLINE_MS) {
                    return Err(Refused::Abandoned(reason));
                }
                return self.answer_bounded(
                    started,
                    LS_DEADLINE_MS,
                    format_args!("SDLS count=0 truncated=0"),
                );
            }
            Stat::Folder => {}
            Stat::File(_) | Stat::Other => return Err(Refused::Target),
        }
        self.card
            .open_dir(dir_path)
            .map_err(|code| Refused::Card("opendir", code))?;
        self.dir_open = true;

        let mut count: usize = 0;
        let mut scanned: usize = 0;
        let mut truncated = false;
        let dir_bytes = dir_path.to_bytes();

        loop {
            if let Some(reason) = self.op_interruption(started, LS_DEADLINE_MS) {
                return Err(Refused::Abandoned(reason));
            }
            let next = self
                .card
                .read_dir(&mut self.scratch[..DIR_NAME_BYTES])
                .map_err(|code| Refused::Card("readdir", code))?;
            let Some(full_len) = next else { break };
            scanned += 1;
            if scanned > MAX_LS_SCAN {
                truncated = true;
                break;
            }
            if full_len == 0 {
                continue;
            }
            if full_len > MAX_LS_NAME_BYTES {
                truncated = true;
                continue;
            }
            let (name_slot, rest) = self.scratch.split_at_mut(DIR_NAME_BYTES);
            let name = &name_slot[..full_len];
            if !dir.entry_included(name) {
                continue;
            }
            if name.contains(&0) || name.contains(&b'/') {
                truncated = true;
                continue;
            }
            let total_len = dir_bytes.len() + 1 + full_len;
            if total_len >= PATH_BYTES {
                truncated = true;
                continue;
            }
            let (child_slot, hex_slot) = rest.split_at_mut(PATH_BYTES);
            child_slot[..dir_bytes.len()].copy_from_slice(dir_bytes);
            child_slot[dir_bytes.len()] = b'/';
            child_slot[dir_bytes.len() + 1..total_len].copy_from_slice(name);
            child_slot[total_len] = 0;
            let stat = self
                .card
                .stat(cstr(child_slot))
                .map_err(|code| Refused::Card("stat", code))?;
            match stat {
                Stat::File(size) => {
                    if count >= MAX_LS_ENTRIES {
                        truncated = true;
                        break;
                    }
                    let hex_len = encode_hex(name, &mut hex_slot[..MAX_LS_NAME_BYTES * 2]);
                    let hex_start = DIR_NAME_BYTES + PATH_BYTES;
                    self.send_hex_item(size, hex_start, hex_len, started)?;
                    count += 1;
                }
                Stat::Folder | Stat::Missing | Stat::Other => {}
            }
        }
        self.dir_open = false;
        self.card
            .close_dir()
            .map_err(|code| Refused::Card("closedir", code))?;
        if let Some(reason) = self.op_interruption(started, LS_DEADLINE_MS) {
            return Err(Refused::Abandoned(reason));
        }
        self.answer_bounded(
            started,
            LS_DEADLINE_MS,
            format_args!("SDLS count={count} truncated={}", u8::from(truncated)),
        )
    }

    fn send_hex_item(
        &mut self,
        size: u64,
        hex_start: usize,
        hex_len: usize,
        started: u32,
    ) -> Result<(), Refused> {
        let hex_str =
            core::str::from_utf8(&self.scratch[hex_start..hex_start + hex_len]).unwrap_or_default();
        send_framed(
            self.session,
            self.session.request,
            self.reply,
            self.wire,
            Some((started, LS_DEADLINE_MS)),
            format_args!("SDLS_ITEM size={size} name={hex_str}"),
        )
    }

    fn sd_get(&mut self, arguments: (usize, usize)) -> Result<(), Refused> {
        let started = self.wire.now();
        {
            let text = core::str::from_utf8(&self.line[arguments.0..arguments.1])
                .map_err(|_| Refused::Name)?;
            let mut tokens = text.split(' ');
            let (Some(encoded), None) = (tokens.next(), tokens.next()) else {
                return Err(Refused::Arguments);
            };
            let (rel_slot, target_slot) = self.scratch.split_at_mut(MAX_REL_PATH_BYTES);
            let rel = policy::decode_rel_hex(encoded, rel_slot).ok_or(Refused::Name)?;
            policy::validate_get_path_into(rel, &mut target_slot[..PATH_BYTES])?;
        }
        let target_cstr = cstr(&self.scratch[MAX_REL_PATH_BYTES..MAX_REL_PATH_BYTES + PATH_BYTES]);
        let expected_size = match self
            .card
            .stat(target_cstr)
            .map_err(|code| Refused::Card("stat", code))?
        {
            Stat::Missing => return Err(Refused::Missing),
            Stat::Folder | Stat::Other => return Err(Refused::Target),
            Stat::File(size) => {
                if size > MAX_GET_BYTES {
                    return Err(Refused::TooLarge);
                }
                size
            }
        };
        let fd = self
            .card
            .open_read(target_cstr)
            .map_err(|code| Refused::Card("open", code))?;
        self.open_fd = Some(fd);
        if !self.hash.start() {
            return Err(Refused::Hash);
        }
        let mut offset: u64 = 0;
        loop {
            if let Some(reason) = self.op_interruption(started, GET_DEADLINE_MS) {
                return Err(Refused::Abandoned(reason));
            }
            let got = self
                .card
                .read(fd, &mut self.scratch[..GET_CHUNK_BYTES])
                .map_err(|code| Refused::Card("read", code))?;
            if got == 0 {
                break;
            }
            if got > GET_CHUNK_BYTES {
                return Err(Refused::Card("read", 0));
            }
            let next_offset = checked_read_step(offset, got, expected_size, Some(MAX_GET_BYTES))?;
            if !self.hash.update(&self.scratch[..got]) {
                return Err(Refused::Hash);
            }
            let (raw_slot, hex_slot) = self.scratch.split_at_mut(GET_CHUNK_BYTES);
            let hex_len = encode_hex(&raw_slot[..got], &mut hex_slot[..GET_CHUNK_BYTES * 2]);
            let hex_str = core::str::from_utf8(&hex_slot[..hex_len]).unwrap_or_default();
            send_framed(
                self.session,
                self.session.request,
                self.reply,
                self.wire,
                Some((started, GET_DEADLINE_MS)),
                format_args!("SDGET_DATA {offset} {hex_str}"),
            )?;
            offset = next_offset;
        }
        if let Some(fd) = self.open_fd.take() {
            self.card
                .close(fd)
                .map_err(|code| Refused::Card("close", code))?;
        }
        verify_exact_eof(offset, expected_size)?;
        let mut digest = [0u8; 32];
        if !self.hash.finish(&mut digest) {
            return Err(Refused::Hash);
        }
        if let Some(reason) = self.op_interruption(started, GET_DEADLINE_MS) {
            return Err(Refused::Abandoned(reason));
        }
        let mut digest_hex_buf = [0u8; 64];
        encode_hex(&digest, &mut digest_hex_buf);
        let digest_str = core::str::from_utf8(&digest_hex_buf).unwrap_or_default();
        self.answer_bounded(
            started,
            GET_DEADLINE_MS,
            format_args!("SDGET size={offset} sha256={digest_str}"),
        )
    }

    fn sd_rm(&mut self, arguments: (usize, usize)) -> Result<(), Refused> {
        let started = self.wire.now();
        let expected = {
            let text = core::str::from_utf8(&self.line[arguments.0..arguments.1])
                .map_err(|_| Refused::Name)?;
            let mut tokens = text.split(' ');
            let (Some(encoded), Some(digest_text), None) =
                (tokens.next(), tokens.next(), tokens.next())
            else {
                return Err(Refused::Arguments);
            };
            let expected = digest_hex(digest_text).ok_or(Refused::Digest)?;
            let (rel_slot, target_slot) = self.scratch.split_at_mut(MAX_REL_PATH_BYTES);
            let rel = policy::decode_rel_hex(encoded, rel_slot).ok_or(Refused::Name)?;
            policy::validate_rm_path_into(rel, &mut target_slot[..PATH_BYTES])?;
            expected
        };
        let target_start = MAX_REL_PATH_BYTES;
        let target_end = target_start + PATH_BYTES;
        self.check_recovery(target_start, target_end)?;
        let expected_size = match self
            .card
            .stat(cstr(&self.scratch[target_start..target_end]))
            .map_err(|code| Refused::Card("stat", code))?
        {
            Stat::Missing => return Err(Refused::Missing),
            Stat::Folder | Stat::Other => return Err(Refused::Target),
            Stat::File(size) => size,
        };
        let fd = self
            .card
            .open_read(cstr(&self.scratch[target_start..target_end]))
            .map_err(|code| Refused::Card("open", code))?;
        self.open_fd = Some(fd);
        if !self.hash.start() {
            return Err(Refused::Hash);
        }
        let mut total: u64 = 0;
        loop {
            if let Some(reason) = self.op_interruption(started, RM_DEADLINE_MS) {
                return Err(Refused::Abandoned(reason));
            }
            let got = self
                .card
                .read(fd, &mut self.scratch[target_end..target_end + RM_HASH_CHUNK_BYTES])
                .map_err(|code| Refused::Card("read", code))?;
            if got == 0 {
                break;
            }
            if got > RM_HASH_CHUNK_BYTES {
                return Err(Refused::Card("read", 0));
            }
            total = checked_read_step(total, got, expected_size, None)?;
            if !self.hash.update(&self.scratch[target_end..target_end + got]) {
                return Err(Refused::Hash);
            }
        }
        if let Some(fd) = self.open_fd.take() {
            self.card
                .close(fd)
                .map_err(|code| Refused::Card("close", code))?;
        }
        verify_exact_eof(total, expected_size)?;
        let mut actual = [0u8; 32];
        if !self.hash.finish(&mut actual) {
            return Err(Refused::Hash);
        }
        if actual != expected {
            return Err(Refused::HashMismatch);
        }
        if let Some(reason) = self.op_interruption(started, RM_DEADLINE_MS) {
            return Err(Refused::Abandoned(reason));
        }
        self.card
            .remove(cstr(&self.scratch[target_start..target_end]))
            .map_err(|code| Refused::RemoveUncertain("remove", code))?;
        match self
            .card
            .stat(cstr(&self.scratch[target_start..target_end]))
            .map_err(|code| Refused::RemoveUncertain("verify", code))?
        {
            Stat::Missing => {}
            Stat::File(_) | Stat::Folder | Stat::Other => {
                return Err(Refused::RemoveUncertain("verify", 0));
            }
        }
        self.answer(format_args!("OK"))
    }

    /// Mirrors `dev_put`'s recovery barrier: an unresolved `PUT` commit or
    /// backup can leave two FAT directory entries sharing one cluster chain,
    /// so `SDRM` refuses any unlink until the card is checked by hand.
    fn check_recovery(&mut self, target_start: usize, target_end: usize) -> Result<(), Refused> {
        let old = recovery_entry(self.card, OLD_BACKUP, "backup")?;
        if recovery_entry(self.card, COMMIT_MARKER, "marker")? {
            return Err(Refused::Recovery("commit", 0));
        }
        if old {
            return Err(Refused::Recovery("backup", 0));
        }
        let parent_end = {
            let target = cstr(&self.scratch[target_start..target_end]).to_bytes();
            target.iter().rposition(|&b| b == b'/').ok_or(Refused::Name)? + 1
        };
        for legacy_name in [b".newt-old-name".as_slice(), b".newt-old"] {
            if parent_end + legacy_name.len() >= PATH_BYTES {
                continue;
            }
            // Build `<parent>/<legacy_name>\0` in scratch[target_end..target_end + PATH_BYTES]
            // (RM_HASH_CHUNK_BYTES == 512 == PATH_BYTES, zero stack allocation).
            let (before, after) = self.scratch.split_at_mut(target_end);
            let target_bytes = &before[target_start..target_end];
            let legacy_slot = &mut after[..PATH_BYTES];
            legacy_slot[..parent_end].copy_from_slice(&target_bytes[..parent_end]);
            legacy_slot[parent_end..parent_end + legacy_name.len()].copy_from_slice(legacy_name);
            legacy_slot[parent_end + legacy_name.len()] = 0;
            if recovery_entry(self.card, cstr(legacy_slot), "legacy")? {
                return Err(Refused::Recovery("legacy", 0));
            }
        }
        Ok(())
    }

    fn discard(&mut self) {
        if let Some(fd) = self.open_fd.take() {
            let _ = self.card.close(fd);
        }
        if self.dir_open {
            self.dir_open = false;
            let _ = self.card.close_dir();
        }
    }

    fn answer(&mut self, body: fmt::Arguments<'_>) -> Result<(), Refused> {
        send_framed(self.session, self.session.request, self.reply, self.wire, None, body)
    }

    fn answer_bounded(
        &mut self,
        started: u32,
        deadline_ms: u32,
        body: fmt::Arguments<'_>,
    ) -> Result<(), Refused> {
        send_framed(
            self.session,
            self.session.request,
            self.reply,
            self.wire,
            Some((started, deadline_ms)),
            body,
        )
    }

    fn refuse(&mut self, id: u32, refused: &Refused) {
        let _ = match refused {
            Refused::Card(step, code) => {
                self.send(id, format_args!("ERROR card step={step} code={code}"))
            }
            Refused::Recovery(step, code) => {
                self.send(id, format_args!("ERROR recovery-needed step={step} code={code}"))
            }
            Refused::RemoveUncertain(step, code) => self.send(
                id,
                format_args!("ERROR remove-uncertain step={step} code={code}"),
            ),
            other => self.send(id, format_args!("ERROR {}", other.reason())),
        };
    }

    fn best_effort(&mut self, reason: &str) {
        let reason_code = match reason {
            "physical-input" => ExitReason::PhysicalInput,
            "disconnected" => ExitReason::Disconnected,
            "timeout" => ExitReason::Timeout,
            "line" => ExitReason::Line,
            "session" => ExitReason::Session,
            "stale-id" => ExitReason::StaleId,
            _ => ExitReason::Syntax,
        };
        self.wire.observe(Observation::Exit(reason_code));
        let _ = self.send(
            self.session.request,
            format_args!("ERROR abandoned reason={reason}"),
        );
    }

    fn send(&mut self, id: u32, body: fmt::Arguments<'_>) -> bool {
        send_framed(self.session, id, self.reply, self.wire, None, body).is_ok()
    }
}

fn send_framed(
    session_info: Session,
    id: u32,
    reply: &mut [u8],
    wire: &mut dyn Wire,
    budget: Option<(u32, u32)>,
    body: fmt::Arguments<'_>,
) -> Result<(), Refused> {
    let Session { boot, session, .. } = session_info;
    let mut out = Cursor {
        bytes: reply,
        used: 0,
    };
    if write!(out, "!N1 {boot} {session} {id} {body}").is_err() {
        wire.observe(Observation::Exit(ExitReason::TxStall));
        return Err(Refused::Reply);
    }
    let checksum = crc32(&out.bytes[..out.used]);
    if write!(out, " *{checksum:08x}\n").is_err() {
        wire.observe(Observation::Exit(ExitReason::TxStall));
        return Err(Refused::Reply);
    }
    wire.observe(Observation::Reply);
    let mut sent = 0;
    let mut progress = wire.now();
    while sent < out.used {
        if !wire.connected() {
            wire.observe(Observation::Exit(ExitReason::Disconnected));
            return Err(Refused::Reply);
        }
        if let Some((started, deadline_ms)) = budget {
            if wire.physical_input() {
                if sent > 0 {
                    let _ = wire.write(b"\n");
                }
                return Err(Refused::Abandoned("physical-input"));
            }
            if wire.now().wrapping_sub(started) >= deadline_ms {
                if sent > 0 {
                    let _ = wire.write(b"\n");
                }
                return Err(Refused::Abandoned("timeout"));
            }
        }
        let put = wire.write(&out.bytes[sent..out.used]);
        if put > out.used - sent {
            wire.observe(Observation::Exit(ExitReason::TxStall));
            return Err(Refused::Reply);
        }
        if put != 0 {
            sent += put;
            progress = wire.now();
        } else if wire.now().wrapping_sub(progress) >= STALL_MS {
            wire.observe(Observation::Exit(ExitReason::TxStall));
            return Err(Refused::Reply);
        } else {
            wire.pause();
        }
    }
    wire.observe(Observation::Waiting);
    Ok(())
}

impl Refused {
    fn reason(&self) -> &'static str {
        match self {
            Self::Arguments => "arguments",
            Self::Name => "name",
            Self::Forbidden => "forbidden",
            Self::Digest => "digest",
            Self::Missing => "missing",
            Self::Target => "target",
            Self::TooLarge => "too-large",
            Self::SizeMismatch => "size-mismatch",
            Self::Hash => "hash",
            Self::HashMismatch => "hash-mismatch",
            Self::Card(..) => "card",
            Self::Recovery(..) => "recovery-needed",
            Self::RemoveUncertain(..) => "remove-uncertain",
            Self::Abandoned(reason) => reason,
            Self::Reply => "reply",
        }
    }
}

fn parse_request(line: &[u8]) -> Option<Request> {
    let text = core::str::from_utf8(line).ok()?;
    let mut fields = text.splitn(6, ' ');
    if fields.next()? != "N1" {
        return None;
    }
    let boot = number(fields.next()?)?;
    let session = number(fields.next()?)?;
    let id = number(fields.next()?)?;
    let verb = match fields.next()? {
        "SDLS" => Verb::SdLs,
        "SDGET" => Verb::SdGet,
        "SDRM" => Verb::SdRm,
        _ => return None,
    };
    let rest = fields.next()?;
    let start = line.len() - rest.len();
    Some(Request {
        boot,
        session,
        id,
        verb,
        arguments: (start, line.len()),
    })
}

fn recovery_entry(card: &mut dyn MaintCard, path: &CStr, step: &'static str) -> Result<bool, Refused> {
    match card.stat(path).map_err(|code| Refused::Recovery(step, code))? {
        Stat::Missing => Ok(false),
        Stat::File(_) => Ok(true),
        Stat::Folder | Stat::Other => Err(Refused::Recovery(step, 0)),
    }
}

/// Canonical per-chunk byte accounting shared by `SDGET` and `SDRM` so neither
/// can silently accept file growth or exceed `SDGET`'s hard byte ceiling.
fn checked_read_step(
    offset: u64,
    got: usize,
    expected_size: u64,
    max_bytes: Option<u64>,
) -> Result<u64, Refused> {
    let next = offset.saturating_add(got as u64);
    if let Some(cap) = max_bytes {
        if next > cap {
            return Err(Refused::TooLarge);
        }
    }
    if next > expected_size {
        return Err(Refused::SizeMismatch);
    }
    Ok(next)
}

/// Canonical EOF byte-count check shared by `SDGET` and `SDRM` so neither can
/// treat a premature EOF as a complete read or valid digest.
fn verify_exact_eof(total: u64, expected_size: u64) -> Result<(), Refused> {
    if total != expected_size {
        return Err(Refused::SizeMismatch);
    }
    Ok(())
}

fn encode_hex(bytes: &[u8], out: &mut [u8]) -> usize {
    for (pair, &byte) in out.chunks_exact_mut(2).zip(bytes) {
        pair[0] = HEX[usize::from(byte >> 4)];
        pair[1] = HEX[usize::from(byte & 15)];
    }
    bytes.len() * 2
}

fn cstr(bytes: &[u8]) -> &CStr {
    CStr::from_bytes_until_nul(bytes).unwrap_or_default()
}

#[cfg(test)]
#[path = "dev_sd_maint/tests.rs"]
mod tests;
