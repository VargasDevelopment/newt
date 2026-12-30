// SPDX-License-Identifier: MIT
//! HTTP 200 can carry a conflict, or no usable evidence of this write.
use super::*;
use newt_core::{reading_stats::peer::{self, ImportBuckets}, update_mode_request::HubSyncResult};

#[derive(Debug, PartialEq)]
enum Target { Directory, Month, Summary, Buckets }

fn check_receipt(fault: CasFault, target: Target) {
    let mut hub = hub_of_two();
    let mut reader = Newt::new(&hub, 1);
    read(&mut reader, &[], 0, 0);
    let lineage = mount(&mut reader, 1).unwrap();
    read(&mut reader, &months(&[(DECEMBER, 20, 1800)], NIGHT), 1, 0);
    reader.press(at(10));
    let id = match target {
        Target::Directory => stats::id(&hub),
        Target::Summary => summary_id(&reader),
        Target::Month => {
            let chunk = u16::from(peer::chunk_of(DECEMBER).unwrap()).to_le_bytes();
            let input = [b"newt-stats-month-1\0".as_slice(), &hub.collection(), lineage.origin().bytes(), &chunk].concat();
            newt_hub_protocol::crypto::hmac_sha256(&ID_KEY, &input)[..16].try_into().unwrap()
        }
        Target::Buckets => {
            let periods = [7200, 0, 0, 0];
            let weekdays = [7200, 0, 0, 0, 0, 0, 0];
            let (copy, bytes) = make_v3(7200, 40, periods, weekdays);
            import_record(&mut reader, CROSS_INK_NAMESPACE, &bytes);
            let mut import = [0; peer::IMPORT];
            peer::keep_larger_import(&mut import, &newt_core::crossink_stats::cross_ink_history(&copy));
            imp_id(&reader, ImportBuckets::from_parts(7200, periods, weekdays).tag(&import))
        }
    };
    hub.cas_fault = Some((id, fault));
    let mut report = PassReport::default();
    let outcome = reader.pass_reported(&mut hub, newest(at(10)), &mut || 0, &mut report);
    assert_eq!(outcome, CURRENT);
    assert!(hub.cas_fault.is_none(), "{target:?} was never sent");
    assert_eq!(hub_one_book::classify_outcome(Some(&outcome), &report),
        HubSyncResult::HistoryUnconfirmed, "{target:?} {fault:?} reported Synced");
    assert!(!report.history);
    if target != Target::Summary || matches!(fault, CasFault::Conflict | CasFault::Pending) {
        assert!(!hub.history.contains_key(&summary_id(&reader)), "published an unconfirmed dependency");
    }

    // The next pass repairs a conflict or recognizes a write whose reply was damaged.
    reader.boot();
    let mut report = PassReport::default();
    assert_eq!(reader.pass_reported(&mut hub, newest(at(10)), &mut || 0, &mut report), CURRENT);
    assert!(report.history && hub.history.contains_key(&summary_id(&reader)));
    assert!(hub.stats.is_some());
    if target != Target::Directory { assert!(hub.history.contains_key(&id)); }
    let writes = hub.sent(RECORD_CAS) + hub.sent(HISTORY_CAS);
    assert_eq!(reader.pass(&mut hub, newest(at(10))), CURRENT);
    assert_eq!(hub.sent(RECORD_CAS) + hub.sent(HISTORY_CAS), writes, "rewrote confirmed history");
}

#[test]
fn summary_requires_a_commit_receipt() {
    for fault in [CasFault::Conflict, CasFault::Malformed, CasFault::Pending, CasFault::WrongRequest, CasFault::WrongDigest] {
        check_receipt(fault, Target::Summary);
    }
}

#[test]
fn month_requires_a_commit_receipt() {
    for fault in [CasFault::Conflict, CasFault::Malformed] { check_receipt(fault, Target::Month); }
}

#[test]
fn buckets_require_a_commit_receipt_before_publishing_the_tag() {
    for fault in [CasFault::Conflict, CasFault::Malformed] { check_receipt(fault, Target::Buckets); }
}

#[test]
fn directory_requires_a_commit_receipt_even_with_readback() {
    for fault in [CasFault::Conflict, CasFault::Malformed] { check_receipt(fault, Target::Directory); }
}

#[test]
fn position_conflict_is_reconciled_by_reading_the_live_record() {
    let mut hub = Hub::new(&["first-add"]);
    let mut reader = Newt::new(&hub, 1);
    reader.press(at(10));
    hub.cas_fault = Some((hub.book(), CasFault::Conflict));
    assert_eq!(reader.pass(&mut hub, newest(at(10))), Outcome::Desk(newt_core::hub_desk::Turn::Done(Ended::Unconfirmed)));
    assert!(hub.live.is_none());
    assert_eq!(hub.sent(RECORD_CAS), 1);
    assert_eq!(hub.sent(RECORD_READ), 2);
    assert_eq!(reader.pass(&mut hub, newest(at(10))), CURRENT);
}
