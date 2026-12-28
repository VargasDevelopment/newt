//! Drive the real Hub record owners, through the firmware's native bridge,
//! over the sector harness's FatFs (hub_sector.c).
//!
//! Each owner has two valid values. CREATE writes OLD where there is nothing
//! yet; UPDATE replaces OLD with NEW. Both carry the owner's identity or
//! credentials, so a read that finds neither after an update forgot them.
use newt_core::hub_book_state::{self as book, BookState, Mark, Owner, Parts};
use newt_core::hub_cutover::{self as cutover, MAX_PACKAGE, Phase, SEALED_KEY_BYTES};
use newt_core::hub_roster_state::{self as roster, Change, Role, Roster};
use newt_core::hub_slots::{Hash, SECTOR, Saved};
use newt_core::hub_wire::Wire;
use newt_core::progress::Progress;
use newt_hub_protocol::device::activation::{self, JournalLoad, MAX_JOURNAL};
use newt_native_io::UiIo;
use newt_native_storage::Native;
use newt_native_storage::hub_enrollment::{self as enrollment, EnrollmentLoad};
use newt_native_storage::hub_journal::HubJournalFile;
use newt_native_storage::hub_records::RecordFile;
use newt_native_storage::hub_store::{CardJournal, JournalSuite, SUITE_1, SUITE_2};
use newt_native_storage::hub_wire::{HubWire, Sha256};
use newt_native_storage::reading_state::StateFacts;

const STATE: &str = "0:/Newt/State";

// Same order as hub_sector.c.
const CREATE: u32 = 0;
const UPDATE: u32 = 1;
const RESTORE_OLD: u32 = 2;
const RESTORE_NEW: u32 = 3;
const RESTORE_CUT: u32 = 4;
const RESTORE_EXISTING: u32 = 5;
const UNREADABLE: u32 = 6;
/// Added to a read-only operation: a failed read may refuse the record, but
/// never decode another value.
const OR_UNREADABLE: u32 = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Found {
    /// The owner's documented reading of no record yet.
    Nothing,
    Old,
    New,
    /// The owner's read itself failed: nothing was decoded.
    Unreadable,
    /// Anything else: damaged, refused or a third value.
    Other,
}

impl Found {
    fn next(self) -> Self {
        match self {
            Self::Nothing => Self::Old,
            Self::Old => Self::New,
            _ => Self::Other,
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn hub_sector_owner(owner: u32, operation: u32) -> bool {
    let run = |advance| {
        // SAFETY: the single-threaded harness owns the mounted volume between calls.
        let io = unsafe { UiIo::acquire() };
        let mut native = io.port();
        // Each call is its own boot: nothing unsynced is known yet.
        let mut facts = StateFacts::new();
        let (native, facts) = (&mut native, &mut facts);
        match owner {
            0 => journal(native, facts, advance),
            1 => roster(native, facts, advance),
            2 => book(native, facts, advance),
            3 => cutover(native, facts, advance),
            4 => enrollment(native, facts, advance),
            _ => Found::Other,
        }
    };
    match operation {
        // Also how a cut creation resumes, so OLD already there is done.
        CREATE => match run(false) {
            Found::Old => true,
            Found::Nothing => run(true) == Found::Old,
            _ => false,
        },
        UPDATE => run(true) == Found::New,
        _ => {
            let found = run(false);
            operation & OR_UNREADABLE != 0 && found == Found::Unreadable
                || restored(operation & !OR_UNREADABLE, found)
        }
    }
}

fn restored(operation: u32, found: Found) -> bool {
    match operation {
        RESTORE_OLD => found == Found::Old,
        RESTORE_NEW => found == Found::New,
        RESTORE_CUT => matches!(found, Found::Nothing | Found::Old),
        RESTORE_EXISTING => matches!(found, Found::Old | Found::New),
        UNREADABLE => found == Found::Unreadable,
        _ => false,
    }
}

fn saved<T>(saved: Saved<T>, found: Found) -> Found {
    if matches!(saved, Saved::Saved(_)) { found.next() } else { Found::Other }
}

/// What the journal holds; with `advance`, then commit its next value (upgrading Suite 1 -> Suite 2).
fn journal<N: Native>(native: &mut N, facts: &mut StateFacts, advance: bool) -> Found {
    let record = |seed: u8| (0..MAX_JOURNAL).map(|i| seed ^ i as u8).collect::<Vec<_>>();
    let s1 = JournalSuite { suite: SUITE_1, min_suite: SUITE_1 };
    let s2 = JournalSuite { suite: SUITE_2, min_suite: SUITE_2 };
    let Some(file) = HubJournalFile::new(native, facts, STATE) else { return Found::Other };
    let mut journal = CardJournal(file);
    let mut out = [0; MAX_JOURNAL];
    let found = match journal.load_with_suite(&mut out) {
        // Corrupt is Off too, and a commit replaces it: an unfinished creation.
        (JournalLoad::Empty | JournalLoad::Corrupt, _) => Found::Nothing,
        (JournalLoad::Loaded(len), suite) if out[..len] == record(1) && suite == s1 => Found::Old,
        (JournalLoad::Loaded(len), suite) if out[..len] == record(2) && suite == s2 => Found::New,
        (JournalLoad::Failed, _) => Found::Unreadable,
        _ => Found::Other,
    };
    let (seed, suite) = match (advance, found) {
        (true, Found::Nothing) => (1, s1),
        (true, Found::Old) => (2, s2),
        (false, _) => return found,
        _ => return Found::Other,
    };
    if journal.commit_suite(&record(seed), suite) == activation::Saved::Saved {
        found.next()
    } else {
        Found::Other
    }
}

/// Canonical CBOR, as far as these forms need (as native-storage's record tests).
fn head(major: u8, value: usize) -> Vec<u8> {
    let top = major << 5;
    match value {
        0..24 => vec![top | value as u8],
        24..256 => vec![top | 24, value as u8],
        _ => [&[top | 25][..], &(value as u16).to_be_bytes()].concat(),
    }
}
fn uint(value: usize) -> Vec<u8> {
    head(0, value)
}
fn bstr(bytes: &[u8]) -> Vec<u8> {
    [head(2, bytes.len()), bytes.to_vec()].concat()
}
fn array(items: &[Vec<u8>]) -> Vec<u8> {
    [head(4, items.len()), items.concat()].concat()
}
const NULL: u8 = 0xf6;

fn device(n: u8, role: usize) -> Vec<u8> {
    let point = |fill: u8| bstr(&[&[4][..], &[fill; 32], &[n; 32]].concat());
    array(&[bstr(&[n; 16]), uint(role), point(0x51), point(0x52), bstr(&[n; 32])])
}

/// A genesis, its collection, and a verified first successor's body and head.
struct Chain {
    genesis: Vec<u8>,
    collection: Hash,
    body: Vec<u8>,
    head: Hash,
}

fn chain() -> Chain {
    let genesis = array(&[uint(1), uint(1), uint(1), device(1, 1)]);
    let collection = HubWire.sha256(&genesis);
    let core = array(&[
        uint(2), uint(1), uint(1), bstr(&collection), bstr(&collection),
        uint(1), uint(1), uint(0), array(&[device(1, 1), device(2, 2)]), vec![NULL],
    ]);
    let body = array(&[uint(3), core, array(&[]), vec![NULL]]);
    let head = HubWire.sha256(&body);
    Chain { genesis, collection, body, head }
}

/// OLD is the genesis alone; NEW has adopted the first successor.
fn roster<N: Native>(native: &mut N, facts: &mut StateFacts, advance: bool) -> Found {
    let chain = chain();
    let Some(mut file) = RecordFile::roster(native, facts, STATE) else { return Found::Other };
    let (mut part, mut sector) = ([0; roster::PART], [0; SECTOR]);
    let mut work = roster::Work { part: &mut part, sector: &mut sector };
    let stored = match roster::read::<_, HubWire>(&mut file, &HubWire, &chain.collection, &mut work) {
        roster::Read::Roster(stored) => stored,
        roster::Read::Failed => return Found::Unreadable,
        _ => return Found::Other,
    };
    let found = match stored.roster() {
        Roster::Empty => Found::Nothing,
        Roster::Known(known) if known.role() == Role::None && known.version() == 0
            && *known.head() == chain.collection => Found::Old,
        Roster::Known(known) if known.role() == Role::None && known.version() == 1
            && *known.head() == chain.head => Found::New,
        _ => Found::Other,
    };
    let heads = [chain.head];
    let change = match (advance, found) {
        (false, _) => return found,
        (true, Found::Nothing) => Change::begin(&HubWire, stored.roster(), &chain.genesis),
        (true, Found::Old) => Change::adopt(&HubWire, stored.roster(), &heads, &chain.body),
        _ => None,
    };
    let Some(change) = change else { return Found::Other };
    saved(roster::save::<_, HubWire>(&mut file, &stored, &change, &mut sector), found)
}

const DIGEST: Hash = [0xb0; 32];

/// OLD and NEW owe the reader's mark at two successive places.
fn book<N: Native>(native: &mut N, facts: &mut StateFacts, advance: bool) -> Found {
    let owner = Owner { collection: chain().collection, digest: DIGEST };
    let book = u64::from_le_bytes(*DIGEST.first_chunk().unwrap());
    let state = |sequence| {
        let record = Progress { sequence, book, ..Progress::default() };
        let parts = Parts { mark: Some(Mark { record, owed: true }), ..Parts::EMPTY };
        BookState::new(owner, parts).unwrap()
    };
    let (old, new) = (state(1), state(2));
    let Some(mut file) = RecordFile::book(native, facts, STATE, &DIGEST) else { return Found::Other };
    let (mut prefix, mut sector) = ([0; book::PREFIX], [0; SECTOR]);
    let (found, base) = match book::read::<_, HubWire>(&mut file, &HubWire, &owner, &mut prefix, &mut sector) {
        book::Read::Empty(base) => (Found::Nothing, base),
        book::Read::Ours(read, base) if read == old => (Found::Old, base),
        book::Read::Ours(read, base) if read == new => (Found::New, base),
        book::Read::Failed => return Found::Unreadable,
        _ => return Found::Other,
    };
    match (advance, found) {
        (false, _) => found,
        (true, Found::Nothing) => saved(book::save::<_, HubWire>(&mut file, base, &old, &mut sector), found),
        (true, Found::Old) => saved(book::save::<_, HubWire>(&mut file, base, &new, &mut sector), found),
        _ => Found::Other,
    }
}

const TARGET: [u8; 16] = [0x11; 16];
const KEY: [u8; SEALED_KEY_BYTES] = [0x22; SEALED_KEY_BYTES];
const PROGRESS: [u8; 64] = [0x33; 64];
const TAG: Hash = [0x44; 32];

/// OLD holds the sealed key for a target; NEW adds a confirmed progress prefix.
fn cutover<N: Native>(native: &mut N, facts: &mut StateFacts, advance: bool) -> Found {
    let Some(mut file) = RecordFile::cutover(native, facts, STATE) else { return Found::Other };
    let (mut sector, mut key, mut package) = ([0; SECTOR], [0; SEALED_KEY_BYTES], vec![0; MAX_PACKAGE]);
    let mut work = cutover::Work { sector: &mut sector, key: &mut key, package: &mut package };
    // `read` gives nothing for a failed read and for damaged copies alike.
    let Some(stored) = cutover::read::<_, Sha256>(&mut file, &mut work) else { return Found::Unreadable };
    let staged = stored.phase() == Phase::Staging && !stored.is_frontier()
        && stored.target() == Some(&TARGET) && key == KEY;
    let found = match stored.progress_len() {
        _ if stored.phase() == Phase::Empty => Found::Nothing,
        0 if staged && *stored.tag() == [0; 32] => Found::Old,
        len if staged && package[..len] == PROGRESS && *stored.tag() == TAG => Found::New,
        _ => Found::Other,
    };
    match (advance, found) {
        (false, _) => found,
        (true, Found::Nothing) => {
            saved(cutover::prepare::<_, Sha256>(&mut file, &stored, &TARGET, &KEY, &mut sector), found)
        }
        (true, Found::Old) => {
            saved(cutover::save_progress::<_, Sha256>(&mut file, &stored, &PROGRESS, &TAG, &mut sector), found)
        }
        _ => Found::Other,
    }
}

/// OLD holds a 1,465 B Suite 2 enrollment request; NEW replaces it with a 1,536 B request.
fn enrollment<N: Native>(native: &mut N, facts: &mut StateFacts, advance: bool) -> Found {
    let request = |len: usize, seed: u8| (0..len).map(|i| seed ^ (i as u8)).collect::<Vec<_>>();
    let old = request(1_465, 0x5a);
    let new = request(enrollment::MAX_REQUEST, 0xa5);
    let mut out = [0u8; enrollment::MAX_REQUEST];
    let mut sector = [0u8; SECTOR];
    let found = match enrollment::load_status(native, facts, STATE, &mut out, &mut sector) {
        EnrollmentLoad::Empty => Found::Nothing,
        EnrollmentLoad::Failed => Found::Unreadable,
        EnrollmentLoad::Loaded(len) if out[..len] == old[..] => Found::Old,
        EnrollmentLoad::Loaded(len) if out[..len] == new[..] => Found::New,
        EnrollmentLoad::Loaded(_) => Found::Other,
    };
    let payload = match (advance, found) {
        (false, _) => return found,
        (true, Found::Nothing) => &old,
        (true, Found::Old) => &new,
        _ => return Found::Other,
    };
    if enrollment::save(native, facts, STATE, payload, &mut sector) {
        found.next()
    } else {
        Found::Other
    }
}
