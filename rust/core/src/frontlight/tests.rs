// SPDX-License-Identifier: MIT
extern crate std;
use super::*;
use crate::durable::{BlobRead, DurableWrite, StorageOpen};
use crate::wire::{fnv1a, put32};
use std::vec::Vec;

#[derive(Default)]
struct Nvs {
    slots: [Option<[u8; 20]>; 2],
    refuse_puts: bool,
}

impl Backend for Nvs {
    fn begin(&mut self, namespace: &str, readonly: bool) -> StorageOpen {
        assert_eq!(namespace, "newt_light");
        if readonly && self.slots == [None, None] { StorageOpen::Missing } else { StorageOpen::Opened }
    }
    fn end(&mut self) {}
    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead {
        match self.slots[usize::from(key == "slot1")] {
            None => BlobRead::Missing,
            Some(bytes) => {
                output.copy_from_slice(&bytes);
                BlobRead::Present(20)
            }
        }
    }
    fn put_bytes(&mut self, _: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        if self.refuse_puts {
            return 0;
        }
        self.slots[usize::from(key == "slot1")] = Some(bytes.try_into().unwrap());
        bytes.len()
    }
    fn readback_durable(&self) -> bool {
        true
    }
}

struct Lm3630a {
    capability: Capability,
    writes: Vec<Frontlight>,
    /// First Breath's bank writes: (ms, warm code).
    banks: Vec<(u32, u8)>,
    now: u32,
    refuse: bool,
    busy: bool,
}

impl Lm3630a {
    fn new(capability: Capability) -> Self {
        Self { capability, writes: Vec::new(), banks: Vec::new(), now: 0, refuse: false, busy: false }
    }
}

impl Light for Lm3630a {
    fn capability(&self) -> Capability {
        self.capability
    }
    fn apply(&mut self, light: Frontlight) -> bool {
        self.writes.push(light);
        !self.refuse
    }
    fn banks(&mut self, warm: u8, cool: u8) -> bool {
        assert_eq!(cool, 0, "First Breath drove the cool bank");
        assert!(!self.busy, "First Breath waited on a busy bus");
        self.banks.push((self.now, warm));
        !self.refuse
    }
    fn bus_free(&self) -> bool {
        !self.busy
    }
}

/// Run the loop's 1 ms ticks over `from..to`, as the welcome's run loop does.
fn breathe(runtime: &mut Runtime, light: &mut Lm3630a, from: u32, to: u32) {
    for now in from..to {
        light.now = now;
        runtime.breathe(now, light);
    }
}

/// An independently built NWTL record: magic, version 1, sequence, packed value, FNV-1a.
fn record(value: u32, sequence: u32) -> [u8; 20] {
    let mut bytes = [0; 20];
    bytes[..4].copy_from_slice(b"NWTL");
    put32(&mut bytes, 4, 1);
    put32(&mut bytes, 8, sequence);
    put32(&mut bytes, 12, value);
    let sum = fnv1a(&bytes[..16]);
    put32(&mut bytes, 16, sum);
    bytes
}

fn booted(nvs: &mut Nvs, light: &mut Lm3630a) -> Runtime {
    let mut runtime = Runtime::new();
    runtime.restore(nvs, light);
    runtime
}

const WARM_80: Frontlight = Frontlight::new(true, 80, 70);

#[test]
fn the_record_layout_is_pinned_and_every_out_of_range_value_is_damaged() {
    let mut encoded = [0; 20];
    assert!(FrontlightCodec::encode(WARM_80, 7, &mut encoded));
    assert_eq!(encoded, record(0x0046_5001, 7));
    assert_eq!(FrontlightCodec::decode(&record(0x0028_3c00, 1)), Some(Frontlight::DEFAULT));
    // Zero or >100 brightness, >100 warmth and any unknown bit.
    for value in [0x0028_0001, 0x0028_6501, 0x0065_3c01, 0x0028_3c03, 0x0128_3c01] {
        assert_eq!(FrontlightCodec::decode(&record(value, 1)), None, "{value:#x}");
    }
    let mut torn = record(0x0046_5001, 1);
    torn[12] ^= 1;
    assert_eq!(FrontlightCodec::decode(&torn), None);
    assert!(!FrontlightCodec::encode(Frontlight::new(true, 0, 40), 1, &mut encoded));
}

#[test]
fn a_cold_boot_shows_the_durable_choice_including_an_explicit_off() {
    let mut nvs = Nvs { slots: [Some(record(0x0046_5001, 3)), None], ..Nvs::default() };
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    assert_eq!(booted(&mut nvs, &mut light).saved(), WARM_80);
    assert_eq!(light.writes, [WARM_80]);

    // Off at 80/70 supersedes an older On record and keeps its level.
    nvs.slots[1] = Some(record(0x0046_5000, 4));
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    let saved = booted(&mut nvs, &mut light).saved();
    assert_eq!(saved, Frontlight::new(false, 80, 70));
    assert_eq!(light.writes, [saved]);
    assert!(!light.writes[0].lit());
}

#[test]
fn a_missing_or_damaged_record_is_off_at_sixty_forty() {
    let mut torn = record(0x0046_5001, 1);
    torn[19] ^= 1;
    for slots in [[None, None], [Some(torn), None]] {
        let mut nvs = Nvs { slots, ..Nvs::default() };
        let mut light = Lm3630a::new(Capability::DualBankWarmth);
        assert_eq!(booted(&mut nvs, &mut light).saved(), Frontlight::DEFAULT);
        assert_eq!(light.writes, [Frontlight::DEFAULT]);
        assert_eq!(nvs.slots, slots, "restore never repairs storage");
    }
    assert_eq!((Frontlight::DEFAULT.brightness(), Frontlight::DEFAULT.warmth()), (60, 40));
}

#[test]
fn a_confirmed_commit_publishes_and_survives_a_cold_boot() {
    let mut nvs = Nvs::default();
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    let mut runtime = booted(&mut nvs, &mut light);
    assert_eq!(runtime.commit(&mut nvs, WARM_80, &mut light), Commit::Saved);
    assert_eq!(runtime.saved(), WARM_80);
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    assert_eq!(booted(&mut nvs, &mut light).saved(), WARM_80);
}

#[test]
fn an_unconfirmed_commit_keeps_the_old_choice_published_and_shown() {
    let mut nvs = Nvs { slots: [Some(record(0x0046_5001, 1)), None], ..Nvs::default() };
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    let mut runtime = booted(&mut nvs, &mut light);
    runtime.preview(Frontlight::new(true, 20, 0), 0, &mut light);
    nvs.refuse_puts = true;
    assert_eq!(runtime.commit(&mut nvs, Frontlight::new(true, 20, 0), &mut light), Commit::Unconfirmed);
    assert_eq!(runtime.saved(), WARM_80);
    assert_eq!(light.writes.last(), Some(&WARM_80));
    assert_eq!(nvs.slots, [Some(record(0x0046_5001, 1)), None]);
}

#[test]
fn a_choice_replaces_a_damaged_or_unknown_record() {
    let mut torn = record(0x0046_5001, 1);
    torn[19] ^= 1;
    let mut foreign = record(0x0046_5001, 1);
    foreign[0] = b'X';
    let on = Some(record(0x0046_5001, 2));
    for (slots, restored) in [
        ([Some(torn), None], Frontlight::DEFAULT),
        ([Some(foreign), None], Frontlight::DEFAULT),
        ([Some(foreign), on], WARM_80),
    ] {
        let mut nvs = Nvs { slots, ..Nvs::default() };
        let mut light = Lm3630a::new(Capability::DualBankWarmth);
        let mut runtime = booted(&mut nvs, &mut light);
        assert_eq!(runtime.saved(), restored);
        let choice = Frontlight::new(true, 30, 20);
        assert_eq!(runtime.commit(&mut nvs, choice, &mut light), Commit::Saved, "{slots:?}");
        let mut light = Lm3630a::new(Capability::DualBankWarmth);
        assert_eq!(booted(&mut nvs, &mut light).saved(), choice);
    }
}

#[test]
fn zero_brightness_saves_off_with_the_last_nonzero_level() {
    let mut nvs = Nvs { slots: [Some(record(0x0046_5001, 1)), None], ..Nvs::default() };
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    let mut runtime = booted(&mut nvs, &mut light);
    assert_eq!(runtime.commit(&mut nvs, Frontlight::new(true, 0, 10), &mut light), Commit::Saved);
    assert_eq!(runtime.saved(), Frontlight::new(false, 80, 10));
}

#[test]
fn live_writes_are_rate_limited_and_the_latest_draft_lands() {
    let mut nvs = Nvs::default();
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    let mut runtime = booted(&mut nvs, &mut light);
    light.writes.clear();
    let step = |level| Frontlight::new(true, level, 40);
    runtime.preview(step(10), 1000, &mut light);
    runtime.preview(step(20), 1010, &mut light);
    runtime.preview(step(30), 1020, &mut light);
    runtime.poll(1039, &mut light);
    assert_eq!(light.writes, [step(10)]);
    runtime.poll(1040, &mut light);
    runtime.poll(1100, &mut light);
    assert_eq!(light.writes, [step(10), step(30)]);
    runtime.preview(step(30), 1200, &mut light);
    runtime.cancel(&mut light);
    assert_eq!(light.writes, [step(10), step(30), Frontlight::DEFAULT]);
}

#[test]
fn a_refused_write_is_retried_and_a_failed_probe_writes_nothing() {
    let mut nvs = Nvs { slots: [Some(record(0x0046_5001, 1)), None], ..Nvs::default() };
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    light.refuse = true;
    let mut runtime = booted(&mut nvs, &mut light);
    light.refuse = false;
    assert!(runtime.pending(), "a refused restore was dropped");
    runtime.poll(0, &mut light);
    assert!(!runtime.pending(), "a shown light still asks for the clock");
    runtime.poll(1, &mut light);
    assert_eq!(light.writes, [WARM_80, WARM_80], "a refused boot restore stayed dark");

    // A refused rollback after an unconfirmed save is retried too.
    runtime.preview(Frontlight::new(true, 20, 0), 50, &mut light);
    nvs.refuse_puts = true;
    light.refuse = true;
    assert_eq!(runtime.commit(&mut nvs, Frontlight::new(true, 20, 0), &mut light), Commit::Unconfirmed);
    light.refuse = false;
    let refused = light.writes.len();
    runtime.poll(90, &mut light);
    assert_eq!(light.writes[refused..], [WARM_80], "the unsaved draft stayed lit");
    assert!(!runtime.pending());
    nvs.refuse_puts = false;

    // A refused live write is retried once the interval elapses.
    light.writes.clear();
    light.refuse = true;
    runtime.preview(Frontlight::new(true, 30, 0), 1000, &mut light);
    light.refuse = false;
    runtime.poll(1039, &mut light);
    runtime.poll(1040, &mut light);
    assert_eq!(light.writes, [Frontlight::new(true, 30, 0), Frontlight::new(true, 30, 0)]);

    let mut absent = Lm3630a::new(Capability::None);
    let mut runtime = booted(&mut nvs, &mut absent);
    runtime.preview(Frontlight::new(true, 5, 5), 0, &mut absent);
    assert_eq!(runtime.commit(&mut nvs, Frontlight::new(true, 5, 5), &mut absent), Commit::Saved);
    assert!(absent.writes.is_empty());
}

#[test]
fn first_breath_plays_two_breaths_over_an_unlit_choice_and_lands_on_it() {
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    let mut runtime = booted(&mut Nvs::default(), &mut light);
    runtime.arm_breath();
    assert!(runtime.breathing());
    breathe(&mut runtime, &mut light, 5000, 5000 + first_breath::DURATION_MS + 100);
    assert!(!runtime.breathing());

    let peak = |range: core::ops::Range<u32>| light.banks.iter()
        .filter(|(at, _)| range.contains(&(at - 5000))).map(|&(_, code)| code).max().unwrap();
    assert_eq!(peak(0..1600), 104);
    assert_eq!(peak(1600..first_breath::DURATION_MS), 152);
    assert!(light.banks.windows(2).all(|pair| pair[1].0 - pair[0].0 >= first_breath::FRAME_MS));
    assert!(light.banks.iter().all(|&(at, _)| at < 5000 + first_breath::DURATION_MS));
    assert_eq!(light.banks.last().map(|&(_, code)| code), Some(0));
    // The breath leaves the published Off choice shown, without a pending retry.
    assert_eq!(light.writes, [Frontlight::DEFAULT, Frontlight::DEFAULT]);
    assert!(!runtime.pending());
    let frames = light.banks.len();
    breathe(&mut runtime, &mut light, 9000, 14000);
    assert_eq!(light.banks.len(), frames, "First Breath played twice");
}

#[test]
fn an_armed_breath_waits_out_a_busy_bus_and_then_plays_whole() {
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    let mut runtime = booted(&mut Nvs::default(), &mut light);
    runtime.arm_breath();
    light.busy = true;
    breathe(&mut runtime, &mut light, 0, 900);
    assert!(runtime.breathing() && light.banks.is_empty());
    light.busy = false;
    breathe(&mut runtime, &mut light, 900, 900 + first_breath::DURATION_MS + 100);
    assert!(!runtime.breathing());
    let peak = |range: core::ops::Range<u32>| light.banks.iter()
        .filter(|(at, _)| range.contains(&(at - 900))).map(|&(_, code)| code).max().unwrap();
    assert_eq!((peak(0..1600), peak(1600..first_breath::DURATION_MS)), (104, 152));

    // An input while it waits ends it without touching the light.
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    let mut runtime = booted(&mut Nvs::default(), &mut light);
    runtime.arm_breath();
    light.busy = true;
    breathe(&mut runtime, &mut light, 0, 500);
    runtime.end_breath(&mut light);
    assert!(!runtime.breathing());
    assert_eq!(light.writes, [Frontlight::DEFAULT]);
}

#[test]
fn ending_first_breath_mid_breath_shows_the_published_choice_at_once() {
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    let mut runtime = booted(&mut Nvs::default(), &mut light);
    runtime.arm_breath();
    breathe(&mut runtime, &mut light, 0, 700);
    assert!(light.banks.last().unwrap().1 > 50);
    runtime.end_breath(&mut light);
    assert!(!runtime.breathing());
    assert_eq!(light.writes.last(), Some(&Frontlight::DEFAULT));
    let frames = light.banks.len();
    breathe(&mut runtime, &mut light, 700, 5000);
    assert_eq!(light.banks.len(), frames);

    // Ending an armed breath that never lit writes nothing.
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    let mut runtime = booted(&mut Nvs::default(), &mut light);
    runtime.arm_breath();
    runtime.end_breath(&mut light);
    assert_eq!(light.writes, [Frontlight::DEFAULT]);
}

#[test]
fn a_choice_written_mid_breath_ends_it() {
    let mut nvs = Nvs::default();
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    let mut runtime = booted(&mut nvs, &mut light);
    runtime.arm_breath();
    breathe(&mut runtime, &mut light, 0, 500);
    let draft = Frontlight::new(true, 30, 40);
    runtime.preview(draft, 500, &mut light);
    assert!(!runtime.breathing());
    assert_eq!(light.writes.last(), Some(&draft));
    let frames = light.banks.len();
    breathe(&mut runtime, &mut light, 500, 5000);
    assert_eq!(light.banks.len(), frames);
}

#[test]
fn a_refused_landing_is_retried_by_poll() {
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    let mut runtime = booted(&mut Nvs::default(), &mut light);
    runtime.arm_breath();
    breathe(&mut runtime, &mut light, 0, 1000);
    light.refuse = true;
    runtime.end_breath(&mut light);
    assert!(runtime.pending(), "a refused landing left the breath's light on");
    light.refuse = false;
    runtime.poll(1001, &mut light);
    assert!(!runtime.pending());
    assert_eq!(light.writes.last(), Some(&Frontlight::DEFAULT));
}

#[test]
fn first_breath_never_plays_over_a_lit_choice_or_without_a_warm_bank() {
    let mut nvs = Nvs { slots: [Some(record(0x0046_5001, 1)), None], ..Nvs::default() };
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    let mut runtime = booted(&mut nvs, &mut light);
    runtime.arm_breath();
    assert!(!runtime.breathing(), "First Breath would dim the reader's lit choice");
    for capability in [Capability::None, Capability::BrightnessOnly] {
        let mut light = Lm3630a::new(capability);
        let mut runtime = booted(&mut Nvs::default(), &mut light);
        runtime.arm_breath();
        breathe(&mut runtime, &mut light, 0, 5000);
        assert!(light.banks.is_empty(), "{capability:?}");
    }
}

#[test]
fn sleep_darkens_any_state_keeps_the_choice_and_relights_when_abandoned() {
    let dark = Frontlight::new(false, 80, 70);
    let mut nvs = Nvs { slots: [Some(record(0x0046_5001, 3)), None], ..Nvs::default() };
    let slots = nvs.slots;
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    let mut runtime = booted(&mut nvs, &mut light);
    // An unsaved draft, shown or still held back, neither lands nor becomes the choice.
    runtime.preview(Frontlight::new(true, 10, 70), 0, &mut light);
    runtime.preview(Frontlight::new(true, 20, 70), 1, &mut light);
    runtime.darken(&mut light);
    assert_eq!(light.writes.last(), Some(&dark));
    assert!(!runtime.pending(), "a held draft would relight the sleeping page");
    assert_eq!(runtime.saved(), WARM_80);
    runtime.cancel(&mut light);
    assert_eq!(light.writes.last(), Some(&WARM_80));

    // The wake boot has only the record.
    runtime.darken(&mut light);
    assert_eq!(nvs.slots, slots);
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    booted(&mut nvs, &mut light);
    assert_eq!(light.writes, [WARM_80]);

    // First Breath ends; an Off choice stays dark when sleep is abandoned.
    let mut light = Lm3630a::new(Capability::DualBankWarmth);
    let mut runtime = booted(&mut Nvs::default(), &mut light);
    runtime.arm_breath();
    breathe(&mut runtime, &mut light, 0, 500);
    runtime.darken(&mut light);
    assert!(!runtime.breathing());
    assert_eq!(light.writes.last(), Some(&Frontlight::DEFAULT));
    let writes = light.writes.len();
    runtime.cancel(&mut light);
    assert_eq!(light.writes.len(), writes);
}
