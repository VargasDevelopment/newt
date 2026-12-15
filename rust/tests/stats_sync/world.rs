//! Devices, cards and a Hub around the real sync rules, ported from the
//! Slot 501 merge model. Synthetic books only (subjects 1, 2, 3...).
//!
//! The functions marked "adapter" stand in for the firmware's Stats seed and
//! Sync step and the transfer tool, which are not wired yet; they call only
//! newt_core's rules. tests/stats_sync_test.py breaks both kinds. When the
//! firmware adapter lands, the writeback, drop_lineage and late_seed controls
//! move onto it.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use newt_core::reading_stats_sync::fence::{ENTRY_BYTES, HEADER_BYTES, PackError, PackReader, PackRef, PackWriter};
use newt_core::reading_stats_sync::lineage::{self, HANDOFFS, Lineage, Mount};
use newt_core::reading_stats::FIRST_MONTH;
use newt_core::reading_stats_sync::{CellKey, CellTotal, Class, Creator, Kind, Origin, Shard, native};
use newt_core::stats_clock::STATS_FIRST_DAY;

pub type Cells = BTreeMap<CellKey, u32>;

pub fn subject(id: u8) -> [u8; 16] {
    let mut subject = [0; 16];
    subject[0] = id;
    subject
}

pub fn day_seconds(book: u8, day: u16) -> CellKey {
    CellKey::new(subject(book), Kind::DaySeconds, STATS_FIRST_DAY + day).expect("trusted day")
}

pub fn turns(book: u8) -> CellKey {
    CellKey::new(subject(book), Kind::ForwardPageTurns, 0).expect("undated kind")
}

/// A library-level month cell, `month` months after the first trusted one.
pub fn month_pages(month: u16) -> CellKey {
    CellKey::new([0; 16], Kind::MonthPages, FIRST_MONTH + month).expect("trusted month")
}

pub fn import_seconds(source: u8) -> CellKey {
    CellKey::new(subject(0x80 | source), Kind::ImportSeconds, 0).expect("undated kind")
}

pub fn write_pack(origin: Origin, cells: &Cells) -> (Vec<u8>, PackRef) {
    let (mut writer, header) = PackWriter::new(origin);
    let mut bytes = header.to_vec();
    for (key, value) in cells {
        bytes.extend(writer.push(*key, *value).expect("cells ascend").into_iter().flatten());
    }
    let (trailer, pack) = writer.finish();
    bytes.extend(trailer);
    (bytes, pack)
}

/// Streams `bytes` through a [`PackReader`] the way the firmware reads a
/// file, keeping the cells only once the pin checks.
pub fn read_pack(bytes: &[u8], pin: &PackRef) -> Result<Cells, PackError> {
    let (Some(header), Some(trailer)) = (bytes.first_chunk::<HEADER_BYTES>(), bytes.last_chunk()) else {
        return Err(PackError::Corrupt);
    };
    let mut reader = PackReader::new(header, bytes.len())?;
    let body = &bytes[HEADER_BYTES..bytes.len() - trailer.len()];
    let cells = body.chunks_exact(ENTRY_BYTES).map(|raw| reader.entry(raw.try_into().expect("chunk"))).collect();
    reader.finish(trailer, pin)?;
    cells
}

/// Native reading: `now` above `fence`.
pub fn diff(now: impl IntoIterator<Item = (CellKey, u32)>, fence: impl IntoIterator<Item = (CellKey, u32)>) -> Cells {
    native(now, fence).map(|cell| cell.expect("cells ascend")).collect()
}

#[derive(Clone, Default)]
pub struct Card {
    pub cells: Cells,
    /// Frozen import copies, keyed by source.
    pub imports: Cells,
    pub lineage: Option<Lineage>,
    /// The `sy` fence packs on the card.
    pub packs: HashMap<Origin, Vec<u8>>,
}

impl Card {
    fn pack(&self, pack: &PackRef) -> Cells {
        read_pack(&self.packs[&pack.origin()], pack).expect("pinned pack")
    }
}

const SHARD: usize = 256;

#[derive(Default)]
pub struct Hub {
    pub members: HashSet<Creator>,
    shards: HashMap<(Class, Origin), Shard<SHARD>>,
}

impl Hub {
    /// A removed device fails the active grant check and writes nothing.
    fn write(&mut self, tag: &Creator, class: Class, origin: Origin, cells: &Cells) -> bool {
        if !self.members.contains(tag) {
            return false;
        }
        let shard = self.shards.entry((class, origin)).or_default();
        for (key, value) in cells {
            shard.absorb(*key, *value).expect("shard capacity");
        }
        true
    }

    pub fn merged(&self) -> Cells {
        let mut totals: BTreeMap<CellKey, CellTotal> = BTreeMap::new();
        for ((class, _), shard) in &self.shards {
            for (key, value) in shard.cells() {
                totals.entry(*key).or_default().add(*class, *value);
            }
        }
        totals.into_iter().map(|(key, total)| (key, total.total())).collect()
    }
}

pub struct Device {
    pub tag: Creator,
    pub sync: bool,
    pub card: Card,
}

/// A small deterministic generator, so every run is reproducible by seed.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }
    pub fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }
    pub fn percent(&mut self) -> u64 {
        self.below(100)
    }
}

#[derive(Default)]
pub struct World {
    pub hub: Hub,
    pub truth: Cells,
    pub devices: BTreeMap<&'static str, Device>,
    /// Forks that found the card's hand-offs full and dropped the oldest.
    pub dropped: usize,
    next: u64,
}

impl World {
    fn fresh(&mut self) -> [u8; 16] {
        self.next += 1;
        let mut id = [0; 16];
        id[8..].copy_from_slice(&self.next.to_be_bytes());
        id
    }

    pub fn device(&mut self, name: &'static str, sync: bool) {
        let tag = Creator::new(self.fresh()).expect("non-zero tag");
        if sync {
            self.hub.members.insert(tag);
        }
        self.devices.insert(name, Device { tag, sync, card: Card::default() });
    }

    pub fn tag(&self, name: &str) -> Creator {
        self.devices[name].tag
    }

    pub fn card(&mut self, name: &str) -> &mut Card {
        &mut self.devices.get_mut(name).expect("device").card
    }

    pub fn enable(&mut self, name: &'static str) {
        let device = self.devices.get_mut(name).expect("device");
        device.sync = true;
        self.hub.members.insert(device.tag);
        self.mount(name);
    }

    /// A new Hub device ID, as after removal and re-enrolment.
    pub fn reenroll(&mut self, name: &'static str) {
        let tag = Creator::new(self.fresh()).expect("non-zero tag");
        self.devices.get_mut(name).expect("device").tag = tag;
        self.hub.members.insert(tag);
        self.mount(name);
    }

    /// Adapter: the fold path. Stats seed mounts the lineage before any
    /// new reading folds.
    pub fn read(&mut self, name: &'static str, book: u8, day: u16, seconds: u32, page_turns: u32) {
        self.mount(name);
        for (key, value) in [(day_seconds(book, day), seconds), (turns(book), page_turns)] {
            *self.card(name).cells.entry(key).or_default() += value;
            *self.truth.entry(key).or_default() += value;
        }
    }

    /// A frozen copy of a source that only grows (CrossInk-style).
    pub fn import(&mut self, name: &str, source: u8, value: u32) {
        let key = import_seconds(source);
        self.card(name).imports.insert(key, value);
        let truth = self.truth.entry(key).or_default();
        *truth = (*truth).max(value);
    }

    /// Adapter: the transfer tool's byte copy. The source keeps its card.
    pub fn transfer(&mut self, from: &str, to: &'static str) {
        let card = &self.devices[from].card;
        // The copy carries the lineage and its packs with the history.
        let copy = card.clone();
        *self.card(to) = copy;
        self.mount(to);
    }

    pub fn moved(&mut self, from: &str, to: &'static str) {
        let card = std::mem::take(self.card(from));
        *self.card(to) = card;
        self.mount(to);
    }

    /// Adapter: Stats seed on a sync-enabled device.
    pub fn mount(&mut self, name: &'static str) {
        let origin = Origin::new(self.fresh()).expect("non-zero origin");
        let device = self.devices.get_mut(name).expect("device");
        let card = &mut device.card;
        if !device.sync || lineage::mount(card.lineage.as_ref(), &device.tag, !card.packs.is_empty()) != Mount::Start {
            return;
        }
        let (bytes, pack) = write_pack(origin, &card.cells);
        let lineage = match card.lineage {
            Some(lineage) if diff(card.cells.clone(), card.pack(lineage.fence())).is_empty() => {
                lineage.replace(device.tag, pack)
            }
            previous => {
                if previous.is_some_and(|lineage| lineage.handoffs().count() == HANDOFFS) {
                    self.dropped += 1;
                }
                Lineage::start(previous.as_ref(), device.tag, pack)
            }
        };
        card.packs.insert(origin, bytes);
        card.lineage = Some(lineage.expect("fresh origin"));
    }

    /// Adapter: an explicit Sync.
    pub fn sync(&mut self, name: &'static str) {
        if !self.devices[name].sync {
            return;
        }
        self.mount(name);
        let device = self.devices.get_mut(name).expect("device");
        let (tag, card) = (device.tag, &mut device.card);
        let Some(lineage) = card.lineage else {
            return; // Mount::Blocked
        };
        let mut handed_off = true;
        for handoff in lineage.handoffs() {
            let reading = diff(card.pack(&handoff.to), card.pack(&handoff.from));
            handed_off &= self.hub.write(&tag, Class::Native, handoff.from.origin(), &reading);
        }
        if handed_off {
            card.lineage = Some(lineage.without_handoffs());
        }
        let origin = lineage.origin();
        self.hub.write(&tag, Class::Legacy, origin, &card.pack(lineage.legacy()));
        self.hub.write(&tag, Class::Native, origin, &diff(card.cells.clone(), card.pack(lineage.fence())));
        self.hub.write(&tag, Class::Import, origin, &card.imports);
        // The merged view is derived; it never enters the card.
    }

    pub fn settle(&mut self, order: &[&'static str]) -> Cells {
        for name in order {
            self.sync(name);
        }
        self.hub.merged()
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.devices.keys().copied().collect()
    }

    /// Cells the Hub shows above what was really read.
    pub fn over(&self, merged: &Cells) -> Vec<(CellKey, u32, u32)> {
        merged
            .iter()
            .filter_map(|(key, value)| {
                let truth = self.truth.get(key).copied().unwrap_or(0);
                (*value > truth).then_some((*key, *value, truth))
            })
            .collect()
    }

    /// Cells (outside `skip`) the Hub shows differently from what was read.
    pub fn wrong(&self, merged: &Cells, skip: &[CellKey]) -> Vec<(CellKey, u32, u32)> {
        let keys: BTreeSet<_> = self.truth.keys().chain(merged.keys()).collect();
        keys.into_iter()
            .filter(|key| !skip.contains(key))
            .filter_map(|key| {
                let (shown, truth) = (merged.get(key).copied().unwrap_or(0), self.truth.get(key).copied().unwrap_or(0));
                (shown != truth).then_some((*key, shown, truth))
            })
            .collect()
    }
}
