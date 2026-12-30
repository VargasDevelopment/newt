// SPDX-License-Identifier: MIT
//! Focused regression tests closing session-continuity, transaction-isolation,
//! key-creation atomicity, verification-swap, and buffer-bounds classes.
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::string::ToString;
use alloc::vec::Vec;
use core::cell::Cell;

use crate::durable::{Backend, BlobRead, DurableWrite, SLOT_KEYS, StorageOpen};
use super::super::hint::{WifiHintTarget, clear_wifi_hint, save_wifi_hint};
use super::super::workflow::{Cipher, KEY_NAME, KEY_NAMESPACE, Secret, WifiChoice, WifiCommit};
use super::super::{BYTES, NAMESPACE, PASSWORD_BYTES};
use super::ops::*;
use super::tests::{
    AuthCipher, MemStore, MultiKeyPort, TestRandom, TestScopes, TestSecret, TestWipe, WorkBuf,
    add_network,
};
use super::*;

struct SwapCardOnBegin<F> {
    a: MemStore,
    b: MemStore,
    swapped: bool,
    trigger: F,
}

impl<F: FnMut(&str, bool) -> bool> SwapCardOnBegin<F> {
    fn new(a: MemStore, b: MemStore, trigger: F) -> Self {
        Self { a, b, swapped: false, trigger }
    }
}

impl<F: FnMut(&str, bool) -> bool> Backend for SwapCardOnBegin<F> {
    fn begin(&mut self, ns: &str, ro: bool) -> StorageOpen {
        if (self.trigger)(ns, ro) {
            self.swapped = true;
        }
        if self.swapped { self.b.begin(ns, ro) } else { self.a.begin(ns, ro) }
    }
    fn end(&mut self) {
        self.a.end();
        self.b.end();
    }
    fn read_blob(&mut self, k: &str, out: &mut [u8]) -> BlobRead {
        if self.swapped { self.b.read_blob(k, out) } else { self.a.read_blob(k, out) }
    }
    fn put_bytes(&mut self, p: DurableWrite, k: &str, b: &[u8]) -> usize {
        if self.swapped { self.b.put_bytes(p, k, b) } else { self.a.put_bytes(p, k, b) }
    }
    fn readback_durable(&self) -> bool {
        if self.swapped { self.b.readback_durable() } else { self.a.readback_durable() }
    }
}

impl<F: FnMut(&str, bool) -> bool> WifiCardBackend for SwapCardOnBegin<F> {
    fn card_session(&mut self) -> Option<u64> {
        if self.swapped { self.b.card_session() } else { self.a.card_session() }
    }
    fn namespace_absent(&mut self, ns: &str) -> bool {
        if self.swapped { self.b.namespace_absent(ns) } else { self.a.namespace_absent(ns) }
    }
    fn namespace_initialized_empty(&mut self, ns: &str) -> bool {
        if self.swapped {
            self.b.namespace_initialized_empty(ns)
        } else {
            self.a.namespace_initialized_empty(ns)
        }
    }
    fn active_copies_all_zero(&mut self) -> bool {
        if self.swapped {
            self.b.active_copies_all_zero()
        } else {
            self.a.active_copies_all_zero()
        }
    }
}

struct SessionFlagCard<'a> {
    inner: MemStore,
    base_session: u64,
    flagged_session: Option<u64>,
    flag: &'a Cell<bool>,
}

impl Backend for SessionFlagCard<'_> {
    fn begin(&mut self, ns: &str, ro: bool) -> StorageOpen { self.inner.begin(ns, ro) }
    fn end(&mut self) { self.inner.end() }
    fn read_blob(&mut self, k: &str, out: &mut [u8]) -> BlobRead { self.inner.read_blob(k, out) }
    fn put_bytes(&mut self, p: DurableWrite, k: &str, b: &[u8]) -> usize {
        self.inner.put_bytes(p, k, b)
    }
    fn readback_durable(&self) -> bool { self.inner.readback_durable() }
}

impl WifiCardBackend for SessionFlagCard<'_> {
    fn card_session(&mut self) -> Option<u64> {
        if self.flag.get() { self.flagged_session } else { Some(self.base_session) }
    }
    fn namespace_absent(&mut self, ns: &str) -> bool { self.inner.namespace_absent(ns) }
    fn namespace_initialized_empty(&mut self, ns: &str) -> bool {
        self.inner.namespace_initialized_empty(ns)
    }
    fn active_copies_all_zero(&mut self) -> bool { self.inner.active_copies_all_zero() }
}

struct KeyBeginHook<'a, F> {
    inner: &'a mut MemStore,
    erase_calls: &'a Cell<u32>,
    on_begin: F,
}

impl<'a, F: FnMut(&str, bool, &mut MemStore)> KeyBeginHook<'a, F> {
    fn new(inner: &'a mut MemStore, erase_calls: &'a Cell<u32>, on_begin: F) -> Self {
        Self { inner, erase_calls, on_begin }
    }
}

impl<F: FnMut(&str, bool, &mut MemStore)> Backend for KeyBeginHook<'_, F> {
    fn begin(&mut self, ns: &str, ro: bool) -> StorageOpen {
        (self.on_begin)(ns, ro, self.inner);
        self.inner.begin(ns, ro)
    }
    fn end(&mut self) { self.inner.end() }
    fn read_blob(&mut self, k: &str, out: &mut [u8]) -> BlobRead { self.inner.read_blob(k, out) }
    fn put_bytes(&mut self, p: DurableWrite, k: &str, b: &[u8]) -> usize {
        self.inner.put_bytes(p, k, b)
    }
    fn readback_durable(&self) -> bool { self.inner.readback_durable() }
}

impl<F: FnMut(&str, bool, &mut MemStore)> MultiWifiKeyBackend for KeyBeginHook<'_, F> {
    fn backend(&mut self) -> &mut dyn Backend { self }
    fn erase_named_key(&mut self, key_name: &str) -> bool {
        self.erase_calls.set(self.erase_calls.get() + 1);
        MultiKeyPort(self.inner).erase_named_key(key_name)
    }
}

/// Seals a rollback duplicate open "Home" record into `target` using the extra key.
fn forge_open_home_duplicate(
    card: &mut MemStore,
    nvs: &mut MemStore,
    rng: &mut TestRandom,
    cipher: &mut AuthCipher,
    wb: &mut WorkBuf,
    target: WifiSlotIndex,
) -> super::super::SealedWifiNetwork {
    let mut dup_sealed = super::super::SealedWifiNetwork { network: true, ..Default::default() };
    wb.run(|w| {
        TestScopes.with_key(w.key.borrow(), &TestWipe, &mut |key| {
            assert_eq!(
                read_wifi_key_slot(&mut MultiKeyPort(nvs), WifiKeySlot::Extra, key, &TestWipe),
                WifiKeyReadStatus::Present
            );
            w.plain.fill(0);
            w.plain[0] = 4;
            w.plain[1..5].copy_from_slice(b"Home");
            w.plain[1 + super::super::NAME_BYTES] = 0; // open!
            assert!(rng.fill(&mut dup_sealed.nonce));
            let hdr = associated_for(target, true);
            assert!(cipher.seal(
                key.bytes(),
                &dup_sealed.nonce,
                &hdr,
                w.plain,
                &mut dup_sealed.cipher,
                &mut dup_sealed.tag,
            ));
            TestWipe.wipe(w.plain);
            key.clear(&TestWipe);
        });
    });
    assert_eq!(commit_wifi_slot_record(card, target, &dup_sealed), WifiCommit::Saved);
    dup_sealed
}

#[test]
fn staged_add_refuses_replacement_empty_card_session() {
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(101);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    // Staged addition on empty card A (session 1) MUST NOT commit to empty card B (session 2),
    // even though both cards have identical empty inventories.
    let mut card_a = MemStore { session: 1, ..MemStore::default() };
    let mut card_b = MemStore { session: 2, ..MemStore::default() };
    let pw = TestSecret::<PASSWORD_BYTES>::new(b"first-net-secret");
    let mut staged = None;
    wb.run(|w| {
        stage_wifi_network(
            &mut card_a,
            &mut MultiKeyPort(&mut nvs),
            &mut cipher,
            &mut rng,
            &TestScopes,
            &TestWipe,
            b"EmptyCardNet",
            &pw,
            w,
            &mut staged,
        )
    })
    .unwrap();
    let cand = staged.unwrap();
    assert_eq!(
        wb.run(|w| commit_staged_wifi_network(
            &mut card_b,
            &mut MultiKeyPort(&mut nvs),
            &mut cipher,
            &TestScopes,
            &TestWipe,
            &cand,
            w,
        )),
        WifiCommit::NotSaved,
        "staged addition committed to a different empty card session"
    );
    assert_eq!(card_b.writes, 0);
}

#[test]
fn forget_all_refuses_tombstone_write_on_card_swap_during_rw_open() {
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(102);
    let mut wb = WorkBuf::new();

    let mut fa_a = MemStore { session: 10, ..MemStore::default() };
    let mut fa_b = MemStore { session: 11, ..MemStore::default() };
    add_network(&mut fa_a, &mut nvs, &mut rng, b"CardA", b"secret-a");
    add_network(&mut fa_b, &mut nvs, &mut rng, b"CardB", b"secret-b");
    let b_writes_before = fa_b.writes;
    let mut fa_swap = SwapCardOnBegin::new(fa_a, fa_b, |ns, ro| !ro && ns == NAMESPACE);
    let fa_rep = wb.run(|w| {
        forget_all_wifi_networks(&mut fa_swap, &mut MultiKeyPort(&mut nvs), &TestScopes, &TestWipe, w)
    });
    assert_eq!(fa_rep.status, ForgetAllStatus::Incomplete);
    assert_eq!(fa_swap.b.writes, b_writes_before, "Forget All tombstoned unrelated replacement card B");
    assert!(nvs.get_durable(KEY_NAMESPACE, KEY_NAME).is_some());
}

#[test]
fn preferred_restore_rejects_mixed_session_inventory_on_mid_scan_swap() {
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(103);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    let mut r_a = MemStore { session: 20, ..MemStore::default() };
    let mut r_b = MemStore { session: 21, ..MemStore::default() };
    add_network(&mut r_a, &mut nvs, &mut rng, b"NetOne", b"pw-one-12345");
    add_network(&mut r_b, &mut nvs, &mut rng, b"NetOne", b"pw-one-12345");
    let mut mid_swap = SwapCardOnBegin::new(r_a, r_b, |ns, _| ns == "newt_net3");
    let mut choice = WifiChoice::default();
    let mut out_pw = TestSecret::<PASSWORD_BYTES>::new(b"dirty-prev");
    let pref = wb.run(|w| {
        restore_preferred_wifi_network(
            &mut mid_swap,
            &mut MultiKeyPort(&mut nvs),
            &mut cipher,
            &TestScopes,
            &TestWipe,
            &mut choice,
            Some(&mut out_pw),
            w,
        )
    });
    assert_eq!((pref.selected, pref.used_hint), (None, false), "mixed-session inventory was accepted");
    assert!(!choice.saved && out_pw.size() == 0 && out_pw.bytes() == &[0; PASSWORD_BYTES]);
}

#[test]
fn commit_slot_and_hint_report_unconfirmed_on_swap_during_fallback_read() {
    let mut card = MemStore { session: 1, ..MemStore::default() };
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(131);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    let existing = add_network(&mut card, &mut nvs, &mut rng, b"Original", b"orig-pass");
    let mut staged = None;
    let new_pw = TestSecret::<PASSWORD_BYTES>::new(b"updated-pass");
    wb.run(|w| {
        stage_wifi_network(
            &mut card,
            &mut MultiKeyPort(&mut nvs),
            &mut cipher,
            &mut rng,
            &TestScopes,
            &TestWipe,
            b"Original",
            &new_pw,
            w,
            &mut staged,
        )
    })
    .unwrap();
    let cand = staged.unwrap();

    struct SwapOnFallbackRead {
        a: MemStore,
        b: MemStore,
        wrote_once: bool,
        swapped: bool,
    }
    impl Backend for SwapOnFallbackRead {
        fn begin(&mut self, ns: &str, ro: bool) -> StorageOpen {
            if ro && self.wrote_once {
                self.swapped = true;
            }
            if self.swapped { self.b.begin(ns, ro) } else { self.a.begin(ns, ro) }
        }
        fn end(&mut self) {
            self.a.end();
            self.b.end();
        }
        fn read_blob(&mut self, k: &str, out: &mut [u8]) -> BlobRead {
            if self.swapped { self.b.read_blob(k, out) } else { self.a.read_blob(k, out) }
        }
        fn put_bytes(&mut self, _p: DurableWrite, _k: &str, _b: &[u8]) -> usize {
            self.wrote_once = true;
            0
        }
        fn readback_durable(&self) -> bool { true }
    }
    impl WifiCardBackend for SwapOnFallbackRead {
        fn card_session(&mut self) -> Option<u64> {
            if self.swapped { Some(2) } else { Some(1) }
        }
        fn namespace_absent(&mut self, ns: &str) -> bool {
            if self.swapped { self.b.namespace_absent(ns) } else { self.a.namespace_absent(ns) }
        }
        fn namespace_initialized_empty(&mut self, ns: &str) -> bool {
            if self.swapped {
                self.b.namespace_initialized_empty(ns)
            } else {
                self.a.namespace_initialized_empty(ns)
            }
        }
        fn active_copies_all_zero(&mut self) -> bool {
            if self.swapped {
                self.b.active_copies_all_zero()
            } else {
                self.a.active_copies_all_zero()
            }
        }
    }

    let mut b_card = MemStore { session: 2, ..MemStore::default() };
    add_network(&mut b_card, &mut nvs, &mut rng, b"Different", b"diff-pass");
    let mut fb_swap = SwapOnFallbackRead { a: card, b: b_card, wrote_once: false, swapped: false };
    assert_eq!(
        commit_wifi_slot_record(&mut fb_swap, cand.index(), cand.sealed()),
        WifiCommit::Unconfirmed,
        "swap during fallback verification reported NotSaved instead of Unconfirmed"
    );
    fb_swap.wrote_once = false;
    fb_swap.swapped = false;
    assert_eq!(
        save_wifi_hint(&mut fb_swap, WifiHintTarget { index: existing.index(), nonce: *existing.nonce() }),
        WifiCommit::Unconfirmed
    );
}

#[test]
fn forget_all_aborts_before_key_erase_on_card_drop_during_key_status_read() {
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(132);
    let mut wb = WorkBuf::new();

    let mut card_k = MemStore { session: 30, ..MemStore::default() };
    add_network(&mut card_k, &mut nvs, &mut rng, b"K0", b"k0-secret");
    add_network(&mut card_k, &mut nvs, &mut rng, b"K1", b"k1-secret");
    let drop_flag = Cell::new(false);
    let erase_calls = Cell::new(0u32);
    let mut fc = SessionFlagCard {
        inner: card_k,
        base_session: 30,
        flagged_session: None,
        flag: &drop_flag,
    };
    let mut dk = KeyBeginHook::new(&mut nvs, &erase_calls, |ns, ro, _| {
        if ro && ns == KEY_NAMESPACE {
            drop_flag.set(true);
        }
    });
    let fa = wb.run(|w| forget_all_wifi_networks(&mut fc, &mut dk, &TestScopes, &TestWipe, w));
    assert_eq!(fa.status, ForgetAllStatus::Incomplete);
    assert_eq!(erase_calls.get(), 0, "erase_named_key ran after card dropped during key-status read");
    assert!(nvs.get_durable(KEY_NAMESPACE, KEY_NAME).is_some());
    assert!(nvs.get_durable(KEY_NAMESPACE, EXTRA_KEY_NAME).is_some());
}

#[test]
fn key_creation_refuses_existing_or_malformed_key_in_rw_transaction() {
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(157);
    let mut wb = WorkBuf::new();

    // Existing valid key inside writable transaction must never be overwritten.
    let original_key = [0x5Au8; 32];
    nvs.insert_durable(KEY_NAMESPACE, EXTRA_KEY_NAME, &original_key);
    let res = wb.run(|w| {
        let mut commit = WifiCommit::Saved;
        TestScopes.with_key(w.key.borrow(), &TestWipe, &mut |key| {
            commit = write_wifi_key_slot(
                &mut MultiKeyPort(&mut nvs),
                WifiKeySlot::Extra,
                &mut rng,
                key,
                w.observed.borrow(),
                w.readback,
                &TestScopes,
                &TestWipe,
            );
        });
        commit
    });
    assert_eq!(res, WifiCommit::NotSaved, "write_wifi_key_slot overwrote existing key");
    assert_eq!(nvs.get_durable(KEY_NAMESPACE, EXTRA_KEY_NAME).unwrap().as_slice(), &original_key);

    // Malformed key inside writable transaction is also never overwritten.
    nvs.insert_durable(KEY_NAMESPACE, KEY_NAME, &[0x33u8; 12]);
    let res_mal = wb.run(|w| {
        let mut commit = WifiCommit::Saved;
        TestScopes.with_key(w.key.borrow(), &TestWipe, &mut |key| {
            commit = write_wifi_key_slot(
                &mut MultiKeyPort(&mut nvs),
                WifiKeySlot::Primary,
                &mut rng,
                key,
                w.observed.borrow(),
                w.readback,
                &TestScopes,
                &TestWipe,
            );
        });
        commit
    });
    assert_eq!(res_mal, WifiCommit::NotSaved);
    assert_eq!(nvs.get_durable(KEY_NAMESPACE, KEY_NAME).unwrap().as_slice(), &[0x33u8; 12]);
}

#[test]
fn forget_ssid_marks_slot_unresolved_when_rw_open_fails() {
    let mut card = MemStore::default();
    let mut clean_nvs = MemStore::default();
    let mut rng = TestRandom(158);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    add_network(&mut card, &mut clean_nvs, &mut rng, b"FlakySlot", b"flaky-pw");
    struct FailRwOpen(MemStore);
    impl Backend for FailRwOpen {
        fn begin(&mut self, ns: &str, ro: bool) -> StorageOpen {
            if !ro && ns == NAMESPACE {
                return StorageOpen::Failed;
            }
            self.0.begin(ns, ro)
        }
        fn end(&mut self) { self.0.end() }
        fn read_blob(&mut self, k: &str, out: &mut [u8]) -> BlobRead { self.0.read_blob(k, out) }
        fn put_bytes(&mut self, p: DurableWrite, k: &str, b: &[u8]) -> usize {
            self.0.put_bytes(p, k, b)
        }
        fn readback_durable(&self) -> bool { self.0.readback_durable() }
    }
    impl WifiCardBackend for FailRwOpen {
        fn card_session(&mut self) -> Option<u64> { self.0.card_session() }
        fn namespace_absent(&mut self, ns: &str) -> bool { self.0.namespace_absent(ns) }
        fn namespace_initialized_empty(&mut self, ns: &str) -> bool {
            self.0.namespace_initialized_empty(ns)
        }
        fn active_copies_all_zero(&mut self) -> bool { self.0.active_copies_all_zero() }
    }
    let mut flaky = FailRwOpen(card);
    let rep = wb.run(|w| {
        forget_wifi_ssid(
            &mut flaky,
            &mut MultiKeyPort(&mut clean_nvs),
            &mut cipher,
            &TestScopes,
            &TestWipe,
            b"FlakySlot",
            w,
        )
    });
    assert_eq!((rep.matched_mask, rep.removed_mask, rep.unresolved_mask), (1 << 0, 0, 1 << 0));
}

#[test]
fn wifi_slot_backend_rejects_short_output_buffer_without_panicking() {
    struct ReportsFullSize;
    impl Backend for ReportsFullSize {
        fn begin(&mut self, _: &str, _: bool) -> StorageOpen { StorageOpen::Opened }
        fn end(&mut self) {}
        fn read_blob(&mut self, _: &str, _: &mut [u8]) -> BlobRead { BlobRead::Present(BYTES) }
        fn put_bytes(&mut self, _: DurableWrite, _: &str, _: &[u8]) -> usize { 0 }
        fn readback_durable(&self) -> bool { true }
    }
    let mut fake = ReportsFullSize;
    let mut slot_be = WifiSlotBackend::new(&mut fake, WifiSlotIndex::FIRST, None);
    let mut short = [0u8; 8];
    assert_eq!(slot_be.read_blob("slot0", &mut short), BlobRead::Failed);
    let mut valid_empty = [0u8; BYTES];
    assert!(IndexedWifiCodec::encode_bytes(IndexedSealedWifi::empty(WifiSlotIndex::FIRST), 1, &mut valid_empty));
    assert_eq!(slot_be.readback_bytes("slot0", &valid_empty, &mut short), BlobRead::Failed);
}

#[test]
fn clear_wifi_hint_fails_closed_when_card_unmounted() {
    let mut unmounted = MemStore { mounted: false, ..MemStore::default() };
    assert_eq!(clear_wifi_hint(&mut unmounted), WifiCommit::NotSaved);
}

#[test]
fn interrupted_forget_ssid_and_forget_all_preserve_preferred_over_duplicate() {
    let mut card = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(191);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    // Secured slot 0 ("Home") + suppressed open rollback duplicate at slot 2 ("Home").
    let s0 = add_network(&mut card, &mut nvs, &mut rng, b"Home", b"secured-pw-0");
    add_network(&mut card, &mut nvs, &mut rng, b"Other", b"other-pw-1");
    let s2_open = add_network(&mut card, &mut nvs, &mut rng, b"TempOpen", b"");
    forge_open_home_duplicate(&mut card, &mut nvs, &mut rng, &mut cipher, &mut wb, s2_open.index());

    // Interrupt forget_wifi_ssid on the duplicate slot (first write fails):
    // preferred secured slot 0 MUST stay intact and never promote open slot 2.
    card.put_calls = 0;
    card.fail_put_at = Some(1);
    let f_cut = wb.run(|w| {
        forget_wifi_ssid(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, b"Home", w)
    });
    card.fail_put_at = None;
    assert_eq!(f_cut.removed_mask, 0);
    assert_ne!(f_cut.unresolved_mask & (1 << 0), 0, "preferred slot must be preserved when duplicate removal fails");
    card.power_cut();
    let mut choice = WifiChoice::default();
    let pref = wb.run(|w| {
        restore_preferred_wifi_network(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, &mut choice, None, w)
    });
    assert_eq!(pref.selected, Some(s0.index()), "interrupted forget_wifi_ssid promoted suppressed open duplicate");
    assert_eq!(pref.slot.unwrap().security, WifiSecurity::Secured);

    // Interrupt forget_all_wifi_networks after slot 2 succeeds and slot 1 fails:
    // slot 2 is deleted BEFORE slot 0, so secured slot 0 is NEVER deleted while open slot 2 remains.
    card.put_calls = 0;
    card.fail_put_at = Some(3);
    let fa_cut = wb.run(|w| forget_all_wifi_networks(&mut card, &mut MultiKeyPort(&mut nvs), &TestScopes, &TestWipe, w));
    card.fail_put_at = None;
    assert_eq!(fa_cut.status, ForgetAllStatus::Incomplete);
    card.power_cut();
    let pref2 = wb.run(|w| {
        restore_preferred_wifi_network(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, &mut choice, None, w)
    });
    assert_eq!(pref2.selected, Some(s0.index()), "interrupted forget_all promoted suppressed duplicate");
    assert_eq!(pref2.slot.unwrap().security, WifiSecurity::Secured);
}

#[test]
fn staged_create_refuses_unmirrored_tombstone_on_rw_open() {
    let mut rng = TestRandom(192);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();
    let pw = TestSecret::<PASSWORD_BYTES>::new(b"beta-secret");

    struct UnmirrorOnRwOpen {
        inner: MemStore,
        replace_with_live: Option<Vec<u8>>,
    }
    impl Backend for UnmirrorOnRwOpen {
        fn begin(&mut self, ns: &str, ro: bool) -> StorageOpen {
            if !ro && ns == NAMESPACE {
                let s0 = self.inner.get_durable(NAMESPACE, SLOT_KEYS[0]).cloned().unwrap();
                let s1 = self.inner.get_durable(NAMESPACE, SLOT_KEYS[1]).cloned().unwrap();
                let older_key = if crate::wire::get32(&s0, 8) < crate::wire::get32(&s1, 8) {
                    SLOT_KEYS[0]
                } else {
                    SLOT_KEYS[1]
                };
                if let Some(live) = self.replace_with_live.as_ref() {
                    self.inner.insert_durable(NAMESPACE, older_key, live);
                } else {
                    if let Some(m) = self.inner.buffered.get_mut(NAMESPACE) { m.remove(older_key); }
                    if let Some(m) = self.inner.durable.get_mut(NAMESPACE) { m.remove(older_key); }
                }
            }
            self.inner.begin(ns, ro)
        }
        fn end(&mut self) { self.inner.end() }
        fn read_blob(&mut self, k: &str, out: &mut [u8]) -> BlobRead { self.inner.read_blob(k, out) }
        fn put_bytes(&mut self, p: DurableWrite, k: &str, b: &[u8]) -> usize {
            self.inner.put_bytes(p, k, b)
        }
        fn readback_durable(&self) -> bool { self.inner.readback_durable() }
    }
    impl WifiCardBackend for UnmirrorOnRwOpen {
        fn card_session(&mut self) -> Option<u64> { self.inner.card_session() }
        fn namespace_absent(&mut self, ns: &str) -> bool { self.inner.namespace_absent(ns) }
        fn namespace_initialized_empty(&mut self, ns: &str) -> bool {
            self.inner.namespace_initialized_empty(ns)
        }
        fn active_copies_all_zero(&mut self) -> bool { self.inner.active_copies_all_zero() }
    }

    // Missing peer copy (1 intact empty tombstone, 1 absent peer):
    let mut card2 = MemStore::default();
    let mut nvs2 = MemStore::default();
    let first = add_network(&mut card2, &mut nvs2, &mut rng, b"Alpha", b"alpha-secret");
    let inv2 = wb.run(|w| scan_wifi_inventory(&mut card2, &mut MultiKeyPort(&mut nvs2), &mut cipher, &TestScopes, &TestWipe, w));
    assert_eq!(forget_wifi_slot(&mut card2, &inv2.entries[first.index().as_usize()].unwrap()).record, WifiCommit::Saved);
    let mut staged = None;
    wb.run(|w| stage_wifi_network(&mut card2, &mut MultiKeyPort(&mut nvs2), &mut cipher, &mut rng, &TestScopes, &TestWipe, b"Beta", &pw, w, &mut staged)).unwrap();
    let cand = staged.unwrap();
    let writes_before = card2.writes;
    let mut unmir = UnmirrorOnRwOpen { inner: card2, replace_with_live: None };
    assert_eq!(
        wb.run(|w| commit_staged_wifi_network(&mut unmir, &mut MultiKeyPort(&mut nvs2), &mut cipher, &TestScopes, &TestWipe, &cand, w)),
        WifiCommit::NotSaved,
        "create transaction recycled unmirrored tombstone (missing peer)"
    );
    assert_eq!(unmir.inner.writes, writes_before);

    // Older intact live record in peer copy + newer intact empty tombstone:
    let mut card2b = MemStore::default();
    let mut nvs2b = MemStore::default();
    let first2b = add_network(&mut card2b, &mut nvs2b, &mut rng, b"AlphaB", b"alpha-secret-b");
    let inv2b = wb.run(|w| scan_wifi_inventory(&mut card2b, &mut MultiKeyPort(&mut nvs2b), &mut cipher, &TestScopes, &TestWipe, w));
    assert_eq!(forget_wifi_slot(&mut card2b, &inv2b.entries[first2b.index().as_usize()].unwrap()).record, WifiCommit::Saved);
    let mut staged2b = None;
    wb.run(|w| stage_wifi_network(&mut card2b, &mut MultiKeyPort(&mut nvs2b), &mut cipher, &mut rng, &TestScopes, &TestWipe, b"BetaB", &pw, w, &mut staged2b)).unwrap();
    let cand2b = staged2b.unwrap();
    let mut old_live = [0u8; BYTES];
    assert!(IndexedWifiCodec::encode_bytes(IndexedSealedWifi { index: WifiSlotIndex::FIRST, sealed: *first2b.sealed() }, 1, &mut old_live));
    let wb2b = card2b.writes;
    let mut unmir_live = UnmirrorOnRwOpen { inner: card2b, replace_with_live: Some(old_live.to_vec()) };
    assert_eq!(
        wb.run(|w| commit_staged_wifi_network(&mut unmir_live, &mut MultiKeyPort(&mut nvs2b), &mut cipher, &TestScopes, &TestWipe, &cand2b, w)),
        WifiCommit::NotSaved,
        "create transaction recycled unmirrored tombstone (older live peer)"
    );
    assert_eq!(unmir_live.inner.writes, wb2b);
}

#[test]
fn slot_both_match_empty_rejects_buffered_non_durable_readback() {
    let mut buf_empty = MemStore::default();
    let mut enc1 = [0u8; BYTES];
    let mut enc2 = [0u8; BYTES];
    assert!(IndexedWifiCodec::encode_bytes(IndexedSealedWifi::empty(WifiSlotIndex::FIRST), 1, &mut enc1));
    assert!(IndexedWifiCodec::encode_bytes(IndexedSealedWifi::empty(WifiSlotIndex::FIRST), 2, &mut enc2));
    buf_empty.insert_durable(NAMESPACE, SLOT_KEYS[0], &enc1);
    buf_empty.insert_durable(NAMESPACE, SLOT_KEYS[1], &enc2);
    assert!(slot_both_match_empty(&mut buf_empty, WifiSlotIndex::FIRST));
    buf_empty.is_buffered = true;
    assert!(!slot_both_match_empty(&mut buf_empty, WifiSlotIndex::FIRST), "load_both_match ignored readback_durable()==false");
}

#[test]
fn enumerate_suppresses_rows_on_card_drop_during_key_status_read() {
    let mut ea = MemStore { session: 40, ..MemStore::default() };
    let mut en = MemStore::default();
    let mut rng = TestRandom(193);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    add_network(&mut ea, &mut en, &mut rng, b"Row0", b"row0-pw");
    let drop_at_key = Cell::new(false);
    struct DropOnExtraKeyRead<'a> {
        inner: &'a mut MemStore,
        dropped: &'a Cell<bool>,
    }
    impl Backend for DropOnExtraKeyRead<'_> {
        fn begin(&mut self, ns: &str, ro: bool) -> StorageOpen { self.inner.begin(ns, ro) }
        fn end(&mut self) { self.inner.end() }
        fn read_blob(&mut self, k: &str, out: &mut [u8]) -> BlobRead {
            if k == EXTRA_KEY_NAME {
                self.dropped.set(true);
            }
            self.inner.read_blob(k, out)
        }
        fn put_bytes(&mut self, p: DurableWrite, k: &str, b: &[u8]) -> usize {
            self.inner.put_bytes(p, k, b)
        }
        fn readback_durable(&self) -> bool { self.inner.readback_durable() }
    }
    impl MultiWifiKeyBackend for DropOnExtraKeyRead<'_> {
        fn backend(&mut self) -> &mut dyn Backend { self }
        fn erase_named_key(&mut self, k: &str) -> bool { MultiKeyPort(self.inner).erase_named_key(k) }
    }
    let mut ec = SessionFlagCard {
        inner: ea,
        base_session: 40,
        flagged_session: None,
        flag: &drop_at_key,
    };
    let mut ek = DropOnExtraKeyRead { inner: &mut en, dropped: &drop_at_key };
    let mut emitted = Vec::new();
    let einv = wb.run(|w| {
        enumerate_wifi_networks(&mut ec, &mut ek, &mut cipher, &TestScopes, &TestWipe, w, |e| emitted.push(e))
    });
    assert!(!einv.card_available);
    assert!(emitted.is_empty(), "enumerate_wifi_networks published rows after session loss during key read");
    assert!(einv.entries.iter().all(|e| e.is_none()));
}

#[test]
fn uncertain_or_unmirrored_higher_slot_blocks_primary_ssid_forget() {
    let mut card = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(223);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    // Secured slot 0 ("Home") + suppressed open duplicate at slot 2 ("Home").
    let s0 = add_network(&mut card, &mut nvs, &mut rng, b"Home", b"secured-pw-0");
    add_network(&mut card, &mut nvs, &mut rng, b"Mid", b"mid-pw-1");
    let s2 = add_network(&mut card, &mut nvs, &mut rng, b"Placeholder", b"");
    let dup_sealed = forge_open_home_duplicate(&mut card, &mut nvs, &mut rng, &mut cipher, &mut wb, s2.index());

    // Transient read failure on slot 2 MUST preserve secured slot 0 (never promote open slot 2).
    card.fail_open_ns = Some("newt_net2".to_string());
    let f_read_fail = wb.run(|w| {
        forget_wifi_ssid(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, b"Home", w)
    });
    card.fail_open_ns = None;
    assert_eq!(f_read_fail.removed_mask, 0);
    assert_eq!(f_read_fail.unresolved_mask, (1 << 0) | (1 << 2));
    let mut choice = WifiChoice::default();
    let pref = wb.run(|w| {
        restore_preferred_wifi_network(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, &mut choice, None, w)
    });
    assert_eq!(pref.selected, Some(s0.index()));
    assert_eq!(pref.slot.unwrap().security, WifiSecurity::Secured);

    // Unmirrored tombstone on slot 2 whose mirror repair fails MUST ALSO preserve secured slot 0.
    let mut live2 = [0u8; BYTES];
    let mut empty2 = [0u8; BYTES];
    assert!(IndexedWifiCodec::encode_bytes(IndexedSealedWifi { index: s2.index(), sealed: dup_sealed }, 10, &mut live2));
    assert!(IndexedWifiCodec::encode_bytes(IndexedSealedWifi::empty(s2.index()), 11, &mut empty2));
    card.insert_durable("newt_net2", SLOT_KEYS[0], &live2);
    card.insert_durable("newt_net2", SLOT_KEYS[1], &empty2);
    card.put_calls = 0;
    card.fail_put_at = Some(1);
    let f_unmir = wb.run(|w| {
        forget_wifi_ssid(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, b"Home", w)
    });
    card.fail_put_at = None;
    assert_eq!(f_unmir.removed_mask, 0, "primary slot deleted despite failed unmirrored-tombstone repair at higher index");
    assert_ne!(f_unmir.unresolved_mask & (1 << 0), 0);
}

#[test]
fn forget_one_rejects_swapped_card_or_mismatched_nonce() {
    let mut card_a = MemStore { session: 50, ..MemStore::default() };
    let mut card_b = MemStore { session: 51, ..MemStore::default() };
    let mut nvs_ab = MemStore::default();
    let mut rng = TestRandom(224);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    add_network(&mut card_a, &mut nvs_ab, &mut rng, b"NetA", b"secret-a-00");
    add_network(&mut card_b, &mut nvs_ab, &mut rng, b"NetB", b"secret-b-00");
    let inv_a = wb.run(|w| {
        scan_wifi_inventory(&mut card_a, &mut MultiKeyPort(&mut nvs_ab), &mut cipher, &TestScopes, &TestWipe, w)
    });
    let entry_a = inv_a.entries[0].unwrap();
    let b_writes = card_b.writes;
    assert_eq!(forget_wifi_slot(&mut card_b, &entry_a).record, WifiCommit::NotSaved);
    assert_eq!(card_b.writes, b_writes, "Forget One deleted unrelated network on swapped card");
    // Even with the same session number, a different nonce at slot 0 is refused.
    card_b.session = 50;
    assert_eq!(forget_wifi_slot(&mut card_b, &entry_a).record, WifiCommit::NotSaved);
    assert_eq!(card_b.writes, b_writes);
}

#[test]
fn forget_all_refuses_to_erase_replacement_key_installed_before_rw_open() {
    let mut card_k = MemStore { session: 60, ..MemStore::default() };
    let mut nvs_k = MemStore::default();
    let mut rng = TestRandom(225);
    let mut wb = WorkBuf::new();

    add_network(&mut card_k, &mut nvs_k, &mut rng, b"SwapKey0", b"pw-swap-key");
    let new_key = [0x99u8; 32];
    let erase_count = Cell::new(0u32);
    let mut sk = KeyBeginHook::new(&mut nvs_k, &erase_count, |ns, ro, store| {
        if !ro && ns == KEY_NAMESPACE {
            store.insert_durable(KEY_NAMESPACE, KEY_NAME, &new_key);
        }
    });
    let fa_swap = wb.run(|w| forget_all_wifi_networks(&mut card_k, &mut sk, &TestScopes, &TestWipe, w));
    assert_eq!(fa_swap.status, ForgetAllStatus::Incomplete);
    assert_eq!(fa_swap.primary_key, WifiCommit::NotSaved);
    assert_eq!(erase_count.get(), 0, "Forget All erased a newly installed replacement key");
    assert_eq!(nvs_k.get_durable(KEY_NAMESPACE, KEY_NAME).unwrap().as_slice(), &new_key);
}

#[test]
fn forget_all_never_completes_on_buffered_key_absence() {
    let mut empty_card = MemStore { session: 70, ..MemStore::default() };
    let mut buf_nvs = MemStore { is_buffered: true, ..MemStore::default() };
    let mut wb = WorkBuf::new();

    let fa_buf = wb.run(|w| {
        forget_all_wifi_networks(&mut empty_card, &mut MultiKeyPort(&mut buf_nvs), &TestScopes, &TestWipe, w)
    });
    assert_eq!(fa_buf.status, ForgetAllStatus::Incomplete, "buffered key absence reported Forget All Completed");
    assert_eq!(fa_buf.primary_key, WifiCommit::Unconfirmed);
}

#[test]
fn forget_one_refuses_primary_while_higher_duplicate_exists_until_cleared() {
    let mut card = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(251);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    add_network(&mut card, &mut nvs, &mut rng, b"Home", b"secured-pw-0");
    let s1 = add_network(&mut card, &mut nvs, &mut rng, b"Temp", b"");
    forge_open_home_duplicate(&mut card, &mut nvs, &mut rng, &mut cipher, &mut wb, s1.index());

    let inv = wb.run(|w| scan_wifi_inventory(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, w));
    let e0 = inv.entries[0].unwrap();
    let e1 = inv.entries[1].unwrap();
    assert!(e0.blocked_by_higher_slot());
    assert!(!e1.blocked_by_higher_slot());
    let w_before = card.writes;
    assert_eq!(forget_wifi_slot(&mut card, &e0).record, WifiCommit::NotSaved, "Forget One deleted preferred slot despite higher duplicate");
    assert_eq!(card.writes, w_before);

    // Deleting the duplicate slot itself succeeds, and then re-enumerated slot 0 can be forgotten cleanly.
    assert_eq!(forget_wifi_slot(&mut card, &e1).record, WifiCommit::Saved);
    let inv_after = wb.run(|w| scan_wifi_inventory(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, w));
    let e0_clean = inv_after.entries[0].unwrap();
    assert!(!e0_clean.blocked_by_higher_slot());
    assert_eq!(forget_wifi_slot(&mut card, &e0_clean).record, WifiCommit::Saved);
}

#[test]
fn forget_one_reports_unconfirmed_hint_on_transient_hint_open_failure() {
    let mut card = MemStore::default();
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(252);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    add_network(&mut card, &mut nvs, &mut rng, b"Home", b"secured-pw-0");
    let inv = wb.run(|w| scan_wifi_inventory(&mut card, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, w));
    let e0 = inv.entries[0].unwrap();
    card.fail_open_ns = Some(super::super::hint::HINT_NAMESPACE.to_string());
    let rep = forget_wifi_slot(&mut card, &e0);
    card.fail_open_ns = None;
    assert_eq!(rep.record, WifiCommit::Saved);
    assert_eq!(rep.hint, WifiCommit::Unconfirmed, "failed hint read reported Saved");
}

#[test]
fn buffered_nvs_keys_refuse_staging_and_key_creation() {
    let mut card_buf = MemStore::default();
    let mut nvs_buf = MemStore::default();
    let mut rng = TestRandom(253);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    add_network(&mut card_buf, &mut nvs_buf, &mut rng, b"Keep", b"keep-pass");
    nvs_buf.is_buffered = true;
    let pw = TestSecret::<PASSWORD_BYTES>::new(b"new-pass");
    let mut staged = None;
    assert_eq!(
        wb.run(|w| stage_wifi_network(&mut card_buf, &mut MultiKeyPort(&mut nvs_buf), &mut cipher, &mut rng, &TestScopes, &TestWipe, b"Keep", &pw, w, &mut staged)),
        Err(StageError::Refused(UpsertRefusal::IncompleteInventory)),
        "buffered present key allowed inventory open"
    );

    // Empty card + buffered present 32 B key in NVS -> inventory is empty, stage MUST refuse with KeyFailed.
    let mut empty_card_buf = MemStore::default();
    assert_eq!(
        wb.run(|w| stage_wifi_network(&mut empty_card_buf, &mut MultiKeyPort(&mut nvs_buf), &mut cipher, &mut rng, &TestScopes, &TestWipe, b"BrandNew", &pw, w, &mut staged)),
        Err(StageError::KeyFailed),
        "buffered present key authorized staging on empty card"
    );

    let mut empty_buf_nvs = MemStore { is_buffered: true, ..MemStore::default() };
    let wr = wb.run(|w| {
        let mut c = WifiCommit::Saved;
        TestScopes.with_key(w.key.borrow(), &TestWipe, &mut |key| {
            c = write_wifi_key_slot(&mut MultiKeyPort(&mut empty_buf_nvs), WifiKeySlot::Primary, &mut rng, key, w.observed.borrow(), w.readback, &TestScopes, &TestWipe);
        });
        c
    });
    assert_eq!(wr, WifiCommit::NotSaved, "write_wifi_key_slot accepted buffered Missing");
    assert_eq!(empty_buf_nvs.writes, 0);
}

#[test]
fn forget_all_refuses_mutated_or_oversized_malformed_key_erasure() {
    let mut card_mal = MemStore { session: 80, ..MemStore::default() };
    let mut nvs_mal = MemStore::default();
    let mut wb = WorkBuf::new();

    // Mutated malformed key (different length) between inspection and writable open.
    nvs_mal.insert_durable(KEY_NAMESPACE, KEY_NAME, &[0x11u8; 12]);
    let mal_erases = Cell::new(0u32);
    let mut sm = KeyBeginHook::new(&mut nvs_mal, &mal_erases, |ns, ro, store| {
        if !ro && ns == KEY_NAMESPACE {
            store.insert_durable(KEY_NAMESPACE, KEY_NAME, &[0x22u8; 16]);
        }
    });
    let fa_mal = wb.run(|w| forget_all_wifi_networks(&mut card_mal, &mut sm, &TestScopes, &TestWipe, w));
    assert_eq!((fa_mal.status, fa_mal.primary_key, mal_erases.get()), (ForgetAllStatus::Incomplete, WifiCommit::NotSaved, 0));
    assert_eq!(nvs_mal.get_durable(KEY_NAMESPACE, KEY_NAME).unwrap().as_slice(), &[0x22u8; 16]);

    // Same-length (12 B -> 12 B) different-bytes malformed blob MUST ALSO refuse erasure.
    nvs_mal.insert_durable(KEY_NAMESPACE, KEY_NAME, &[0x11u8; 12]);
    let same_len_erases = Cell::new(0u32);
    let mut slm = KeyBeginHook::new(&mut nvs_mal, &same_len_erases, |ns, ro, store| {
        if !ro && ns == KEY_NAMESPACE {
            store.insert_durable(KEY_NAMESPACE, KEY_NAME, &[0x77u8; 12]);
        }
    });
    let fa_same = wb.run(|w| forget_all_wifi_networks(&mut card_mal, &mut slm, &TestScopes, &TestWipe, w));
    assert_eq!((fa_same.status, fa_same.primary_key, same_len_erases.get()), (ForgetAllStatus::Incomplete, WifiCommit::NotSaved, 0));
    assert_eq!(nvs_mal.get_durable(KEY_NAMESPACE, KEY_NAME).unwrap().as_slice(), &[0x77u8; 12]);

    // Oversized (>32 B) malformed blob refuses erasure because full identity cannot be established in 32 B scratch.
    nvs_mal.insert_durable(KEY_NAMESPACE, KEY_NAME, &[0x44u8; 40]);
    let fa_over = wb.run(|w| forget_all_wifi_networks(&mut card_mal, &mut MultiKeyPort(&mut nvs_mal), &TestScopes, &TestWipe, w));
    assert_eq!((fa_over.status, fa_over.primary_key), (ForgetAllStatus::Incomplete, WifiCommit::NotSaved));
    assert_eq!(nvs_mal.get_durable(KEY_NAMESPACE, KEY_NAME).unwrap().len(), 40);
}

#[test]
fn direct_restore_slot_enforces_card_session_across_key_lookup() {
    let mut card_r = MemStore { session: 90, ..MemStore::default() };
    let mut nvs_r = MemStore::default();
    let mut rng = TestRandom(254);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    let s0 = add_network(&mut card_r, &mut nvs_r, &mut rng, b"DirectNet", b"direct-secret");
    let swapped_during_key = Cell::new(false);
    let erase_calls = Cell::new(0u32);
    let mut sfc = SessionFlagCard {
        inner: card_r,
        base_session: 90,
        flagged_session: Some(91),
        flag: &swapped_during_key,
    };
    let mut fkl = KeyBeginHook::new(&mut nvs_r, &erase_calls, |ns, ro, _| {
        if ro && ns == KEY_NAMESPACE {
            swapped_during_key.set(true);
        }
    });
    let mut choice = WifiChoice::default();
    let mut out_pw = TestSecret::<PASSWORD_BYTES>::new(b"stale-secret");
    let rep = wb.run(|w| {
        restore_wifi_slot(&mut sfc, &mut fkl, &mut cipher, &TestScopes, &TestWipe, s0.index(), &mut choice, Some(&mut out_pw), w)
    });
    assert_eq!((rep.opened, rep.record, choice.saved), (false, super::super::workflow::RecordLoad::Failed, false));
    assert_eq!((out_pw.size(), out_pw.bytes()), (0, &[0; PASSWORD_BYTES]));
}

#[test]
fn stale_staged_create_cannot_revive_forgotten_credential() {
    let mut card_replay = MemStore::default();
    let mut nvs_replay = MemStore::default();
    let mut rng = TestRandom(255);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    let pw_once = TestSecret::<PASSWORD_BYTES>::new(b"once-secret");
    let mut st_once = None;
    wb.run(|w| {
        stage_wifi_network(&mut card_replay, &mut MultiKeyPort(&mut nvs_replay), &mut cipher, &mut rng, &TestScopes, &TestWipe, b"OnceNet", &pw_once, w, &mut st_once)
    })
    .unwrap();
    let cand_once = st_once.unwrap();
    assert_eq!(
        wb.run(|w| commit_staged_wifi_network(&mut card_replay, &mut MultiKeyPort(&mut nvs_replay), &mut cipher, &TestScopes, &TestWipe, &cand_once, w)),
        WifiCommit::Saved
    );
    let inv_once = wb.run(|w| scan_wifi_inventory(&mut card_replay, &mut MultiKeyPort(&mut nvs_replay), &mut cipher, &TestScopes, &TestWipe, w));
    assert_eq!(forget_wifi_slot(&mut card_replay, &inv_once.entries[0].unwrap()).record, WifiCommit::Saved);
    assert_eq!(
        wb.run(|w| commit_staged_wifi_network(&mut card_replay, &mut MultiKeyPort(&mut nvs_replay), &mut cipher, &TestScopes, &TestWipe, &cand_once, w)),
        WifiCommit::NotSaved,
        "stale staged creation revived a forgotten credential"
    );
}

#[test]
fn forget_one_refuses_after_higher_slot_tombstone_becomes_unmirrored() {
    let mut card_hi = MemStore::default();
    let mut nvs_hi = MemStore::default();
    let mut rng = TestRandom(256);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    add_network(&mut card_hi, &mut nvs_hi, &mut rng, b"Keep0", b"pw0");
    add_network(&mut card_hi, &mut nvs_hi, &mut rng, b"Drop1", b"pw1");
    let inv_hi0 = wb.run(|w| scan_wifi_inventory(&mut card_hi, &mut MultiKeyPort(&mut nvs_hi), &mut cipher, &TestScopes, &TestWipe, w));
    assert_eq!(forget_wifi_slot(&mut card_hi, &inv_hi0.entries[1].unwrap()).record, WifiCommit::Saved);
    let inv_hi1 = wb.run(|w| scan_wifi_inventory(&mut card_hi, &mut MultiKeyPort(&mut nvs_hi), &mut cipher, &TestScopes, &TestWipe, w));
    let e0_hi = inv_hi1.entries[0].unwrap();
    assert!(!e0_hi.blocked_by_higher_slot());
    if let Some(m) = card_hi.buffered.get_mut("newt_net1") { m.remove(SLOT_KEYS[0]); }
    if let Some(m) = card_hi.durable.get_mut("newt_net1") { m.remove(SLOT_KEYS[0]); }
    let hi_writes = card_hi.writes;
    assert_eq!(forget_wifi_slot(&mut card_hi, &e0_hi).record, WifiCommit::NotSaved, "Forget One ignored newly unmirrored higher slot");
    assert_eq!(card_hi.writes, hi_writes);
}

#[test]
fn forget_ssid_reports_hint_unconfirmed_without_undoing_removal() {
    let mut card_h = MemStore::default();
    let mut nvs_h = MemStore::default();
    let mut rng = TestRandom(257);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    let sh = add_network(&mut card_h, &mut nvs_h, &mut rng, b"HintNet", b"hint-pw");
    assert_eq!(save_wifi_hint(&mut card_h, WifiHintTarget { index: sh.index(), nonce: *sh.nonce() }), WifiCommit::Saved);
    card_h.fail_open_ns = Some(super::super::hint::HINT_NAMESPACE.to_string());
    let fh = wb.run(|w| {
        forget_wifi_ssid(&mut card_h, &mut MultiKeyPort(&mut nvs_h), &mut cipher, &TestScopes, &TestWipe, b"HintNet", w)
    });
    card_h.fail_open_ns = None;
    assert_eq!((fh.removed_mask, fh.hint_unconfirmed_mask), (1 << 0, 1 << 0));
}

#[test]
fn unavailable_records_with_distinct_nonces_produce_distinct_fingerprints() {
    let mut card_a = MemStore { session: 1, ..MemStore::default() };
    let mut card_b = MemStore { session: 1, ..MemStore::default() };
    let mut nvs = MemStore::default();
    let mut rng = TestRandom(263);
    let mut cipher = AuthCipher;
    let mut wb = WorkBuf::new();

    add_network(&mut card_a, &mut nvs, &mut rng, b"CardANet", b"secret-a");
    add_network(&mut card_b, &mut nvs, &mut rng, b"CardBNet", b"secret-b");
    nvs.insert_durable(KEY_NAMESPACE, KEY_NAME, &[0x44u8; 12]);

    let inv_a1 = wb.run(|w| scan_wifi_inventory(&mut card_a, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, w));
    let inv_a2 = wb.run(|w| scan_wifi_inventory(&mut card_a, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, w));
    let inv_b = wb.run(|w| scan_wifi_inventory(&mut card_b, &mut MultiKeyPort(&mut nvs), &mut cipher, &TestScopes, &TestWipe, w));

    assert_eq!((inv_a1.states[0], inv_b.states[0]), (WifiSlotState::Unavailable, WifiSlotState::Unavailable));
    assert!(!inv_a1.is_readable() && !inv_b.is_readable());
    assert_eq!(inv_a1.fingerprint(), inv_a2.fingerprint());
    assert_ne!(
        inv_a1.fingerprint(),
        inv_b.fingerprint(),
        "distinct unreadable live records under the same session shared a fingerprint"
    );
}
