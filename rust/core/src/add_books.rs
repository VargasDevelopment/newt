//! Add-only book transfers. This visit owns the mount and is its only writer.
use core::{ffi::CStr, num::NonZeroU32};

const ROOT: &CStr = c"0:/Newt";
const BOOKS: &CStr = c"0:/Newt/Books";
const INCOMING: &CStr = c"0:/Newt/Incoming";
const STEM_ATTEMPTS: usize = 8;
pub const MAX_ATTEMPTS: usize = 16;
pub const MAX_BOOK_BYTES: u32 = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Outcome {
    Added,
    AlreadyOnNewt,
    DifferentCopy,
    NotConfirmed,
    Full,
    BadName,
    BadSize,
    InvalidEpub,
    Interrupted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum SummaryGroup {
    Added = 0,
    AlreadyOnNewt = 1,
    NotConfirmed = 2,
    NotAdded = 3,
}

impl SummaryGroup {
    pub const ALL: [Self; 4] = [
        Self::Added,
        Self::AlreadyOnNewt,
        Self::NotConfirmed,
        Self::NotAdded,
    ];

    pub const fn of(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Added => Self::Added,
            Outcome::AlreadyOnNewt => Self::AlreadyOnNewt,
            Outcome::NotConfirmed => Self::NotConfirmed,
            _ => Self::NotAdded,
        }
    }
}

/// Whether completed attempt `index` is the active (non-superseded) summary
/// entry for its book.
pub fn summary_active<T>(
    attempts: &[T],
    index: usize,
    name: impl Fn(&T) -> &[u8],
    outcome: impl Fn(&T) -> Option<Outcome>,
) -> bool {
    let Some(target) = attempts.get(index) else { return false; };
    let Some(current) = outcome(target) else { return false; };
    let current_name = name(target);
    if current_name.is_empty() { return true; }
    let group = SummaryGroup::of(current);
    for (other_index, other) in attempts.iter().enumerate() {
        if other_index == index { continue; }
        let Some(other_outcome) = outcome(other) else { continue; };
        if !name(other).eq_ignore_ascii_case(current_name) { continue; }
        let superseded = if current == Outcome::AlreadyOnNewt {
            other_index < index && matches!(other_outcome, Outcome::Added | Outcome::AlreadyOnNewt)
        } else if other_index > index {
            matches!(current, Outcome::Interrupted | Outcome::NotConfirmed)
                || other_outcome == Outcome::Added
                || SummaryGroup::of(other_outcome) == group
        } else {
            false
        };
        if superseded { return false; }
    }
    true
}

/// Unlisted items for one summary group (`shown + overflow == count` whenever
/// at least one item in that group was listed; `0` when only the heading fit).
pub const fn summary_overflow(group_count: usize, group_shown: usize) -> usize {
    if group_shown == 0 { 0 } else { group_count.saturating_sub(group_shown) }
}

#[derive(Clone, Copy, Debug)]
pub struct CardError;

#[derive(Clone, Copy)]
pub struct Space {
    pub free_clusters: u32,
    pub cluster_bytes: u32,
}

impl Space {
    fn fits(self, bytes: u32, reading_reserve: u32) -> Result<bool, CardError> {
        if self.cluster_bytes == 0 { return Err(CardError); }
        let cluster = u64::from(self.cluster_bytes);
        let needed = u64::from(bytes).div_ceil(cluster)
            + 2 + u64::from(reading_reserve).div_ceil(cluster);
        Ok(u64::from(self.free_clusters) >= needed)
    }
}

pub enum Entry {
    Missing,
    Directory,
    File(u64),
}

pub struct Opened<F> {
    pub file: F,
    pub bytes: u64,
    /// First cluster of this mounted FAT file, if the port exposes it.
    pub first_cluster: Option<NonZeroU32>,
}

pub trait Sha256: Sized {
    fn start() -> Result<Self, CardError>;
    fn update(&mut self, bytes: &[u8]) -> Result<(), CardError>;
    fn finish(self) -> Result<[u8; 32], CardError>;
}

/// Ports check both the operation result and any disk error the filesystem masked.
/// Failures scope to the failing operation; transient disk glitches are retried at
/// the shared diskio layer rather than latching the whole session.
pub trait Card {
    type File;
    type Hash: Sha256;

    fn space(&mut self) -> Result<Space, CardError>;
    /// Missing folders return Ok(false). Visiting stops early if `visit` returns
    /// false. When `with_cluster` is true, ports supply each file's first FAT
    /// cluster if available.
    fn visit_dir(
        &mut self,
        path: &CStr,
        with_cluster: bool,
        visit: &mut dyn FnMut(&[u8], Option<NonZeroU32>) -> bool,
    ) -> Result<bool, CardError>;
    fn stat(&mut self, path: &CStr) -> Result<Entry, CardError>;
    fn mkdir(&mut self, path: &CStr) -> Result<(), CardError>;
    /// None means the name was taken. These calls never overwrite.
    fn create_new(&mut self, path: &CStr) -> Result<Option<Self::File>, CardError>;
    /// Remove only a Newt-owned stage file (`0:/Newt/Incoming/NEWTxxxx.NXS`).
    fn remove_stage(&mut self, path: &CStr) -> Result<(), CardError>;
    fn rename_new(&mut self, from: &CStr, to: &CStr) -> Result<(), CardError>;
    fn open_read(&mut self, path: &CStr) -> Result<Opened<Self::File>, CardError>;
    fn read(&mut self, file: &mut Self::File, out: &mut [u8]) -> Result<usize, CardError>;
    fn write(&mut self, file: &mut Self::File, bytes: &[u8]) -> Result<usize, CardError>;
    fn sync(&mut self, file: &mut Self::File) -> Result<(), CardError>;
    fn close(&mut self, file: Self::File) -> Result<(), CardError>;
    fn validate_epub(&mut self, path: &CStr, bytes: u32) -> Result<bool, CardError>;
}

pub fn valid_name(name: &[u8]) -> bool {
    name.len() < crate::library_name::FILENAME_BYTES
        && name.len() > b".epub".len()
        && name[name.len() - 5..].eq_ignore_ascii_case(b".epub")
        && name[0] != b'.'
        && !name.contains(&b'~')
        && crate::dev_put::name_allowed(name)
}

fn stage_name(name: &[u8]) -> bool {
    name.len() == 12
        && name[..4].eq_ignore_ascii_case(b"NEWT")
        && name[4..8].iter().all(u8::is_ascii_alphanumeric)
        && name[8..].eq_ignore_ascii_case(b".NXS")
}

pub fn check_card(card: &mut impl Card) -> Result<u32, CardError> {
    card.visit_dir(BOOKS, false, &mut |_, _| true)?;
    let space = card.space()?;
    if space.cluster_bytes == 0 { return Err(CardError); }
    let mut stages = 0u32;
    let _ = card.visit_dir(INCOMING, false, &mut |name, _| {
        if stage_name(name) { stages = stages.saturating_add(1); }
        true
    })?;
    Ok(stages)
}

const SWEEP_STAGE_LIMIT: usize = 32;
const SWEEP_INCOMING_BUDGET: usize = 256;
const SWEEP_BOOKS_BUDGET: usize = 256;

#[derive(Clone, Copy)]
struct SweepStage {
    name: [u8; 12],
    cluster: Option<NonZeroU32>,
}

fn stage_path<'a>(buf: &'a mut [u8; 30], name: &[u8; 12]) -> Result<&'a CStr, CardError> {
    buf[17..29].copy_from_slice(name);
    CStr::from_bytes_with_nul(buf).map_err(|_| CardError)
}

/// Remove Newt-owned `0:/Newt/Incoming/NEWTxxxx.NXS` leftovers while preserving
/// every other file on the card and never unlinking a stage file whose cluster
/// chain is shared with a book in `0:/Newt/Books/` (e.g. after a torn rename).
/// Runs in at most one bounded pass over `Incoming` and one bounded pass over
/// `Books`; if the `Books` budget or filename buffer is exceeded, fails closed
/// and retains all non-empty stage files.
pub fn sweep_incoming(card: &mut impl Card) -> Result<u32, CardError> {
    let mut stages = [SweepStage { name: [0; 12], cluster: None }; SWEEP_STAGE_LIMIT];
    let mut stage_count = 0usize;
    let mut incoming_visited = 0usize;
    if !card.visit_dir(INCOMING, false, &mut |name, _| {
        incoming_visited += 1;
        if stage_name(name) && stage_count < SWEEP_STAGE_LIMIT {
            stages[stage_count].name.copy_from_slice(name);
            stage_count += 1;
        }
        stage_count < SWEEP_STAGE_LIMIT && incoming_visited < SWEEP_INCOMING_BUDGET
    })? {
        return Ok(0);
    }
    if stage_count == 0 { return Ok(0); }

    let mut removed = 0u32;
    let mut nonempty_count = 0usize;
    let mut path = *b"0:/Newt/Incoming/NEWT0000.NXS\0";
    for index in 0..stage_count {
        let name = stages[index].name;
        let stage = stage_path(&mut path, &name)?;
        let opened = card.open_read(stage)?;
        let cluster = opened.first_cluster;
        card.close(opened.file)?;
        if cluster.is_some() {
            stages[nonempty_count] = SweepStage { name, cluster };
            nonempty_count += 1;
        } else {
            card.remove_stage(stage)?;
            removed = removed.saturating_add(1);
        }
    }
    if nonempty_count == 0 { return Ok(removed); }

    let candidates = &mut stages[..nonempty_count];
    let mut remaining = nonempty_count;
    let mut books_visited = 0usize;
    let mut unsafe_to_unlink = false;
    let books_present = card.visit_dir(BOOKS, true, &mut |name, cluster| {
        books_visited += 1;
        // Fail closed when the Books directory exceeds the startup scan budget
        // or holds a filename longer than our buffer: we cannot prove every
        // book's cluster chain is disjoint from these stage files.
        if books_visited > SWEEP_BOOKS_BUDGET {
            unsafe_to_unlink = true;
            return false;
        }
        if name.is_empty() || name.len() >= crate::library_name::FILENAME_BYTES {
            unsafe_to_unlink = true;
            return false;
        }
        if cluster.is_some() {
            for candidate in candidates.iter_mut() {
                if candidate.cluster == cluster {
                    candidate.cluster = None;
                    remaining -= 1;
                }
            }
            if remaining == 0 { return false; }
        }
        true
    })?;
    if books_present && unsafe_to_unlink { return Ok(removed); }

    for candidate in candidates.iter() {
        if candidate.cluster.is_none() { continue; }
        let stage = stage_path(&mut path, &candidate.name)?;
        card.remove_stage(stage)?;
        removed = removed.saturating_add(1);
    }
    Ok(removed)
}

#[derive(Clone, Copy)]
pub enum CommitStep {
    BeforeRename,
    ReadBack,
}

#[derive(Clone, Copy)]
struct Compared {
    first_cluster: NonZeroU32,
    bytes: u32,
    digest: [u8; 32],
}

#[derive(Default)]
pub struct Visit {
    compared: [Option<Compared>; MAX_ATTEMPTS],
}

impl Visit {
    pub fn preflight(
        &mut self, card: &mut impl Card, name: &[u8], bytes: u32, reading_reserve: u32,
    ) -> Option<Outcome> {
        if !valid_name(name) { return Some(Outcome::BadName); }
        if bytes == 0 || bytes > MAX_BOOK_BYTES { return Some(Outcome::BadSize); }
        let decision = (|| {
            let mut path = [0; DESTINATION_BYTES];
            let path = destination_path(name, &mut path)?;
            match card.stat(path)? {
                Entry::File(size) if size == u64::from(bytes) => Ok(None),
                Entry::Directory | Entry::File(_) => Ok(Some(Outcome::DifferentCopy)),
                Entry::Missing if !card.space()?.fits(bytes, reading_reserve)? => Ok(Some(Outcome::Full)),
                Entry::Missing => Ok(None),
            }
        })();
        match decision {
            Ok(outcome) => outcome,
            Err(CardError) => Some(Outcome::NotConfirmed),
        }
    }

    pub fn add<C: Card>(
        &mut self,
        card: &mut C,
        name: &[u8],
        bytes: u32,
        reading_reserve: u32,
        buffer: &mut [u8],
        random: impl FnMut() -> u32,
        receive: impl FnMut(&mut [u8]) -> Option<usize>,
        commit: impl FnMut(CommitStep) -> bool,
    ) -> Outcome {
        if !valid_name(name) { return Outcome::BadName; }
        if bytes == 0 || bytes > MAX_BOOK_BYTES || buffer.is_empty() { return Outcome::BadSize; }
        match add(card, name, bytes, reading_reserve, buffer, random, receive, commit, &mut self.compared) {
            Ok(outcome) => outcome,
            Err(CardError) => Outcome::NotConfirmed,
        }
    }
}

fn add<C: Card>(
    card: &mut C,
    name: &[u8],
    bytes: u32,
    reading_reserve: u32,
    buffer: &mut [u8],
    mut random: impl FnMut() -> u32,
    mut receive: impl FnMut(&mut [u8]) -> Option<usize>,
    mut commit: impl FnMut(CommitStep) -> bool,
    compared: &mut [Option<Compared>],
) -> Result<Outcome, CardError> {
    let mut path = [0; DESTINATION_BYTES];
    let destination = destination_path(name, &mut path)?;

    let need_root = missing_directory(card, ROOT)?;
    let need_books = missing_directory(card, BOOKS)?;
    let need_incoming = missing_directory(card, INCOMING)?;
    match card.stat(destination)? {
        Entry::File(size) if size == u64::from(bytes) => {
            let existing = digest_file(card, destination, bytes, buffer, compared)?;
            let Some(sent) = receive_digest::<C::Hash>(bytes, buffer, &mut receive, |_| Ok(()))?
            else { return Ok(Outcome::Interrupted); };
            return Ok(if sent == existing { Outcome::AlreadyOnNewt } else { Outcome::DifferentCopy });
        }
        Entry::Directory | Entry::File(_) => return Ok(Outcome::DifferentCopy),
        Entry::Missing => {}
    }

    if !card.space()?.fits(bytes, reading_reserve)? { return Ok(Outcome::Full); }
    for (path, missing) in [(ROOT, need_root), (BOOKS, need_books), (INCOMING, need_incoming)] {
        if missing { card.mkdir(path)?; }
    }

    let mut stage = *b"0:/Newt/Incoming/NEWT0000.NXS\0";
    let mut created = None;
    for _ in 0..STEM_ATTEMPTS {
        const DIGITS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        let mut value = random();
        for digit in &mut stage[21..25] {
            *digit = DIGITS[(value % 36) as usize];
            value /= 36;
        }
        let path = CStr::from_bytes_with_nul(&stage).map_err(|_| CardError)?;
        if let Some(file) = card.create_new(path)? {
            created = Some(file);
            break;
        }
    }
    let mut file = created.ok_or(CardError)?;
    let stage = CStr::from_bytes_with_nul(&stage).map_err(|_| CardError)?;
    let sent = receive_digest::<C::Hash>(bytes, buffer, &mut receive, |chunk| {
        if card.write(&mut file, chunk)? == chunk.len() { Ok(()) } else { Err(CardError) }
    });
    let synced = if matches!(sent, Ok(Some(_))) { card.sync(&mut file) } else { Ok(()) };
    let closed = card.close(file);
    let sent = match (sent, synced, closed) {
        (Ok(Some(digest)), Ok(()), Ok(())) => digest,
        (Ok(None), _, Ok(())) => {
            let _ = card.remove_stage(stage);
            return Ok(Outcome::Interrupted);
        }
        _ => {
            // Only discard the stage file this attempt created; never touch any
            // other file. Best-effort cleanup keeps the session usable.
            let _ = card.remove_stage(stage);
            return Err(CardError);
        }
    };
    if digest_file(card, stage, bytes, buffer, &mut [])? != sent {
        let _ = card.remove_stage(stage);
        return Err(CardError);
    }
    match card.validate_epub(stage, bytes) {
        Ok(true) => {}
        Ok(false) => {
            let _ = card.remove_stage(stage);
            return Ok(Outcome::InvalidEpub);
        }
        Err(CardError) => {
            let _ = card.remove_stage(stage);
            return Err(CardError);
        }
    }
    if !commit(CommitStep::BeforeRename) {
        let _ = card.remove_stage(stage);
        return Ok(Outcome::Interrupted);
    }
    if let Err(CardError) = card.rename_new(stage, destination) {
        // Only remove the stage file if destination did not appear during a
        // torn rename (otherwise sweep_incoming's cluster guard handles it).
        if matches!(card.stat(destination), Ok(Entry::Missing)) {
            let _ = card.remove_stage(stage);
        }
        return Err(CardError);
    }
    // Once W5 succeeds, finishing the read-back is mandatory.
    let _ = commit(CommitStep::ReadBack);
    if digest_file(card, destination, bytes, buffer, &mut [])? != sent { return Err(CardError); }
    Ok(Outcome::Added)
}

const DESTINATION_BYTES: usize = 14 + crate::library_name::FILENAME_BYTES;
fn destination_path<'a>(name: &[u8], path: &'a mut [u8; DESTINATION_BYTES]) -> Result<&'a CStr, CardError> {
    path[..14].copy_from_slice(b"0:/Newt/Books/");
    path[14..][..name.len()].copy_from_slice(name);
    CStr::from_bytes_until_nul(path).map_err(|_| CardError)
}

fn missing_directory(card: &mut impl Card, path: &CStr) -> Result<bool, CardError> {
    match card.stat(path)? {
        Entry::Directory => Ok(false),
        Entry::Missing => Ok(true),
        Entry::File(_) => Err(CardError),
    }
}

fn receive_digest<H: Sha256>(
    bytes: u32,
    buffer: &mut [u8],
    receive: &mut impl FnMut(&mut [u8]) -> Option<usize>,
    mut accept: impl FnMut(&[u8]) -> Result<(), CardError>,
) -> Result<Option<[u8; 32]>, CardError> {
    let mut hash = H::start()?;
    let mut remaining = bytes as usize;
    while remaining != 0 {
        let want = remaining.min(buffer.len());
        let Some(count) = receive(&mut buffer[..want]).filter(|&n| n != 0 && n <= want)
        else { return Ok(None); };
        let chunk = &buffer[..count];
        hash.update(chunk)?;
        accept(chunk)?;
        remaining -= count;
    }
    hash.finish().map(Some)
}

fn digest_file<C: Card>(
    card: &mut C,
    path: &CStr,
    bytes: u32,
    buffer: &mut [u8],
    compared: &mut [Option<Compared>],
) -> Result<[u8; 32], CardError> {
    let Opened { mut file, bytes: size, first_cluster } = card.open_read(path)?;
    let readback = (|| {
        if size != u64::from(bytes) { return Err(CardError); }
        // Books are never removed or replaced during a visit. The cache only
        // tracks those destinations, including aliases of the same FAT file.
        let cached = first_cluster.and_then(|cluster| compared.iter().flatten().find(|entry|
            entry.first_cluster == cluster && entry.bytes == bytes));
        if let Some(entry) = cached { return Ok((entry.digest, false)); }
        let mut hash = C::Hash::start()?;
        let mut remaining = bytes as usize;
        while remaining != 0 {
            let want = remaining.min(buffer.len());
            if card.read(&mut file, &mut buffer[..want])? != want { return Err(CardError); }
            hash.update(&buffer[..want])?;
            remaining -= want;
        }
        Ok((hash.finish()?, true))
    })();
    card.close(file)?;
    let (digest, fresh) = readback?;
    if fresh {
        if let (Some(first_cluster), Some(slot)) = (first_cluster, compared.iter_mut().find(|slot| slot.is_none())) {
            *slot = Some(Compared { first_cluster, bytes, digest });
        }
    }
    Ok(digest)
}
