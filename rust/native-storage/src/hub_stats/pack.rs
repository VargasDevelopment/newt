// SPDX-License-Identifier: MIT
//! A library fence is at most two cells. Validate the complete pack before
//! exposing either value, including when recovering an interrupted rename.
use super::{Counts, FIRMWARE_STATS, StateFacts};
use crate::{Directory, Error, Kind, Native, Open, text::Text};
use core::fmt::Write;
use newt_core::reading_stats::MONTH_NONE;
use newt_core::reading_stats_sync::{
    CellKey, Kind as Metric, Origin, fence::{ENTRY_BYTES, HEADER_BYTES, PackReader, PackRef, PackWriter, TRAILER_BYTES},
    lineage::pack_namespace,
};

const TEMP: &str = "/newt-sd/Newt/Stats/sy-pack.tmp";
const METRICS: [Metric; 2] = [Metric::BookSeconds, Metric::ForwardPageTurns];
const BUCKET_METRICS: [Metric; 4] = [
    Metric::MonthBucket0Seconds,
    Metric::MonthBucket1Seconds,
    Metric::MonthBucket2Seconds,
    Metric::MonthBucket3Seconds,
];
const MAX_ENTRIES: usize = METRICS.len() + BUCKET_METRICS.len();

/// Snapshot of the library totals and active month's time-of-day buckets at
/// the moment an origin began. Legacy 2-entry packs decode with `MONTH_NONE`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fence {
    pub counts: Counts,
    pub month: u16,
    pub buckets: [u32; 4],
}

impl Fence {
    pub(crate) const fn counts_only(counts: Counts) -> Self {
        Self { counts, month: MONTH_NONE, buckets: [0; 4] }
    }
    fn normalized(self) -> Self {
        if self.month == MONTH_NONE || self.buckets == [0; 4] {
            Self::counts_only(self.counts)
        } else {
            self
        }
    }
    fn same(self, other: Self) -> bool {
        self.counts == other.counts && self.month == other.month && self.buckets == other.buckets
    }
}

fn path(origin: Origin) -> Option<Text<80>> {
    let mut name = Text::empty();
    write!(name, "{FIRMWARE_STATS}/{}.bin", pack_namespace(&origin).as_str()).ok()?;
    Some(name)
}

#[inline(never)]
pub(super) fn any(native: &mut impl Directory) -> Option<bool> {
    let mut dir = match native.open_dir(FIRMWARE_STATS) {
        Ok(dir) => dir,
        Err(Error::Missing) => return Some(false),
        _ => return None,
    };
    let mut name = [0; 19];
    let found = loop {
        match native.read_dir(&mut dir, &mut name) {
            Ok(Some(19)) if name[..2].eq_ignore_ascii_case(b"sy")
                && name[15..].eq_ignore_ascii_case(b".bin") => break Some(true),
            Ok(Some(_)) => {}
            Ok(None) => break Some(false),
            Err(_) => break None,
        }
    };
    native.close_dir(dir).ok()?;
    found
}

pub(crate) fn exists(native: &mut impl Native, origin: Origin) -> Option<bool> {
    match native.stat(&path(origin)?, false) {
        Ok(info) if info.kind == Kind::Regular => Some(true),
        Err(Error::Missing) => Some(false),
        _ => None,
    }
}

pub(super) fn discard_temp(native: &mut impl Native) -> Option<()> {
    match native.unlink(TEMP) {
        Ok(()) | Err(Error::Missing) => Some(()),
        _ => None,
    }
}

pub(super) fn publish(native: &mut impl Native, pin: &PackRef) -> Option<()> {
    native.rename(TEMP, &path(pin.origin())?).ok()
}

#[inline(never)]
fn encode(origin: Origin, fence: &Fence, mut write: impl FnMut(&[u8]) -> Option<()>) -> Option<PackRef> {
    let fence = fence.normalized();
    let (mut writer, header) = PackWriter::new(origin);
    write(&header)?;
    for (metric, value) in METRICS.into_iter().zip(fence.counts) {
        let key = CellKey::new([0; 16], metric, 0)?;
        if let Some(bytes) = writer.push(key, value).ok()? { write(&bytes)?; }
    }
    if fence.month != MONTH_NONE {
        for (metric, value) in BUCKET_METRICS.into_iter().zip(fence.buckets) {
            let key = CellKey::new([0; 16], metric, fence.month)?;
            if let Some(bytes) = writer.push(key, value).ok()? { write(&bytes)?; }
        }
    }
    let (trailer, pin) = writer.finish();
    write(&trailer)?;
    Some(pin)
}

// An idle move replaces the origin without queuing a hand-off. Verify
// the entire old file against the known fence, never trust its contents.
// None: the card could not say.
pub(super) fn matches(native: &mut impl Native, id: Origin, fence: Fence) -> Option<bool> {
    let fence = fence.normalized();
    let expected = encode(id, &fence, |_| Some(()))?;
    if checked(native, &path(id)?, &expected)?.is_some_and(|got| got.same(fence)) {
        return Some(true);
    }
    if fence.month != MONTH_NONE {
        let legacy = Fence::counts_only(fence.counts);
        let expected = encode(id, &legacy, |_| Some(()))?;
        if checked(native, &path(id)?, &expected)?.is_some_and(|got| got.same(legacy)) {
            return Some(true);
        }
    }
    Some(false)
}

#[inline(never)]
pub(super) fn stage(native: &mut impl Native, facts: &mut StateFacts, origin: Origin, fence: Fence) -> Option<PackRef> {
    let fence = fence.normalized();
    match native.mkdir(FIRMWARE_STATS) {
        Ok(()) | Err(Error::Exists) => {}
        _ => return None,
    }
    discard_temp(native)?;
    let fd = native.open(TEMP, Open::CreateExclusive).ok()?;
    facts.sync_failed = true;
    let result = (|| {
        let pin = encode(origin, &fence, |bytes| (native.write(fd, bytes) == Ok(bytes.len())).then_some(()))?;
        native.sync(fd).ok()?;
        facts.sync_failed = false;
        Some(pin)
    })();
    native.close(fd).ok()?;
    let pin = result?;
    if exists(native, origin)? || !read_temp(native, &pin)?.same(fence) { return None; }
    Some(pin)
}

pub(super) fn read_temp(native: &mut impl Native, pin: &PackRef) -> Option<Fence> {
    checked(native, TEMP, pin)?
}

pub(crate) fn read_fence(native: &mut impl Native, pin: &PackRef) -> Option<Fence> {
    checked(native, &path(pin.origin())?, pin)?
}

pub(crate) fn read(native: &mut impl Native, pin: &PackRef) -> Option<Counts> {
    read_fence(native, pin).map(|fence| fence.counts)
}

/// Some(None): the whole file was read, or is missing, and is not `pin`.
/// None: the card could not say.
fn checked(native: &mut impl Native, name: &str, pin: &PackRef) -> Option<Option<Fence>> {
    let fd = match native.open(name, Open::SourceReadOnly) {
        Ok(fd) => fd,
        Err(Error::Missing) => return Some(None),
        Err(_) => return None,
    };
    let mut unread = false;
    let result = (|| {
        let size = native.fstat(fd).inspect_err(|_| unread = true).ok()?.size;
        let length = usize::try_from(size).ok()?;
        let entries = length.checked_sub(HEADER_BYTES + TRAILER_BYTES)? / ENTRY_BYTES;
        if entries > MAX_ENTRIES { return None; }
        let mut read = |bytes: &mut [u8]| {
            unread = native.read(fd, bytes) != Ok(bytes.len());
            (!unread).then_some(())
        };
        let mut header = [0; HEADER_BYTES];
        read(&mut header)?;
        let mut reader = PackReader::new(&header, length).ok()?;
        let mut counts = [0; 2];
        let mut month = MONTH_NONE;
        let mut buckets = [0; 4];
        for _ in 0..entries {
            let mut bytes = [0; ENTRY_BYTES];
            read(&mut bytes)?;
            let (key, value) = reader.entry(&bytes).ok()?;
            if key.subject() != &[0; 16] { return None; }
            if let Some(pos) = METRICS.iter().position(|&k| k == key.kind()) {
                if key.day() != 0 { return None; }
                counts[pos] = value;
            } else if let Some(pos) = BUCKET_METRICS.iter().position(|&k| k == key.kind()) {
                if key.day() == MONTH_NONE || (month != MONTH_NONE && month != key.day()) { return None; }
                month = key.day();
                buckets[pos] = value;
            } else {
                return None;
            }
        }
        let mut trailer = [0; TRAILER_BYTES];
        read(&mut trailer)?;
        reader.finish(&trailer, pin).ok()?;
        Some(Fence { counts, month, buckets }.normalized())
    })();
    native.close(fd).ok()?;
    (!unread).then_some(result)
}
