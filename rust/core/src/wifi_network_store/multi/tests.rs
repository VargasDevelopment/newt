// SPDX-License-Identifier: MIT
//! Focused unit tests for the 8-network Wi-Fi store, two-key isolation,
//! disposable hint, stage-before-commit, mirrored tombstones, and fault injection.
#![forbid(unsafe_code)]

extern crate alloc;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::ffi::CString;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::durable::{Backend, BlobRead, DurableWrite, Load, SLOT_KEYS, StorageOpen};
use crate::wire::{fnv1a, get32, put32};
use super::super::hint::{
    HINT_BYTES, HINT_MAGIC, HINT_VERSION, WifiHint, WifiHintCodec, WifiHintTarget,
    load_wifi_hint, save_wifi_hint,
};
use super::super::workflow::{
    self, Cipher, KEY_NAME, KEY_NAMESPACE, KeyBackend, KeyRegion, NativeWipe, Random, RecordLoad,
    ScopedSecrets, Secret, WifiChoice, WifiCommit, Work,
};
use super::super::{BYTES, NAME_BYTES, NAMESPACE, PASSWORD_BYTES, PLAIN_BYTES, WifiNetworkCodec};
use super::ops::*;
use super::*;

pub(super) struct TestWipe;
impl NativeWipe for TestWipe {
    fn wipe(&self, bytes: &mut [u8]) { bytes.fill(0); }
}

pub(super) struct TestSecret<const N: usize> { pub(super) buf: [u8; N], pub(super) len: usize }
impl<const N: usize> TestSecret<N> {
    pub(super) fn new(data: &[u8]) -> Self {
        let mut s = Self { buf: [0; N], len: data.len() };
        s.buf[..data.len()].copy_from_slice(data);
        s
    }
    pub(super) fn empty() -> Self { Self { buf: [0; N], len: 0 } }
}
impl<const N: usize> Secret<N> for TestSecret<N> {
    fn size(&self) -> usize { self.len }
    fn bytes(&self) -> &[u8; N] { &self.buf }
    fn clear(&mut self, wipe: &dyn NativeWipe) { wipe.wipe(&mut self.buf); self.len = 0; }
    fn fill(&mut self, size: usize, wipe: &dyn NativeWipe, source: &mut dyn FnMut(&mut [u8]) -> bool) -> bool {
        self.clear(wipe);
        if size > N || !source(&mut self.buf[..size]) { self.clear(wipe); return false; }
        self.len = size;
        true
    }
}

struct RegionSecret<'a> { bytes: &'a mut [u8; 32], length: &'a mut usize }
impl Secret<32> for RegionSecret<'_> {
    fn size(&self) -> usize { *self.length }
    fn bytes(&self) -> &[u8; 32] { self.bytes }
    fn clear(&mut self, wipe: &dyn NativeWipe) { wipe.wipe(self.bytes); *self.length = 0; }
    fn fill(&mut self, size: usize, wipe: &dyn NativeWipe, source: &mut dyn FnMut(&mut [u8]) -> bool) -> bool {
        self.clear(wipe);
        if size > 32 || !source(&mut self.bytes[..size]) { self.clear(wipe); return false; }
        *self.length = size;
        true
    }
}

pub(super) struct TestScopes;
impl ScopedSecrets for TestScopes {
    fn with_key(&self, region: KeyRegion<'_>, wipe: &dyn NativeWipe, body: &mut dyn FnMut(&mut dyn Secret<32>)) {
        wipe.wipe(region.bytes);
        *region.length = 0;
        let mut secret = RegionSecret { bytes: region.bytes, length: region.length };
        body(&mut secret);
        secret.clear(wipe);
    }
}

pub(super) struct TestRandom(pub(super) u32);
impl Random for TestRandom {
    fn fill(&mut self, bytes: &mut [u8]) -> bool {
        for b in bytes.iter_mut() {
            self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = ((self.0 >> 24) as u8) | 1;
        }
        true
    }
}

pub(super) struct AuthCipher;
impl AuthCipher {
    fn stream(key: &[u8; 32], nonce: &[u8; 12], header: &[u8; 12], out: &mut [u8; PLAIN_BYTES]) {
        let mut seed = fnv1a(key) ^ fnv1a(nonce).rotate_left(7) ^ fnv1a(header).rotate_left(13);
        for (i, b) in out.iter_mut().enumerate() {
            seed = seed.wrapping_mul(16777619) ^ (i as u32) ^ u32::from(key[i % 32]);
            *b = (seed >> 16) as u8;
        }
    }
    fn compute_tag(key: &[u8; 32], nonce: &[u8; 12], header: &[u8; 12], cipher: &[u8; PLAIN_BYTES]) -> [u8; 16] {
        let mut tag = [0u8; 16];
        for lane in 0..4u32 {
            let mut h = 2166136261u32 ^ lane.wrapping_mul(0x9e37_79b9);
            for slice in [&key[..], &nonce[..], &header[..], &cipher[..]] {
                for &b in slice { h = (h ^ u32::from(b)).wrapping_mul(16777619); }
            }
            put32(&mut tag, (lane as usize) * 4, h);
        }
        tag
    }
}
impl Cipher for AuthCipher {
    fn seal(&mut self, key: &[u8; 32], nonce: &[u8; 12], header: &[u8; 12], plain: &[u8; PLAIN_BYTES], cipher: &mut [u8; PLAIN_BYTES], tag: &mut [u8; 16]) -> bool {
        let mut mask = [0u8; PLAIN_BYTES];
        Self::stream(key, nonce, header, &mut mask);
        for i in 0..PLAIN_BYTES { cipher[i] = plain[i] ^ mask[i]; }
        *tag = Self::compute_tag(key, nonce, header, cipher);
        true
    }
    fn open(&mut self, key: &[u8; 32], nonce: &[u8; 12], header: &[u8; 12], cipher: &[u8; PLAIN_BYTES], tag: &[u8; 16], plain: &mut [u8; PLAIN_BYTES]) -> bool {
        if Self::compute_tag(key, nonce, header, cipher) != *tag { return false; }
        let mut mask = [0u8; PLAIN_BYTES];
        Self::stream(key, nonce, header, &mut mask);
        for i in 0..PLAIN_BYTES { plain[i] = cipher[i] ^ mask[i]; }
        true
    }
}

pub(super) struct MemStore {
    pub(super) mounted: bool,
    pub(super) session: u64,
    pub(super) durable: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    pub(super) buffered: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    pub(super) damaged_files: BTreeSet<String>,
    pub(super) init_empty_files: BTreeSet<String>,
    pub(super) open: Option<(String, bool)>,
    pub(super) writes: u32,
    pub(super) is_buffered: bool,
    pub(super) fail_put_at: Option<u32>,
    pub(super) fail_read_key_once: Option<String>,
    pub(super) fail_open_ns: Option<String>,
    pub(super) fail_erase_key: Option<String>,
    pub(super) put_calls: u32,
}

impl Default for MemStore {
    fn default() -> Self {
        Self {
            mounted: true,
            session: 1,
            durable: BTreeMap::new(),
            buffered: BTreeMap::new(),
            damaged_files: BTreeSet::new(),
            init_empty_files: BTreeSet::new(),
            open: None,
            writes: 0,
            is_buffered: false,
            fail_put_at: None,
            fail_read_key_once: None,
            fail_open_ns: None,
            fail_erase_key: None,
            put_calls: 0,
        }
    }
}

impl MemStore {
    pub(super) fn power_cut(&mut self) {
        self.buffered = self.durable.clone();
        self.is_buffered = false;
        self.open = None;
    }

    pub(super) fn insert_durable(&mut self, ns: &str, key: &str, bytes: &[u8]) {
        self.durable.entry(ns.to_string()).or_default().insert(key.to_string(), bytes.to_vec());
        self.buffered.entry(ns.to_string()).or_default().insert(key.to_string(), bytes.to_vec());
    }

    pub(super) fn get_durable(&self, ns: &str, key: &str) -> Option<&Vec<u8>> {
        self.durable.get(ns).and_then(|m| m.get(key))
    }
}

impl Backend for MemStore {
    fn begin(&mut self, namespace: &str, readonly: bool) -> StorageOpen {
        self.open = None;
        if !self.mounted {
            return if readonly { StorageOpen::Missing } else { StorageOpen::Failed };
        }
        if self.fail_open_ns.as_deref() == Some(namespace) {
            return StorageOpen::Failed;
        }
        if self.damaged_files.contains(namespace) && readonly {
            return StorageOpen::Missing;
        }
        if readonly && !self.buffered.contains_key(namespace) {
            return StorageOpen::Missing;
        }
        if !readonly {
            self.buffered.entry(namespace.to_string()).or_default();
        }
        self.open = Some((namespace.to_string(), readonly));
        StorageOpen::Opened
    }
    fn end(&mut self) { self.open = None; }
    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead {
        let Some((ns, _)) = self.open.as_ref() else { return BlobRead::Failed; };
        if self.fail_read_key_once.as_deref() == Some(key) {
            self.fail_read_key_once = None;
            return BlobRead::Failed;
        }
        let Some(bytes) = self.buffered.get(ns).and_then(|m| m.get(key)) else {
            return BlobRead::Missing;
        };
        if bytes.len() == output.len() { output.copy_from_slice(bytes); }
        BlobRead::Present(bytes.len())
    }
    fn put_bytes(&mut self, _permit: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        let Some((ns, false)) = self.open.clone() else { return 0; };
        self.put_calls += 1;
        if self.fail_put_at == Some(self.put_calls) {
            return 0;
        }
        self.writes += 1;
        self.buffered.entry(ns.clone()).or_default().insert(key.to_string(), bytes.to_vec());
        self.durable.entry(ns).or_default().insert(key.to_string(), bytes.to_vec());
        self.is_buffered = false;
        bytes.len()
    }
    fn readback_durable(&self) -> bool { !self.is_buffered }
}

impl WifiCardBackend for MemStore {
    fn card_session(&mut self) -> Option<u64> {
        self.mounted.then_some(self.session)
    }
    fn namespace_absent(&mut self, namespace: &str) -> bool {
        self.mounted
            && !self.damaged_files.contains(namespace)
            && !self.init_empty_files.contains(namespace)
            && !self.buffered.contains_key(namespace)
            && !self.durable.contains_key(namespace)
    }
    fn namespace_initialized_empty(&mut self, namespace: &str) -> bool {
        self.mounted && self.init_empty_files.contains(namespace)
    }
    fn active_copies_all_zero(&mut self) -> bool {
        let Some((ns, _)) = self.open.as_ref() else { return false; };
        self.mounted && !self.damaged_files.contains(ns)
    }
}

struct LegacyKeyPort<'a>(&'a mut MemStore);
impl KeyBackend for LegacyKeyPort<'_> {
    fn backend(&mut self) -> &mut dyn Backend { self.0 }
    fn erase_key(&mut self) -> bool {
        let Some((ns, false)) = self.0.open.clone() else { return false; };
        if ns != KEY_NAMESPACE { return false; }
        if let Some(m) = self.0.durable.get_mut(&ns) { m.remove(KEY_NAME); }
        if let Some(m) = self.0.buffered.get_mut(&ns) { m.remove(KEY_NAME); }
        true
    }
}

pub(super) struct MultiKeyPort<'a>(pub(super) &'a mut MemStore);
impl MultiWifiKeyBackend for MultiKeyPort<'_> {
    fn backend(&mut self) -> &mut dyn Backend { self.0 }
    fn erase_named_key(&mut self, key_name: &str) -> bool {
        let Some((ns, false)) = self.0.open.clone() else { return false; };
        if ns != KEY_NAMESPACE || (key_name != KEY_NAME && key_name != EXTRA_KEY_NAME) { return false; }
        if self.0.fail_erase_key.as_deref() == Some(key_name) { return false; }
        if let Some(m) = self.0.durable.get_mut(&ns) { m.remove(key_name); }
        if let Some(m) = self.0.buffered.get_mut(&ns) { m.remove(key_name); }
        true
    }
}

pub(super) struct WorkBuf {
    key: [u8; 32],
    observed: [u8; 32],
    readback: [u8; 32],
    plain: [u8; PLAIN_BYTES],
    key_len: usize,
    obs_len: usize,
}
impl WorkBuf {
    pub(super) fn new() -> Self {
        Self { key: [0; 32], observed: [0; 32], readback: [0; 32], plain: [0; PLAIN_BYTES], key_len: 0, obs_len: 0 }
    }
    pub(super) fn run<R>(&mut self, f: impl FnOnce(&mut Work<'_>) -> R) -> R {
        let r = f(&mut Work {
            key: KeyRegion { bytes: &mut self.key, length: &mut self.key_len },
            observed: KeyRegion { bytes: &mut self.observed, length: &mut self.obs_len },
            readback: &mut self.readback,
            plain: &mut self.plain,
        });
        assert_eq!((self.key, self.observed, self.readback, self.plain), ([0; 32], [0; 32], [0; 32], [0; PLAIN_BYTES]));
        assert_eq!((self.key_len, self.obs_len), (0, 0));
        r
    }
}

pub(super) fn add_network(card: &mut MemStore, nvs: &mut MemStore, rng: &mut TestRandom, ssid: &[u8], pass: &[u8]) -> StagedWifiNetwork {
    let mut keys = MultiKeyPort(nvs);
    let mut cipher = AuthCipher;
    let pw = TestSecret::<PASSWORD_BYTES>::new(pass);
    let mut staged = None;
    let mut wb = WorkBuf::new();
    let res = wb.run(|w| stage_wifi_network(card, &mut keys, &mut cipher, rng, &TestScopes, &TestWipe, ssid, &pw, w, &mut staged));
    assert!(res.is_ok(), "stage failed: {res:?}");
    let cand = staged.expect("staged candidate");
    let commit = wb.run(|w| commit_staged_wifi_network(card, &mut keys, &mut cipher, &TestScopes, &TestWipe, &cand, w));
    assert_eq!(commit, WifiCommit::Saved);
    cand
}

#[test]
fn v017_index0_zero_write_upgrade_and_legacy_forget_isolates_extras() {
    let mut card = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(1);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    let legacy_ssid = CString::new("HomeV1").unwrap();
    let legacy_pw = TestSecret::<PASSWORD_BYTES>::new(b"v017-secret-pass");
    let mut choice = WifiChoice::default();
    let saved = wb.run(|w| {
        workflow::save_wifi_network(
            &mut card, &mut LegacyKeyPort(&mut nvs), &mut cipher, &mut rng,
            &TestScopes, &TestWipe, Some(&legacy_ssid), &legacy_pw, &mut choice, w,
        )
    });
    assert_eq!(saved.record, WifiCommit::Saved);
    assert_eq!(associated_for(WifiSlotIndex::FIRST, true), WifiNetworkCodec::associated(true));

    // Torn peer on slot 1 of v0.17.0 newt_net still restores with zero writes.
    let mut torn = card.get_durable(NAMESPACE, SLOT_KEYS[0]).unwrap().clone();
    torn[BYTES - 1] ^= 0xff;
    card.insert_durable(NAMESPACE, SLOT_KEYS[1], &torn);

    let (cw0, nw0) = (card.writes, nvs.writes);
    let mut restored_choice = WifiChoice::default();
    let mut restored_pw = TestSecret::<PASSWORD_BYTES>::empty();
    let pref = wb.run(|w| {
        restore_preferred_wifi_network(
            &mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe,
            &mut restored_choice, Some(&mut restored_pw), w,
        )
    });
    assert_eq!((pref.selected, pref.used_hint), (Some(WifiSlotIndex::FIRST), false));
    assert_eq!(&restored_choice.name[..6], b"HomeV1");
    assert_eq!(&restored_pw.bytes()[..restored_pw.size()], b"v017-secret-pass");
    assert_eq!((card.writes, nvs.writes), (cw0, nw0), "restore wrote storage");

    let primary_key_before = nvs.get_durable(KEY_NAMESPACE, KEY_NAME).unwrap().clone();
    for i in 1..8u8 {
        let name = alloc::format!("ExtraNet{i}");
        let pass = alloc::format!("extra-pass-{i}-long");
        assert_eq!(add_network(&mut card, &mut nvs, &mut rng, name.as_bytes(), pass.as_bytes()).index().as_u8(), i);
    }
    assert_eq!(nvs.get_durable(KEY_NAMESPACE, KEY_NAME).unwrap(), &primary_key_before);
    assert_ne!(nvs.get_durable(KEY_NAMESPACE, KEY_NAME).unwrap(), nvs.get_durable(KEY_NAMESPACE, EXTRA_KEY_NAME).unwrap());

    // Legacy v0.17.0 Forget erases ONLY newt_wifi/key & writes single-slot empty to newt_net.
    let mut legacy_choice = WifiChoice::default();
    let forgot = wb.run(|w| workflow::forget_wifi_network(&mut card, &mut LegacyKeyPort(&mut nvs), &TestScopes, &TestWipe, &mut legacy_choice, w));
    assert_eq!((forgot.record, forgot.key), (WifiCommit::Saved, WifiCommit::Saved));
    assert!(nvs.get_durable(KEY_NAMESPACE, KEY_NAME).is_none());
    assert!(nvs.get_durable(KEY_NAMESPACE, EXTRA_KEY_NAME).is_some());

    // Re-upgrade & cold boot: slot 0 is discovered as UnmirroredTombstone; all 7 extras survive!
    card.power_cut();
    nvs.power_cut();
    assert!(any_wifi_network_sealed(&mut card));
    let inv = wb.run(|w| scan_wifi_inventory(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, w));
    assert_eq!(inv.states[0], WifiSlotState::UnmirroredTombstone);
    assert_eq!(inv.usable_count(), 7);
    assert_eq!(repair_unmirrored_tombstones(&mut card), (1 << 0, 0));
    let inv2 = wb.run(|w| scan_wifi_inventory(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, w));
    assert_eq!(inv2.states[0], WifiSlotState::Empty);
    for i in 1..8u8 {
        let mut c = WifiChoice::default();
        let mut p = TestSecret::<PASSWORD_BYTES>::empty();
        let rep = wb.run(|w| restore_wifi_slot(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, WifiSlotIndex::new(i).unwrap(), &mut c, Some(&mut p), w));
        assert!(rep.opened, "extra slot {i} lost after legacy forget");
    }
}

#[test]
fn cross_slot_swap_rejected_by_version_and_per_index_aad() {
    let mut card = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(7);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    add_network(&mut card, &mut nvs, &mut rng, b"Primary", b"primary-password");
    add_network(&mut card, &mut nvs, &mut rng, b"SlotOne", b"slot-one-password");

    let slot1_bytes = card.get_durable("newt_net1", SLOT_KEYS[0]).unwrap().clone();
    card.insert_durable("newt_net2", SLOT_KEYS[0], &slot1_bytes);
    assert!(matches!(load_wifi_slot_raw(&mut card, WifiSlotIndex::new(2).unwrap()), Load::Failed));

    // Patch wire version word + FNV-1a: GCM AAD must still reject cross-slot swap!
    let mut patched = slot1_bytes;
    put32(&mut patched, 4, WifiSlotIndex::new(2).unwrap().version_word());
    let sum = fnv1a(&patched[..BYTES - 4]);
    put32(&mut patched, BYTES - 4, sum);
    card.insert_durable("newt_net2", SLOT_KEYS[0], &patched);

    let mut choice = WifiChoice::default();
    let mut pw = TestSecret::<PASSWORD_BYTES>::empty();
    let rep = wb.run(|w| restore_wifi_slot(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, WifiSlotIndex::new(2).unwrap(), &mut choice, Some(&mut pw), w));
    assert_eq!(rep.record, RecordLoad::Loaded);
    assert!(rep.network);
    assert!(!rep.opened, "cross-slot AAD bypass accepted patched slot-1 ciphertext at slot 2");
    assert!(!choice.saved && pw.size() == 0);
}

#[test]
fn mirrored_tombstone_prevents_revival_and_interrupted_forget_recovers_after_cold_boot() {
    let mut card = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(11);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    let s0 = add_network(&mut card, &mut nvs, &mut rng, b"Home", b"home-secret-pw");
    let s1 = add_network(&mut card, &mut nvs, &mut rng, b"Work", b"work-secret-pw");
    assert_eq!(save_wifi_hint(&mut card, WifiHintTarget { index: s1.index(), nonce: *s1.nonce() }), WifiCommit::Saved);

    // Interrupt Forget by SSID right on the 2nd mirror write (put_calls == 2):
    card.put_calls = 0;
    card.fail_put_at = Some(2);
    let interrupted = wb.run(|w| forget_wifi_ssid(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, b"Work", w));
    assert_eq!(interrupted.matched_mask, 1 << 1);
    assert_eq!(interrupted.unconfirmed_mask, 1 << 1);
    assert_eq!(interrupted.removed_mask, 0);

    // Cold boot: retry Forget by SSID must discover UnmirroredTombstone and finish mirroring!
    card.fail_put_at = None;
    card.power_cut();
    let inv = wb.run(|w| scan_wifi_inventory(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, w));
    assert_eq!(inv.states[1], WifiSlotState::UnmirroredTombstone);
    let retried = wb.run(|w| forget_wifi_ssid(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, b"Work", w));
    assert_eq!(retried.repaired_tombstone_mask, 1 << 1);
    assert!(slot_both_match_empty(&mut card, s1.index()));
    assert!(nvs.get_durable(KEY_NAMESPACE, EXTRA_KEY_NAME).is_some());
    assert_eq!(load_wifi_hint(&mut card), Load::Loaded(WifiHint::EMPTY));

    // Damage newest slot of newt_net1 -> peer still decodes as empty (no revival!).
    let b0 = card.get_durable("newt_net1", SLOT_KEYS[0]).unwrap().clone();
    let b1 = card.get_durable("newt_net1", SLOT_KEYS[1]).unwrap().clone();
    let newest_key = if get32(&b1, 8).wrapping_sub(get32(&b0, 8)) < 0x8000_0000 { SLOT_KEYS[1] } else { SLOT_KEYS[0] };
    let mut damaged = card.get_durable("newt_net1", newest_key).unwrap().clone();
    damaged[BYTES - 1] ^= 0x55;
    card.insert_durable("newt_net1", newest_key, &damaged);

    let mut choice = WifiChoice::default();
    let after = wb.run(|w| restore_wifi_slot(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, s1.index(), &mut choice, None, w));
    assert_eq!(after.record, RecordLoad::Loaded);
    assert!(!after.network && !after.opened, "damaged newest slot revived forgotten credentials");
    let r0 = wb.run(|w| restore_wifi_slot(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, s0.index(), &mut choice, None, w));
    assert!(r0.opened);
}

#[test]
fn buffered_unconfirmed_readback_is_never_reported_as_saved() {
    let mut card = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(19);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    let mut keys = MultiKeyPort(&mut nvs);
    let pw = TestSecret::<PASSWORD_BYTES>::new(b"buffered-secret-pw");
    let mut staged = None;
    wb.run(|w| stage_wifi_network(&mut card, &mut keys, &mut cipher, &mut rng, &TestScopes, &TestWipe, b"NetBuf", &pw, w, &mut staged)).unwrap();
    let cand = staged.take().unwrap();

    struct AlwaysBuffered(MemStore);
    impl Backend for AlwaysBuffered {
        fn begin(&mut self, ns: &str, ro: bool) -> StorageOpen { self.0.begin(ns, ro) }
        fn end(&mut self) { self.0.end() }
        fn read_blob(&mut self, k: &str, out: &mut [u8]) -> BlobRead { self.0.read_blob(k, out) }
        fn put_bytes(&mut self, _p: DurableWrite, k: &str, b: &[u8]) -> usize {
            let Some((ns, false)) = self.0.open.clone() else { return 0; };
            self.0.buffered.entry(ns).or_default().insert(k.to_string(), b.to_vec());
            self.0.is_buffered = true;
            0
        }
        fn readback_durable(&self) -> bool { false }
    }
    impl WifiCardBackend for AlwaysBuffered {
        fn card_session(&mut self) -> Option<u64> { self.0.card_session() }
        fn namespace_absent(&mut self, ns: &str) -> bool { self.0.namespace_absent(ns) }
        fn namespace_initialized_empty(&mut self, ns: &str) -> bool { self.0.namespace_initialized_empty(ns) }
        fn active_copies_all_zero(&mut self) -> bool { self.0.active_copies_all_zero() }
    }
    let mut buf_card = AlwaysBuffered(MemStore::default());
    let res = commit_wifi_slot_record(&mut buf_card, cand.index(), cand.sealed());
    assert_eq!(res, WifiCommit::Unconfirmed, "buffered unconfirmed read-back was accepted as Saved");
    buf_card.0.power_cut();
    assert!(matches!(load_wifi_slot_raw(&mut buf_card.0, cand.index()), Load::Empty));

    // Card removed after attempted write during verification must report Unconfirmed, NEVER NotSaved!
    struct DropAfterWrite(MemStore);
    impl Backend for DropAfterWrite {
        fn begin(&mut self, ns: &str, ro: bool) -> StorageOpen { self.0.begin(ns, ro) }
        fn end(&mut self) { self.0.end() }
        fn read_blob(&mut self, k: &str, out: &mut [u8]) -> BlobRead { self.0.read_blob(k, out) }
        fn put_bytes(&mut self, _p: DurableWrite, _k: &str, _b: &[u8]) -> usize {
            self.0.mounted = false; // card pulled mid-write; transaction closes reporting durable=true!
            0
        }
        fn readback_durable(&self) -> bool { true }
    }
    impl WifiCardBackend for DropAfterWrite {
        fn card_session(&mut self) -> Option<u64> { self.0.card_session() }
        fn namespace_absent(&mut self, ns: &str) -> bool { self.0.namespace_absent(ns) }
        fn namespace_initialized_empty(&mut self, ns: &str) -> bool { self.0.namespace_initialized_empty(ns) }
        fn active_copies_all_zero(&mut self) -> bool { self.0.active_copies_all_zero() }
    }
    let mut drop_card = DropAfterWrite(MemStore::default());
    assert_eq!(
        commit_wifi_slot_record(&mut drop_card, cand.index(), cand.sealed()),
        WifiCommit::Unconfirmed,
        "attempted write followed by card removal reported NotSaved instead of Unconfirmed"
    );
}

#[test]
fn upsert_stage_enforces_case_sensitivity_downgrade_and_commit_revalidation() {
    let mut card = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(29);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    // Case-sensitive exact raw SSID bytes.
    let s_upper = add_network(&mut card, &mut nvs, &mut rng, b"Home", b"upper-secret");
    let s_lower = add_network(&mut card, &mut nvs, &mut rng, b"home", b"lower-secret");
    assert_eq!((s_upper.index().as_u8(), s_lower.index().as_u8()), (0, 1));

    // Secured -> Open downgrade refused.
    let mut staged = None;
    let open_pw = TestSecret::<PASSWORD_BYTES>::empty();
    assert_eq!(
        wb.run(|w| stage_wifi_network(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &mut rng, &TestScopes, &TestWipe, b"Home", &open_pw, w, &mut staged)),
        Err(StageError::Refused(UpsertRefusal::SecurityDowngrade))
    );

    // Stage addition on card A (target slot 2 empty), then swap to card B where slot 2 is ALSO empty
    // but slot 1 holds a different network: commit must refuse before writing card B.
    let cand_pw = TestSecret::<PASSWORD_BYTES>::new(b"staged-cand-pw");
    let cw0 = card.writes;
    wb.run(|w| stage_wifi_network(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &mut rng, &TestScopes, &TestWipe, b"Cafe", &cand_pw, w, &mut staged)).unwrap();
    assert_eq!(card.writes, cw0, "staging must not write card");
    let cand = staged.take().unwrap();
    assert_eq!(cand.index().as_u8(), 2);
    assert!(!cand.sealed().cipher.windows(6).any(|w| w == b"staged"));

    let mut card_b = MemStore::default();
    add_network(&mut card_b, &mut nvs, &mut rng, b"OtherCard0", b"other-card-pw");
    let cb_writes = card_b.writes;
    assert_eq!(
        wb.run(|w| commit_staged_wifi_network(&mut card_b, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, &cand, w)),
        WifiCommit::NotSaved,
        "staged record committed onto swapped card B"
    );
    assert_eq!(card_b.writes, cb_writes, "commit wrote to swapped card B");

    // Key changed between stage and commit: refused BEFORE writing card A.
    let orig_extra = nvs.get_durable(KEY_NAMESPACE, EXTRA_KEY_NAME).unwrap().clone();
    let mut rotated = orig_extra.clone();
    rotated[0] ^= 0xff;
    nvs.insert_durable(KEY_NAMESPACE, EXTRA_KEY_NAME, &rotated);
    assert_eq!(
        wb.run(|w| commit_staged_wifi_network(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, &cand, w)),
        WifiCommit::NotSaved,
        "commit wrote card after key changed"
    );
    assert_eq!(card.writes, cw0);
}

#[test]
fn upsert_stage_blocks_incomplete_inventory_and_at_capacity() {
    let mut card = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(30);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    add_network(&mut card, &mut nvs, &mut rng, b"Home", b"upper-secret");
    add_network(&mut card, &mut nvs, &mut rng, b"home", b"lower-secret");

    // Transient read failure hiding secured slot 1 while slot 0 is empty must refuse open add of "home".
    let inv_pre = wb.run(|w| scan_wifi_inventory(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, w));
    assert_eq!(forget_wifi_slot(&mut card, &inv_pre.entries[0].unwrap()).record, WifiCommit::Saved);
    let mut staged = None;
    let open_pw = TestSecret::<PASSWORD_BYTES>::empty();
    card.fail_open_ns = Some("newt_net1".to_string());
    assert_eq!(
        wb.run(|w| stage_wifi_network(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &mut rng, &TestScopes, &TestWipe, b"home", &open_pw, w, &mut staged)),
        Err(StageError::Refused(UpsertRefusal::IncompleteInventory))
    );
    // Forget by SSID reports unreadable slot 1 in unresolved_mask.
    let f_unres = wb.run(|w| forget_wifi_ssid(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, b"home", w));
    assert_eq!(f_unres.unresolved_mask, 1 << 1);
    card.fail_open_ns = None;

    // Fill slots 0 and 2..=7 -> capacity 8/8 refuses 9th SSID.
    add_network(&mut card, &mut nvs, &mut rng, b"Home", b"upper-secret");
    for i in 2..8u8 {
        let name = alloc::format!("Net{i}");
        add_network(&mut card, &mut nvs, &mut rng, name.as_bytes(), b"password-1234");
    }
    let ninth_pw = TestSecret::<PASSWORD_BYTES>::new(b"ninth-password");
    assert_eq!(
        wb.run(|w| stage_wifi_network(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &mut rng, &TestScopes, &TestWipe, b"Ninth", &ninth_pw, w, &mut staged)),
        Err(StageError::Refused(UpsertRefusal::AtCapacity))
    );
}

#[test]
fn rollback_duplicate_ssid_prefers_index_zero_and_forgets_both() {
    let mut card = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(31);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    for i in 0..3u8 {
        let name = alloc::format!("Net{i}");
        add_network(&mut card, &mut nvs, &mut rng, name.as_bytes(), b"password-1234");
    }

    // Rollback edit creates duplicate SSID at slot 0 matching slot 2 ("Net2"):
    let dup_name = CString::new("Net2").unwrap();
    let dup_pw = TestSecret::<PASSWORD_BYTES>::new(b"rollback-net2-pw");
    let mut c = WifiChoice::default();
    wb.run(|w| workflow::save_wifi_network(&mut card, &mut LegacyKeyPort(&mut nvs), &mut cipher, &mut rng, &TestScopes, &TestWipe, Some(&dup_name), &dup_pw, &mut c, w));
    let mut emitted = Vec::new();
    let inv = wb.run(|w| enumerate_wifi_networks(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, w, |e| emitted.push(e)));
    assert!(!inv.entries[0].unwrap().duplicate_conflict() && inv.entries[2].unwrap().duplicate_conflict());

    // Hint pointing to duplicate slot 2 is rejected in favor of index 0; Forget by SSID removes BOTH.
    assert_eq!(save_wifi_hint(&mut card, WifiHintTarget { index: WifiSlotIndex::new(2).unwrap(), nonce: *inv.entries[2].unwrap().nonce() }), WifiCommit::Saved);
    let pref = wb.run(|w| restore_preferred_wifi_network(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, &mut c, None, w));
    assert_eq!((pref.selected, pref.used_hint), (Some(WifiSlotIndex::FIRST), false));
    let f = wb.run(|w| forget_wifi_ssid(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, b"Net2", w));
    assert_eq!((f.matched_mask, f.removed_mask, f.unresolved_mask), ((1 << 0) | (1 << 2), (1 << 0) | (1 << 2), 0));
}

#[test]
fn malformed_key_in_empty_group_is_refused_without_regeneration() {
    let mut card = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(61);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    // Populate ONLY slot 0 -> extra group (slots 1..=7) is 100% PROVEN EMPTY!
    add_network(&mut card, &mut nvs, &mut rng, b"PrimaryOnly", b"primary-secret");
    // Plant a malformed 16-byte blob in newt_wifi/extra.
    nvs.insert_durable(KEY_NAMESPACE, EXTRA_KEY_NAME, &[0xbb; 16]);
    let nvs_writes_before = nvs.writes;

    let pw = TestSecret::<PASSWORD_BYTES>::new(b"second-net-secret");
    let mut staged = None;
    let res = wb.run(|w| {
        stage_wifi_network(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &mut rng, &TestScopes, &TestWipe, b"SecondNet", &pw, w, &mut staged)
    });
    assert_eq!(res, Err(StageError::KeyMalformed), "malformed key must never be regenerated");
    assert_eq!(nvs.writes, nvs_writes_before, "malformed key must never be regenerated");
    assert_eq!(nvs.get_durable(KEY_NAMESPACE, EXTRA_KEY_NAME).unwrap().len(), 16);

    // Also test transient Failed read during inventory followed by Missing on second read:
    // staging MUST refuse instead of generating a key!
    nvs.durable.get_mut(KEY_NAMESPACE).unwrap().remove(EXTRA_KEY_NAME);
    nvs.buffered.get_mut(KEY_NAMESPACE).unwrap().remove(EXTRA_KEY_NAME);
    nvs.fail_read_key_once = Some(EXTRA_KEY_NAME.to_string());
    let fail_res = wb.run(|w| {
        stage_wifi_network(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &mut rng, &TestScopes, &TestWipe, b"SecondNet", &pw, w, &mut staged)
    });
    assert_eq!(fail_res, Err(StageError::KeyFailed), "transient key read failure must not regenerate");
    assert_eq!(nvs.writes, nvs_writes_before);
}

#[test]
fn hint_validation_and_mid_restore_card_swap_rejection() {
    let mut card = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(41);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    let s0 = add_network(&mut card, &mut nvs, &mut rng, b"Alpha", b"alpha-pass-123");
    let s1 = add_network(&mut card, &mut nvs, &mut rng, b"Beta", b"beta-pass-456");

    let mut raw_hint = [0u8; HINT_BYTES];
    assert!(WifiHintCodec::encode_bytes(WifiHint::some(s1.index(), *s1.nonce()), 1, &mut raw_hint));
    assert_eq!((get32(&raw_hint, 0), get32(&raw_hint, 4)), (HINT_MAGIC, HINT_VERSION));
    assert!(!raw_hint.windows(4).any(|w| w == b"Beta"));
    assert_eq!(save_wifi_hint(&mut card, WifiHintTarget { index: s1.index(), nonce: *s1.nonce() }), WifiCommit::Saved);

    let mut c = WifiChoice::default();
    let pref = wb.run(|w| restore_preferred_wifi_network(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, &mut c, None, w));
    assert_eq!((pref.selected, pref.used_hint), (Some(s1.index()), true));

    // Stale/forged nonce grants zero authority and falls back to index 0.
    let mut forged = *s1.nonce();
    forged[0] ^= 0xff;
    assert_eq!(save_wifi_hint(&mut card, WifiHintTarget { index: s1.index(), nonce: forged }), WifiCommit::Saved);
    let pref = wb.run(|w| restore_preferred_wifi_network(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, &mut c, None, w));
    assert_eq!((pref.selected, pref.used_hint), (Some(s0.index()), false));

    // Card swap between inventory and final restore inside restore_preferred_wifi_network
    // must reject mismatched credential and wipe choice + password.
    let mut swap_target = MemStore::default();
    let _other = add_network(&mut swap_target, &mut nvs, &mut rng, b"EvilSwap", b"evil-swap-pass");
    struct SwapOnFinalRead { first: MemStore, second: MemStore, slot0_opens: u32 }
    impl Backend for SwapOnFinalRead {
        fn begin(&mut self, ns: &str, ro: bool) -> StorageOpen {
            if ns == NAMESPACE { self.slot0_opens += 1; }
            if self.slot0_opens >= 2 && ns == NAMESPACE { self.second.begin(ns, ro) } else { self.first.begin(ns, ro) }
        }
        fn end(&mut self) { self.first.end(); self.second.end(); }
        fn read_blob(&mut self, k: &str, out: &mut [u8]) -> BlobRead {
            if self.slot0_opens >= 2 && self.second.open.is_some() { self.second.read_blob(k, out) } else { self.first.read_blob(k, out) }
        }
        fn put_bytes(&mut self, p: DurableWrite, k: &str, b: &[u8]) -> usize { self.first.put_bytes(p, k, b) }
        fn readback_durable(&self) -> bool { self.first.readback_durable() }
    }
    impl WifiCardBackend for SwapOnFinalRead {
        fn card_session(&mut self) -> Option<u64> { self.first.card_session() }
        fn namespace_absent(&mut self, ns: &str) -> bool { self.first.namespace_absent(ns) }
        fn namespace_initialized_empty(&mut self, ns: &str) -> bool { self.first.namespace_initialized_empty(ns) }
        fn active_copies_all_zero(&mut self) -> bool { self.first.active_copies_all_zero() }
    }
    let mut swap_card = SwapOnFinalRead { first: card, second: swap_target, slot0_opens: 0 };
    let mut swap_pw = TestSecret::<PASSWORD_BYTES>::new(b"stale-pw");
    let swap_rep = wb.run(|w| restore_preferred_wifi_network(&mut swap_card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, &mut c, Some(&mut swap_pw), w));
    assert_eq!((swap_rep.selected, swap_rep.used_hint), (None, false));
    assert!(!c.saved && swap_pw.size() == 0 && swap_pw.bytes() == &[0; PASSWORD_BYTES]);
}

#[test]
fn forget_all_unmounted_partial_cut_and_key_erase_recovery() {
    let mut card = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(42);
    let mut wb = WorkBuf::new();

    add_network(&mut card, &mut nvs, &mut rng, b"Alpha", b"alpha-pass-123");
    let s1 = add_network(&mut card, &mut nvs, &mut rng, b"Beta", b"beta-pass-456");
    assert_eq!(save_wifi_hint(&mut card, WifiHintTarget { index: s1.index(), nonce: *s1.nonce() }), WifiCommit::Saved);

    // Unmounted card refuses without erasing either key.
    card.mounted = false;
    let unmounted = wb.run(|w| forget_all_wifi_networks(&mut card, &mut MultiKeyPort(&mut nvs), &TestScopes, &TestWipe, w));
    assert_eq!(unmounted.status, ForgetAllStatus::UnreadableInventory);
    assert!(nvs.get_durable(KEY_NAMESPACE, KEY_NAME).is_some() && nvs.get_durable(KEY_NAMESPACE, EXTRA_KEY_NAME).is_some());
    card.mounted = true;

    // Partial cut mid-Forget-All -> Incomplete, keys preserved; key erase fail -> Incomplete; retry -> Completed.
    card.put_calls = 0;
    card.fail_put_at = Some(3);
    let cut = wb.run(|w| forget_all_wifi_networks(&mut card, &mut MultiKeyPort(&mut nvs), &TestScopes, &TestWipe, w));
    assert_eq!(
        (cut.status, cut.slots[1], cut.slots[0]),
        (ForgetAllStatus::Incomplete, WifiCommit::Saved, WifiCommit::Unconfirmed)
    );
    assert!(nvs.get_durable(KEY_NAMESPACE, KEY_NAME).is_some() && nvs.get_durable(KEY_NAMESPACE, EXTRA_KEY_NAME).is_some());

    card.fail_put_at = None;
    nvs.fail_erase_key = Some(EXTRA_KEY_NAME.to_string());
    let cut_key = wb.run(|w| forget_all_wifi_networks(&mut card, &mut MultiKeyPort(&mut nvs), &TestScopes, &TestWipe, w));
    assert_eq!((cut_key.status, cut_key.primary_key, cut_key.extra_key), (ForgetAllStatus::Incomplete, WifiCommit::Saved, WifiCommit::NotSaved));

    nvs.fail_erase_key = None;
    let done = wb.run(|w| forget_all_wifi_networks(&mut card, &mut MultiKeyPort(&mut nvs), &TestScopes, &TestWipe, w));
    assert_eq!(done.status, ForgetAllStatus::Completed);
    assert!(nvs.get_durable(KEY_NAMESPACE, KEY_NAME).is_none() && nvs.get_durable(KEY_NAMESPACE, EXTRA_KEY_NAME).is_none());
    assert!(!any_wifi_network_sealed(&mut card));
    assert_eq!(load_wifi_hint(&mut card), Load::Loaded(WifiHint::EMPTY));
}

#[test]
fn damaged_unknown_ambiguous_and_unauthenticated_slots_are_never_recycled() {
    let mut card = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(53);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    for i in 0..4u8 {
        let name = alloc::format!("Good{i}");
        add_network(&mut card, &mut nvs, &mut rng, name.as_bytes(), b"good-secret-pw");
    }
    let valid_extra = card.get_durable("newt_net1", SLOT_KEYS[0]).unwrap().clone();

    // Slot 4: Corrupt file header (reads Missing on RO open, but file exists -> Corrupt, never Empty!).
    card.damaged_files.insert("newt_net4".to_string());

    // Slot 5: Ambiguous (equal generation 7, distinct records).
    let (mut amb_a, mut amb_b) = ([0u8; BYTES], [0u8; BYTES]);
    assert!(IndexedWifiCodec::encode_bytes(IndexedSealedWifi::empty(WifiSlotIndex::new(5).unwrap()), 7, &mut amb_a));
    let mut live5 = IndexedSealedWifi::empty(WifiSlotIndex::new(5).unwrap());
    live5.sealed.network = true;
    live5.sealed.nonce = [9; 12];
    assert!(IndexedWifiCodec::encode_bytes(live5, 7, &mut amb_b));
    card.insert_durable("newt_net5", SLOT_KEYS[0], &amb_a);
    card.insert_durable("newt_net5", SLOT_KEYS[1], &amb_b);

    // Slot 6: Unknown future version (0x0003_0006).
    let mut future = valid_extra.clone();
    put32(&mut future, 4, 0x0003_0006);
    let fsum = fnv1a(&future[..BYTES - 4]);
    put32(&mut future, BYTES - 4, fsum);
    card.insert_durable("newt_net6", SLOT_KEYS[0], &future);

    // Slot 7: Valid slot-7 wire envelope with corrupted GCM tag (Unavailable).
    let mut bad_tag = valid_extra;
    put32(&mut bad_tag, 4, WifiSlotIndex::new(7).unwrap().version_word());
    bad_tag[BYTES - 6] ^= 0xff;
    let tsum = fnv1a(&bad_tag[..BYTES - 4]);
    put32(&mut bad_tag, BYTES - 4, tsum);
    card.insert_durable("newt_net7", SLOT_KEYS[0], &bad_tag);

    let inv = wb.run(|w| scan_wifi_inventory(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, w));
    assert_eq!((inv.states[4], inv.states[5], inv.states[6], inv.states[7]), (WifiSlotState::Corrupt, WifiSlotState::Ambiguous, WifiSlotState::Failed, WifiSlotState::Unavailable));
    assert!(!inv.is_complete());

    let mut staged = None;
    let pw = TestSecret::<PASSWORD_BYTES>::new(b"new-net-pass");
    assert_eq!(
        wb.run(|w| stage_wifi_network(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &mut rng, &TestScopes, &TestWipe, b"NewNet", &pw, w, &mut staged)),
        Err(StageError::Refused(UpsertRefusal::IncompleteInventory))
    );
    assert!(inv.entries[4].is_none() && inv.entries[5].is_none() && inv.entries[6].is_none());
    assert_eq!(card.get_durable("newt_net6", SLOT_KEYS[0]).unwrap(), &future);
    let fa = wb.run(|w| forget_all_wifi_networks(&mut card, &mut MultiKeyPort(&mut nvs), &TestScopes, &TestWipe, w));
    assert_eq!(fa.status, ForgetAllStatus::UnreadableInventory);
    assert!(nvs.get_durable(KEY_NAMESPACE, KEY_NAME).is_some() && nvs.get_durable(KEY_NAMESPACE, EXTRA_KEY_NAME).is_some());
}

#[test]
fn key_write_fault_aborts_staging_without_touching_card() {
    let mut card = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(71);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    nvs.fail_put_at = Some(1);
    let mut staged = None;
    let pw = TestSecret::<PASSWORD_BYTES>::new(b"secret-12345");
    assert!(matches!(
        wb.run(|w| stage_wifi_network(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &mut rng, &TestScopes, &TestWipe, b"A", &pw, w, &mut staged)),
        Err(StageError::KeyCommit(WifiCommit::NotSaved))
    ));
    assert!(staged.is_none() && card.writes == 0);
}

#[test]
fn boundary_lengths_open_to_secured_upgrade_and_invalid_ssids() {
    let mut card = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(72);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();
    let mut staged = None;
    let pw = TestSecret::<PASSWORD_BYTES>::new(b"secret-12345");

    let open = add_network(&mut card, &mut nvs, &mut rng, b"X", b"");
    assert_eq!((open.index().as_u8(), open.security()), (0, WifiSecurity::Open));
    let max_pw = [b'P'; PASSWORD_BYTES];
    let upgraded = add_network(&mut card, &mut nvs, &mut rng, b"X", &max_pw);
    assert_eq!((upgraded.index().as_u8(), upgraded.security()), (0, WifiSecurity::Secured));

    let max_ssid = [b'S'; NAME_BYTES];
    let s1 = add_network(&mut card, &mut nvs, &mut rng, &max_ssid, &max_pw);
    assert_eq!(s1.index().as_u8(), 1);
    let mut c = WifiChoice::default();
    let mut p = TestSecret::<PASSWORD_BYTES>::empty();
    let rep = wb.run(|w| restore_wifi_slot(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, s1.index(), &mut c, Some(&mut p), w));
    assert!(rep.opened && &c.name[..NAME_BYTES] == &max_ssid && &p.bytes()[..p.size()] == &max_pw);

    for bad in [&b""[..], &[b'Z'; NAME_BYTES + 1][..], &b"ab\0cd"[..]] {
        assert_eq!(
            wb.run(|w| stage_wifi_network(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &mut rng, &TestScopes, &TestWipe, bad, &pw, w, &mut staged)),
            Err(StageError::Refused(UpsertRefusal::InvalidInput))
        );
    }
}

#[test]
fn forget_ssid_and_commit_staged_block_card_swap_on_rw_open() {
    let mut card_a = MemStore::default();
    let mut card_b = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(89);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    add_network(&mut card_a, &mut nvs, &mut rng, b"TargetNet", b"target-secret");
    add_network(&mut card_b, &mut nvs, &mut rng, b"InnocentNet", b"innocent-secret");

    struct SwapOnRwOpen { a: MemStore, b: MemStore, swapped: bool }
    impl Backend for SwapOnRwOpen {
        fn begin(&mut self, ns: &str, ro: bool) -> StorageOpen {
            if !ro && ns == NAMESPACE { self.swapped = true; }
            if self.swapped { self.b.begin(ns, ro) } else { self.a.begin(ns, ro) }
        }
        fn end(&mut self) { self.a.end(); self.b.end(); }
        fn read_blob(&mut self, k: &str, out: &mut [u8]) -> BlobRead {
            if self.swapped { self.b.read_blob(k, out) } else { self.a.read_blob(k, out) }
        }
        fn put_bytes(&mut self, p: DurableWrite, k: &str, b: &[u8]) -> usize {
            if self.swapped { self.b.put_bytes(p, k, b) } else { self.a.put_bytes(p, k, b) }
        }
        fn readback_durable(&self) -> bool { if self.swapped { self.b.readback_durable() } else { self.a.readback_durable() } }
    }
    impl WifiCardBackend for SwapOnRwOpen {
        // Even if session token hadn't incremented yet, the RW transaction checks the exact expected nonce.
        fn card_session(&mut self) -> Option<u64> { Some(1) }
        fn namespace_absent(&mut self, ns: &str) -> bool { if self.swapped { self.b.namespace_absent(ns) } else { self.a.namespace_absent(ns) } }
        fn namespace_initialized_empty(&mut self, ns: &str) -> bool { if self.swapped { self.b.namespace_initialized_empty(ns) } else { self.a.namespace_initialized_empty(ns) } }
        fn active_copies_all_zero(&mut self) -> bool { if self.swapped { self.b.active_copies_all_zero() } else { self.a.active_copies_all_zero() } }
    }
    let b_writes_before = card_b.writes;
    let mut swap = SwapOnRwOpen { a: card_a, b: card_b, swapped: false };
    let f = wb.run(|w| forget_wifi_ssid(&mut swap, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, b"TargetNet", w));
    assert_eq!((f.removed_mask, f.unresolved_mask), (0, 1 << 0), "swapped target must be unresolved, not deleted");
    assert_eq!(swap.b.writes, b_writes_before, "unrelated network on swapped card B was overwritten");

    let mut staged = None;
    let new_pw = TestSecret::<PASSWORD_BYTES>::new(b"updated-target");
    wb.run(|w| stage_wifi_network(&mut swap.a, &mut MultiKeyPort(&mut nvs), &mut cipher, &mut rng, &TestScopes, &TestWipe, b"TargetNet", &new_pw, w, &mut staged)).unwrap();
    let cand = staged.take().unwrap();
    swap.swapped = false;
    let c = wb.run(|w| commit_staged_wifi_network(&mut swap, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, &cand, w));
    assert_eq!(c, WifiCommit::NotSaved, "staged commit overwrote swapped card B inside RW transaction");
    assert_eq!(swap.b.writes, b_writes_before);
}

#[test]
fn forget_all_preserves_keys_on_card_swap_or_removal_before_key_erase() {
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(90);
    let mut wb = WorkBuf::new();

    // Replacing card with an empty replacement right after tombstones
    // (at pre-key-erase barrier) stops with Incomplete and erases NEITHER key.
    let mut card_c = MemStore::default();
    add_network(&mut card_c, &mut nvs, &mut rng, b"Slot0", b"slot0-pw");
    add_network(&mut card_c, &mut nvs, &mut rng, b"Slot1", b"slot1-pw");
    struct SwapToEmptyAfterTombstones { inner: MemStore, empty: MemStore, swapped: bool }
    impl Backend for SwapToEmptyAfterTombstones {
        fn begin(&mut self, ns: &str, ro: bool) -> StorageOpen {
            if self.swapped { self.empty.begin(ns, ro) } else { self.inner.begin(ns, ro) }
        }
        fn end(&mut self) { self.inner.end(); self.empty.end(); }
        fn read_blob(&mut self, k: &str, out: &mut [u8]) -> BlobRead {
            if self.swapped { self.empty.read_blob(k, out) } else { self.inner.read_blob(k, out) }
        }
        fn put_bytes(&mut self, p: DurableWrite, k: &str, b: &[u8]) -> usize {
            let n = self.inner.put_bytes(p, k, b);
            if self.inner.put_calls >= 4 { self.swapped = true; }
            n
        }
        fn readback_durable(&self) -> bool { if self.swapped { self.empty.readback_durable() } else { self.inner.readback_durable() } }
    }
    impl WifiCardBackend for SwapToEmptyAfterTombstones {
        fn card_session(&mut self) -> Option<u64> { Some(if self.swapped { 2 } else { 1 }) }
        fn namespace_absent(&mut self, ns: &str) -> bool { if self.swapped { self.empty.namespace_absent(ns) } else { self.inner.namespace_absent(ns) } }
        fn namespace_initialized_empty(&mut self, ns: &str) -> bool { if self.swapped { self.empty.namespace_initialized_empty(ns) } else { self.inner.namespace_initialized_empty(ns) } }
        fn active_copies_all_zero(&mut self) -> bool { if self.swapped { self.empty.active_copies_all_zero() } else { self.inner.active_copies_all_zero() } }
    }
    card_c.put_calls = 0;
    let mut replaced = SwapToEmptyAfterTombstones { inner: card_c, empty: MemStore::default(), swapped: false };
    let fa = wb.run(|w| forget_all_wifi_networks(&mut replaced, &mut MultiKeyPort(&mut nvs), &TestScopes, &TestWipe, w));
    assert_eq!(fa.status, ForgetAllStatus::Incomplete, "replaced empty card allowed Forget All to complete");
    assert!(nvs.get_durable(KEY_NAMESPACE, KEY_NAME).is_some(), "primary key erased after card swap");
    assert!(nvs.get_durable(KEY_NAMESPACE, EXTRA_KEY_NAME).is_some(), "extra key erased after card swap");

    // Card removed between Primary key erase and Extra key erase MUST stop and preserve Extra key.
    let mut card_d = MemStore::default();
    add_network(&mut card_d, &mut nvs, &mut rng, b"KeepExtra0", b"k0-pw");
    add_network(&mut card_d, &mut nvs, &mut rng, b"KeepExtra1", b"k1-pw");
    let drop_flag = core::cell::Cell::new(false);
    struct DropCardOnFlag<'a> { inner: MemStore, dropped: &'a core::cell::Cell<bool> }
    impl Backend for DropCardOnFlag<'_> {
        fn begin(&mut self, ns: &str, ro: bool) -> StorageOpen { self.inner.begin(ns, ro) }
        fn end(&mut self) { self.inner.end() }
        fn read_blob(&mut self, k: &str, out: &mut [u8]) -> BlobRead { self.inner.read_blob(k, out) }
        fn put_bytes(&mut self, p: DurableWrite, k: &str, b: &[u8]) -> usize { self.inner.put_bytes(p, k, b) }
        fn readback_durable(&self) -> bool { self.inner.readback_durable() }
    }
    impl WifiCardBackend for DropCardOnFlag<'_> {
        fn card_session(&mut self) -> Option<u64> { (!self.dropped.get()).then_some(1) }
        fn namespace_absent(&mut self, ns: &str) -> bool { self.inner.namespace_absent(ns) }
        fn namespace_initialized_empty(&mut self, ns: &str) -> bool { self.inner.namespace_initialized_empty(ns) }
        fn active_copies_all_zero(&mut self) -> bool { self.inner.active_copies_all_zero() }
    }
    struct KeyPortDropAfterPrimary<'a> { inner: &'a mut MemStore, dropped: &'a core::cell::Cell<bool> }
    impl MultiWifiKeyBackend for KeyPortDropAfterPrimary<'_> {
        fn backend(&mut self) -> &mut dyn Backend { self.inner }
        fn erase_named_key(&mut self, key_name: &str) -> bool {
            let ok = MultiKeyPort(self.inner).erase_named_key(key_name);
            if key_name == KEY_NAME { self.dropped.set(true); }
            ok
        }
    }
    let mut drop_card = DropCardOnFlag { inner: card_d, dropped: &drop_flag };
    let mut drop_keys = KeyPortDropAfterPrimary { inner: &mut nvs, dropped: &drop_flag };
    let fa2 = wb.run(|w| forget_all_wifi_networks(&mut drop_card, &mut drop_keys, &TestScopes, &TestWipe, w));
    assert_eq!(fa2.status, ForgetAllStatus::Incomplete);
    assert_eq!((fa2.primary_key, fa2.extra_key), (WifiCommit::Saved, WifiCommit::NotSaved));
    assert!(nvs.get_durable(KEY_NAMESPACE, EXTRA_KEY_NAME).is_some(), "extra key erased after card removal");
}
