// SPDX-License-Identifier: MIT
//! A save lost to the card can bring back an older record that is still later
//! than the Hub mark. Sync must not publish its earlier place as new reading,
//! yet a reader who went back, or read on offline, must still be sent.
use super::*;
use newt_core::{
    durable::{Backend, BlobRead, Commit, DurableWrite, Load, StorageOpen},
    external_progress_store::ExternalProgressStore,
    sleep_intent::SleepResumeStore,
};
use newt_native_storage::reading_state::{ReadingStateRouter, StateMedium};

struct Mounted;
impl StateMedium<card::Card> for Mounted {
    const STATE: &'static str = STATE;
    const STATS: &'static str = "/sd/Newt/Stats";
    fn release_pages_for_state(&mut self) {}
    fn mount(&mut self, _: Option<&mut card::Card>) -> bool { true }
}

struct NoNvs;
impl Backend for NoNvs {
    fn begin(&mut self, _: &str, _: bool) -> StorageOpen { panic!("SD state reached NVS") }
    fn end(&mut self) {}
    fn read_blob(&mut self, _: &str, _: &mut [u8]) -> BlobRead { unreachable!() }
    fn put_bytes(&mut self, _: DurableWrite, _: &str, _: &[u8]) -> usize { unreachable!() }
    fn readback_durable(&self) -> bool { unreachable!() }
}

/// Commit `page` as the book's progress and the destination that names it,
/// through the reading boot's own stores.
fn save_place(reader: &mut Newt, seq: u32, page: u32) -> Progress {
    let mut medium = Mounted;
    let mut disk = ReadingStateRouter::new(NoNvs, &mut reader.card.facts, &mut medium, &mut reader.card.fat);
    let mut progress = Progress { active_milliseconds: 1000 + u64::from(seq), ..at(page) };
    assert_eq!(ExternalProgressStore::new(&mut disk, Some(&DIGEST)).save(
        &mut progress, None, None, true, None,
    ), Commit::Saved);
    assert_eq!(progress.sequence, seq);
    let intent = SleepResumeIntent::reading(&progress, ViewSettings::default().packed(), false);
    assert_eq!(SleepResumeStore::new(&mut disk).save(intent), Commit::Saved);
    progress
}

/// Cold boot, and what the reading boot reads back.
fn reopened(reader: &mut Newt) -> (Progress, SleepResumeIntent) {
    reader.boot();
    let mut medium = Mounted;
    let mut disk = ReadingStateRouter::new(NoNvs, &mut reader.card.facts, &mut medium, &mut reader.card.fat);
    let mut progress = Progress::default();
    assert_eq!(ExternalProgressStore::new(&mut disk, Some(&DIGEST)).load(&mut progress), Load::Loaded(()));
    let Load::Loaded(intent) = SleepResumeStore::new(&mut disk).load() else { panic!("no destination") };
    assert_eq!(intent.checkpoint, progress_checkpoint(&progress));
    (progress, intent)
}

/// Sync pressed right after opening on `here`, before any turn.
fn press_unmoved(reader: &mut Newt, here: Progress) {
    reader.press_settled(Settled::new(&Facts { navigated: false, ..facts(&here) }).unwrap());
}

/// The offer waiting on the card, by the Hub revision and place it names.
fn waiting_offer(reader: &mut Newt) -> (u32, Locator<'static>) {
    let Pending::Offer(offer) = reader.parts().pending else { panic!("no offer") };
    (offer.version.revision.get(), offer.locator)
}

/// The audit's case: the Hub holds another Newt's page 50, this Newt stayed
/// at 45, read back to 30 and then on to 60. The card loses 60 and its
/// destination, and keeps 30 whole and valid. A press on the recovered page
/// offers the Hub's place again and sends nothing.
#[test]
fn a_recovered_earlier_place_is_offered_the_hubs_and_never_sent() {
    let mut hub = Hub::new(&["first-add"]);
    let (mut writer, mut reader) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    writer.press(at(50));
    assert_eq!(writer.pass(&mut hub, newest(at(50))), CURRENT);

    for seq in 1..10 {
        save_place(&mut reader, seq, 44);
    }
    let kept = save_place(&mut reader, 10, 45);
    assert_eq!(reader.pass(&mut hub, newest(kept)), WAITING);
    reader.stay(kept);
    assert_eq!(reader.parts().mark.unwrap().record.sequence, 10);

    save_place(&mut reader, 11, 40);
    let earlier = save_place(&mut reader, 12, 30);
    // Roll back only local reading-state files. The Hub mark and the offered
    // revision are outside the loss, and both seq 12 and its destination survive.
    let local: Vec<_> = reader.card.model.files.iter().filter(|(path, _)| path.ends_with(".nrs"))
        .map(|(path, file)| (path.clone(), file.clone())).collect();
    assert_eq!(local.len(), 2, "progress and destination");
    let later = save_place(&mut reader, 13, 60);
    assert_eq!(reopened(&mut reader).0, later, "seq 13 was durably committed");
    reader.card.model.files.extend(local);
    let (recovered, intent) = reopened(&mut reader);
    assert_eq!((recovered, intent.checkpoint), (earlier, progress_checkpoint(&earlier)));

    let live = hub.live.clone();
    hub.sent.clear();
    press_unmoved(&mut reader, recovered);
    let passed = reader.pass(&mut hub, Some(Newest::new(recovered, Some(intent))));
    assert!(hub.live == live, "a recovered checkpoint replaced the Hub place (revision {:?})", revision(&hub));
    assert!(!hub.sent.iter().any(|path| path == RECORD_CAS));
    assert_eq!(passed, WAITING, "the Hub's place is not offered again");
    assert_eq!(waiting_offer(&mut reader), (1, place_at(50)));
}

/// NEWT-356: the reader reads on offline past the mark, the Newt sleeps, and
/// the first press after the reopen comes before any turn. That later place
/// is sent.
#[test]
fn a_later_place_reopened_without_a_turn_is_sent() {
    let mut hub = Hub::new(&["first-add"]);
    let mut reader = Newt::new(&hub, 1);
    reader.press(at(45));
    assert_eq!(reader.pass(&mut hub, newest(at(45))), CURRENT);
    let ahead = Progress { sequence: at(45).sequence + 3, ..at(60) };
    press_unmoved(&mut reader, ahead);
    assert_eq!(reader.pass(&mut hub, newest(ahead)), CURRENT, "the place read offline was not sent");
    assert_eq!(revision(&hub), Some(2));
    assert_eq!(reader.parts().mark, Some(Mark { record: ahead, owed: false }));
}

/// Going back is reading. Pressed in the open that went back, the earlier
/// place is sent. Pressed after a reopen with no turn, the Hub's place is
/// offered: Stay sends the earlier place on the next press. A press from the
/// open that went back, whose pass never ran, is still sent after a reopen.
#[test]
fn an_earlier_place_is_sent_once_the_reader_vouches_for_it() {
    let mut hub = Hub::new(&["first-add"]);
    let mut reader = Newt::new(&hub, 1);
    reader.press(at(45));
    assert_eq!(reader.pass(&mut hub, newest(at(45))), CURRENT);

    let back = Progress { sequence: at(45).sequence + 1, ..at(30) };
    press_unmoved(&mut reader, back);
    assert_eq!(reader.pass(&mut hub, newest(back)), WAITING);
    assert_eq!((revision(&hub), waiting_offer(&mut reader)), (Some(1), (1, place_at(45))));
    reader.stay(back);
    press_unmoved(&mut reader, back);
    assert_eq!(reader.pass(&mut hub, newest(back)), CURRENT, "the kept earlier place was not sent");
    assert_eq!(revision(&hub), Some(2));

    // Back again and pressed in that open; no network before the reopen,
    // whose press saves the same place again with more reading time.
    let again = Progress { sequence: back.sequence + 1, ..at(20) };
    reader.press(again);
    let retried = Progress {
        sequence: again.sequence + 1, active_milliseconds: again.active_milliseconds + 5_000, ..again
    };
    press_unmoved(&mut reader, retried);
    assert_eq!(reader.pass(&mut hub, newest(retried)), CURRENT, "the vouched earlier place was not sent");
    assert_eq!(revision(&hub), Some(3));
    assert_eq!(reader.parts().mark, Some(Mark { record: retried, owed: false }));
}

/// A press saved an earlier place whose pass never ran. A lost save then
/// brings back another earlier place, from after that press: the press does
/// not vouch for it, so the Hub's place is offered and nothing is sent.
#[test]
fn an_unsent_press_vouches_only_for_its_own_place() {
    let mut hub = Hub::new(&["first-add"]);
    let mut reader = Newt::new(&hub, 1);
    reader.press(at(45));
    assert_eq!(reader.pass(&mut hub, newest(at(45))), CURRENT);
    let back = Progress { sequence: at(45).sequence + 1, ..at(30) };
    reader.press(back);
    let recovered = Progress { sequence: back.sequence + 1, ..at(35) };
    hub.sent.clear();
    press_unmoved(&mut reader, recovered);
    assert_eq!(reader.pass(&mut hub, newest(recovered)), WAITING, "another earlier place rode the press's vouch");
    assert!(!hub.sent.iter().any(|path| path == RECORD_CAS));
    assert_eq!((revision(&hub), waiting_offer(&mut reader)), (Some(1), (1, place_at(45))));
}
