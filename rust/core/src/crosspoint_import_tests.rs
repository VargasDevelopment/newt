// SPDX-License-Identifier: MIT
//! CrossPoint import policy over a fake card and store. The logs under
//! rust/tests/crosspoint-2.1/ are two written by the official CrossPoint
//! 2.1.0 app on a virtual X3, plus synthetic edge-case vectors.
extern crate std;
use super::*;
use crate::durable::{Backend, BlobRead, DurableWrite, StorageOpen};
use crate::reading_stats_store::{CROSS_INK_NAMESPACE, STREAK_NAMESPACE};
use crate::sleep_stats::StatsStreak;
use std::collections::BTreeMap;
use std::string::{String, ToString};
use std::vec::Vec;

#[path = "../../host/sha256.rs"]
mod sha;

/// Unix time the fixture expectations use: 2026-12-20 00:00 UTC.
const NOW: Option<Clock> = at(1_797_724_800);

/// Newt's trusted clock at `unix`, with Newt's zone at UTC.
const fn at(unix: u32) -> Option<Clock> {
    Some(Clock { unix, today: unix / 86_400 - UNIX_DAYS_TO_2000 as u32 })
}
const ROOT: &CStr = c"/card";
const LOG_PATH: &[u8] = b"/card/.crosspoint/reading_sessions.jsonl";

struct Vector {
    file: &'static str,
    sha256: &'static str,
    seconds: u32,
    /// Lines CrossPoint would upload as sessions.
    sessions: u32,
    /// Recorded days since 2000-01-01.
    days: &'static [u32],
    skipped: u32,
}
// The edge-case vectors' expected counts.
const VECTORS: &[Vector] = &[
    Vector { file: "chip-filename.jsonl", sha256: "286fbf08eb5a2721d7ff5587b3e9ee1b77b8de83e397bb7c712e3e08094dee54", seconds: 14, sessions: 1, days: &[], skipped: 0 },
    Vector { file: "trusted-binary.jsonl", sha256: "3c3ca0d41231b3621a7b16b209446985c2e93b3cf2548d88718cdf10bcf52244", seconds: 14, sessions: 1, days: &[], skipped: 0 },
    Vector { file: "mixed-clocks.jsonl", sha256: "6b98432990a3288ec03a010a16c5c1af423f81a9a6316fc201c4c00ed8c036ac", seconds: 31, sessions: 2, days: &[], skipped: 0 },
    Vector { file: "limit-512-including-lf.jsonl", sha256: "b533498354bbc65358b13668534f1dcbc4fa3b2529118e52a94b09361f1af27c", seconds: 14, sessions: 1, days: &[], skipped: 0 },
    Vector { file: "path-omitted.jsonl", sha256: "ac78e4329c2519d7b94deb16797407ca5387c80b061897e4293b7333e84151ea", seconds: 14, sessions: 1, days: &[], skipped: 0 },
    Vector { file: "overlong-by-one.jsonl", sha256: "401c83685fbbcec818b7d69096edc2232fb333d6a11a6226e2bc25911ce1e6f0", seconds: 0, sessions: 0, days: &[], skipped: 1 },
    Vector { file: "overlong-recovery.jsonl", sha256: "956b9f5350d194a41afe5e5b89caf9c1ea859cad29c87c4011580a728a826434", seconds: 17, sessions: 1, days: &[], skipped: 1 },
    Vector { file: "offsets.jsonl", sha256: "bd4596e0e413ea38fd8b326a0a83d9b352546d7b93a4f93361d67b6ae6118332", seconds: 100, sessions: 2, days: &[], skipped: 0 },
    Vector { file: "midnight.jsonl", sha256: "feb91e6f6c3aa18f7740442a0dbc8dba8ef4a4ce525f3a4b9d9ff5ed31098393", seconds: 30, sessions: 1, days: &[], skipped: 0 },
    Vector { file: "offset-limits.jsonl", sha256: "c832d9d063a5d68d72552feb91b184e62641462969af0bc9d4548d45aa2899a1", seconds: 28, sessions: 2, days: &[], skipped: 0 },
    Vector { file: "torn-tail.jsonl", sha256: "ef2203ea0735cfafc054806d6727fd7188bd988eca63b473d92bc94759062d15", seconds: 14, sessions: 1, days: &[], skipped: 1 },
    Vector { file: "torn-recovered.jsonl", sha256: "e2c507fad830e58927c0030683725463cd9dd5a9bb015dad4e3a954c9b169f47", seconds: 31, sessions: 2, days: &[], skipped: 1 },
    Vector { file: "unterminated-valid.jsonl", sha256: "7ccbce1f1958a66f07e1631ffe84e9d6f550479e0061f1f5b7436f1bd2f76fe0", seconds: 0, sessions: 0, days: &[], skipped: 1 },
    Vector { file: "unterminated-recovered.jsonl", sha256: "efe3bf609a901038275ef56019a797e23a99cf53d04477bf89d74b49618a9290", seconds: 31, sessions: 2, days: &[], skipped: 0 },
    Vector { file: "malformed.jsonl", sha256: "8e31bf0c91fb51430ecec17aaf14618cece9a8ec413967fd8dbf8658a43d0e1a", seconds: 0, sessions: 0, days: &[], skipped: 1 },
    Vector { file: "invalid-doc.jsonl", sha256: "4af09243342888ff7b1c5fd999faa5aae71e48c6802236e348c5ff04f074ac7d", seconds: 0, sessions: 0, days: &[], skipped: 1 },
    Vector { file: "short-doc.jsonl", sha256: "37d5b3e6b4f46df180d98a0546ae51115e62586e4c99a227c997e3047869539b", seconds: 0, sessions: 0, days: &[], skipped: 1 },
    Vector { file: "too-short.jsonl", sha256: "8626aaba0073e72186f95872d779e9c3844946e2ff6c16b3e321e8d601ff6987", seconds: 0, sessions: 0, days: &[], skipped: 1 },
    Vector { file: "too-long.jsonl", sha256: "f011e5f791271f788be1264506dbf36cc07a7203ddc16d69442bca8498f70210", seconds: 0, sessions: 0, days: &[], skipped: 1 },
    Vector { file: "early.jsonl", sha256: "afc9081ab0c3cc9a6bceb96e86d695be02da419d414d17621566b72d3309165f", seconds: 0, sessions: 0, days: &[], skipped: 1 },
    Vector { file: "future-trusted.jsonl", sha256: "bb7e8dbe2c00ab4eeb66bc326577a6dc31c605dec4478c8ff07149e25109dbe9", seconds: 0, sessions: 0, days: &[], skipped: 1 },
    Vector { file: "future-chip.jsonl", sha256: "0d338ac985c3b388cd93922cb60bd66dddee652803ecbbc278b25bd8c4a9e91b", seconds: 0, sessions: 0, days: &[], skipped: 1 },
    Vector { file: "invalid-then-good.jsonl", sha256: "ee4e3fdee743466024e0b7b1d46c64f8bc2137253f45fe5c91dd61a9d5f2511b", seconds: 17, sessions: 1, days: &[], skipped: 8 },
    Vector { file: "epoch-min-duration-min.jsonl", sha256: "19a6dc81e7e0b8423a3860c46193e2ab4404784824c0b2fe805064c62a8879cd", seconds: 10, sessions: 1, days: &[], skipped: 0 },
    Vector { file: "duration-max.jsonl", sha256: "c7e2fe26bbfc1fe945bf12ff90767938b03975be2499fecc5d71719bc4eea4b1", seconds: 604800, sessions: 1, days: &[9831], skipped: 0 },
    Vector { file: "future-limit.jsonl", sha256: "ee95c4188b54ad5c4741ceec4939a8623746736d84b8a6ba35dae85546a85f17", seconds: 0, sessions: 0, days: &[], skipped: 1 },
    Vector { file: "doc-upper.jsonl", sha256: "29702bf16291aeeea25edacb4bd56062f677bd3f93e486707effd66950366983", seconds: 14, sessions: 1, days: &[], skipped: 0 },
    Vector { file: "exact-copy.jsonl", sha256: "efe3bf609a901038275ef56019a797e23a99cf53d04477bf89d74b49618a9290", seconds: 31, sessions: 2, days: &[], skipped: 0 },
    Vector { file: "append.jsonl", sha256: "efe3bf609a901038275ef56019a797e23a99cf53d04477bf89d74b49618a9290", seconds: 31, sessions: 2, days: &[], skipped: 0 },
    Vector { file: "truncated.jsonl", sha256: "286fbf08eb5a2721d7ff5587b3e9ee1b77b8de83e397bb7c712e3e08094dee54", seconds: 14, sessions: 1, days: &[], skipped: 0 },
    Vector { file: "reordered.jsonl", sha256: "685863f58c8fe716d69466f03568b1be796a645945f4a76b1517f0d818a5f6b3", seconds: 31, sessions: 2, days: &[], skipped: 0 },
    Vector { file: "duplicate.jsonl", sha256: "967c164a0fd43f7471ce4ba7461f182cb78dc13384bbc6b2c1c45fa1b2263981", seconds: 31, sessions: 2, days: &[], skipped: 1 },
    Vector { file: "same-start-distinct.jsonl", sha256: "b3f6a93f7776ca8ff88a46aa1b1bb3d39916167c1d2dc22defaa05c777f2258d", seconds: 14, sessions: 1, days: &[], skipped: 1 },
];

fn fixture(name: &str) -> Vec<u8> {
    let path = std::format!("{}/../tests/crosspoint-2.1/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}
fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| std::format!("{b:02x}")).collect()
}

#[derive(Default)]
struct Medium {
    records: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    current: String,
    writes: Vec<String>,
    /// The write lands but its read-back cannot confirm it.
    unconfirmed: bool,
    /// The write never lands and its read-back fails.
    lost: bool,
    /// The write reports every byte, but the card keeps one changed.
    torn: bool,
}
impl Backend for Medium {
    fn begin(&mut self, name: &str, readonly: bool) -> StorageOpen {
        self.current = name.to_string();
        if readonly && !self.records.contains_key(name) {
            return StorageOpen::Missing;
        }
        self.records.entry(name.to_string()).or_default();
        StorageOpen::Opened
    }
    fn end(&mut self) {}
    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead {
        let Some(bytes) = self.records.get(&self.current).and_then(|r| r.get(key)) else {
            return BlobRead::Missing;
        };
        let size = bytes.len().min(output.len());
        output[..size].copy_from_slice(&bytes[..size]);
        BlobRead::Present(bytes.len())
    }
    fn put_bytes(&mut self, _: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        self.writes.push(self.current.clone());
        if self.lost {
            return 0;
        }
        let mut kept = bytes.to_vec();
        if self.torn {
            kept[8] ^= 1;
        }
        self.records.entry(self.current.clone()).or_default().insert(key.to_string(), kept);
        if self.unconfirmed { 0 } else { bytes.len() }
    }
    fn readback_durable(&self) -> bool {
        !self.unconfirmed && !self.lost
    }
}
impl StatsBackend for Medium {
    fn reading_state_unavailable(&self) -> bool {
        false
    }
    fn set_aside(&mut self, name: &str) -> bool {
        self.records.remove(name);
        true
    }
    fn repair_in_place(&mut self, _: &str, _: &[u8]) -> bool {
        panic!("the import sets a damaged record aside")
    }
}
impl Medium {
    fn saved(&mut self) -> Record {
        let mut record = Record::default();
        assert_eq!(load_record(self, &mut record), StatsLoad::Loaded);
        record
    }
}

/// A card with no write API: the importer cannot change it.
#[derive(Default)]
struct Card {
    files: BTreeMap<Vec<u8>, Vec<u8>>,
    directories: Vec<Vec<u8>>,
    fail_reads: bool,
    /// The log as the next open after this one finds it.
    then: Option<Vec<u8>>,
    opens: usize,
    closes: usize,
}
impl Card {
    fn with_log(log: &[u8]) -> Self {
        let mut card = Self::default();
        card.directories.push(b"/card/.crosspoint".to_vec());
        card.files.insert(LOG_PATH.to_vec(), log.to_vec());
        card
    }
    fn log(&mut self, log: &[u8]) {
        self.files.insert(LOG_PATH.to_vec(), log.to_vec());
    }
}
struct Open {
    bytes: Vec<u8>,
    at: usize,
}
impl Files for Card {
    type File = Open;
    type Directory = ();
    fn open(&mut self, path: &CStr) -> Result<Open, IoError> {
        let bytes = self.files.get(path.to_bytes()).ok_or(IoError::Missing)?.clone();
        if let Some(next) = self.then.take() {
            self.log(&next);
        }
        self.opens += 1;
        Ok(Open { bytes, at: 0 })
    }
    fn size(&mut self, file: &mut Open) -> Result<u64, IoError> {
        Ok(file.bytes.len() as u64)
    }
    fn read(&mut self, file: &mut Open, output: &mut [u8]) -> Result<usize, IoError> {
        if self.fail_reads {
            return Err(IoError::Failed);
        }
        // Short reads exercise lines split across chunks.
        let n = output.len().min(file.bytes.len() - file.at).min(97);
        output[..n].copy_from_slice(&file.bytes[file.at..file.at + n]);
        file.at += n;
        Ok(n)
    }
    fn close(&mut self, _: Open) -> Result<(), IoError> {
        self.closes += 1;
        Ok(())
    }
    fn open_directory(&mut self, _: &CStr) -> Result<(), IoError> {
        Err(IoError::Failed)
    }
    fn next<'d>(&mut self, _: &'d mut ()) -> Result<Option<crate::crossink_import::Entry<'d>>, IoError> {
        Err(IoError::Failed)
    }
    fn close_directory(&mut self, _: ()) -> Result<(), IoError> {
        Ok(())
    }
    fn is_directory(&mut self, path: &CStr) -> Result<bool, IoError> {
        if self.directories.iter().any(|d| d == path.to_bytes()) {
            Ok(true)
        } else if self.files.contains_key(path.to_bytes()) {
            Ok(false)
        } else {
            Err(IoError::Missing)
        }
    }
}

#[derive(Default)]
struct Sha {
    bytes: Vec<u8>,
}
impl BookHasher for Sha {
    fn begin(&mut self) -> bool {
        self.bytes.clear();
        true
    }
    fn update(&mut self, bytes: &[u8]) -> bool {
        self.bytes.extend_from_slice(bytes);
        true
    }
    fn finish(&mut self, output: &mut StatsDigest) -> bool {
        *output = sha::sha256(&self.bytes);
        true
    }
}
#[derive(Default)]
struct Hash {
    sha: Sha,
}
impl HashFactory for Hash {
    type Hasher = Sha;
    fn with_hasher<R>(&mut self, run: impl FnOnce(&mut Sha) -> R) -> R {
        run(&mut self.sha)
    }
}

fn import_at(store: &mut Medium, card: &mut Card, clock: Option<Clock>) -> ImportResult {
    import_cross_point(store, card, &mut Hash::default(), ROOT, clock, &mut || false)
}
fn import(store: &mut Medium, card: &mut Card) -> ImportResult {
    import_at(store, card, NOW)
}
fn scan(bytes: &[u8]) -> Scan {
    let mut card = Card::with_log(bytes);
    let mut hash = Hash::default();
    let path = c"/card/.crosspoint/reading_sessions.jsonl";
    let mut file = card.open(path).unwrap();
    let mut out = scan_log(&mut card, &mut hash, &mut file, bytes.len() as u64, NOW,
        &Prefix::default(), &mut || false).unwrap();
    card.close(file).unwrap();
    if u64::from(out.record.prefix.len) != out.size {
        out.record.prefix.digest = digest_prefix(&mut card, &mut hash, path,
            out.record.prefix.len, out.size, &mut || false).unwrap();
    }
    assert_eq!(card.opens, card.closes);
    out
}
fn days(history: &CrossInkHistory) -> Vec<u32> {
    (0..=history.newest_day).filter(|&d| history.read(d)).collect()
}

#[test]
fn every_fixture_log_counts_as_expected() {
    let mut logs: Vec<(&str, &str, u32, u32, &[u32], u32)> = VECTORS
        .iter()
        .map(|v| (v.file, v.sha256, v.seconds, v.sessions, v.days, v.skipped))
        .collect();
    logs.push(("genuine-1.jsonl", "286fbf08eb5a2721d7ff5587b3e9ee1b77b8de83e397bb7c712e3e08094dee54", 14, 1, &[], 0));
    logs.push(("genuine-2.jsonl", "efe3bf609a901038275ef56019a797e23a99cf53d04477bf89d74b49618a9290", 31, 2, &[], 0));
    for (file, sha256, seconds, sessions, recorded, skipped) in logs {
        let bytes = fixture(file);
        if !sha256.is_empty() {
            assert_eq!(hex(&sha::sha256(&bytes)), sha256, "{file} bytes");
        }
        let scan = scan(&bytes);
        let h = &scan.record.history;
        assert_eq!((h.seconds, scan.skipped), (seconds, skipped), "{file}");
        let lines = bytes.split(|&b| b == b'\n').filter(|l| !l.is_empty()).count() as u32;
        assert_eq!(lines - skipped, sessions, "{file} counted lines");
        // The fixtures' only session of a minute or more; Stats counts 1 min+.
        assert_eq!(h.sessions, u32::from(file == "duration-max.jsonl"), "{file} sessions");
        assert_eq!(days(h), recorded, "{file} days");
        let complete = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |at| at + 1);
        assert_eq!(scan.record.prefix.len as usize, complete, "{file} prefix");
        assert_eq!(scan.record.prefix.digest, sha::sha256(&bytes[..complete]), "{file} digest");
    }
}

#[test]
fn a_day_is_read_from_one_minute_of_its_local_time() {
    let line = |start: u32, secs: u32, tz: i32| std::format!(
        "{{\"doc\":\"9d94cc209686df92bad6fdc0f3f312a9\",\"start\":{start},\"secs\":{secs},\"tz\":{tz}}}\n");
    let log = [
        // A minute on 9847 in UTC+5:30, still 9846 in UTC.
        line(1_797_463_800, 60, 330),
        // Two half minutes on 9845 in UTC−5.
        line(1_797_381_000, 30, -300),
        line(1_797_381_100, 30, -300),
        // 59 seconds on 9848.
        line(1_797_600_000, 59, 0),
    ]
    .concat();
    let scan = scan(log.as_bytes());
    assert_eq!(days(&scan.record.history), [9845, 9847]);
}

#[test]
fn genuine_append_adds_only_the_new_session() {
    let mut store = Medium::default();
    let mut card = Card::with_log(&fixture("genuine-1.jsonl"));
    assert_eq!(import(&mut store, &mut card), ImportResult::Done);
    assert_eq!(store.saved().history.seconds, 14);
    card.log(&fixture("genuine-2.jsonl"));
    assert_eq!(import(&mut store, &mut card), ImportResult::Done);
    let saved = store.saved();
    assert_eq!((saved.history.seconds, saved.history.sessions), (31, 0));
    assert!(days(&saved.history).is_empty());
    assert_eq!(import(&mut store, &mut card), ImportResult::Nothing);
}

#[test]
fn the_same_log_again_is_already_here_and_writes_nothing() {
    let mut store = Medium::default();
    let mut card = Card::with_log(&fixture("genuine-2.jsonl"));
    import(&mut store, &mut card);
    let writes = store.writes.len();
    for same in ["genuine-2.jsonl", "exact-copy.jsonl", "duplicate.jsonl"] {
        card.log(&fixture(same));
        assert_eq!(import(&mut store, &mut card), ImportResult::Nothing, "{same}");
    }
    assert_eq!(store.writes.len(), writes);
    assert_eq!(store.saved().history.seconds, 31);
}

#[test]
fn diverged_logs_preserve_the_entire_saved_record() {
    let mut store = Medium::default();
    let mut card = Card::with_log(&fixture("genuine-2.jsonl"));
    assert_eq!(import(&mut store, &mut card), ImportResult::Done);
    let before = store.records.clone();
    store.writes.clear();
    for file in ["truncated.jsonl", "reordered.jsonl", "same-start-distinct.jsonl"] {
        let mut log = fixture(file);
        for _ in 0..2 {
            card.log(&log);
            assert_eq!(import(&mut store, &mut card), ImportResult::Nothing, "{file}");
            assert_eq!(store.records, before);
            assert!(store.writes.is_empty());
            // Longer, richer history must still match the saved prefix.
            log.extend(session_lines(&[(1_797_600_000, 600)]).as_bytes());
        }
    }
}

#[test]
fn a_torn_line_is_left_out_until_crosspoint_ends_it() {
    let mut store = Medium::default();
    let mut card = Card::with_log(&fixture("torn-tail.jsonl"));
    assert_eq!(import(&mut store, &mut card), ImportResult::Done);
    assert_eq!(store.saved().prefix.len, 167);
    assert_eq!(store.saved().prefix.digest, sha::sha256(&fixture("genuine-1.jsonl")));
    card.log(&fixture("torn-recovered.jsonl"));
    assert_eq!(import(&mut store, &mut card), ImportResult::Done);
    assert_eq!(store.saved().history.seconds, 31);
}

#[test]
fn an_unconfirmed_save_retried_never_counts_twice() {
    let mut store = Medium { unconfirmed: true, ..Medium::default() };
    let mut card = Card::with_log(&fixture("genuine-2.jsonl"));
    assert_eq!(import(&mut store, &mut card), ImportResult::Unconfirmed);
    store.unconfirmed = false;
    // The write landed after all: checking again finds it.
    assert_eq!(import(&mut store, &mut card), ImportResult::Nothing);
    assert_eq!(store.saved().history.seconds, 31);

    let mut store = Medium { lost: true, ..Medium::default() };
    assert_eq!(import(&mut store, &mut card), ImportResult::Unconfirmed);
    store.lost = false;
    // The write was lost: the retry saves once.
    assert_eq!(import(&mut store, &mut card), ImportResult::Done);
    assert_eq!(store.saved().history.seconds, 31);

    // Only reading it back finds the changed byte.
    let mut store = Medium { torn: true, ..Medium::default() };
    assert_eq!(import(&mut store, &mut card), ImportResult::Unconfirmed);
    store.torn = false;
    assert_eq!(import(&mut store, &mut card), ImportResult::Done);
    assert_eq!(store.saved().history.seconds, 31);
}

#[test]
fn cancellation_at_every_read_and_before_writing_leaves_the_card_unchanged() {
    for append in [false, true] {
        for stop in 1..32 {
            let mut store = with_streak_cache();
            if append {
                let mut initial = Medium::default();
                import(&mut initial, &mut Card::with_log(&fixture("genuine-1.jsonl")));
                store.records.extend(initial.records);
            }
            let mut card = Card::with_log(&fixture("genuine-2.jsonl"));
            let before = store.records.clone();
            let mut polls = 0;
            let result = import_cross_point(&mut store, &mut card, &mut Hash::default(), ROOT, NOW,
                &mut || { polls += 1; polls == stop });
            assert_eq!(card.opens, card.closes);
            if result == ImportResult::Done {
                assert!(polls < stop && polls >= 6);
                break;
            }
            assert_eq!(result, ImportResult::Cancelled);
            assert!(store.writes.is_empty());
            assert_eq!(store.records, before);
            assert_eq!(import(&mut store, &mut card), ImportResult::Done);
            assert_eq!(store.saved().history.seconds, 31);
        }
    }
}

#[test]
fn a_clock_change_alone_never_rewrites_the_same_log() {
    let mut store = Medium::default();
    let today = 1_797_600_000;
    let sessions = [(today - 86_400, 120), (today + 3 * 3_600, 120)];
    let mut card = Card::with_log(session_lines(&sessions).as_bytes());
    assert_eq!(import_at(&mut store, &mut card, at(today)), ImportResult::Done);
    store.writes.clear();
    assert_eq!(import_at(&mut store, &mut card, at(today + 86_400)), ImportResult::Nothing);
    assert!(store.writes.is_empty());
    assert_eq!(store.saved().history.seconds, 120);
    card.log(session_lines(&[sessions[0], sessions[1], (today + 20_000, 60)]).as_bytes());
    assert_eq!(import_at(&mut store, &mut card, at(today + 86_400)), ImportResult::Done);
    assert_eq!(store.saved().history.seconds, 300);
}

#[test]
fn a_log_that_grows_between_count_and_hash_is_not_saved() {
    let first = fixture("torn-tail.jsonl");
    let mut grown = first.clone();
    grown.extend(session_lines(&[(1_797_500_000, 600)]).as_bytes());
    let mut card = Card { then: Some(grown), ..Card::with_log(&first) };
    let mut store = Medium::default();
    assert_eq!(import(&mut store, &mut card), ImportResult::Unavailable);
    assert!(store.writes.is_empty());
    assert_eq!(import(&mut store, &mut card), ImportResult::Done);
}

#[test]
fn only_the_import_record_and_streak_cache_are_written() {
    let mut store = with_streak_cache();
    let mut card = Card::with_log(&fixture("genuine-2.jsonl"));
    let before = card.files.clone();
    assert_eq!(import(&mut store, &mut card), ImportResult::Done);
    // The cache goes first, so it never outlives a saved import.
    assert_eq!(store.writes.first().map(String::as_str), Some(STREAK_NAMESPACE));
    assert!(store.writes.iter().all(|w| w == NAMESPACE || w == STREAK_NAMESPACE), "{:?}", store.writes);
    let mut streak = StatsStreak::default();
    assert_eq!(StatsStore::new(&mut store).load_streak(&mut streak), StatsLoad::Loaded);
    assert!(!streak.stamped());
    assert_eq!(card.files, before);
    assert_eq!(card.opens, card.closes);
}

#[test]
fn a_streak_cache_that_cannot_be_cleared_stops_the_save() {
    let mut store = with_streak_cache();
    let mut card = Card::with_log(&fixture("genuine-2.jsonl"));
    store.lost = true;
    assert_eq!(import(&mut store, &mut card), ImportResult::Unconfirmed);
    assert!(!store.writes.iter().any(|w| w == NAMESPACE), "{:?}", store.writes);
}

/// A store whose sleep-screen streak cache was stamped before the import.
fn with_streak_cache() -> Medium {
    let mut store = Medium::default();
    let effects = StatsStore::<Medium>::begin_effects(None).expect("effects");
    let streak = StatsStreak { day: 9848, ..StatsStreak::default() };
    assert_eq!(StatsStore::new(&mut store).save_streak(&effects, &streak), crate::reading_stats_store::StatsSave::Saved);
    store.writes.clear();
    store
}

#[test]
fn missing_empty_uncountable_oversized_and_newer_sources_write_nothing() {
    let mut store = Medium::default();
    assert_eq!(import(&mut store, &mut Card::default()), ImportResult::Nothing);
    let mut positions = Card::default();
    positions.directories.push(b"/card/.crosspoint".to_vec());
    assert_eq!(import(&mut store, &mut positions), ImportResult::Nothing);
    assert_eq!(import(&mut store, &mut Card::with_log(b"")), ImportResult::Nothing);
    assert_eq!(import(&mut store, &mut Card::with_log(&fixture("malformed.jsonl"))), ImportResult::Nothing);
    let mut broken = Card::with_log(&fixture("genuine-2.jsonl"));
    broken.fail_reads = true;
    assert_eq!(import(&mut store, &mut broken), ImportResult::Unavailable);
    let huge = std::vec![b' '; LOG_MAX_BYTES as usize + 1];
    assert_eq!(import(&mut store, &mut Card::with_log(&huge)), ImportResult::Unsupported);
    let mut newer = encode_record(&Record { history: CrossInkHistory { seconds: 60, sessions: 1, ..CrossInkHistory::default() }, ..Record::default() });
    put32(&mut newer, 4, 2);
    let sum = fnv1a(&newer[..152]);
    put32(&mut newer, 152, sum);
    store.records.entry(NAMESPACE.to_string()).or_default().insert("slot0".to_string(), newer.to_vec());
    assert_eq!(import(&mut store, &mut Card::with_log(&fixture("genuine-2.jsonl"))), ImportResult::Unsupported);
    assert!(store.writes.is_empty());
}

#[test]
fn future_sessions_are_skipped_only_against_a_trusted_clock() {
    let mut card = Card::with_log(&fixture("future-trusted.jsonl"));
    assert_eq!(import_at(&mut Medium::default(), &mut card, None), ImportResult::Done);
    assert_eq!(import(&mut Medium::default(), &mut card), ImportResult::Nothing);
}

#[test]
fn lines_parse_like_the_crosspoint_uploader() {
    let line = |rest: &str| std::format!(r#"{{"doc":"9d94cc209686df92bad6fdc0f3f312a9","start":1797585304,"secs":14{rest}}}"#);
    let counted = |text: &str| parse_line(text.as_bytes());
    assert!(counted(&line("")).is_some());
    assert!(counted(&line(r#","from":{"a":[{"b":1}]},"title":"A \"q\" \u00e9""#)).is_some());
    assert!(counted(&line(r#","from":{"a":[{"b":[1]}]}"#)).is_none(), "nesting past 4");
    assert!(counted(&line(r#","secs":15"#)).is_none(), "repeated key");
    assert!(counted(&line(",")).is_none());
    assert_eq!(counted(&line(r#","tz":"x""#)).map(|s| s.offset_minutes), Some(0));
    assert_eq!(counted(&line(r#","tz":99999"#)).map(|s| s.offset_minutes), Some(840));
    assert!(counted(r#"{"doc":"9d94cc209686df92bad6fdc0f3f312a9","start":1.7e9,"secs":14}"#).is_none());
    assert!(counted(r#"{"doc":"9d94cc209686df92bad6fdc0f3f312a9","start":-1,"secs":14}"#).is_none());
    assert!(counted(r#"{"start":1797585304,"secs":14}"#).is_none());
    assert!(counted(&std::format!("{} x", line(""))).is_none(), "trailing bytes");
    assert!(counted(r#"{"doc":"9d94cc209686df92bad6fdc0f3f312a9","start":1797585304,"secs":014}"#).is_none(), "leading zero");
}

fn session_lines(sessions: &[(u32, u32)]) -> String {
    sessions
        .iter()
        .map(|(start, secs)| std::format!("{{\"doc\":\"9d94cc209686df92bad6fdc0f3f312a9\",\"start\":{start},\"secs\":{secs},\"tz\":0}}\n"))
        .collect()
}

#[test]
fn an_append_that_now_counts_less_is_ignored() {
    // Saved before Newt trusted its clock; now the later sessions are future.
    let sessions = [(1_797_585_304, 120), (1_797_677_103, 120)];
    let mut store = Medium::default();
    let mut card = Card::with_log(session_lines(&sessions).as_bytes());
    assert_eq!(import_at(&mut store, &mut card, None), ImportResult::Done);
    card.log(session_lines(&[sessions[0], sessions[1], (1_797_680_000, 120)]).as_bytes());
    let between = at(1_797_600_000);
    assert_eq!(import_at(&mut store, &mut card, between), ImportResult::Nothing);
    assert_eq!(store.saved().history.seconds, 240);
}

#[test]
fn an_append_past_the_two_year_window_still_counts_its_new_day() {
    // 2027-01-01, then 800 days on.
    let old = (1_798_761_600, 60);
    let new = (old.0 + 800 * 86_400, 60);
    let now = at(new.0 + 3_600);
    let mut store = Medium::default();
    let mut card = Card::with_log(session_lines(&[old]).as_bytes());
    assert_eq!(import_at(&mut store, &mut card, now), ImportResult::Done);
    card.log(session_lines(&[old, new]).as_bytes());
    assert_eq!(import_at(&mut store, &mut card, now), ImportResult::Done);
    let h = store.saved().history;
    assert_eq!((h.seconds, h.sessions, days(&h)), (120, 2, std::vec![now.unwrap().today]));
}

#[test]
fn days_outside_the_two_year_window_keep_their_time() {
    let lines: String = [946_684_800u32, 1_797_585_304]
        .iter()
        .map(|start| std::format!("{{\"doc\":\"9d94cc209686df92bad6fdc0f3f312a9\",\"start\":{start},\"secs\":60,\"tz\":0}}\n"))
        .collect();
    let scan = scan(lines.as_bytes());
    assert_eq!((scan.record.history.seconds, scan.record.history.sessions), (120, 2));
    assert_eq!(days(&scan.record.history), [9848]);
}

#[test]
fn merging_adds_time_sessions_and_days_but_no_page_turns() {
    let mut ink = CrossInkHistory { seconds: 100, pages: 7, sessions: 3, finished: 1, longest_streak: 4, ..CrossInkHistory::default() };
    mark(&mut ink, 9840);
    let mut point = CrossInkHistory { seconds: 31, sessions: 2, ..CrossInkHistory::default() };
    mark(&mut point, 9848);
    mark(&mut point, 9849);
    merge(&mut ink, &point, true);
    assert_eq!((ink.seconds, ink.sessions, ink.pages, ink.finished, ink.longest_streak), (131, 5, 7, 1, 4));
    assert_eq!(days(&ink), [9840, 9848, 9849]);
    assert_eq!(ink.origin, ImportOrigin::Both);
}

#[test]
fn stats_show_the_saved_import_with_cross_ink() {
    let mut store = Medium::default();
    import(&mut store, &mut Card::with_log(&fixture("genuine-2.jsonl")));
    let mut history = CrossInkHistory::default();
    let mut unreadable = false;
    assert!(load_imported(&mut store, &mut history, Some(&mut unreadable)));
    assert_eq!((history.seconds, history.origin, unreadable), (31, ImportOrigin::CrossPoint, false));
    // A damaged record shows as unreadable, never as an empty import.
    store.records.get_mut(NAMESPACE).unwrap().values_mut().for_each(|b| b[60] ^= 1);
    assert!(!load_imported(&mut store, &mut history, Some(&mut unreadable)));
    assert!(unreadable);
    assert!(!store.records.contains_key(CROSS_INK_NAMESPACE));
}

#[test]
fn a_damaged_record_is_set_aside_by_the_next_import() {
    let mut store = Medium::default();
    let mut card = Card::with_log(&fixture("genuine-2.jsonl"));
    import(&mut store, &mut card);
    store.records.get_mut(NAMESPACE).unwrap().values_mut().for_each(|b| b[60] ^= 1);
    assert_eq!(import(&mut store, &mut card), ImportResult::Done);
    assert_eq!(store.saved().history.seconds, 31);
}

#[test]
fn the_record_rejects_inconsistent_totals() {
    let mut history = CrossInkHistory { seconds: 120, sessions: 2, ..CrossInkHistory::default() };
    mark(&mut history, 9849);
    let record = Record { prefix: Prefix { len: 337, digest: [3; 32] }, history: CrossInkHistory { origin: ImportOrigin::CrossPoint, ..history } };
    assert_eq!(decode_record(&encode_record(&record)), Some(record));
    // Under a minute reads no day, but the day still ends the window.
    let short = CrossInkHistory { seconds: 31, sessions: 0, days: [0; DAY_BYTES], ..record.history };
    let short = Record { history: short, ..record };
    assert_eq!(decode_record(&encode_record(&short)), Some(short));
    let mut early = history;
    mark(&mut early, u32::from(STATS_FIRST_DAY) - 1);
    for broken in [
        CrossInkHistory { seconds: 0, sessions: 0, ..history },
        CrossInkHistory { seconds: 119, ..history },
        CrossInkHistory { seconds: 59, sessions: 0, ..history },
        CrossInkHistory { seconds: 180, ..early },
        CrossInkHistory { newest_day: u32::from(STATS_LAST_DAY) + 1, ..history },
        CrossInkHistory { newest_day: u32::from(STATS_FIRST_DAY) - 1, ..history },
    ] {
        assert_eq!(decode_record(&encode_record(&Record { history: broken, ..record })), None);
    }
}

#[test]
fn a_session_dated_after_newts_today_reads_its_day_on_a_later_append() {
    // Noon on 9850 at UTC, where Newt is; CrossPoint in UTC+14 dates it 9851.
    let start = 1_797_724_800 + 12 * 3_600;
    let log = std::format!("{{\"doc\":\"9d94cc209686df92bad6fdc0f3f312a9\",\"start\":{start},\"secs\":120,\"tz\":840}}\n");
    let mut store = Medium::default();
    let mut card = Card::with_log(log.as_bytes());
    let today = at(start + 600);
    assert_eq!(import_at(&mut store, &mut card, today), ImportResult::Done);
    let h = store.saved().history;
    assert_eq!((h.seconds, h.sessions, h.newest_day, days(&h)), (120, 1, 9850, std::vec![]));
    let later = at(start + 86_400);
    assert_eq!(import_at(&mut store, &mut card, later), ImportResult::Nothing);
    card.log((log + &session_lines(&[(start + 80_000, 60)])).as_bytes());
    assert_eq!(import_at(&mut store, &mut card, later), ImportResult::Done);
    assert_eq!(days(&store.saved().history), [9851]);
}

#[test]
fn time_before_stats_begin_counts_but_marks_no_day() {
    // 2025-06-01: Stats show no day before 2026.
    let record = scan(session_lines(&[(1_748_736_000, 120)]).as_bytes()).record;
    assert_eq!((record.history.seconds, record.history.sessions, record.history.newest_day), (120, 1, 0));
    assert_eq!(decode_record(&encode_record(&record)), Some(record));
}

#[test]
fn a_log_that_now_counts_nothing_cannot_erase_saved_reading() {
    // Saved while Newt's clock ran ahead; corrected, every session is future.
    let mut store = Medium::default();
    let mut card = Card::with_log(session_lines(&[(1_797_677_103, 120)]).as_bytes());
    let ahead = at(1_797_724_800);
    assert_eq!(import_at(&mut store, &mut card, ahead), ImportResult::Done);
    store.writes.clear();
    card.log(session_lines(&[(1_797_677_103, 120), (1_797_677_300, 120)]).as_bytes());
    assert_eq!(import_at(&mut store, &mut card, at(1_797_600_000)), ImportResult::Nothing);
    assert!(store.writes.is_empty());
    assert_eq!(store.saved().history.seconds, 120);
}

#[test]
fn a_window_that_only_moves_to_a_later_unread_day_adds_nothing() {
    // Two minutes on 9850; then, past 19:00 at UTC−5 where Newt is, half a
    // minute that CrossPoint (at UTC) dates 9851.
    let log = session_lines(&[(1_797_724_800 + 3_600, 120), (1_797_724_800 + 86_400 + 3_600, 30)]);
    let mut store = Medium::default();
    let mut card = Card::with_log(log.as_bytes());
    let evening = Some(Clock { unix: 1_797_724_800 + 86_400 + 4_000, today: 9850 });
    assert_eq!(import_at(&mut store, &mut card, evening), ImportResult::Done);
    assert_eq!(store.saved().history.newest_day, 9850);
    card.log((log + "invalid\n").as_bytes());
    let next = at(1_797_724_800 + 86_400 + 40_000);
    assert_eq!(import_at(&mut store, &mut card, next), ImportResult::Nothing);
}

#[test]
fn a_day_keeps_its_time_when_another_zone_dates_a_session_between() {
    // Half minutes at 23:50 and 00:05 at UTC, then 00:20 at UTC−1, which is
    // 23:20 on the first day: that day has a minute of reading.
    let day = 1_797_724_800 - 86_400 - 600;
    let line = |start: u32, tz: i32| std::format!("{{\"doc\":\"9d94cc209686df92bad6fdc0f3f312a9\",\"start\":{start},\"secs\":30,\"tz\":{tz}}}\n");
    let log = [line(day, 0), line(day + 900, 0), line(day + 1_800, -60)].concat();
    let h = scan(log.as_bytes()).record.history;
    assert_eq!((h.seconds, h.sessions, h.newest_day, days(&h)), (90, 0, 9849, std::vec![9848]));
}

#[test]
fn a_newest_day_that_moves_back_blocks_an_append() {
    // Half a minute on 9851, saved while Newt's clock ran a day ahead.
    let later = (1_797_811_200 + 3_600, 30);
    let mut store = Medium::default();
    let mut card = Card::with_log(session_lines(&[later]).as_bytes());
    let ahead = at(1_797_811_200 + 7_200);
    assert_eq!(import_at(&mut store, &mut card, ahead), ImportResult::Done);
    // Corrected to 9850, with half a minute read on it: the totals match,
    // but the saved time on 9851 is now in the future.
    let mut card = Card::with_log(session_lines(&[later, (1_797_724_800 + 3_600, 30)]).as_bytes());
    assert_eq!(import_at(&mut store, &mut card, at(1_797_724_800 + 7_200)), ImportResult::Nothing);
    assert_eq!(store.saved().history.newest_day, 9851);
}

#[test]
fn a_session_that_starts_after_newts_clock_waits_for_it() {
    // Both at UTC: a minute before midnight, a half minute timed a minute
    // after it ends within the future allowance but is on tomorrow.
    let midnight = 1_797_811_200;
    let mut card = Card::with_log(session_lines(&[(midnight + 60, 30)]).as_bytes());
    let mut store = Medium::default();
    let before = Some(Clock { unix: midnight - 60, today: 9850 });
    assert_eq!(import_at(&mut store, &mut card, before), ImportResult::Nothing);
    assert_eq!(import_at(&mut store, &mut card, at(midnight + 300)), ImportResult::Done);
    assert_eq!(store.saved().history.newest_day, 9851);
}

#[test]
fn a_session_may_end_up_to_five_minutes_after_newts_clock() {
    let now = NOW.unwrap().unix;
    for (secs, seconds) in [(590, 590), (591, 0)] {
        let scan = scan(session_lines(&[(now - 290, secs)]).as_bytes());
        assert_eq!(scan.record.history.seconds, seconds, "{secs} s");
    }
}

#[test]
fn stats_from_a_newer_newt_block_import() {
    let mut store = Medium::default();
    let mut ledger = [0u8; LEDGER_BYTES];
    put32(&mut ledger, 0, LEDGER_MAGIC);
    put32(&mut ledger, 4, 2);
    let sum = fnv1a(&ledger[..LEDGER_BYTES - 4]);
    put32(&mut ledger, LEDGER_BYTES - 4, sum);
    store.records.entry(LEDGER_NAMESPACE.to_string()).or_default().insert("slot0".to_string(), ledger.to_vec());
    let mut card = Card::with_log(&fixture("genuine-2.jsonl"));
    assert_eq!(import(&mut store, &mut card), ImportResult::Unsupported);
    assert!(store.writes.is_empty());
}

#[test]
fn an_append_with_only_future_reading_adds_nothing() {
    let now = NOW.unwrap().unix;
    let mut store = Medium::default();
    let saved = (now - 86_400, 120);
    import(&mut store, &mut Card::with_log(session_lines(&[saved]).as_bytes()));
    // Appended, but timed a minute ahead of Newt's clock.
    let mut card = Card::with_log(session_lines(&[saved, (now + 60, 30)]).as_bytes());
    assert_eq!(import(&mut store, &mut card), ImportResult::Nothing);
}

#[test]
fn stats_load_cross_ink_and_the_import_together() {
    // CrossInk's lifetime: 100 s, 3 sessions, 7 page turns, a finished book,
    // a 4-day longest streak, and days 9840 and 9848.
    let mut global = [0u8; 159];
    global[0] = 3;
    put32(&mut global, 1, 3);
    put32(&mut global, 5, 100);
    put32(&mut global, 9, 7);
    put32(&mut global, 13, 1);
    put32(&mut global, 61, 9848);
    global[65] = 1;
    global[66] = 1;
    global[157] = 4;
    use crate::crossink_stats::{CrossInkCandidate, CrossInkStatus};
    let mut copy = CrossInkGlobalCopy { status: CrossInkStatus::Imported, candidate: CrossInkCandidate::Primary, size: 159, ..CrossInkGlobalCopy::default() };
    copy.bytes[..159].copy_from_slice(&global);
    let mut store = Medium::default();
    let record = crate::crossink_stats::encode_cross_ink_global(&copy).unwrap();
    store.records.entry(CROSS_INK_NAMESPACE.to_string()).or_default().insert("slot0".to_string(), record.to_vec());
    // A minute on 9848, which CrossInk also read.
    import(&mut store, &mut Card::with_log(session_lines(&[(1_797_585_304, 60)]).as_bytes()));
    let mut history = CrossInkHistory::default();
    assert!(load_imported(&mut store, &mut history, None));
    let both = |h: &CrossInkHistory| (h.seconds, h.sessions, h.pages, h.finished, h.longest_streak, h.origin, days(h));
    let expected = (160, 4, 7, 1, 4, ImportOrigin::Both, std::vec![9840, 9848]);
    assert_eq!(both(&history), expected);
    let (mut copy, mut history) = (CrossInkGlobalCopy::default(), CrossInkHistory::default());
    let imported = load_stats_imports(&mut store, &mut copy, &mut history);
    assert_eq!((imported.present, imported.cross_ink, imported.cross_ink_seconds), (true, ArchiveStatus::Loaded, 100));
    assert_eq!(both(&history), expected);
}


#[test]
fn a_newer_streak_cache_blocks_import_without_writing() {
    let mut store = with_streak_cache();
    let streak = store.records.get_mut(STREAK_NAMESPACE).unwrap().values_mut().next().unwrap();
    put32(streak, 4, 2);
    let end = streak.len() - 4;
    let sum = fnv1a(&streak[..end]);
    put32(streak, end, sum);
    assert_eq!(import(&mut store, &mut Card::with_log(&fixture("genuine-2.jsonl"))), ImportResult::Unsupported);
    assert!(store.writes.is_empty());
}

#[test]
fn a_cold_stats_load_needs_only_the_durable_record() {
    let mut store = Medium::default();
    assert_eq!(import(&mut store, &mut Card::with_log(&fixture("genuine-2.jsonl"))), ImportResult::Done);
    let mut cold = Medium { records: store.records, ..Medium::default() };
    let mut history = CrossInkHistory::default();
    let imported = load_stats_imports(&mut cold, &mut CrossInkGlobalCopy::default(), &mut history);
    assert_eq!((imported.present, history.seconds, history.origin), (true, 31, ImportOrigin::CrossPoint));
    assert!(cold.writes.is_empty());
}

#[test]
fn sleep_streak_uses_saved_crosspoint_days_and_refuses_an_incomplete_refresh() {
    use crate::reading_stats::{StatsSeed, encode_ledger, seed_ledger};
    use crate::reading_stats_service::{StatsResult, refresh_sleep_streak};
    use crate::stats_clock::stats_clock_for_day;

    let mut store = Medium::default();
    let ledger = encode_ledger(&seed_ledger(&StatsSeed::default()), 1);
    store.records.entry(LEDGER_NAMESPACE.to_string()).or_default().insert("slot0".to_string(), ledger.to_vec());
    let mut card = Card::with_log(session_lines(&[(1_797_585_304, 60)]).as_bytes());
    assert_eq!(import(&mut store, &mut card), ImportResult::Done);
    let today = stats_clock_for_day(9848, 12);
    assert_eq!(refresh_sleep_streak(&mut store, today, None), StatsResult::Done);
    let mut cache = StatsStreak::default();
    assert_eq!(StatsStore::new(&mut store).load_streak(&mut cache), StatsLoad::Loaded);
    assert_eq!((cache.day, cache.days), (9848, 1));

    store.records.get_mut(NAMESPACE).unwrap().values_mut().for_each(|b| b[60] ^= 1);
    store.writes.clear();
    assert_eq!(refresh_sleep_streak(&mut store, today, None), StatsResult::Unavailable);
    assert!(store.writes.is_empty());
}
