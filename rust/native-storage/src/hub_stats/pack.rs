// SPDX-License-Identifier: MIT
//! A library fence is at most two cells. Validate the complete pack before
//! exposing either value, including when recovering an interrupted rename.
use super::{Counts, FIRMWARE_STATS, StateFacts};
use crate::{Directory, Error, Kind, Native, Open, text::Text};
use core::fmt::Write;
use newt_core::reading_stats_sync::{
    CellKey, Kind as Metric, Origin, fence::{ENTRY_BYTES, HEADER_BYTES, PackReader, PackRef, PackWriter, TRAILER_BYTES},
    lineage::pack_namespace,
};

const TEMP: &str = "/newt-sd/Newt/Stats/sy-pack.tmp";
const METRICS: [Metric; 2] = [Metric::BookSeconds, Metric::ForwardPageTurns];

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

pub(super) fn exists(native: &mut impl Native, origin: Origin) -> Option<bool> {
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

fn encode(origin: Origin, counts: Counts, mut write: impl FnMut(&[u8]) -> Option<()>) -> Option<PackRef> {
    let (mut writer, header) = PackWriter::new(origin);
    write(&header)?;
    for (metric, value) in METRICS.into_iter().zip(counts) {
        let key = CellKey::new([0; 16], metric, 0)?;
        if let Some(bytes) = writer.push(key, value).ok()? { write(&bytes)?; }
    }
    let (trailer, pin) = writer.finish();
    write(&trailer)?;
    Some(pin)
}

// An idle move replaces the origin without queuing a hand-off. Verify
// the entire old file against the known fence, never trust its contents.
pub(super) fn matches(native: &mut impl Native, id: Origin, fence: Counts) -> Option<bool> {
    let expected = encode(id, fence, |_| Some(()))?;
    Some(read(native, &expected)? == fence)
}

#[inline(never)]
pub(super) fn stage(native: &mut impl Native, facts: &mut StateFacts, origin: Origin, counts: Counts) -> Option<PackRef> {
    match native.mkdir(FIRMWARE_STATS) {
        Ok(()) | Err(Error::Exists) => {}
        _ => return None,
    }
    discard_temp(native)?;
    let fd = native.open(TEMP, Open::CreateExclusive).ok()?;
    facts.sync_failed = true;
    let result = (|| {
        let pin = encode(origin, counts, |bytes| (native.write(fd, bytes) == Ok(bytes.len())).then_some(()))?;
        native.sync(fd).ok()?;
        facts.sync_failed = false;
        Some(pin)
    })();
    native.close(fd).ok()?;
    let pin = result?;
    if exists(native, origin)? || read_temp(native, &pin)? != counts { return None; }
    Some(pin)
}

pub(super) fn read_temp(native: &mut impl Native, pin: &PackRef) -> Option<Counts> {
    checked(native, TEMP, pin)
}

pub(crate) fn read(native: &mut impl Native, pin: &PackRef) -> Option<Counts> {
    checked(native, &path(pin.origin())?, pin)
}

fn checked(native: &mut impl Native, name: &str, pin: &PackRef) -> Option<Counts> {
    let fd = native.open(name, Open::SourceReadOnly).ok()?;
    let result = (|| {
        let length = usize::try_from(native.fstat(fd).ok()?.size).ok()?;
        let entries = length.checked_sub(HEADER_BYTES + TRAILER_BYTES)? / ENTRY_BYTES;
        if entries > METRICS.len() { return None; }
        let mut read = |bytes: &mut [u8]| (native.read(fd, bytes) == Ok(bytes.len())).then_some(());
        let mut header = [0; HEADER_BYTES];
        read(&mut header)?;
        let mut reader = PackReader::new(&header, length).ok()?;
        let mut counts = [0; 2];
        for _ in 0..entries {
            let mut bytes = [0; ENTRY_BYTES];
            read(&mut bytes)?;
            let (key, value) = reader.entry(&bytes).ok()?;
            if key.subject() != &[0; 16] { return None; }
            counts[METRICS.iter().position(|&k| k == key.kind())?] = value;
        }
        let mut trailer = [0; TRAILER_BYTES];
        read(&mut trailer)?;
        reader.finish(&trailer, pin).ok()?;
        Some(counts)
    })();
    native.close(fd).ok()?;
    result
}
