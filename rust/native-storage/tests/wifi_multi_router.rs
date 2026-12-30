// SPDX-License-Identifier: MIT
//! Real ReadingStateRouter + FAT Model end-to-end tests for NEWT-450 Phase 1:
//! exact SD routing for newt_net1..7 & newt_net_hint, near-match rejection
//! (zero NVS fallthrough), cold-boot durable restore, damaged-file preservation,
//! card-removal Forget-All protection, legacy rollback isolation, mirrored
//! tombstone durability, and buffered sync-failure handling.
#![forbid(unsafe_code)]
#![cfg(feature = "multi-wifi")]

extern crate alloc;
use alloc::collections::BTreeMap;
use alloc::ffi::CString;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use newt_core::durable::{Backend, BlobRead, Commit, DurableWrite, SLOT_KEYS, StorageOpen, commit_bytes};
use newt_core::reading_state_namespace::{WIFI_EXTRA_NAMESPACES, WIFI_HINT_NAMESPACE};
use newt_core::sd_record::FILE_BYTES;
use newt_core::wifi_network_store::{
    BYTES, NAME_BYTES, NAMESPACE, PASSWORD_BYTES, PLAIN_BYTES, SealedWifiNetwork,
    hint::{WifiHintTarget, save_wifi_hint},
    multi::{
        EXTRA_KEY_NAME, IndexedSealedWifi, IndexedWifiCodec, MultiWifiKeyBackend, WifiCardBackend,
        WifiSlotIndex, any_wifi_network_sealed, associated_for, ops::*, slot_both_match_empty,
    },
    workflow::{
        self, Cipher, KEY_NAME, KEY_NAMESPACE, KeyBackend, KeyRegion, NativeWipe, Random,
        ScopedSecrets, Secret, WifiChoice, WifiCommit, Work,
    },
};
use newt_core::wire::{fnv1a, get32, put32};
use newt_native_storage::reading_state::{ReadingStateRouter, StateFacts, StateMedium};
use newt_native_storage::{Directory, Error, Kind, Native, Open, Result, Stat};

#[path = "../../tests/sd_reading_state/model.rs"]
#[allow(dead_code)]
mod model;
use model::{Effect, Fault, Model, Op};

const STATE: &str = "data/newt-sd/Newt/State";

struct Card {
    mounted: bool,
    session: u64,
}
impl Card {
    fn new() -> Self { Self { mounted: true, session: 1 } }
    fn remove(&mut self) { self.mounted = false; self.session += 1; }
    fn insert(&mut self) { self.mounted = true; self.session += 1; }
}
impl StateMedium<Model> for Card {
    const STATE: &'static str = STATE;
    const STATS: &'static str = "data/newt-sd/Newt/Stats";
    fn release_pages_for_state(&mut self) {}
    fn mount(&mut self, _: Option<&mut Model>) -> bool { self.mounted }
    fn card_session_id(&self) -> u64 { self.session }
}

#[derive(Default)]
struct NvsStore {
    spaces: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    writes: u32,
}

struct Nvs<'a> {
    store: &'a mut NvsStore,
    open: Option<(String, bool)>,
}
impl<'a> Nvs<'a> {
    fn new(store: &'a mut NvsStore) -> Self { Self { store, open: None } }
}
impl Backend for Nvs<'_> {
    fn begin(&mut self, namespace: &str, readonly: bool) -> StorageOpen {
        self.open = None;
        if readonly && !self.store.spaces.contains_key(namespace) { return StorageOpen::Missing; }
        if !readonly { self.store.spaces.entry(namespace.to_string()).or_default(); }
        self.open = Some((namespace.to_string(), readonly));
        StorageOpen::Opened
    }
    fn end(&mut self) { self.open = None; }
    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead {
        let Some((ns, _)) = self.open.as_ref() else { return BlobRead::Failed; };
        let Some(bytes) = self.store.spaces.get(ns).and_then(|m| m.get(key)) else {
            return BlobRead::Missing;
        };
        if bytes.len() == output.len() { output.copy_from_slice(bytes); }
        BlobRead::Present(bytes.len())
    }
    fn put_bytes(&mut self, _permit: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        let Some((ns, false)) = self.open.clone() else { return 0; };
        self.store.writes += 1;
        self.store.spaces.entry(ns).or_default().insert(key.to_string(), bytes.to_vec());
        bytes.len()
    }
    fn readback_durable(&self) -> bool { true }
}

impl KeyBackend for Nvs<'_> {
    fn backend(&mut self) -> &mut dyn Backend { self }
    fn erase_key(&mut self) -> bool {
        let Some((ns, false)) = self.open.clone() else { return false; };
        if ns != KEY_NAMESPACE { return false; }
        if let Some(m) = self.store.spaces.get_mut(&ns) { m.remove(KEY_NAME); }
        true
    }
}

impl MultiWifiKeyBackend for Nvs<'_> {
    fn backend(&mut self) -> &mut dyn Backend { self }
    fn erase_named_key(&mut self, key_name: &str) -> bool {
        let Some((ns, false)) = self.open.clone() else { return false; };
        if ns != KEY_NAMESPACE || (key_name != KEY_NAME && key_name != EXTRA_KEY_NAME) { return false; }
        if let Some(m) = self.store.spaces.get_mut(&ns) { m.remove(key_name); }
        true
    }
}

struct Wipe;
impl NativeWipe for Wipe { fn wipe(&self, bytes: &mut [u8]) { bytes.fill(0); } }

struct BufSecret<const N: usize> { buf: [u8; N], len: usize }
impl<const N: usize> BufSecret<N> {
    fn new(data: &[u8]) -> Self {
        let mut s = Self { buf: [0; N], len: data.len() };
        s.buf[..data.len()].copy_from_slice(data);
        s
    }
    fn empty() -> Self { Self { buf: [0; N], len: 0 } }
}
impl<const N: usize> Secret<N> for BufSecret<N> {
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

struct RegionSec<'a>(&'a mut [u8; 32], &'a mut usize);
impl Secret<32> for RegionSec<'_> {
    fn size(&self) -> usize { *self.1 }
    fn bytes(&self) -> &[u8; 32] { self.0 }
    fn clear(&mut self, wipe: &dyn NativeWipe) { wipe.wipe(self.0); *self.1 = 0; }
    fn fill(&mut self, size: usize, wipe: &dyn NativeWipe, source: &mut dyn FnMut(&mut [u8]) -> bool) -> bool {
        self.clear(wipe);
        if size > 32 || !source(&mut self.0[..size]) { self.clear(wipe); return false; }
        *self.1 = size;
        true
    }
}
struct Scopes;
impl ScopedSecrets for Scopes {
    fn with_key(&self, r: KeyRegion<'_>, wipe: &dyn NativeWipe, body: &mut dyn FnMut(&mut dyn Secret<32>)) {
        wipe.wipe(r.bytes);
        *r.length = 0;
        let mut s = RegionSec(r.bytes, r.length);
        body(&mut s);
        s.clear(wipe);
    }
}

struct Rng(u32);
impl Random for Rng {
    fn fill(&mut self, bytes: &mut [u8]) -> bool {
        for b in bytes.iter_mut() {
            self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = ((self.0 >> 24) as u8) | 1;
        }
        true
    }
}

struct AuthCipher;
impl AuthCipher {
    fn mask(k: &[u8; 32], n: &[u8; 12], h: &[u8; 12]) -> [u8; PLAIN_BYTES] {
        let mut out = [0u8; PLAIN_BYTES];
        let mut s = fnv1a(k) ^ fnv1a(n).rotate_left(7) ^ fnv1a(h).rotate_left(13);
        for (i, b) in out.iter_mut().enumerate() {
            s = s.wrapping_mul(16777619) ^ (i as u32) ^ u32::from(k[i % 32]);
            *b = (s >> 16) as u8;
        }
        out
    }
    fn tag(k: &[u8; 32], n: &[u8; 12], h: &[u8; 12], c: &[u8; PLAIN_BYTES]) -> [u8; 16] {
        let mut t = [0u8; 16];
        for lane in 0..4u32 {
            let mut acc = 2166136261u32 ^ lane.wrapping_mul(0x9e37_79b9);
            for sl in [&k[..], &n[..], &h[..], &c[..]] {
                for &b in sl { acc = (acc ^ u32::from(b)).wrapping_mul(16777619); }
            }
            put32(&mut t, (lane as usize) * 4, acc);
        }
        t
    }
}
impl Cipher for AuthCipher {
    fn seal(&mut self, k: &[u8; 32], n: &[u8; 12], h: &[u8; 12], p: &[u8; PLAIN_BYTES], c: &mut [u8; PLAIN_BYTES], t: &mut [u8; 16]) -> bool {
        let m = Self::mask(k, n, h);
        for i in 0..PLAIN_BYTES { c[i] = p[i] ^ m[i]; }
        *t = Self::tag(k, n, h, c);
        true
    }
    fn open(&mut self, k: &[u8; 32], n: &[u8; 12], h: &[u8; 12], c: &[u8; PLAIN_BYTES], t: &[u8; 16], p: &mut [u8; PLAIN_BYTES]) -> bool {
        if Self::tag(k, n, h, c) != *t { return false; }
        let m = Self::mask(k, n, h);
        for i in 0..PLAIN_BYTES { p[i] = c[i] ^ m[i]; }
        true
    }
}

struct Bench {
    facts: StateFacts,
    card: Card,
    model: Model,
    router_nvs: NvsStore,
    key_nvs: NvsStore,
}
impl Bench {
    fn new() -> Self {
        let mut model = Model::default();
        model.dirs.extend(["data".to_string(), "data/newt-sd".to_string()]);
        Self { facts: StateFacts::new(), card: Card::new(), model, router_nvs: NvsStore::default(), key_nvs: NvsStore::default() }
    }
    fn cold_boot(&mut self) {
        self.model.power();
        self.facts = StateFacts::new();
    }
    fn with_stores<R>(&mut self, f: impl FnOnce(&mut ReadingStateRouter<'_, Nvs<'_>, Model, Card>, &mut Nvs<'_>) -> R) -> R {
        let mut router = ReadingStateRouter::new(Nvs::new(&mut self.router_nvs), &mut self.facts, &mut self.card, &mut self.model);
        let mut keys = Nvs::new(&mut self.key_nvs);
        f(&mut router, &mut keys)
    }
}

fn with_work<R>(f: impl FnOnce(&mut Work<'_>) -> R) -> R {
    let (mut key, mut obs, mut rb, mut plain) = ([0; 32], [0; 32], [0; 32], [0; PLAIN_BYTES]);
    let (mut kl, mut ol) = (0, 0);
    let r = f(&mut Work {
        key: KeyRegion { bytes: &mut key, length: &mut kl },
        observed: KeyRegion { bytes: &mut obs, length: &mut ol },
        readback: &mut rb,
        plain: &mut plain,
    });
    assert_eq!((key, obs, rb, plain), ([0; 32], [0; 32], [0; 32], [0; PLAIN_BYTES]));
    r
}

#[test]
fn router_routes_wifi_extras_and_hint_to_sd_and_blocks_near_matches_from_nvs() {
    let mut bench = Bench::new();
    {
        let mut router = ReadingStateRouter::new(Nvs::new(&mut bench.router_nvs), &mut bench.facts, &mut bench.card, &mut bench.model);
        for ns in core::iter::once(NAMESPACE)
            .chain(WIFI_EXTRA_NAMESPACES.iter().copied())
            .chain(core::iter::once(WIFI_HINT_NAMESPACE))
        {
            assert_eq!(router.begin(ns, false), StorageOpen::Opened, "open {ns}");
            router.end();
        }
        for near in ["newt_net0", "newt_net8", "newt_net9", "newt_net_", "newt_net10", "newt_net_hint2", "newt_net_extra", "newt_netA"] {
            assert_eq!(router.begin(near, false), StorageOpen::Failed, "near-match {near} must fail closed");
            assert_eq!(router.begin(near, true), StorageOpen::Failed, "near-match RO {near} must fail closed");
            assert!(!router.absent(near));
            assert!(!router.remove(near));
        }
        assert_eq!(router.begin("newt_prefs", false), StorageOpen::Opened);
        router.end();
    }
    for expected in [
        "newt-net.nrs", "newt-net1.nrs", "newt-net2.nrs", "newt-net3.nrs",
        "newt-net4.nrs", "newt-net5.nrs", "newt-net6.nrs", "newt-net7.nrs",
        "newt-net-hint.nrs",
    ] {
        let path = alloc::format!("{STATE}/{expected}");
        assert!(bench.model.files.contains_key(&path), "missing SD file {path}");
    }
    assert_eq!(bench.router_nvs.writes, 0, "Wi-Fi payload fell through to NVS");
    assert_eq!(
        bench.router_nvs.spaces.keys().cloned().collect::<Vec<_>>(),
        vec!["newt_prefs".to_string()],
        "unexpected NVS namespaces created for Wi-Fi records"
    );
}

/// Dedicated cold-boot durable restore test whose setup uses raw key + record
/// commits (zero restore calls during setup) so the durable-restore negative
/// control is guaranteed to fire on the cold-boot assertion itself.
#[test]
fn cold_boot_durable_restore_recovers_persisted_slot_from_disk() {
    let mut bench = Bench::new();
    let mut rng = Rng(77);
    let mut cipher = AuthCipher;
    let slot = WifiSlotIndex::new(3).unwrap();

    bench.with_stores(|router, keys| {
        let mut sealed = SealedWifiNetwork { network: true, ..SealedWifiNetwork::default() };
        let header = associated_for(slot, true);
        let mut raw_key = [0u8; 32];
        assert!(rng.fill(&mut raw_key));
        assert_eq!(keys.begin(KEY_NAMESPACE, false), StorageOpen::Opened);
        let mut key_rb = [0u8; 32];
        assert_eq!(commit_bytes(keys, EXTRA_KEY_NAME, &raw_key, &mut key_rb), Commit::Saved);
        keys.end();
        with_work(|w| {
            w.plain.fill(0);
            let ssid = b"ColdBootNet";
            let pass = b"cold-boot-secret";
            w.plain[0] = ssid.len() as u8;
            w.plain[1..1 + ssid.len()].copy_from_slice(ssid);
            w.plain[1 + NAME_BYTES] = pass.len() as u8;
            w.plain[2 + NAME_BYTES..2 + NAME_BYTES + pass.len()].copy_from_slice(pass);
            assert!(rng.fill(&mut sealed.nonce));
            assert!(cipher.seal(&raw_key, &sealed.nonce, &header, w.plain, &mut sealed.cipher, &mut sealed.tag));
            Wipe.wipe(w.plain);
        });
        let mut encoded = [0u8; BYTES];
        assert!(IndexedWifiCodec::encode_bytes(IndexedSealedWifi { index: slot, sealed }, 1, &mut encoded));
        assert_eq!(router.begin(slot.namespace(), false), StorageOpen::Opened);
        let mut rec_rb = [0u8; BYTES];
        assert_eq!(commit_bytes(router, SLOT_KEYS[0], &encoded, &mut rec_rb), Commit::Saved);
        router.end();
    });

    // Cold boot: drop all RAM/facts, then restore directly from durable SD + NVS.
    bench.cold_boot();
    bench.with_stores(|router, keys| {
        let mut choice = WifiChoice::default();
        let mut pw = BufSecret::<PASSWORD_BYTES>::empty();
        let rep = with_work(|w| restore_wifi_slot(router, keys, &mut cipher, &Scopes, &Wipe, slot, &mut choice, Some(&mut pw), w));
        assert!(rep.opened, "cold-boot durable restore failed");
        assert_eq!(&choice.name[..11], b"ColdBootNet");
        assert_eq!(&pw.bytes()[..pw.size()], b"cold-boot-secret");
    });
}

#[test]
fn cold_boot_eight_networks_legacy_rollback_and_hint_over_fat_router() {
    let mut bench = Bench::new();
    let mut rng = Rng(100);
    let mut cipher = AuthCipher;

    let v1_name = CString::new("HomeV1").unwrap();
    let v1_pw = BufSecret::<PASSWORD_BYTES>::new(b"v017-home-pass");
    bench.with_stores(|router, keys| {
        let mut choice = WifiChoice::default();
        let rep = with_work(|w| workflow::save_wifi_network(router, keys, &mut cipher, &mut rng, &Scopes, &Wipe, Some(&v1_name), &v1_pw, &mut choice, w));
        assert_eq!(rep.record, WifiCommit::Saved);
    });
    bench.cold_boot();

    let mut slot5_nonce = [0u8; 12];
    bench.with_stores(|router, keys| {
        for i in 1..8u8 {
            let ssid = alloc::format!("Extra{i}");
            let pass = alloc::format!("extra-secret-{i}");
            let pw = BufSecret::<PASSWORD_BYTES>::new(pass.as_bytes());
            let mut staged = None;
            with_work(|w| stage_wifi_network(router, keys, &mut cipher, &mut rng, &Scopes, &Wipe, ssid.as_bytes(), &pw, w, &mut staged)).unwrap();
            let cand = staged.unwrap();
            assert_eq!(cand.index().as_u8(), i);
            if i == 5 { slot5_nonce = *cand.nonce(); }
            assert_eq!(with_work(|w| commit_staged_wifi_network(router, keys, &mut cipher, &Scopes, &Wipe, &cand, w)), WifiCommit::Saved);
        }
        assert_eq!(save_wifi_hint(router, WifiHintTarget { index: WifiSlotIndex::new(5).unwrap(), nonce: slot5_nonce }), WifiCommit::Saved);
    });
    assert_eq!(bench.router_nvs.writes, 0, "no Wi-Fi record may write to NVS");

    bench.cold_boot();
    bench.with_stores(|router, keys| {
        let mut choice = WifiChoice::default();
        let mut pw = BufSecret::<PASSWORD_BYTES>::empty();
        let pref = with_work(|w| restore_preferred_wifi_network(router, keys, &mut cipher, &Scopes, &Wipe, &mut choice, Some(&mut pw), w));
        assert_eq!((pref.selected, pref.used_hint), (Some(WifiSlotIndex::new(5).unwrap()), true));
        assert_eq!(&choice.name[..6], b"Extra5");
        assert_eq!(&pw.bytes()[..pw.size()], b"extra-secret-5");
    });

    // Legacy v0.17.0 Forget erases ONLY newt_wifi/key; re-upgrade restores all 7 extras!
    bench.with_stores(|router, keys| {
        let mut choice = WifiChoice::default();
        let rep = with_work(|w| workflow::forget_wifi_network(router, keys, &Scopes, &Wipe, &mut choice, w));
        assert_eq!((rep.record, rep.key), (WifiCommit::Saved, WifiCommit::Saved));
    });
    bench.cold_boot();
    bench.with_stores(|router, keys| {
        assert!(any_wifi_network_sealed(router));
        let inv = with_work(|w| scan_wifi_inventory(router, keys, &mut cipher, &Scopes, &Wipe, w));
        assert_eq!(inv.states[0], WifiSlotState::UnmirroredTombstone);
        assert_eq!(inv.usable_count(), 7, "legacy forget must not lose extra networks");
    });
}

#[test]
fn card_removal_blocks_forget_and_reinsert_recovers_empty_created_file() {
    let mut bench = Bench::new();
    let mut rng = Rng(150);
    let mut cipher = AuthCipher;

    let entry1 = bench.with_stores(|router, keys| {
        let pw = BufSecret::<PASSWORD_BYTES>::new(b"keep-me-safe-00");
        let mut st = None;
        with_work(|w| stage_wifi_network(router, keys, &mut cipher, &mut rng, &Scopes, &Wipe, b"Keep0", &pw, w, &mut st)).unwrap();
        let c0 = st.take().unwrap();
        assert_eq!(with_work(|w| commit_staged_wifi_network(router, keys, &mut cipher, &Scopes, &Wipe, &c0, w)), WifiCommit::Saved);
        with_work(|w| stage_wifi_network(router, keys, &mut cipher, &mut rng, &Scopes, &Wipe, b"Keep1", &pw, w, &mut st)).unwrap();
        let c1 = st.take().unwrap();
        assert_eq!(with_work(|w| commit_staged_wifi_network(router, keys, &mut cipher, &Scopes, &Wipe, &c1, w)), WifiCommit::Saved);
        let inv = with_work(|w| scan_wifi_inventory(router, keys, &mut cipher, &Scopes, &Wipe, w));
        inv.entries[1].unwrap()
    });

    // Remove card -> Forget All MUST NOT erase either NVS key, and Forget One MUST NOT report Saved.
    bench.card.remove();
    bench.with_stores(|router, keys| {
        let fa = with_work(|w| forget_all_wifi_networks(router, keys, &Scopes, &Wipe, w));
        assert_eq!(fa.status, ForgetAllStatus::UnreadableInventory, "card removal allowed Forget All");
        assert_eq!(forget_wifi_slot(router, &entry1).record, WifiCommit::NotSaved);
    });
    assert!(bench.key_nvs.spaces.get(KEY_NAMESPACE).and_then(|m| m.get(KEY_NAME)).is_some());
    assert!(bench.key_nvs.spaces.get(KEY_NAMESPACE).and_then(|m| m.get(EXTRA_KEY_NAME)).is_some());

    // Re-insert card with an interrupted first-save file (valid NRS2 header + zero copies on newt-net3.nrs):
    // must be treated as clean Empty after cold boot, while stale pre-removal entry1 is refused.
    bench.card.insert();
    bench.with_stores(|router, _| {
        assert_eq!(router.begin("newt_net3", false), StorageOpen::Opened);
        router.end();
    });
    bench.cold_boot();
    bench.with_stores(|router, keys| {
        let inv = with_work(|w| scan_wifi_inventory(router, keys, &mut cipher, &Scopes, &Wipe, w));
        assert_eq!(inv.states[3], WifiSlotState::Empty, "post-create empty file wedged inventory");
        assert_eq!(forget_wifi_slot(router, &entry1).record, WifiCommit::NotSaved);
    });
}

#[test]
fn damaged_sd_header_fails_closed_without_side_file_or_key_erase() {
    let mut bench = Bench::new();
    let mut rng = Rng(151);
    let mut cipher = AuthCipher;

    bench.with_stores(|router, keys| {
        let pw = BufSecret::<PASSWORD_BYTES>::new(b"keep-me-safe-00");
        let mut st = None;
        with_work(|w| stage_wifi_network(router, keys, &mut cipher, &mut rng, &Scopes, &Wipe, b"Keep0", &pw, w, &mut st)).unwrap();
        let c0 = st.take().unwrap();
        assert_eq!(with_work(|w| commit_staged_wifi_network(router, keys, &mut cipher, &Scopes, &Wipe, &c0, w)), WifiCommit::Saved);
        with_work(|w| stage_wifi_network(router, keys, &mut cipher, &mut rng, &Scopes, &Wipe, b"Keep1", &pw, w, &mut st)).unwrap();
        let c1 = st.take().unwrap();
        assert_eq!(with_work(|w| commit_staged_wifi_network(router, keys, &mut cipher, &Scopes, &Wipe, &c1, w)), WifiCommit::Saved);
    });

    let damaged_path = alloc::format!("{STATE}/newt-net2.nrs");
    let damaged_bytes = vec![0xdd; FILE_BYTES];
    bench.model.files.insert(
        damaged_path.clone(),
        model::File { durable: damaged_bytes.clone(), readable: damaged_bytes.clone() },
    );
    bench.with_stores(|router, keys| {
        let inv = with_work(|w| scan_wifi_inventory(router, keys, &mut cipher, &Scopes, &Wipe, w));
        assert!(
            matches!(inv.states[2], WifiSlotState::Corrupt | WifiSlotState::Failed),
            "damaged SD file treated as Empty: {:?}",
            inv.states[2]
        );
        let pw = BufSecret::<PASSWORD_BYTES>::new(b"should-not-recycle");
        let mut st = None;
        assert_eq!(
            with_work(|w| stage_wifi_network(router, keys, &mut cipher, &mut rng, &Scopes, &Wipe, b"RecycleAttempt", &pw, w, &mut st)),
            Err(StageError::Refused(UpsertRefusal::IncompleteInventory))
        );
        let fa = with_work(|w| forget_all_wifi_networks(router, keys, &Scopes, &Wipe, w));
        assert_eq!(fa.status, ForgetAllStatus::UnreadableInventory);
        assert_eq!(router.begin("newt_net2", false), StorageOpen::Damaged);
    });
    assert_eq!(bench.model.files[&damaged_path].durable, damaged_bytes);
    assert!(
        !bench.model.files.keys().any(|p| p.contains("newt-net2.nrs.")),
        "damaged Wi-Fi file was silently set aside as a side file"
    );
    assert!(bench.key_nvs.spaces.get(KEY_NAMESPACE).and_then(|m| m.get(KEY_NAME)).is_some());
    assert!(bench.key_nvs.spaces.get(KEY_NAMESPACE).and_then(|m| m.get(EXTRA_KEY_NAME)).is_some());
}

#[test]
fn torn_outer_nrsk_copy_is_classified_corrupt_and_never_overwritten() {
    let mut bench_torn = Bench::new();
    let mut rng = Rng(152);
    let mut cipher = AuthCipher;

    let cand_torn = bench_torn.with_stores(|router, keys| {
        let p0 = BufSecret::<PASSWORD_BYTES>::new(b"keep-zero-00");
        let mut st0 = None;
        with_work(|w| stage_wifi_network(router, keys, &mut cipher, &mut rng, &Scopes, &Wipe, b"ZeroTorn", &p0, w, &mut st0)).unwrap();
        let c0 = st0.unwrap();
        assert_eq!(with_work(|w| commit_staged_wifi_network(router, keys, &mut cipher, &Scopes, &Wipe, &c0, w)), WifiCommit::Saved);
        let p1 = BufSecret::<PASSWORD_BYTES>::new(b"target-slot-1");
        let mut st1 = None;
        with_work(|w| stage_wifi_network(router, keys, &mut cipher, &mut rng, &Scopes, &Wipe, b"OneTorn", &p1, w, &mut st1)).unwrap();
        st1.unwrap()
    });
    assert_eq!(cand_torn.index().as_u8(), 1);
    let torn_path = alloc::format!("{STATE}/newt-net1.nrs");
    let mut torn_bytes = vec![0u8; FILE_BYTES];
    let mut hdr = [0u8; 256];
    assert!(newt_core::sd_record::header(&mut hdr, b"newt_net1"));
    torn_bytes[..256].copy_from_slice(&hdr);
    torn_bytes[3 * 512..3 * 512 + 16].copy_from_slice(b"TORN_OUTER_COPY!");
    bench_torn.model.files.insert(
        torn_path.clone(),
        model::File { durable: torn_bytes.clone(), readable: torn_bytes.clone() },
    );
    bench_torn.with_stores(|router, keys| {
        let inv = with_work(|w| scan_wifi_inventory(router, keys, &mut cipher, &Scopes, &Wipe, w));
        assert_eq!(inv.states[1], WifiSlotState::Corrupt, "torn outer copy classified as Empty");
        assert_eq!(
            with_work(|w| commit_staged_wifi_network(router, keys, &mut cipher, &Scopes, &Wipe, &cand_torn, w)),
            WifiCommit::NotSaved,
            "torn outer NRSK copy file was overwritten as empty"
        );
    });
    assert_eq!(bench_torn.model.files[&torn_path].durable, torn_bytes);
}

#[test]
fn default_state_medium_card_session_fails_closed() {
    struct DefaultSessionMedium;
    impl StateMedium<Model> for DefaultSessionMedium {
        const STATE: &'static str = STATE;
        const STATS: &'static str = "data/newt-sd/Newt/Stats";
        fn release_pages_for_state(&mut self) {}
        fn mount(&mut self, _: Option<&mut Model>) -> bool { true }
    }
    let mut model = Model::default();
    let mut router_nvs = NvsStore::default();
    let mut key_nvs = NvsStore::default();
    let mut facts = StateFacts::default();
    let mut medium = DefaultSessionMedium;
    let mut router = ReadingStateRouter::new(Nvs::new(&mut router_nvs), &mut facts, &mut medium, &mut model);
    assert_eq!(router.card_session(), None, "default StateMedium::card_session_id must fail closed");
    let mut keys = Nvs::new(&mut key_nvs);
    let mut rng = Rng(55);
    let mut cipher = AuthCipher;
    let pw = BufSecret::<PASSWORD_BYTES>::new(b"secret");
    let mut staged = None;
    assert_eq!(
        with_work(|w| stage_wifi_network(&mut router, &mut keys, &mut cipher, &mut rng, &Scopes, &Wipe, b"Net", &pw, w, &mut staged)),
        Err(StageError::CardUnavailable)
    );
    let fa = with_work(|w| forget_all_wifi_networks(&mut router, &mut keys, &Scopes, &Wipe, w));
    assert_eq!(fa.status, ForgetAllStatus::UnreadableInventory);
}

#[test]
fn buffered_sync_failure_reports_unconfirmed_over_fat_router() {
    let mut bench = Bench::new();
    let mut rng = Rng(200);
    let mut cipher = AuthCipher;

    let s0 = bench.with_stores(|router, keys| {
        let pw = BufSecret::<PASSWORD_BYTES>::new(b"initial-pass-00");
        let mut staged = None;
        with_work(|w| stage_wifi_network(router, keys, &mut cipher, &mut rng, &Scopes, &Wipe, b"Net0", &pw, w, &mut staged)).unwrap();
        let cand = staged.unwrap();
        assert_eq!(with_work(|w| commit_staged_wifi_network(router, keys, &mut cipher, &Scopes, &Wipe, &cand, w)), WifiCommit::Saved);
        cand
    });

    let cand_update = bench.with_stores(|router, keys| {
        let pw = BufSecret::<PASSWORD_BYTES>::new(b"updated-pass-99");
        let mut staged = None;
        with_work(|w| stage_wifi_network(router, keys, &mut cipher, &mut rng, &Scopes, &Wipe, b"Net0", &pw, w, &mut staged)).unwrap();
        staged.unwrap()
    });
    bench.model.faults.push(Fault::new(Op::Sync, 1, 10, Effect::Errno("EIO"), 0));
    let commit = bench.with_stores(|router, keys| {
        with_work(|w| commit_staged_wifi_network(router, keys, &mut cipher, &Scopes, &Wipe, &cand_update, w))
    });
    assert_eq!(commit, WifiCommit::Unconfirmed, "sync failure leaving buffered bytes must be Unconfirmed");

    // Same-boot restore while `facts.sync_failed` is still set MUST fail closed
    // with ZERO native writes (never running `active.settle()` to flush buffered data)!
    bench.model.faults.clear();
    let path0 = alloc::format!("{STATE}/newt-net.nrs");
    let durable_before = bench.model.files[&path0].durable.clone();
    let trace_start = bench.model.trace.len();
    bench.with_stores(|router, keys| {
        let mut choice = WifiChoice::default();
        let mut pw = BufSecret::<PASSWORD_BYTES>::empty();
        let rep = with_work(|w| restore_wifi_slot(router, keys, &mut cipher, &Scopes, &Wipe, s0.index(), &mut choice, Some(&mut pw), w));
        assert!(!rep.opened && !choice.saved, "unsettled restore must fail closed");
        let mut emitted = 0usize;
        let inv = with_work(|w| enumerate_wifi_networks(router, keys, &mut cipher, &Scopes, &Wipe, w, |_| emitted += 1));
        assert!(!inv.is_complete() && emitted == 0);
        let pref = with_work(|w| restore_preferred_wifi_network(router, keys, &mut cipher, &Scopes, &Wipe, &mut choice, Some(&mut pw), w));
        assert!(pref.selected.is_none());
    });
    let new_ops = &bench.model.trace[trace_start..];
    assert!(
        !new_ops.iter().any(|line| line.starts_with("write ") || line.starts_with("sync ")),
        "unsettled same-boot Wi-Fi restore wrote/synced SD: {new_ops:?}"
    );
    assert_eq!(bench.model.files[&path0].durable, durable_before, "buffered bytes were persisted during restore");

    bench.cold_boot();
    bench.with_stores(|router, keys| {
        let mut choice = WifiChoice::default();
        let mut pw = BufSecret::<PASSWORD_BYTES>::empty();
        let rep = with_work(|w| restore_wifi_slot(router, keys, &mut cipher, &Scopes, &Wipe, s0.index(), &mut choice, Some(&mut pw), w));
        assert!(rep.opened && &pw.bytes()[..pw.size()] == b"initial-pass-00");
    });
}

#[test]
fn mirrored_tombstone_prevents_revival_over_fat_router() {
    let mut bench = Bench::new();
    let mut rng = Rng(300);
    let mut cipher = AuthCipher;

    let (s0, s1) = bench.with_stores(|router, keys| {
        let p0 = BufSecret::<PASSWORD_BYTES>::new(b"pass-zero-12345");
        let p1 = BufSecret::<PASSWORD_BYTES>::new(b"pass-one-678901");
        let (mut st0, mut st1) = (None, None);
        with_work(|w| stage_wifi_network(router, keys, &mut cipher, &mut rng, &Scopes, &Wipe, b"Zero", &p0, w, &mut st0)).unwrap();
        let c0 = st0.unwrap();
        assert_eq!(with_work(|w| commit_staged_wifi_network(router, keys, &mut cipher, &Scopes, &Wipe, &c0, w)), WifiCommit::Saved);
        with_work(|w| stage_wifi_network(router, keys, &mut cipher, &mut rng, &Scopes, &Wipe, b"One", &p1, w, &mut st1)).unwrap();
        let c1 = st1.unwrap();
        assert_eq!(with_work(|w| commit_staged_wifi_network(router, keys, &mut cipher, &Scopes, &Wipe, &c1, w)), WifiCommit::Saved);
        (c0, c1)
    });

    bench.with_stores(|router, keys| {
        let inv = with_work(|w| scan_wifi_inventory(router, keys, &mut cipher, &Scopes, &Wipe, w));
        let entry1 = inv.entries[s1.index().as_usize()].unwrap();
        assert_eq!(forget_wifi_slot(router, &entry1).record, WifiCommit::Saved);
        assert!(slot_both_match_empty(router, s1.index()), "tombstone was not mirrored to both A/B slots");
    });

    let path1 = alloc::format!("{STATE}/newt-net1.nrs");
    let slot_seq = |bytes: &[u8], sectors: [usize; 2]| -> u32 {
        sectors
            .iter()
            .filter_map(|&s| {
                let rec = &bytes[s * 512..s * 512 + 256];
                (&rec[0..4] == b"NRSK").then(|| get32(rec, 20 + 8))
            })
            .max()
            .expect("expected valid NRSK slot copy")
    };
    let snapshot_bytes = bench.model.files[&path1].durable.clone();
    let seq_slot0 = slot_seq(&snapshot_bytes, [3, 4]);
    let seq_slot1 = slot_seq(&snapshot_bytes, [5, 6]);
    assert_ne!(seq_slot0, seq_slot1, "mirrored A/B tombstones must carry distinct generations");
    let (newest_sectors, older_sectors) = if seq_slot0 > seq_slot1 {
        ([3usize, 4usize], [5usize, 6usize])
    } else {
        ([5usize, 6usize], [3usize, 4usize])
    };
    // Verify damaging BOTH copies of the NEWEST logical slot AND (independently)
    // damaging BOTH copies of the OLDER logical slot never revives credentials!
    for victim_sectors in [newest_sectors, older_sectors] {
        {
            let file = bench.model.files.get_mut(&path1).unwrap();
            file.durable = snapshot_bytes.clone();
            file.readable = snapshot_bytes.clone();
            for sector in victim_sectors {
                file.durable[sector * 512 + 20] ^= 0xff;
                file.readable[sector * 512 + 20] ^= 0xff;
            }
        }
        bench.cold_boot();
        bench.with_stores(|router, keys| {
            let mut choice = WifiChoice::default();
            let rep = with_work(|w| restore_wifi_slot(router, keys, &mut cipher, &Scopes, &Wipe, s1.index(), &mut choice, None, w));
            assert!(!rep.network, "damaged newest slot revived forgotten credentials");
            assert!(!rep.opened);
            let r0 = with_work(|w| restore_wifi_slot(router, keys, &mut cipher, &Scopes, &Wipe, s0.index(), &mut choice, None, w));
            assert!(r0.opened && &choice.name[..4] == b"Zero");
        });
    }
}

#[test]
fn card_swap_during_native_writable_open_leaves_zero_mutations_on_replacement_card() {
    struct SwapOnMountCard {
        session: u64,
        swap_at_mount: u32,
        mounts: u32,
    }
    impl StateMedium<Model> for SwapOnMountCard {
        const STATE: &'static str = STATE;
        const STATS: &'static str = "data/newt-sd/Newt/Stats";
        fn release_pages_for_state(&mut self) {}
        fn mount(&mut self, _: Option<&mut Model>) -> bool {
            self.mounts += 1;
            if self.swap_at_mount != 0 && self.mounts >= self.swap_at_mount {
                self.session = 2; // Card swapped inside mount() right as RW begin runs!
            }
            true
        }
        fn card_session_id(&self) -> u64 { self.session }
    }

    let mut model = Model::default();
    let mut router_nvs = NvsStore::default();
    let mut key_nvs = NvsStore::default();
    let mut facts = StateFacts::default();
    let mut medium = SwapOnMountCard { session: 1, swap_at_mount: 0, mounts: 0 };
    let mut rng = Rng(401);
    let mut cipher = AuthCipher;

    // Stage an addition into absent newt-net.nrs on session 1.
    let cand = {
        let mut router = ReadingStateRouter::new(Nvs::new(&mut router_nvs), &mut facts, &mut medium, &mut model);
        let mut keys = Nvs::new(&mut key_nvs);
        let pw = BufSecret::<PASSWORD_BYTES>::new(b"swap-during-begin");
        let mut staged = None;
        with_work(|w| stage_wifi_network(&mut router, &mut keys, &mut cipher, &mut rng, &Scopes, &Wipe, b"SwapBegin", &pw, w, &mut staged)).unwrap();
        staged.unwrap()
    };

    // Simulate card swapping right as `begin_in_session` calls `mount()` on the absent file:
    let trace_start = model.trace.len();
    let files_before = model.files.len();
    medium.swap_at_mount = medium.mounts + 1;
    {
        let mut router = ReadingStateRouter::new(Nvs::new(&mut router_nvs), &mut facts, &mut medium, &mut model);
        assert_eq!(
            router.begin_in_session(cand.index().namespace(), false, 1),
            StorageOpen::Failed,
            "begin_in_session must fail closed when mount() swaps to session 2"
        );
    }
    assert_eq!(model.files.len(), files_before, "Record::create created a file on the replacement card");
    let new_ops = &model.trace[trace_start..];
    assert!(
        !new_ops.iter().any(|l| l.starts_with("write ") || l.starts_with("sync ") || l.starts_with("rename ") || l.starts_with("mkdir ")),
        "writable open mutated replacement card before detecting swap: {new_ops:?}"
    );
}
