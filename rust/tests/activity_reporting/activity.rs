// SPDX-License-Identifier: MIT
//! Cold boots retain only the two blobs. All dates, keys and actions are synthetic.
use newt_core::activity_reporting::*;
use newt_core::durable::{Backend, BlobRead, Commit::*, DurableWrite, StorageOpen};
use newt_core::network_clock::{NETWORK_CLOCK_FLOOR, parse_http_date};
use newt_core::update_online::TestBuilds;
use newt_core::wire::{crc32, get32, put32};

#[path = "../../host/sha256.rs"]
mod host;

const TODAY: u16 = 9844; // 2026-12-14
const KEY: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

#[derive(Default)]
struct Nvs {
    slots: [Option<[u8; 64]>; 2],
    writes: usize,
    reject: Option<usize>,
    bad_readback: bool,
    readonly: Option<bool>,
}

fn slot(key: &str) -> usize {
    match key { "a" => 0, "b" => 1, _ => panic!("unexpected key") }
}

impl Backend for Nvs {
    fn begin(&mut self, name: &str, readonly: bool) -> StorageOpen {
        assert_eq!(name, "newt_act");
        assert!(self.readonly.is_none());
        if readonly && self.slots == [None, None] { return StorageOpen::Missing; }
        self.readonly = Some(readonly);
        StorageOpen::Opened
    }
    fn end(&mut self) { assert!(self.readonly.take().is_some()); }
    fn read_blob(&mut self, key: &str, out: &mut [u8]) -> BlobRead {
        assert!(self.readonly.is_some());
        let Some(bytes) = self.slots[slot(key)] else { return BlobRead::Missing };
        out.copy_from_slice(&bytes);
        BlobRead::Present(64)
    }
    fn put_bytes(&mut self, _: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        assert_eq!(self.readonly, Some(false));
        self.writes += 1;
        if self.reject == Some(self.writes) { return 0; }
        self.slots[slot(key)] = Some(bytes.try_into().expect("64 bytes"));
        bytes.len()
    }
    fn readback_bytes(&mut self, key: &str, _: &[u8], out: &mut [u8]) -> BlobRead {
        let result = self.read_blob(key, out);
        if self.bad_readback { out[0] ^= 1; }
        result
    }
    fn readback_durable(&self) -> bool { true }
}

impl Nvs {
    fn boot(&self) -> Self { Self { slots: self.slots, ..Self::default() } }
    fn enabled_pending(day: u16) -> Self {
        let mut nvs = Self::default();
        assert_eq!(enable(&mut nvs, Some(day)), Saved);
        nvs
    }
    fn enabled(day: u16) -> Self {
        let mut nvs = Self::enabled_pending(day);
        assert_eq!(provision_secret(&mut nvs, &KEY), Saved);
        nvs
    }
    fn act(&mut self, day: u16) { assert_eq!(mark(self, Some(day)), Saved); }
    fn body(&mut self, day: u16) -> String {
        self.report(time(day)).map_or_else(String::new, |(body, _)| body)
    }
    fn report(&mut self, sync: SyncTime) -> Option<(String, Receipt)> {
        let mut bytes = [0; MAX_BODY];
        let Plan::Send { len, after_204 } = prepare(self, sync, build(), &sha, &mut bytes)
            .expect("encode") else { return None };
        Some((String::from_utf8(bytes[..len].to_vec()).expect("JSON"), after_204))
    }
    fn reconcile(&mut self, sync: SyncTime) -> Receipt {
        let writes = self.writes;
        let Plan::Reconcile(receipt) = prepare(self, sync, build(), &sha, &mut [])
            .expect("no payload") else { panic!("expected local reconciliation") };
        assert_eq!(self.writes, writes);
        receipt
    }
}

fn sha(input: &[u8], digest: &mut [u8; 32]) -> bool {
    *digest = host::sha256(input);
    true
}

fn build() -> Build<'static> {
    Build { version: c"1.0.0", id: b"0123456789ab", test_builds: TestBuilds::Off }
}

fn clock(day: u16, rtc: Option<u32>) -> SyncTime {
    SyncTime::new(946_684_800 + u32::from(day) * 86400, NETWORK_CLOCK_FLOOR, rtc).expect("server")
}

fn time(day: u16) -> SyncTime { clock(day, Some(u32::from(day) * 86400)) }

fn silent(nvs: &mut Nvs, choice: Consent) {
    assert_eq!(consent(nvs), choice);
    let before = nvs.slots;
    nvs.act(TODAY);
    assert_eq!(mark(nvs, None), Saved);
    assert!(nvs.body(TODAY).is_empty(), "off must send nothing");
    assert_eq!(nvs.writes, 0);
    assert_eq!(nvs.slots, before);
}

#[test]
fn unset_silent() { silent(&mut Nvs::default(), Consent::Unset); }

#[test]
fn explicit_no_silent() {
    let mut nvs = Nvs::enabled(TODAY);
    nvs.act(TODAY);
    assert_eq!(decline(&mut nvs), Saved);
    silent(&mut nvs.boot(), Consent::No);
}

#[test]
fn pre_consent_backfill() {
    let mut nvs = Nvs::enabled(TODAY);
    let writes_before = nvs.writes;
    for day in [0, 9496, TODAY - 1, u16::MAX] { nvs.act(day); }
    assert!(nvs.body(TODAY).is_empty());
    assert_eq!(nvs.writes, writes_before, "never store pre-consent days");
    nvs.act(TODAY);
    let first = nvs.body(TODAY);
    assert_eq!(decline(&mut nvs), Saved);
    nvs.act(TODAY + 1);
    assert_eq!(enable(&mut nvs, Some(TODAY + 2)), Saved);
    assert_eq!(provision_secret(&mut nvs, &[8; 16]), Saved);
    nvs.act(TODAY + 1);
    assert!(nvs.body(TODAY + 2).is_empty());
    nvs.act(TODAY + 2);
    let next = nvs.body(TODAY + 2);
    assert!(next.contains("2026-12-16"));
    assert_ne!(first.split("\"w\":").nth(1), next.split("\"w\":").nth(1));
}

#[test]
fn revoke_zeroize() {
    let mut nvs = Nvs::enabled(TODAY);
    nvs.act(TODAY);
    let (_, report) = nvs.report(time(TODAY)).expect("first");
    assert_eq!(report.commit(&mut nvs), Saved);
    nvs.act(TODAY + 1);
    assert_eq!(mark(&mut nvs, None), Saved);
    assert_eq!(decline(&mut nvs), Saved);
    for peer in nvs.slots {
        let bytes = peer.expect("peer");
        assert_eq!(bytes[12], 1, "both peers declined");
        assert_eq!(&bytes[13..60], &[0; 47], "clear all reporting fields");
    }
    for i in 0..2 {
        let mut damaged = nvs.boot();
        damaged.slots[i] = None;
        silent(&mut damaged, Consent::No);
    }
}

#[test]
fn failed_writes_and_interrupted_scrub() {
    let mut nvs = Nvs { reject: Some(1), ..Nvs::default() };
    assert_eq!(enable(&mut nvs, Some(TODAY)), Unconfirmed);
    silent(&mut nvs.boot(), Consent::Unset);
    let mut enabled = Nvs::enabled_pending(TODAY);
    assert_eq!(provision_secret(&mut enabled, &[0; 16]), Unconfirmed);
    assert_eq!(status(&mut enabled.boot()), ReportingStatus::PendingSecret);
    nvs.bad_readback = true;
    assert_eq!(enable(&mut nvs, Some(TODAY)), Unconfirmed);
    let mut nvs = Nvs::enabled(TODAY);
    nvs.reject = Some(nvs.writes + 2);
    assert_eq!(decline(&mut nvs), Unconfirmed);
    let mut reboot = nvs.boot();
    silent(&mut reboot, Consent::No);
    assert_eq!(decline(&mut reboot), Saved);
    assert_eq!(reboot.slots[0], reboot.slots[1]);
}

fn stamp(bytes: &mut [u8; 64], seq: u32) {
    put32(bytes, 8, seq);
    let crc = crc32(&bytes[..60]);
    put32(bytes, 60, crc);
}

#[test]
fn cold_boot() {
    let mut nvs = Nvs::enabled(TODAY);
    nvs.act(TODAY);
    let [Some(mut older), Some(mut newer)] = nvs.slots else { panic!("two generations") };
    assert_eq!(&newer[..8], b"NWAC\x01\0\0\0");
    assert_eq!(get32(&newer, 8), 3);
    assert_eq!(get32(&newer, 60), crc32(&newer[..60]));
    assert_eq!(consent(&mut nvs.boot()), Consent::Yes, "restore durable consent");
    assert!(!nvs.boot().body(TODAY).is_empty());
    stamp(&mut older, u32::MAX);
    stamp(&mut newer, 0);
    for slots in [[Some(newer), Some(older)], [Some(older), Some(newer)]] {
        nvs.slots = slots;
        assert!(!nvs.boot().body(TODAY).is_empty());
    }
    newer[28] ^= 1;
    nvs.slots = [Some(newer), Some(older)];
    assert_eq!(consent(&mut nvs.boot()), Consent::Yes);
    assert!(nvs.boot().body(TODAY).is_empty(), "reject corrupt newer slot");
    older[12] ^= 1;
    nvs.slots[1] = Some(older);
    silent(&mut nvs.boot(), Consent::Unset);
}

#[test]
fn ambiguous_and_future_records_are_preserved() {
    let mut nvs = Nvs::enabled(TODAY);
    nvs.act(TODAY);
    let mut blob = nvs.slots[1].expect("latest");
    let other_seq = get32(&nvs.slots[0].expect("older"), 8);
    for (seq, version) in [(other_seq, 1), (other_seq.wrapping_add(0x8000_0000), 1), (other_seq + 1, 2)] {
        put32(&mut blob, 4, version);
        stamp(&mut blob, seq);
        nvs.slots[1] = Some(blob);
        assert_eq!(consent(&mut nvs), Consent::Unset);
        assert_eq!(decline(&mut nvs), Unconfirmed);
        assert_eq!(nvs.slots[1], Some(blob));
    }
}

#[test]
fn window_bounds() {
    for (age, scopes) in [(0, "dwm"), (14, "dwm"), (15, "wm"), (28, "wm"),
                          (29, "m"), (31, "m"), (32, "")] {
        let mut nvs = Nvs::enabled(TODAY - 40);
        nvs.act(TODAY - age);
        let body = nvs.body(TODAY);
        for scope in ['d', 'w', 'm'] {
            assert_eq!(body.contains(&format!("\"{scope}\":")), scopes.contains(scope),
                       "scope {scope} age {age}");
        }
    }
}

#[test]
fn period_unlinkability() {
    // Independent Python hmac.digest vectors, including an ISO year boundary.
    let mut nvs = Nvs::enabled(9861);
    for day in [9861, 9862, 9865] { nvs.act(day); }
    let body = nvs.body(9865);
    let target = salamander_device::CURRENT.target.identity().id;
    assert_eq!(body, format!(concat!(
        r#"{{"v":1,"t":"{}","c":"public","d":[["2026-12-31","632764cfa33f72f72628aebac8e2f322"],"#,
        r#"["2027-01-01","1fa6dd30c61c0172119f505304ad1280"],["2027-01-04","9a9acd699bc23a600377df999cd7828b"]],"#,
        r#""w":[["2026-W53","a4ba4e8163423b3382479e93997881ae"],["2027-W01","35460d4c704398f9c9f0780a974f80bb"]],"#,
        r#""m":[["2026-12","7d04822940f8a2eef382d990dc855aea"],["2027-01","5a9bccd54358c42c9bcd12a08a9e93c7"]]}}"#
    ), target), "independent HMAC tokens");
}

#[test]
fn ack_idempotency() {
    let mut nvs = Nvs::enabled(TODAY);
    let writes_before = nvs.writes;
    nvs.act(TODAY);
    nvs.act(TODAY);
    assert_eq!(nvs.writes, writes_before + 1);
    let (first, report) = nvs.report(time(TODAY)).expect("first");
    assert_eq!(nvs.body(TODAY), first);
    assert_eq!(report.commit(&mut nvs), Saved);
    let mut reboot = nvs.boot();
    reboot.act(TODAY);
    assert!(reboot.body(TODAY).is_empty(), "acked days stay silent");
    reboot.act(TODAY + 1);
    let next = reboot.body(TODAY + 1);
    assert!(next.contains("2026-12-15") && !next.contains("\"w\"") && !next.contains("\"m\""));
    assert!(reboot.body(TODAY - 1).is_empty());
}

#[test]
fn late_ack_cannot_restore_consent_or_lose_new_marks() {
    let mut nvs = Nvs::enabled(TODAY);
    nvs.act(TODAY);
    let (_, first) = nvs.report(time(TODAY)).expect("first");
    nvs.act(TODAY + 1);
    assert_eq!(first.commit(&mut nvs), Unconfirmed);
    let (body, next) = nvs.report(time(TODAY + 1)).expect("both");
    assert!(body.contains("2026-12-14") && body.contains("2026-12-15"));
    assert_eq!(decline(&mut nvs), Saved);
    assert_eq!(next.commit(&mut nvs), Unconfirmed);
    silent(&mut nvs.boot(), Consent::No);
}

#[test]
fn server_clock_and_undated_activity() {
    let date = parse_http_date(Some(c"Mon, 14 Dec 2026 00:00:00 GMT"));
    assert!(SyncTime::new(date, date + 1, None).is_none());
    assert!(SyncTime::new(0, 0, None).is_none());
    let mut nvs = Nvs::enabled(TODAY - 2);
    nvs.act(TODAY - 1);
    nvs.act(TODAY + 1);
    let at = |delta| SyncTime::new(date, date, Some(u32::from(TODAY)*86400 + delta)).expect("Date");
    let (dated, _) = nvs.report(at(43200)).expect("trusted");
    assert!(dated.contains("2026-12-13") && !dated.contains("2026-12-15"));
    for sync in [at(43201), clock(TODAY, None)] {
        let (fallback, _) = nvs.report(sync).expect("today only");
        assert!(fallback.contains("2026-12-14") && !fallback.contains("2026-12-13"));
    }
    let mut nvs = Nvs::default();
    assert_eq!(enable(&mut nvs, None), Saved);
    assert_eq!(provision_secret(&mut nvs, &KEY), Saved);
    assert_eq!(mark(&mut nvs, None), Saved);
    nvs.act(TODAY - 1);
    let (body, report) = nvs.report(time(TODAY)).expect("undated");
    assert!(body.contains("2026-12-14") && !body.contains("2026-12-13"));
    assert_eq!(report.commit(&mut nvs), Saved);
    nvs.act(TODAY - 1);
    assert!(nvs.body(TODAY).is_empty());
}

#[test]
fn bounded_payload_and_provider_errors() {
    let mut nvs = Nvs::enabled(TODAY - 40);
    for day in TODAY - 40..=TODAY { nvs.act(day); }
    let body = nvs.body(TODAY);
    assert_eq!(body.matches("[\"").count(), 15 + 5 + 2);
    assert!(body.len() <= MAX_BODY);
    let mut bytes = [0; MAX_BODY];
    assert!(prepare(&mut nvs, time(TODAY), build(), &sha, &mut bytes[..body.len()-1]).is_err());
    for fail_at in [0, 1] {
        let calls = std::cell::Cell::new(0);
        let fail = |_: &[u8], _: &mut [u8; 32]| {
            calls.set(calls.get() + 1);
            calls.get() != fail_at + 1
        };
        assert!(prepare(&mut nvs, time(TODAY), build(), &fail, &mut bytes).is_err());
    }
    assert_eq!(nvs.body(TODAY), body);
}

#[test]
fn internal_traffic() {
    let mut nvs = Nvs::enabled(TODAY);
    nvs.act(TODAY);
    for build in [Build { id: b"dirty", ..build() }, Build { version: c"1.0.0-dev.1", ..build() },
                  Build { test_builds: TestBuilds::On, ..build() }] {
        let mut bytes = [0; MAX_BODY];
        let Plan::Send { len, .. } = prepare(&mut nvs, time(TODAY), build, &sha, &mut bytes)
            .expect("encoded") else { panic!("expected report") };
        assert!(std::str::from_utf8(&bytes[..len]).expect("text").contains("\"c\":\"internal\""));
    }
}

#[test]
fn clock_rollback_cannot_move_the_server_watermark() {
    let mut nvs = Nvs::enabled(TODAY - 10);
    nvs.act(TODAY - 5);
    let (_, report) = nvs.report(time(TODAY)).expect("past mark");
    assert_eq!(report.commit(&mut nvs), Saved);
    nvs.act(TODAY - 1);
    assert!(nvs.boot().body(TODAY - 1).is_empty());
    assert!(nvs.boot().body(TODAY).contains("2026-12-13"));
}

#[test]
fn february_does_not_admit_a_third_month() {
    let mut nvs = Nvs::enabled(10255);
    // Leap year: Jan 30, Feb 29 and Mar 1 all fit in 32 bits.
    for day in [10256, 10286, 10287] { nvs.act(day); }
    let body = nvs.body(10287);
    assert!(body.contains("2028-02-29") && body.contains("2028-03-01"));
    assert!(!body.contains("2028-01"));
    assert!(body.contains("0b1800807e3211e14d03860cbd8372bf"));
}

#[test]
fn anchor_without_upload() {
    for start in [None, Some(TODAY + 400)] {
        let mut nvs = Nvs::default();
        assert_eq!(enable(&mut nvs, start), Saved);
        assert_eq!(provision_secret(&mut nvs, &KEY), Saved);
        let fix = nvs.reconcile(clock(TODAY, None));
        assert_eq!(fix.commit(&mut nvs), Saved);
        let mut reboot = nvs.boot();
        assert!(matches!(prepare(&mut reboot, time(TODAY + 1), build(), &sha, &mut []), Ok(Plan::Idle)));
        for day in TODAY - 1..=TODAY + 2 { reboot.act(day); }
        let body = reboot.body(TODAY + 3);
        for day in ["2026-12-14", "2026-12-15", "2026-12-16"] { assert!(body.contains(day)); }
        assert!(!body.contains("2026-12-13") && !body.contains("2026-12-17"));
    }
}

#[test]
fn future_rtc_correction_only_counts_server_today() {
    let mut nvs = Nvs::enabled(TODAY + 400);
    nvs.act(TODAY + 400);
    assert!(nvs.body(TODAY).is_empty());
    let (body, receipt) = nvs.report(clock(TODAY, Some(u32::from(TODAY + 400) * 86400)))
        .expect("corrected date");
    assert!(body.contains("2026-12-14") && !body.contains("2027-"));
    assert_eq!(receipt.commit(&mut nvs), Saved);
    nvs.act(TODAY + 1);
    assert!(nvs.body(TODAY + 1).contains("2026-12-15"));
    assert!(nvs.report(clock(TODAY - 1, None)).is_none());
}

#[test]
fn no_payload_retires_obsolete_marks() {
    let mut expired = Nvs::enabled(TODAY - 40);
    expired.act(TODAY - 40);
    let mut counted = Nvs::enabled(TODAY);
    counted.act(TODAY);
    let (_, receipt) = counted.report(time(TODAY)).expect("first");
    assert_eq!(receipt.commit(&mut counted), Saved);
    assert_eq!(mark(&mut counted, None), Saved);
    for mut nvs in [expired, counted] {
        let fix = nvs.reconcile(time(TODAY));
        assert_eq!(fix.commit(&mut nvs), Saved);
        assert!(nvs.boot().report(clock(TODAY + 10, None)).is_none(), "no phantom wake");
    }
}

#[test]
fn stale_clock_fix_cannot_overwrite_activity_or_decline() {
    let mut nvs = Nvs::default();
    assert_eq!(enable(&mut nvs, None), Saved);
    assert_eq!(provision_secret(&mut nvs, &KEY), Saved);
    let fix = nvs.reconcile(time(TODAY));
    assert_eq!(mark(&mut nvs, None), Saved);
    assert_eq!(fix.commit(&mut nvs), Unconfirmed);
    assert!(nvs.body(TODAY).contains("2026-12-14"));
    let mut nvs = Nvs::enabled(TODAY - 40);
    nvs.act(TODAY - 40);
    let fix = nvs.reconcile(time(TODAY));
    assert_eq!(decline(&mut nvs), Saved);
    assert_eq!(fix.commit(&mut nvs), Unconfirmed);
    silent(&mut nvs.boot(), Consent::No);
}

#[test]
fn corrected_rtc_retires_future_marks_without_upload() {
    for lead in [1, 400] {
        let mut nvs = Nvs::enabled(TODAY + lead);
        nvs.act(TODAY + lead);
        let server = u32::from(TODAY) * 86_400 + 22 * 3600;
        let sync = |rtc| SyncTime::new(946_684_800 + server, NETWORK_CLOCK_FLOOR, Some(rtc))
            .expect("server date");
        let rtc = if lead == 400 {
            // The pointer corrected the clock, but the first POST failed.
            let _failed = nvs.report(sync(server + 400 * 86_400)).expect("first attempt");
            server
        } else {
            // A small skew put the RTC across midnight at confirmation.
            server + 3 * 3600
        };
        let fix = nvs.reconcile(sync(rtc));
        assert_eq!(fix.commit(&mut nvs), Saved);
        assert!(nvs.boot().body(TODAY + lead).is_empty());
        nvs.act(TODAY);
        assert!(nvs.body(TODAY).contains("2026-12-14"));
    }
}

#[test]
fn pending_secret_preserves_days_and_blocks_prepare_until_committed() {
    let mut nvs = Nvs::enabled_pending(TODAY - 5);
    assert_eq!(status(&mut nvs.boot()), ReportingStatus::PendingSecret);
    // Secret bytes are all-zero and secret-present flag (bit 2) is clear.
    let blob = nvs.slots[1].expect("enabled peer");
    assert_eq!(blob[12], Consent::Yes as u8);
    assert_eq!(blob[13] & 4, 0, "pending secret clears has_secret bit");
    assert_eq!(&blob[28..44], &[0; 16], "pending secret stays zero");
    // Reading days while secret is pending are recorded and survive cold boot.
    nvs.act(TODAY - 3);
    nvs.act(TODAY);
    let mut cold = nvs.boot();
    assert_eq!(status(&mut cold), ReportingStatus::PendingSecret);
    assert!(matches!(prepare(&mut cold, time(TODAY), build(), &sha, &mut [0; MAX_BODY]), Ok(Plan::Idle)),
        "pending secret must never prepare tokens");
    // Failed secret commit keeps pending days intact for the next update check.
    cold.reject = Some(1);
    assert_eq!(provision_secret(&mut cold, &KEY), Unconfirmed);
    let mut retry = cold.boot();
    assert_eq!(status(&mut retry), ReportingStatus::PendingSecret);
    assert!(matches!(prepare(&mut retry, time(TODAY), build(), &sha, &mut [0; MAX_BODY]), Ok(Plan::Idle)),
        "failed commit leaves secret pending");
    // Provisioning succeeds and preserves every pending day; cannot overwrite secret later.
    assert_eq!(provision_secret(&mut retry, &KEY), Saved);
    assert_eq!(status(&mut retry.boot()), ReportingStatus::Ready);
    assert_eq!(provision_secret(&mut retry, &[9; 16]), Unconfirmed, "cannot rotate provisioned secret");
    let mut after = retry.boot();
    let (body, receipt) = after.report(time(TODAY)).expect("pending days included after commit");
    assert!(body.contains("2026-12-11") && body.contains("2026-12-14"), "preserved pending days: {body}");
    assert_eq!(receipt.commit(&mut after), Saved);
    assert!(after.boot().body(TODAY).is_empty());
}

#[test]
fn pending_secret_revoke_scrubs_both_peers_and_pending_days() {
    let mut nvs = Nvs::enabled_pending(TODAY - 2);
    nvs.act(TODAY - 1);
    nvs.act(TODAY);
    assert_eq!(decline(&mut nvs), Saved);
    for peer in nvs.slots {
        let bytes = peer.expect("peer");
        assert_eq!(bytes[12], Consent::No as u8, "both peers declined");
        assert_eq!(&bytes[13..60], &[0; 47], "clear all pending fields");
    }
    let mut reboot = nvs.boot();
    assert_eq!(status(&mut reboot), ReportingStatus::Off);
    assert_eq!(provision_secret(&mut reboot, &KEY), Unconfirmed, "declined device refuses secret");
    silent(&mut reboot, Consent::No);
}

#[test]
fn pending_secret_codec_rejects_mismatched_flag_or_sent_watermarks() {
    let mut nvs = Nvs::enabled_pending(TODAY);
    let valid_blob = nvs.slots[1].expect("pending peer");
    // Flipping has_secret bit without a secret must be rejected.
    let mut bad_flag = valid_blob;
    bad_flag[13] |= 4;
    stamp(&mut bad_flag, 2);
    nvs.slots = [Some(bad_flag), None];
    assert_eq!(consent(&mut nvs.boot()), Consent::Unset, "reject pending secret with has_secret bit set");
    // Non-zero sent watermark with pending secret must be rejected.
    let mut bad_sent = valid_blob;
    bad_sent[20..22].copy_from_slice(&TODAY.to_le_bytes());
    stamp(&mut bad_sent, 2);
    nvs.slots = [Some(bad_sent), None];
    assert_eq!(consent(&mut nvs.boot()), Consent::Unset, "reject pending secret with sent watermark");
}
