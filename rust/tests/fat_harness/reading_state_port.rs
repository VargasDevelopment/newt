//! Drive the authoritative reading-state and statistics owners over the pinned
//! FatFs sector disk: ReaderCheckpoint, boot resume, selection and the stats
//! service -> ReadingStateRouter -> OsNative -> native_io.c (state_vfs.c) ->
//! ff.c -> SectorDisk. reading_state_main.c replays faults; this side runs the
//! owners and judges every cold image.
use newt_core::{
    durable::{Backend, BlobRead, Codec, Commit, DurableWrite, Load, SLOT_KEYS, StorageOpen, commit_bytes},
    external_progress_store::ExternalProgressStore,
    preferences::ViewSettings,
    progress::{Locator, Progress},
    reading_stats_service::{StatsBook, StatsResult, fold_stats, seed_stats},
    reading_stats_store::{StatsBackend, StatsLoad, StatsStore},
    reading_stats::{MONTH_NONE, StatsMonth, StatsState, stats_counters},
    save_notice::{ReadingSaveNotice, SaveOutcome},
    sd_resume::SdResumeRecord,
    selected_book::SelectedBookStore,
    sleep_intent::{SleepResumeCodec, SleepResumeIntent, SleepResumeStore},
    stats_clock::{STATS_FIRST_DAY, stats_clock_for_day},
    stats_service_backend::NamespaceBackend,
};
use newt_native_io::{OsNative, UiIo};
use newt_native_storage::{
    Native, Open,
    reading_state::{FIRMWARE_STATE, FIRMWARE_STATS, ReadingStateRouter, StateFacts, StateMedium},
};
use std::{cell::RefCell, ffi::{CStr, c_char}};

#[path = "../../firmware/reader_checkpoint.rs"]
#[allow(dead_code)]
mod reader_checkpoint;
#[path = "../../firmware/home_startup/boot_resume.rs"]
#[allow(dead_code)]
mod boot_resume;
use boot_resume::Target;
use reader_checkpoint::ReaderCheckpoint;

unsafe extern "C" {
    /// Sector writes recorded so far by the active disk's log.
    fn rs_position() -> u32;
    /// Completed CTRL_SYNC barriers on the active disk.
    fn rs_window() -> u32;
}

/// The driver's phases: the recorded operation, a same-boot continuation or
/// the next boot's recovery, and a later boot's recovery.
const PHASES: usize = 3;

const DIGEST: [u8; 32] = [
    0xa1, 0x52, 0x03, 0xc4, 0x15, 0x76, 0x27, 0x08, 9, 10, 11, 12, 13, 14, 15, 16,
    17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32,
];
const SETTINGS: ViewSettings = ViewSettings::DEFAULT;
const DAY: u16 = STATS_FIRST_DAY + 1000;

#[derive(Clone, Copy)]
enum Step {
    Select,
    /// Turn to page n; true also publishes the Reading destination.
    Save(u32, bool),
    Home,
    /// A recognised NWBR record whose checksum fails, in this logical slot.
    CorruptDestination(usize),
    Seed,
    /// Fold the acknowledged counters on DAY plus this many days.
    Fold(u16),
    /// Overwrite the ledger file's header sector.
    CorruptLedger,
}
use Step::*;

struct Scenario {
    name: &'static CStr,
    baseline: &'static [Step],
    operation: &'static [Step],
    /// A statistics scenario's expectations. Its work must also leave every
    /// State file byte-identical.
    stats: Option<Stats>,
}

/// What a clean statistics run must produce from its inputs.
struct Stats {
    /// Ledger totals after the operation.
    totals: [u32; 3],
    /// The ledger's active month before and after the operation: its day
    /// offset from DAY and how many one-page `Save` steps it counted; None
    /// for no month.
    months: [Option<(u16, u32)>; 2],
}

const READING: &[Step] = &[Select, Save(1, true), Save(2, true)];
const SEEDED: &[Step] = &[Select, Save(1, true), Seed, Save(2, true)];
const fn reading_case(name: &'static CStr, baseline: &'static [Step], operation: &'static [Step]) -> Scenario {
    Scenario { name, baseline, operation, stats: None }
}
const fn stats_case(name: &'static CStr, baseline: &'static [Step], operation: &'static [Step],
    totals: [u32; 3], months: [Option<(u16, u32)>; 2]) -> Scenario {
    Scenario { name, baseline, operation, stats: Some(Stats { totals, months }) }
}
/// Ledger [seconds, pages, sessions] once everything through page n is
/// counted: `page(n)` has read n minutes, 10n pages and n sessions.
const fn read_through(n: u32) -> [u32; 3] {
    [60 * n, 10 * n, n]
}
const SCENARIOS: &[Scenario] = &[
    reading_case(c"first_open", &[], &[Select, Save(1, true)]),
    reading_case(c"turn", &[Select, Save(1, true)], &[Save(2, true)]),
    // The destination still names page 1 while page 3 replaces page 2:
    // only the protected checkpoint slot keeps page 1 loadable.
    reading_case(c"lagging_destination", &[Select, Save(1, true), Save(2, false)], &[Save(3, true)]),
    reading_case(c"home_tombstone", READING, &[Home]),
    reading_case(c"home_over_corrupt_older",
        &[Select, Save(1, true), Save(2, true), CorruptDestination(0)], &[Home]),
    // The corrupt newer record might have been Home: page 1 must not return.
    reading_case(c"home_over_corrupt_newer",
        &[Select, Save(1, true), Save(2, true), CorruptDestination(1)], &[Home]),
    stats_case(c"stats_fold", SEEDED, &[Fold(0)], read_through(2), [None, Some((0, 1))]),
    stats_case(c"stats_month_archive", &[Select, Save(1, true), Seed, Save(2, true), Fold(0), Save(3, true)],
        &[Fold(40)], read_through(3), [Some((0, 1)), Some((40, 1))]),
    // Recovery sets the corrupt ledger aside, then reseeds without a month.
    stats_case(c"stats_corrupt_ledger", &[Select, Save(1, true), Seed, Save(2, true), Fold(0), CorruptLedger],
        &[Fold(0), Seed], read_through(2), [None, None]),
    // Recovery sets the corrupt ledger aside, then rediscovers the archived month.
    stats_case(c"stats_corrupt_ledger_recovers_archive",
        &[Select, Save(1, true), Seed, Save(2, true), Fold(0), Save(3, true), Fold(40), CorruptLedger],
        &[Fold(40), Seed], read_through(3), [None, Some((0, 1))]),
];

fn book() -> u64 {
    u64::from_le_bytes(DIGEST[..8].try_into().expect("digest prefix"))
}

/// The one selected book every scenario opens.
fn book_record() -> SdResumeRecord {
    SdResumeRecord::new(c"Book A.epub", DIGEST).expect("valid selection")
}

/// Whether an owner kept everything of `page(n)` it does not stamp itself.
fn holds_page(saved: &Progress, n: u32) -> bool {
    let page = page(n);
    (saved.book, saved.locator, saved.active_milliseconds, saved.forward_pages, saved.qualified_sessions)
        == (page.book, page.locator, page.active_milliseconds, page.forward_pages, page.qualified_sessions)
}

fn page(n: u32) -> Progress {
    Progress {
        book: book(),
        locator: Locator { spine: n, character: n * 100 },
        active_milliseconds: u64::from(n) * 60_000,
        forward_pages: n * 10,
        qualified_sessions: n,
        ..Progress::default()
    }
}

/// Reading state and statistics route to SD; nothing here may reach NVS.
struct NoNvs;
impl Backend for NoNvs {
    fn begin(&mut self, _: &str, _: bool) -> StorageOpen { StorageOpen::Failed }
    fn end(&mut self) {}
    fn read_blob(&mut self, _: &str, _: &mut [u8]) -> BlobRead { BlobRead::Failed }
    fn put_bytes(&mut self, _: DurableWrite, _: &str, _: &[u8]) -> usize { 0 }
    fn readback_durable(&self) -> bool { true }
}

/// The firmware's mounted medium: the C driver mounts FatFs before each call.
struct Card;
impl<N: Native> StateMedium<N> for Card {
    const STATE: &'static str = FIRMWARE_STATE;
    const STATS: &'static str = FIRMWARE_STATS;
    fn release_pages_for_state(&mut self) {}
    fn mount(&mut self, _: Option<&mut N>) -> bool { true }
}

/// Every attempted put and every acknowledgement, at its sector-log position.
#[derive(Clone)]
struct Event {
    phase: usize,
    at: u32,
    window: u32,
    ack: bool,
    namespace: String,
    key: String,
    bytes: Vec<u8>,
}

/// What one step's owner calls reported verified.
#[derive(Clone, Copy, PartialEq)]
enum Reported {
    All,
    /// A Reading save whose progress verified but whose destination did not.
    Progress,
    Nothing,
}

impl From<bool> for Reported {
    fn from(all: bool) -> Self {
        if all { Reported::All } else { Reported::Nothing }
    }
}

/// An owner call that reported success, at the log position it returned at.
/// From then on the image may not fall back before `boundary`, whether or not
/// a readback preceded the success; `progress_only` holds just progress to it.
#[derive(Clone, Copy)]
struct StepAck {
    phase: usize,
    at: u32,
    window: u32,
    boundary: usize,
    progress_only: bool,
}

#[derive(Default)]
struct Trace {
    phase: usize,
    namespace: String,
    events: Vec<Event>,
    steps: Vec<StepAck>,
}

/// Boot-lived state: the router's facts and the reader's RAM checkpoint.
struct Session {
    facts: StateFacts,
    checkpoint: ReaderCheckpoint,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Observed {
    selection: Load<SdResumeRecord>,
    progress: Load<Progress>,
    destination: Load<SleepResumeIntent>,
    /// Load result, [seconds, pages, sessions] and the active month.
    ledger: (StatsLoad, [u32; 3], StatsMonth),
    /// DAY's month archive, decoded when loaded.
    month: (StatsLoad, StatsMonth),
}

/// The clean run's values at each step boundary and the State files before it.
#[derive(Default)]
struct Reference {
    boundaries: Vec<Observed>,
    state_files: Vec<Vec<u8>>,
}

thread_local! {
    static TRACE: RefCell<Trace> = RefCell::default();
    static SESSION: RefCell<Session> = const { RefCell::new(Session {
        facts: StateFacts::new(), checkpoint: ReaderCheckpoint::new() }) };
    static REFERENCE: RefCell<Reference> = RefCell::default();
}

fn record(ack: bool, key: &str, bytes: &[u8]) {
    let (at, window) = unsafe { (rs_position(), rs_window()) };
    TRACE.with(|trace| {
        let mut trace = trace.borrow_mut();
        let event = Event { phase: trace.phase, at, window, ack, namespace: trace.namespace.clone(),
            key: key.to_owned(), bytes: bytes.to_vec() };
        trace.events.push(event);
    });
}

/// Records each put and acknowledgement without changing the owner's calls.
#[repr(transparent)]
struct Traced<B>(B);

impl<B: Backend> Backend for Traced<B> {
    fn begin(&mut self, namespace: &str, readonly: bool) -> StorageOpen {
        TRACE.with(|trace| trace.borrow_mut().namespace = namespace.to_owned());
        self.0.begin(namespace, readonly)
    }
    fn end(&mut self) { self.0.end() }
    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead { self.0.read_blob(key, output) }
    fn read_progress(&mut self, key: &str, output: &mut [u8], model: &mut u32) -> BlobRead {
        self.0.read_progress(key, output, model)
    }
    fn progress_write_model(&self) -> u32 { self.0.progress_write_model() }
    fn put_bytes(&mut self, permit: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        record(false, key, bytes);
        self.0.put_bytes(permit, key, bytes)
    }
    // commit_bytes acknowledges exactly this readback.
    fn readback_bytes(&mut self, key: &str, expected: &[u8], output: &mut [u8]) -> BlobRead {
        let read = self.0.readback_bytes(key, expected, output);
        if read == BlobRead::Present(expected.len()) && output == expected {
            record(true, key, expected);
        }
        read
    }
    fn readback_durable(&self) -> bool { self.0.readback_durable() }
}

impl<B: StatsBackend> StatsBackend for Traced<B> {
    fn reading_state_unavailable(&self) -> bool { self.0.reading_state_unavailable() }
    fn set_aside(&mut self, name: &str) -> bool { self.0.set_aside(name) }
    fn repair_in_place(&mut self, name: &str, payload: &[u8]) -> bool { self.0.repair_in_place(name, payload) }
}

impl<B: NamespaceBackend> NamespaceBackend for Traced<B> {
    fn for_each_namespace(&mut self, prefix: &str, visitor: &mut dyn FnMut(&mut Self, &str) -> bool) -> bool {
        self.0.for_each_namespace(prefix, &mut |inner, name| {
            // SAFETY: Traced is repr(transparent) over B.
            visitor(unsafe { &mut *(inner as *mut B).cast::<Self>() }, name)
        })
    }
    fn for_each_namespace_cancellable(
        &mut self,
        prefix: &str,
        cancelled: &mut dyn FnMut() -> bool,
        visitor: &mut dyn FnMut(&mut Self, &str) -> bool,
    ) -> bool {
        self.0.for_each_namespace_cancellable(prefix, cancelled, &mut |inner, name| {
            // SAFETY: Traced is repr(transparent) over B.
            visitor(unsafe { &mut *(inner as *mut B).cast::<Self>() }, name)
        })
    }
}

/// One firmware I/O scope over the mounted volume, with this boot's facts.
fn with_store<R>(facts: &mut StateFacts,
    work: impl FnOnce(&mut Traced<ReadingStateRouter<'_, NoNvs, OsNative<'_>, Card>>) -> R) -> R {
    // SAFETY: the single-threaded C driver mounted the only FAT volume and
    // holds no descriptor across this call.
    let ui = unsafe { UiIo::acquire() };
    let mut native = ui.port();
    let mut card = Card;
    let mut store = Traced(ReadingStateRouter::new(NoNvs, facts, &mut card, &mut native));
    work(&mut store)
}

fn with_session<R>(fresh: bool, work: impl FnOnce(&mut Session) -> R) -> R {
    SESSION.with(|session| {
        let mut session = session.borrow_mut();
        if fresh {
            *session = Session { facts: StateFacts::new(), checkpoint: ReaderCheckpoint::new() };
        }
        work(&mut session)
    })
}

fn state_path(file: &str) -> String {
    format!("{FIRMWARE_STATE}/{file}")
}

/// Raw bytes outside any transaction; None when the file is absent or unreadable.
fn file_bytes(path: &str) -> Option<Vec<u8>> {
    // SAFETY: as in with_store; no other port is live.
    let ui = unsafe { UiIo::acquire() };
    let mut native = ui.port();
    let fd = native.open(path, Open::SourceReadOnly).ok()?;
    let mut bytes = Vec::new();
    let mut chunk = [0; 512];
    let complete = loop {
        match native.read(fd, &mut chunk) {
            Ok(0) => break true,
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(_) => break false,
        }
    };
    let closed = native.close(fd).is_ok();
    (complete && closed).then_some(bytes)
}

fn corrupt_destination<B: Backend>(store: &mut B, slot: usize) -> bool {
    let mut bytes = [0; 32];
    if !SleepResumeCodec::encode(SleepResumeIntent::default(), 3, &mut bytes) {
        return false;
    }
    bytes[28] ^= 0xff;
    let opened = store.begin(<SleepResumeCodec as Codec<32>>::NAMESPACE, false) == StorageOpen::Opened;
    let saved = opened && commit_bytes(store, SLOT_KEYS[slot], &bytes, &mut [0; 32]) == Commit::Saved;
    store.end();
    saved
}

fn corrupt_ledger() -> bool {
    // SAFETY: as in with_store; no other port is live.
    let ui = unsafe { UiIo::acquire() };
    let mut native = ui.port();
    let Ok(fd) = native.open(&format!("{FIRMWARE_STATS}/newt-stats.nrs"), Open::ReadWrite) else {
        return false;
    };
    let damaged = native.seek(fd, 0) == Ok(0) && native.write(fd, &[0xee; 256]) == Ok(256)
        && native.sync(fd).is_ok();
    native.close(fd).is_ok() && damaged
}

/// Runs one step as the firmware does; true when the owner confirmed it.
fn run_step<B: NamespaceBackend>(store: &mut B, checkpoint: &mut ReaderCheckpoint, step: Step) -> Reported {
    let all = match step {
        Select => {
            let saved = SelectedBookStore::new(store).save(book_record()) == Commit::Saved;
            checkpoint.selection_committed(store, &DIGEST, false, false);
            saved
        }
        Save(n, reading) => {
            checkpoint.restore(store, &DIGEST);
            let result = checkpoint.save(store, &DIGEST, page(n), SETTINGS, reading, true);
            return match (result.progress, result.destination) {
                (SaveOutcome::Verified, SaveOutcome::Verified) => Reported::All,
                (SaveOutcome::Verified, _) if !reading => Reported::All,
                (SaveOutcome::Verified, _) => Reported::Progress,
                // A verified destination names verified progress, so it holds both.
                (_, SaveOutcome::Verified) => Reported::All,
                _ => Reported::Nothing,
            };
        }
        Home => {
            checkpoint.restore(store, &DIGEST);
            checkpoint.publish_destination(store, &DIGEST, SETTINGS, false, false, true).destination
                == SaveOutcome::Verified
        }
        CorruptDestination(slot) => corrupt_destination(store, slot),
        Seed => seed_stats(store, Some(&DIGEST), None).result == StatsResult::Done,
        Fold(days) => {
            let mut saved = Progress::default();
            if ExternalProgressStore::new(store, Some(&DIGEST)).load(&mut saved) != Load::Loaded(()) {
                return Reported::Nothing;
            }
            let open = StatsBook { digest: DIGEST, counters: stats_counters(&saved), ..StatsBook::default() };
            // No step finishes a book, so count_once never asks for a digest.
            let result = fold_stats(store, &open, stats_clock_for_day(DAY + days, 12), None, &|_, _| false).result;
            // A corrupt ledger is set aside and reported unseeded.
            matches!(result, StatsResult::Done | StatsResult::Unseeded)
        }
        // Raw bytes, so this runs outside any store scope.
        CorruptLedger => unreachable!("run_steps handles CorruptLedger"),
    };
    all.into()
}

/// Runs `steps`, the first being the operation's step `first`.
fn run_steps(steps: &[Step], fresh: bool, first: usize) -> bool {
    with_session(fresh, |session| {
        let Session { facts, checkpoint } = session;
        steps.iter().enumerate().all(|(i, &step)| {
            let reported = match step {
                CorruptLedger => corrupt_ledger().into(),
                _ => with_store(facts, |store| run_step(store, checkpoint, step)),
            };
            if reported != Reported::Nothing {
                let (at, window) = unsafe { (rs_position(), rs_window()) };
                TRACE.with(|trace| {
                    let mut trace = trace.borrow_mut();
                    let phase = trace.phase;
                    trace.steps.push(StepAck { phase, at, window, boundary: first + i + 1,
                        progress_only: reported == Reported::Progress });
                });
            }
            reported == Reported::All
        })
    })
}



/// A cold boot's view of every owner, read with fresh boot state.
fn observe<B: StatsBackend>(store: &mut B) -> Observed {
    let selection = SelectedBookStore::new(store).load();
    let mut saved = Progress::default();
    let progress = match ExternalProgressStore::new(store, Some(&DIGEST)).load(&mut saved) {
        Load::Loaded(()) => Load::Loaded(saved),
        Load::Empty => Load::Empty,
        Load::Corrupt => Load::Corrupt,
        Load::Ambiguous => Load::Ambiguous,
        Load::Failed => Load::Failed,
    };
    let destination = SleepResumeStore::new(store).load();
    let mut stats = StatsStore::new(store);
    let mut state = StatsState::default();
    let loaded = stats.load_ledger(&mut state);
    let (totals, active) = state.seeded().map_or(([0; 3], StatsMonth::default()), |ledger|
        ([ledger.total_seconds(), ledger.total_pages(), ledger.total_sessions()], *ledger.month()));
    let mut archive = StatsMonth::default();
    let month = (stats.load_month(stats_clock_for_day(DAY, 12).month, &mut archive), archive);
    Observed { selection, progress, destination, ledger: (loaded, totals, active), month }
}

/// Durable cross-owner invariants of one cold image.
fn consistent<B: StatsBackend>(store: &mut B, seen: &Observed) -> Result<(), String> {
    let selected = seen.selection == Load::Loaded(book_record());
    let mut acknowledged = page(0);
    if let Load::Loaded(intent) = seen.destination && intent.book != 0 {
        let found = ExternalProgressStore::new(store, Some(&DIGEST)).load_checkpoint(&mut acknowledged, intent.checkpoint);
        if intent.book != book() || found != Load::Loaded(()) || !selected {
            return Err(format!("Reading destination {intent:?} does not resolve: checkpoint {found:?}, selected {selected}"));
        }
    }
    // The boot path itself: NWBR first, then selection restore and the strict peer.
    let mut notice = ReadingSaveNotice::default();
    let mut target = Target::load(store, true, SETTINGS, &mut notice);
    let mut checkpoint = ReaderCheckpoint::new();
    let mut saved = checkpoint.restore(store, &DIGEST);
    if selected && !matches!(checkpoint.loaded(), Load::Loaded(()) | Load::Empty) {
        return Err(format!("selected book's progress failed to restore: {:?}", checkpoint.loaded()));
    }
    let resumed = target.load_committed(store, true, true, &mut saved, true, selected,
        |store, progress, checkpoint| ExternalProgressStore::new(store, Some(&DIGEST)).load_checkpoint(progress, checkpoint))
        .is_some();
    match seen.destination {
        Load::Loaded(intent) if intent.book != 0 => {
            if !resumed || saved != acknowledged {
                return Err(format!("boot did not reopen the Reading destination {intent:?}: {saved:?}"));
            }
            // Boot opens the file its peer names, not just the digest.
            let peer = SelectedBookStore::new(store).load_book(target.committed_book());
            if peer != Load::Loaded(book_record()) {
                return Err(format!("boot resolved the destination's book to {peer:?}"));
            }
        }
        _ if resumed || target.committed_book() != 0 => {
            return Err(format!("boot resumed a book from destination {:?}", seen.destination));
        }
        _ => {}
    }
    Ok(())
}

/// Every acknowledgement the fault preceded still reads back, unless a later
/// put to the same key (persisted or not) may have replaced it. A phase's
/// horizon is the (write count, sync window) the fault struck at.
fn durable<B: Backend>(store: &mut B, horizon: &[[u32; 2]; PHASES]) -> Result<(), String> {
    let events = TRACE.with(|trace| trace.borrow().events.clone());
    let same = |a: &Event, b: &Event| a.namespace == b.namespace && a.key == b.key;
    let required = |e: &Event| e.ack && e.at <= horizon[e.phase][0] && e.window <= horizon[e.phase][1];
    for (i, ack) in events.iter().enumerate().filter(|(_, e)| required(e)) {
        let later = &events[i + 1..];
        if later.iter().any(|e| required(e) && same(e, ack)) {
            continue;
        }
        let mut found = vec![0; ack.bytes.len()];
        let opened = store.begin(&ack.namespace, true);
        let read = if opened == StorageOpen::Opened { store.read_blob(&ack.key, &mut found) } else { BlobRead::Failed };
        store.end();
        let replaced = later.iter().any(|e| !e.ack && same(e, ack) && e.bytes == found);
        if read != BlobRead::Present(ack.bytes.len()) || (found != ack.bytes && !replaced) {
            return Err(format!("acknowledged {}/{} (phase {} at write {} window {}) lost: {opened:?} {read:?}",
                ack.namespace, ack.key, ack.phase, ack.at, ack.window));
        }
    }
    Ok(())
}

/// Every reading-state file's raw bytes, read outside any store scope.
fn state_files() -> Vec<Vec<u8>> {
    let progress = ExternalProgressStore::new(&mut NoNvs, Some(&DIGEST)).storage_namespace().replace('_', "-");
    ["newt-selected.nrs", "newt-resume.nrs", &format!("{progress}.nrs")]
        .map(|file| file_bytes(&state_path(file)).unwrap_or_default()).into()
}

/// `state_files` is the image's State bytes, read only for statistics scenarios.
fn judge<B: StatsBackend>(store: &mut B, horizon: &[[u32; 2]; PHASES], last: bool,
    state_files: Option<Vec<Vec<u8>>>) -> Result<(), String> {
    let seen = observe(store);
    REFERENCE.with(|reference| {
        let reference = reference.borrow();
        // No owner falls back before a step it reported done within the
        // horizon; a progress-only report holds just progress.
        let floor = |progress: bool| TRACE.with(|trace| trace.borrow().steps.iter()
            .filter(|s| s.at <= horizon[s.phase][0] && s.window <= horizon[s.phase][1])
            .filter(|s| progress || !s.progress_only)
            .map(|s| s.boundary).max()).unwrap_or(0).min(reference.boundaries.len() - 1);
        let (floor, progress_floor) = (floor(false), floor(true));
        macro_rules! allowed {
            ($from:expr; $($field:ident),*) => {$(
                if !reference.boundaries[$from..].iter().any(|b| b.$field == seen.$field) {
                    return Err(format!("{} {:?} is no step boundary's value from {} on",
                        stringify!($field), seen.$field, $from));
                }
            )*};
        }
        allowed!(floor; selection, destination);
        allowed!(progress_floor; progress);
        let boundaries = &reference.boundaries[floor..];
        // A rollover archives exactly the month the ledger held before it,
        // before the ledger switches to the new month.
        let active = reference.boundaries[0].ledger.2;
        if seen.month.0 == StatsLoad::Loaded && active.month == seen.month.1.month && active != seen.month.1 {
            return Err(format!("month archive {:?} is not the rolled-over month {active:?}", seen.month.1));
        }
        if reference.boundaries[0].ledger.0 == StatsLoad::Loaded
            && seen.ledger.0 == StatsLoad::Loaded
            && active.month != MONTH_NONE
            && seen.ledger.2.month != active.month
            && seen.month != (StatsLoad::Loaded, active)
        {
            return Err(format!(
                "ledger rolled over from {active:?} to {:?} without archiving it (month {:?})",
                seen.ledger.2, seen.month
            ));
        }
        // A new stats file is renamed into place before its first record
        // commits; a cut between leaves it recordless, which load() reports
        // as Corrupt until the next fold sets it aside. Acknowledged records
        // are still held to durable() below.
        let unborn = |now: StatsLoad, then: fn(&Observed) -> StatsLoad|
            !last && now == StatsLoad::Corrupt && boundaries.iter().any(|b| then(b) == StatsLoad::Absent);
        if !unborn(seen.ledger.0, |b| b.ledger.0) {
            allowed!(floor; ledger);
        }
        if !unborn(seen.month.0, |b| b.month.0) {
            allowed!(floor; month);
        }
        if last && Some(&seen) != boundaries.last() {
            return Err(format!("completed recovery left {seen:?}, clean run left {:?}", boundaries.last()));
        }
        if state_files.is_some_and(|files| files != reference.state_files) {
            return Err("statistics work changed a reading-state file".into());
        }
        Ok(())
    })?;
    consistent(store, &seen)?;
    durable(store, horizon)
}

fn scenario(index: u32) -> &'static Scenario {
    &SCENARIOS[index as usize]
}

#[unsafe(no_mangle)]
extern "C" fn rs_scenarios() -> u32 {
    SCENARIOS.len() as u32
}

#[unsafe(no_mangle)]
extern "C" fn rs_name(index: u32) -> *const c_char {
    scenario(index).name.as_ptr()
}

/// Builds the scenario's starting image, one boot per step.
#[unsafe(no_mangle)]
extern "C" fn rs_baseline(index: u32) -> bool {
    let scenario = scenario(index);
    scenario.baseline.iter().all(|&step| {
        let before = with_store(&mut StateFacts::new(), |store| observe(store));
        let done = run_steps(&[step], true, 0);
        let delivered = with_store(&mut StateFacts::new(), |store| {
            let seen = observe(store);
            delivered(store, &before, &seen, step)
        });
        match delivered {
            Err(reason) => clean_failure(scenario, format!("baseline: {reason}")),
            Ok(()) => done,
        }
    })
}

/// The clean recording: observes each step boundary for later judgement.
#[unsafe(no_mangle)]
extern "C" fn rs_record(index: u32) -> bool {
    let scenario = scenario(index);
    TRACE.with(|trace| *trace.borrow_mut() = Trace::default());
    let start = with_store(&mut StateFacts::new(), |store| observe(store));
    let start = Reference { boundaries: vec![start], state_files: state_files() };
    REFERENCE.with(|reference| *reference.borrow_mut() = start);
    let mut confirmed = true;
    with_session(true, |_| {}); // the operation starts a fresh boot
    for (i, &step) in scenario.operation.iter().enumerate() {
        let before = REFERENCE.with(|reference| *reference.borrow().boundaries.last().expect("start boundary"));
        let done = run_steps(&[step], false, i);
        let (seen, delivered) = with_store(&mut StateFacts::new(), |store| {
            let seen = observe(store);
            let delivered = if done { delivered(store, &before, &seen, step) } else { Ok(()) };
            (seen, delivered)
        });
        if let Err(reason) = delivered {
            return clean_failure(scenario, reason);
        }
        confirmed &= done;
        REFERENCE.with(|reference| reference.borrow_mut().boundaries.push(seen));
    }
    REFERENCE.with(|reference| {
        let reference = reference.borrow();
        let (start, end) = (&reference.boundaries[0], reference.boundaries.last().expect("start boundary"));
        // The fixture must really be corrupt, or the scenario tests nothing.
        let fixture = match scenario.baseline.last() {
            Some(CorruptDestination(_)) => start.destination == Load::Corrupt,
            Some(CorruptLedger) => start.ledger.0 == StatsLoad::Corrupt,
            _ => true,
        };
        if !fixture {
            return clean_failure(scenario, format!("fixture is not corrupt: {start:?}"));
        }
        if let Some(stats) = &scenario.stats {
            if (end.ledger.0, end.ledger.1) != (StatsLoad::Loaded, stats.totals) {
                return clean_failure(scenario, format!("ledger ended {:?}, expected {:?}", end.ledger, stats.totals));
            }
            // Each counted page step adds 10 pages and 60 seconds (see page()).
            let counted = |active: &StatsMonth, (day, steps): (u16, u32)| {
                let seconds = 60 * u64::from(steps);
                active.month == stats_clock_for_day(DAY + day, 12).month && active.pages == 10 * steps
                    && active.bucket_seconds.iter().map(|&s| u64::from(s)).sum::<u64>() == seconds
                    && active.day_seconds.iter().map(|&s| u64::from(s)).sum::<u64>() == seconds
            };
            for (observed, expected) in [(start, stats.months[0]), (end, stats.months[1])] {
                let active = &observed.ledger.2;
                if !expected.map_or(active.month == MONTH_NONE, |e| counted(active, e)) {
                    return clean_failure(scenario, format!("active month {active:?}, expected {expected:?}"));
                }
            }
        }
        // A rollover archives the month it left; a ledger's first month leaves none.
        let (left, now) = (start.ledger.2, end.ledger.2);
        if left.month != MONTH_NONE && now.month != left.month && end.month != (StatsLoad::Loaded, left) {
            return clean_failure(scenario, format!("rollover archived {:?}, not {left:?}", end.month));
        }
        confirmed
    })
}

/// What a confirmed step must have delivered, beyond matching the clean run.
fn delivered<B: Backend>(store: &mut B, before: &Observed, seen: &Observed, step: Step) -> Result<(), String> {
    match step {
        // A plain save never moves the destination.
        Save(n, false) if seen.destination != before.destination => {
            return Err(format!("save of page {n} moved the destination to {:?}", seen.destination));
        }
        Save(n, reading) => {
            if !matches!(seen.progress, Load::Loaded(saved) if holds_page(&saved, n)) {
                return Err(format!("save of page {n} left progress {:?}", seen.progress));
            }
            let mut resolved = Progress::default();
            let found = match seen.destination {
                Load::Loaded(intent) if intent.book == book() => ExternalProgressStore::new(store, Some(&DIGEST))
                    .load_checkpoint(&mut resolved, intent.checkpoint),
                _ => Load::Empty,
            };
            if reading && (found != Load::Loaded(()) || !holds_page(&resolved, n)) {
                return Err(format!("Reading save of page {n} left destination {:?}", seen.destination));
            }
        }
        // Home is an explicit tombstone, never another Reading record.
        Home if !matches!(seen.destination, Load::Loaded(intent) if intent.book == 0) => {
            return Err(format!("Home left destination {:?}", seen.destination));
        }
        _ => {}
    }
    Ok(())
}

fn clean_failure(scenario: &Scenario, reason: String) -> bool {
    eprintln!("FAIL reading-state [{}]: {reason}", scenario.name.to_string_lossy());
    false
}

/// Drops the trace of this phase and every later one.
#[unsafe(no_mangle)]
extern "C" fn rs_forget(phase: u32) {
    TRACE.with(|trace| {
        let mut trace = trace.borrow_mut();
        trace.events.retain(|event| event.phase < phase as usize);
        trace.steps.retain(|step| step.phase < phase as usize);
    });
}

/// Reruns the operation as `phase`: in a fresh boot, or with `fresh` false
/// the same boot continuing after a failed call.
#[unsafe(no_mangle)]
extern "C" fn rs_run(index: u32, phase: u32, fresh: bool) -> bool {
    assert!((phase as usize) < PHASES);
    rs_forget(phase);
    TRACE.with(|trace| trace.borrow_mut().phase = phase as usize);
    run_steps(scenario(index).operation, fresh, 0)
}

/// Judges the mounted cold image against per-phase (write, window) horizons;
/// prints the first violation.
#[unsafe(no_mangle)]
extern "C" fn rs_check(index: u32, horizon: &[[u32; 2]; PHASES], last: bool) -> bool {
    let scenario = scenario(index);
    let files = scenario.stats.is_some().then(state_files);
    let verdict = with_store(&mut StateFacts::new(), |store| judge(store, horizon, last, files));
    if let Err(reason) = &verdict {
        eprintln!("FAIL reading-state [{}]: {reason}", scenario.name.to_string_lossy());
    }
    verdict.is_ok()
}
