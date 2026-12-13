// SPDX-License-Identifier: MIT
//! firmware/chapter_identity_record.h: one checked three-slot snapshot.
use super::IdentityStorage;
use newt_core::{cache_names::identity::{self, Key}, progress::Locator,
    progress_store::PeerLocators, wire::{get32, put32}};
use newt_reader_navigation::{Section, TITLE_BYTES};

pub const BYTES: usize = 60 + TITLE_BYTES;
const KEY_BYTES: usize = core::mem::size_of::<Key>();
const LOAD_STATUS: usize = KEY_BYTES + BYTES;
pub const LOAD_SCRATCH_BYTES: usize = LOAD_STATUS + 5;
const SNAPSHOT_STATE: usize = KEY_BYTES + 3 * BYTES;
const FAILED: usize = SNAPSHOT_STATE + 3;
const NEXT_GENERATION: usize = FAILED + 1;
const STOP_STATE: usize = NEXT_GENERATION + 4;
pub const CHECKPOINT_SCRATCH_BYTES: usize = STOP_STATE + core::mem::size_of::<Option<&'static dyn Fn() -> bool>>();
const POLICY: u32 = 1;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IdentityLoad { Found, Missing, Degraded }

pub struct Record<'a, S: IdentityStorage + ?Sized> {
    store: &'a mut S,
    scratch: &'a mut [u8],
}
impl<'a, S: IdentityStorage + ?Sized> Record<'a, S> {
    pub fn new(store: &'a mut S, scratch: &'a mut [u8]) -> Option<Self> {
        if scratch.len() < LOAD_SCRATCH_BYTES { return None; }
        scratch[LOAD_STATUS] = 0;
        Some(Self { store, scratch })
    }
    pub fn load_for(&mut self, digest: &[u8; 32], at: Locator, label: &mut [u8; TITLE_BYTES]) -> IdentityLoad {
        self.scratch[LOAD_STATUS] = 0;
        let mut chosen = false;
        let mut generation = 0;
        for slot in 0..3 {
            if self.read_record(digest, slot) && at_place(self.cold(), at) && valid(self.cold(), digest)
                && get32(self.cold(), 56) >= generation {
                chosen = true;
                generation = get32(self.cold(), 56);
                let length = get32(self.cold(), 20) as usize;
                label[..length + 1].copy_from_slice(&self.cold()[60..60 + length + 1]);
            }
        }
        if self.scratch[LOAD_STATUS] != 0 {
            label.fill(0);
            return IdentityLoad::Degraded;
        }
        if !chosen {
            label.fill(0);
            return IdentityLoad::Missing;
        }
        IdentityLoad::Found
    }
    fn cold(&self) -> &[u8] { &self.scratch[KEY_BYTES..KEY_BYTES + BYTES] }
    fn key(&mut self, digest: &[u8; 32], slot: usize) {
        if let Some(key) = self.scratch.first_chunk_mut::<KEY_BYTES>() {
            identity::make(digest, slot as u32, key);
        }
    }
    fn read_record(&mut self, digest: &[u8; 32], slot: usize) -> bool {
        self.key(digest, slot);
        let (key, rest) = self.scratch.split_at_mut(KEY_BYTES);
        let mut uncertain = false;
        let found = self.store.inspect_identity(key, &mut rest[..BYTES], &mut uncertain);
        if uncertain { rest[BYTES] = 1; }
        found
    }
    fn record(&self, slot: usize) -> &[u8] {
        &self.scratch[KEY_BYTES + slot * BYTES..KEY_BYTES + (slot + 1) * BYTES]
    }
    #[inline(never)]
    fn find_snapshot(&self, at: Locator) -> Option<usize> {
        let mut chosen = None;
        let mut generation = 0;
        for slot in 0..3 {
            let record = self.record(slot);
            if self.scratch[SNAPSHOT_STATE + slot] != 0 && at_place(record, at)
                && get32(record, 56) >= generation {
                chosen = Some(slot);
                generation = get32(record, 56);
            }
        }
        chosen
    }
    #[inline(never)]
    fn inspect_slot(&mut self, digest: &[u8; 32], slot: usize, newest: &mut u32) -> bool {
        self.key(digest, slot);
        let (key, rest) = self.scratch.split_at_mut(KEY_BYTES);
        let record = &mut rest[slot * BYTES..(slot + 1) * BYTES];
        let mut uncertain = false;
        let found = self.store.inspect_identity(key, record, &mut uncertain);
        if uncertain { return false; }
        let usable = found && valid(record, digest);
        if usable { *newest = (*newest).max(get32(record, 56)); }
        self.scratch[SNAPSHOT_STATE + slot] = u8::from(usable);
        true
    }
    pub fn prepare_checkpoint<'label>(&mut self, digest: &[u8; 32], at: Locator, section: Section<'_>,
        peers: &PeerLocators, section_at: &mut dyn FnMut(Locator) -> Section<'label>, stop: &dyn Fn() -> bool,
    ) -> bool {
        if self.scratch.len() < CHECKPOINT_SCRATCH_BYTES { return false; }
        self.scratch[FAILED] = 0;
        let mut newest = 0;
        self.scratch[SNAPSHOT_STATE + 2] = 0;
        for slot in 0..2 {
            if stop() || !self.inspect_slot(digest, slot, &mut newest) { return false; }
        }
        let Some(next) = newest.checked_add(1) else { return false; };
        put32(self.scratch, NEXT_GENERATION, next);
        for slot in 0..2 {
            if peers.present & (1 << slot) != 0 {
                if stop() { return false; }
                self.bind_peer(digest, slot, peers.slots[slot], section_at, stop);
                if self.scratch[FAILED] != 0 || stop() { return false; }
            }
        }
        if stop() { return false; }
        // Home searches all three slots. The freshly bound peer already
        // describes this place unless the live label supersedes it; only
        // inspect fallback slot 2 when the peers do not already cover it.
        let label = cstr(section.label);
        for check_fallback in [false, true] {
            if check_fallback {
                if !self.inspect_slot(digest, 2, &mut newest) { return false; }
                let Some(next) = newest.checked_add(1) else { return false; };
                put32(self.scratch, NEXT_GENERATION, next);
            }
            if let Some(latest) = self.find_snapshot(at)
                && (label.is_empty() || cstr(&self.record(latest)[60..]) == label)
            { return true; }
        }
        if stop() { return false; }
        self.save_slot(digest, 2, at, section)
    }
    fn bind_peer<'label>(&mut self, digest: &[u8; 32], slot: usize, at: Locator,
        section_at: &mut dyn FnMut(Locator) -> Section<'label>, stop: &dyn Fn() -> bool,
    ) {
        if let Some(source) = self.find_snapshot(at) {
            if self.scratch[SNAPSHOT_STATE + slot] != 0 && self.record(slot) == self.record(source) { return; }
            if stop() { return; }
            self.scratch.copy_within(KEY_BYTES + source * BYTES..KEY_BYTES + (source + 1) * BYTES,
                KEY_BYTES + slot * BYTES);
            self.write_snapshot(digest, slot);
        } else {
            let section = section_at(at);
            if !stop() { self.save_slot(digest, slot, at, section); }
        }
    }
    fn save_slot(&mut self, digest: &[u8; 32], slot: usize, at: Locator, section: Section<'_>) -> bool {
        let generation = get32(self.scratch, NEXT_GENERATION);
        let label = cstr(section.label);
        if slot >= 3 || label.is_empty() || label.len() >= TITLE_BYTES { return false; }
        let record = &mut self.scratch[KEY_BYTES + slot * BYTES..KEY_BYTES + (slot + 1) * BYTES];
        record.fill(0);
        record[60..60 + label.len()].copy_from_slice(label);
        record[..8].copy_from_slice(b"NTCI0002");
        put32(record, 8, POLICY); put32(record, 12, at.spine); put32(record, 16, at.character);
        put32(record, 20, label.len() as u32); put32(record, 56, generation);
        record[24..56].copy_from_slice(digest);
        self.write_snapshot(digest, slot)
    }
    fn write_snapshot(&mut self, digest: &[u8; 32], slot: usize) -> bool {
        if self.scratch[FAILED] != 0 { return false; }
        self.key(digest, slot);
        let good = self.store.begin_write(&self.scratch[..KEY_BYTES])
            && self.store.write(&self.scratch[KEY_BYTES + slot * BYTES..KEY_BYTES + (slot + 1) * BYTES])
            && self.store.end_write();
        self.scratch[SNAPSHOT_STATE + slot] = u8::from(good);
        if !good && !self.store.remove(&self.scratch[..KEY_BYTES]) { self.scratch[FAILED] = 1; }
        good
    }
}
fn cstr(bytes: &[u8]) -> &[u8] { &bytes[..bytes.iter().position(|&byte| byte == 0).unwrap_or(bytes.len())] }
fn at_place(record: &[u8], at: Locator) -> bool {
    get32(record, 12) == at.spine && get32(record, 16) == at.character
}
fn valid(record: &[u8], digest: &[u8; 32]) -> bool {
    let length = get32(record, 20) as usize;
    if &record[..8] != b"NTCI0002" || get32(record, 8) != POLICY || get32(record, 56) == 0
        || &record[24..56] != digest
        || length == 0 || length >= TITLE_BYTES { return false; }
    let label = &record[60..60 + length];
    !label.contains(&0) && core::str::from_utf8(label).is_ok()
        && record[60 + length..].iter().all(|&byte| byte == 0)
}
