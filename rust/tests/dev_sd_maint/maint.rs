// SPDX-License-Identifier: MIT
//! End-to-end tests for bench-only USB SD maintenance (`newt_core::dev_sd_maint`)
//! over an in-memory card and scripted serial wire.
mod sha256;

use newt_core::dev_put::{Busy, End, ExitReason, Facts, Observation, Session, Wire, IDLE_MS, MEMORY_BYTES};
use newt_core::dev_sd_maint::{
    self, admit, AdmitFacts, MaintCard, Stat, BANNER, GET_CHUNK_BYTES, MAX_GET_BYTES,
    MAX_LS_ENTRIES, RM_DEADLINE_MS,
};
use newt_core::update_online::Hash;
use newt_core::wire::crc32;
use sha256::sha256;
use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::ffi::CStr;
use std::rc::Rc;

const BOOT: u32 = 9;
const SESSION: u32 = 0x9000_0007;
const MAINT_ID: u32 = 0x8000_0020;
const FAILED: i32 = -5;

#[derive(Default)]
struct HostHash {
    bytes: Option<Vec<u8>>,
}

impl Hash for HostHash {
    fn start(&mut self) -> bool {
        self.bytes = Some(Vec::new());
        true
    }
    fn update(&mut self, bytes: &[u8]) -> bool {
        let Some(buf) = self.bytes.as_mut() else {
            return false;
        };
        buf.extend_from_slice(bytes);
        true
    }
    fn finish(&mut self, out: &mut [u8; 32]) -> bool {
        let Some(buf) = self.bytes.take() else {
            return false;
        };
        *out = sha256(&buf);
        true
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Node {
    File(Vec<u8>),
    Folder,
    Other,
}

struct Handle {
    path: String,
    at: usize,
}

struct FakeMaintCard {
    nodes: BTreeMap<String, Node>,
    handles: BTreeMap<i32, Handle>,
    next_fd: i32,
    dir_entries: Option<Vec<String>>,
    dir_index: usize,
    stat_size_override: Option<(String, u64)>,
    phantom_remove: bool,
    fail: Option<&'static str>,
    fail_on: Option<(&'static str, u32)>,
    press_on: Option<(&'static str, u32)>,
    pressed: Rc<Cell<bool>>,
    late_on: Option<(&'static str, u32, u32)>,
    late: Rc<Cell<u32>>,
    steps: BTreeMap<&'static str, u32>,
}

impl Default for FakeMaintCard {
    fn default() -> Self {
        Self {
            nodes: BTreeMap::from([("/newt-sd".into(), Node::Folder)]),
            handles: BTreeMap::new(),
            next_fd: 3,
            dir_entries: None,
            dir_index: 0,
            stat_size_override: None,
            phantom_remove: false,
            fail: None,
            fail_on: None,
            press_on: None,
            pressed: Rc::default(),
            late_on: None,
            late: Rc::default(),
            steps: BTreeMap::new(),
        }
    }
}

impl FakeMaintCard {
    fn put_dir(&mut self, path: &str) {
        let mut at = 0;
        while let Some(next) = path[at + 1..].find('/').map(|i| i + at + 1) {
            self.nodes.insert(path[..next].into(), Node::Folder);
            at = next;
        }
        self.nodes.insert(path.into(), Node::Folder);
    }

    fn put_file(&mut self, path: &str, bytes: &[u8]) {
        let parent = &path[..path.rfind('/').expect("absolute")];
        self.put_dir(parent);
        self.nodes.insert(path.into(), Node::File(bytes.to_vec()));
    }

    fn file(&self, path: &str) -> Option<&[u8]> {
        match self.nodes.get(path) {
            Some(Node::File(bytes)) => Some(bytes),
            _ => None,
        }
    }

    fn count(&self, step: &str) -> u32 {
        self.steps.get(step).copied().unwrap_or(0)
    }

    fn step(&mut self, name: &'static str) -> Result<(), i32> {
        let count = self.steps.entry(name).or_default();
        *count += 1;
        if self.press_on == Some((name, *count)) {
            self.pressed.set(true);
        }
        if let Some((_, _, ms)) = self
            .late_on
            .filter(|&(step, nth, _)| (step, nth) == (name, *count))
        {
            self.late.set(self.late.get().wrapping_add(ms));
        }
        if self.fail == Some(name) || self.fail_on == Some((name, *count)) {
            Err(FAILED)
        } else {
            Ok(())
        }
    }
}

fn cstr_text(path: &CStr) -> String {
    path.to_str().expect("UTF-8 path").into()
}

impl MaintCard for FakeMaintCard {
    fn stat(&mut self, path: &CStr) -> Result<Stat, i32> {
        self.step("stat")?;
        let key = cstr_text(path);
        Ok(match self.nodes.get(&key) {
            None => Stat::Missing,
            Some(Node::File(bytes)) => {
                if let Some((target, size)) = &self.stat_size_override {
                    if target == &key {
                        return Ok(Stat::File(*size));
                    }
                }
                Stat::File(bytes.len() as u64)
            }
            Some(Node::Folder) => Stat::Folder,
            Some(Node::Other) => Stat::Other,
        })
    }

    fn open_read(&mut self, path: &CStr) -> Result<i32, i32> {
        self.step("open_read")?;
        let key = cstr_text(path);
        if !matches!(self.nodes.get(&key), Some(Node::File(_))) {
            return Err(2);
        }
        let fd = self.next_fd;
        self.next_fd += 1;
        self.handles.insert(fd, Handle { path: key, at: 0 });
        Ok(fd)
    }

    fn read(&mut self, fd: i32, out: &mut [u8]) -> Result<usize, i32> {
        self.step("read")?;
        let handle = self.handles.get_mut(&fd).ok_or(9)?;
        let Some(Node::File(bytes)) = self.nodes.get(&handle.path) else {
            return Err(5);
        };
        let remain = &bytes[handle.at..];
        let count = remain.len().min(out.len());
        out[..count].copy_from_slice(&remain[..count]);
        handle.at += count;
        Ok(count)
    }

    fn close(&mut self, fd: i32) -> Result<(), i32> {
        self.step("close")?;
        self.handles.remove(&fd).map(|_| ()).ok_or(9)
    }

    fn remove(&mut self, path: &CStr) -> Result<(), i32> {
        self.step("remove")?;
        let key = cstr_text(path);
        if self.phantom_remove {
            return Ok(());
        }
        self.nodes.remove(&key).map(|_| ()).ok_or(2)
    }

    fn open_dir(&mut self, path: &CStr) -> Result<(), i32> {
        self.step("open_dir")?;
        let key = cstr_text(path);
        if self.nodes.get(&key) != Some(&Node::Folder) {
            return Err(2);
        }
        let prefix = format!("{key}/");
        let mut entries = vec![".".into(), "..".into()];
        for node_path in self.nodes.keys() {
            if let Some(rest) = node_path.strip_prefix(&prefix) {
                if !rest.contains('/') {
                    entries.push(rest.into());
                }
            }
        }
        self.dir_entries = Some(entries);
        self.dir_index = 0;
        Ok(())
    }

    fn read_dir(&mut self, out: &mut [u8]) -> Result<Option<usize>, i32> {
        self.step("read_dir")?;
        let Some(entries) = self.dir_entries.as_ref() else {
            return Err(9);
        };
        if self.dir_index >= entries.len() {
            return Ok(None);
        }
        let name = entries[self.dir_index].as_bytes();
        self.dir_index += 1;
        let copy = name.len().min(out.len());
        out[..copy].copy_from_slice(&name[..copy]);
        Ok(Some(name.len()))
    }

    fn close_dir(&mut self) -> Result<(), i32> {
        self.step("close_dir")?;
        self.dir_entries = None;
        self.dir_index = 0;
        Ok(())
    }
}

enum Event {
    Line(String),
    Press,
    Unplug,
    Wait(u32),
}

struct FakeWire {
    events: VecDeque<Event>,
    rx: VecDeque<u8>,
    tx: Vec<u8>,
    clock: u32,
    connected: bool,
    pressed: Rc<Cell<bool>>,
    late: Rc<Cell<u32>>,
    write_limit: usize,
    write_clock_step: u32,
    press_after_writes: Option<u32>,
    write_calls: u32,
    observations: Vec<Observation>,
}

impl FakeWire {
    fn new(events: Vec<Event>) -> Self {
        Self {
            events: events.into(),
            rx: VecDeque::new(),
            tx: Vec::new(),
            clock: 1_000,
            connected: true,
            pressed: Rc::default(),
            late: Rc::default(),
            write_limit: usize::MAX,
            write_clock_step: 0,
            press_after_writes: None,
            write_calls: 0,
            observations: Vec::new(),
        }
    }

    fn pump(&mut self) {
        while self.rx.is_empty() {
            let Some(event) = self.events.pop_front() else {
                break;
            };
            match event {
                Event::Line(line) => self.rx.extend(line.into_bytes()),
                Event::Press => {
                    self.pressed.set(true);
                    break;
                }
                Event::Unplug => {
                    self.connected = false;
                    break;
                }
                Event::Wait(ms) => {
                    self.clock = self.clock.wrapping_add(ms);
                    break;
                }
            }
        }
    }

    fn replies(&self) -> Vec<(u32, String)> {
        let text = std::str::from_utf8(&self.tx).expect("ASCII replies");
        text.lines()
            .map(|line| {
                assert!(line.len() + 1 <= 512, "reply exceeds 512 B wire limit: {}", line.len());
                let (payload, crc_hex) = line.rsplit_once(" *").expect("crc delimiter");
                assert_eq!(crc_hex.len(), 8);
                assert_eq!(
                    u32::from_str_radix(crc_hex, 16).unwrap(),
                    crc32(payload.as_bytes()),
                    "bad CRC on {line}"
                );
                let mut parts = payload.splitn(5, ' ');
                assert_eq!(parts.next(), Some("!N1"));
                assert_eq!(parts.next().unwrap().parse::<u32>().unwrap(), BOOT);
                assert_eq!(parts.next().unwrap().parse::<u32>().unwrap(), SESSION);
                let id = parts.next().unwrap().parse::<u32>().unwrap();
                let body = parts.next().unwrap().to_owned();
                (id, body)
            })
            .collect()
    }
}

impl Wire for FakeWire {
    fn connected(&mut self) -> bool {
        self.connected
    }
    fn read_byte(&mut self) -> i32 {
        self.pump();
        self.rx.pop_front().map_or(-1, i32::from)
    }
    fn write(&mut self, bytes: &[u8]) -> usize {
        if !self.connected {
            return 0;
        }
        self.write_calls += 1;
        if self.press_after_writes == Some(self.write_calls) {
            self.pressed.set(true);
        }
        let count = bytes.len().min(self.write_limit);
        self.tx.extend_from_slice(&bytes[..count]);
        if count > 0 && self.write_clock_step > 0 {
            self.clock = self.clock.wrapping_add(self.write_clock_step);
        }
        count
    }
    fn now(&mut self) -> u32 {
        self.clock.wrapping_add(self.late.get())
    }
    fn physical_input(&mut self) -> bool {
        self.pressed.replace(false)
    }
    fn pause(&mut self) {
        self.clock = self.clock.wrapping_add(1);
    }
    fn observe(&mut self, event: Observation) {
        self.observations.push(event);
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn pattern(length: usize) -> Vec<u8> {
    (0..length).map(|i| ((i * 13 + i / 251) & 0xff) as u8).collect()
}

struct Outcome {
    end: End,
    replies: Vec<(u32, String)>,
    wire: FakeWire,
}

impl Outcome {
    fn bodies(&self) -> Vec<&str> {
        self.replies.iter().map(|(_, b)| b.as_str()).collect()
    }
    fn last(&self) -> &str {
        &self.replies.last().expect("at least one reply").1
    }
}

fn run_one(card: &mut FakeMaintCard, command: &str) -> Outcome {
    let line = format!("N1 {BOOT} {SESSION} {} {command}\n", MAINT_ID + 1);
    run_events(card, vec![Event::Line(line)])
}

fn run_events(card: &mut FakeMaintCard, events: Vec<Event>) -> Outcome {
    let mut wire = FakeWire::new(events);
    wire.pressed = card.pressed.clone();
    wire.late = card.late.clone();
    let mut memory: Box<[u8; MEMORY_BYTES]> = vec![0; MEMORY_BYTES].try_into().unwrap();
    let session = Session {
        boot: BOOT,
        session: SESSION,
        request: MAINT_ID,
    };
    let end = dev_sd_maint::run(session, &mut memory, &mut wire, card, &mut HostHash::default());
    assert!(card.handles.is_empty(), "every exit closes all open files");
    assert!(card.dir_entries.is_none(), "every exit closes any open directory");
    let replies = wire.replies();
    Outcome { end, replies, wire }
}

fn parse_sdget(outcome: &Outcome) -> (Vec<u8>, String) {
    let bodies = outcome.bodies();
    assert_eq!(bodies[0], BANNER);
    let mut out = Vec::new();
    for line in &bodies[1..bodies.len() - 1] {
        let mut parts = line.split(' ');
        assert_eq!(parts.next(), Some("SDGET_DATA"));
        let offset: usize = parts.next().unwrap().parse().unwrap();
        let hex_data = parts.next().unwrap();
        assert_eq!(parts.next(), None);
        assert_eq!(offset, out.len());
        let chunk: Vec<u8> = hex_data
            .as_bytes()
            .chunks_exact(2)
            .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
            .collect();
        assert!((1..=GET_CHUNK_BYTES).contains(&chunk.len()));
        out.extend_from_slice(&chunk);
    }
    let last = bodies.last().unwrap();
    let rest = last.strip_prefix("SDGET size=").expect("SDGET terminal");
    let (size_s, digest) = rest.split_once(" sha256=").expect("sha256 field");
    assert_eq!(size_s.parse::<usize>().unwrap(), out.len());
    (out, digest.to_owned())
}

#[test]
fn sdls_lists_root_epubs_only_and_allowlisted_dirs_with_truncation_cap() {
    let mut card = FakeMaintCard::default();
    card.put_file("/newt-sd/The Small Lantern.epub", b"epub-a");
    card.put_file("/newt-sd/Upper.EPUB", b"epub-bb");
    card.put_file("/newt-sd/notes.txt", b"ignore-me");
    card.put_file("/newt-sd/NEWT.PUT", b"scratch");
    card.put_dir("/newt-sd/NotAFile.epub");
    card.put_file("/newt-sd/Newt/State/newt-hub.nhr", &[1; 1024]);
    card.put_file("/newt-sd/Newt/State/newt-net.nrs", &[2; 4096]);
    card.put_dir("/newt-sd/Newt/State/subdir");
    card.put_file("/newt-sd/Newt/Stats/sm202611.nrs", &[3; 4096]);

    // Root lists only regular .epub files.
    let root = run_one(&mut card, &format!("SDLS {}", hex(b".")));
    assert_eq!(root.end, End::Kept { last_id: MAINT_ID + 1 });
    assert_eq!(
        root.bodies(),
        [
            BANNER,
            &format!("SDLS_ITEM size=6 name={}", hex(b"The Small Lantern.epub")),
            &format!("SDLS_ITEM size=7 name={}", hex(b"Upper.EPUB")),
            "SDLS count=2 truncated=0",
        ]
    );

    // State lists regular files only (no subdirectories, no file contents).
    let state = run_one(&mut card, &format!("SDLS {}", hex(b"Newt/State")));
    assert_eq!(state.bodies().len(), 4);
    assert_eq!(state.last(), "SDLS count=2 truncated=0");

    // Missing allowlisted directory returns empty listing.
    let sync = run_one(&mut card, &format!("SDLS {}", hex(b"Newt/Sync")));
    assert_eq!(sync.bodies(), [BANNER, "SDLS count=0 truncated=0"]);

    // Disallowed directories are refused without touching the card.
    for (dir, expected) in [
        ("Newt/Books", "ERROR forbidden"),
        ("Newt", "ERROR forbidden"),
        ("newt/state", "ERROR forbidden"),
        ("..", "ERROR name"),
        ("/Newt/State", "ERROR name"),
    ] {
        let mut clean = FakeMaintCard::default();
        let out = run_one(&mut clean, &format!("SDLS {}", hex(dir.as_bytes())));
        assert_eq!(out.bodies(), [BANNER, expected], "{dir}");
        assert_eq!(clean.count("open_dir"), 0);
        assert_eq!(clean.count("stat"), 0);
    }

    // Truncation cap at MAX_LS_ENTRIES + long-name skip.
    let mut big = FakeMaintCard::default();
    for i in 0..(MAX_LS_ENTRIES + 5) {
        big.put_file(&format!("/newt-sd/Newt/Stats/sm{i:06}.nrs"), b"x");
    }
    big.put_file(&format!("/newt-sd/Newt/Stats/{}.nrs", "z".repeat(210)), b"y");
    let capped = run_one(&mut big, &format!("SDLS {}", hex(b"Newt/Stats")));
    assert_eq!(capped.last(), format!("SDLS count={MAX_LS_ENTRIES} truncated=1"));
}

#[test]
fn sdget_streams_verified_bytes_and_sha256_up_to_cap() {
    for (rel, bytes) in [
        ("Newt/State/newt-hub.nhr", Vec::new()),
        ("Newt/State/nb0123456789abc.nrs", pattern(4096)),
        ("Newt/Stats/sy0123456789abc.bin", pattern(199)),
        ("Newt/Stats/newt-stats.nrs", pattern(MAX_GET_BYTES as usize)),
    ] {
        let mut card = FakeMaintCard::default();
        card.put_file(&format!("/newt-sd/{rel}"), &bytes);
        let outcome = run_one(&mut card, &format!("SDGET {}", hex(rel.as_bytes())));
        assert_eq!(outcome.end, End::Kept { last_id: MAINT_ID + 1 });
        let (got, digest) = parse_sdget(&outcome);
        assert_eq!(got, bytes, "{rel}");
        assert_eq!(digest, hex(&sha256(&bytes)), "{rel}");
    }

    // Over-cap by 1 byte refused at stat.
    let mut card = FakeMaintCard::default();
    let over = pattern(MAX_GET_BYTES as usize + 1);
    card.put_file("/newt-sd/Newt/State/newt-hub.nhr", &over);
    let out = run_one(&mut card, &format!("SDGET {}", hex(b"Newt/State/newt-hub.nhr")));
    assert_eq!(out.bodies(), [BANNER, "ERROR too-large"]);
    assert_eq!(card.count("open_read"), 0);

    // Lying stat at cap (claims 65536 B, reads 65537 B) is refused before completing.
    card.stat_size_override = Some(("/newt-sd/Newt/State/newt-hub.nhr".into(), MAX_GET_BYTES));
    let out = run_one(&mut card, &format!("SDGET {}", hex(b"Newt/State/newt-hub.nhr")));
    assert_eq!(out.last(), "ERROR too-large");

    // Premature EOF (stat reports 4096 B, file yields only 2048 B) is refused.
    let mut short_card = FakeMaintCard::default();
    short_card.put_file("/newt-sd/Newt/State/newt-hub.nhr", &pattern(2048));
    short_card.stat_size_override = Some(("/newt-sd/Newt/State/newt-hub.nhr".into(), 4096));
    let short_out = run_one(&mut short_card, &format!("SDGET {}", hex(b"Newt/State/newt-hub.nhr")));
    assert_eq!(short_out.last(), "ERROR size-mismatch");

    // Unexpected growth (stat reports 2048 B, file yields 4096 B) is refused.
    let mut grew_card = FakeMaintCard::default();
    grew_card.put_file("/newt-sd/Newt/State/newt-hub.nhr", &pattern(4096));
    grew_card.stat_size_override = Some(("/newt-sd/Newt/State/newt-hub.nhr".into(), 2048));
    let grew_out = run_one(&mut grew_card, &format!("SDGET {}", hex(b"Newt/State/newt-hub.nhr")));
    assert_eq!(grew_out.last(), "ERROR size-mismatch");

    // Missing and folder targets.
    let missing = run_one(&mut card, &format!("SDGET {}", hex(b"Newt/State/missing.nrs")));
    assert_eq!(missing.bodies(), [BANNER, "ERROR missing"]);
    card.put_dir("/newt-sd/Newt/State/folder");
    let folder = run_one(&mut card, &format!("SDGET {}", hex(b"Newt/State/folder")));
    assert_eq!(folder.bodies(), [BANNER, "ERROR target"]);
    card.nodes.insert("/newt-sd/Newt/State/special".into(), Node::Other);
    let other = run_one(&mut card, &format!("SDGET {}", hex(b"Newt/State/special")));
    assert_eq!(other.bodies(), [BANNER, "ERROR target"]);
}

#[test]
fn sdget_refuses_hard_secret_denylist_and_traversal() {
    let mut card = FakeMaintCard::default();
    card.put_file("/newt-sd/Newt/State/newt-net.nrs", b"wifi-secret");
    card.put_file("/newt-sd/Newt/Sync/newt-sync.txt", b"hub-invite-token");
    card.put_file("/newt-sd/book.epub", b"private-book");
    card.put_file("/newt-sd/Newt/State/book.epub", b"private-book-in-state");
    card.put_file("/newt-sd/Newt/Stats/book.EPUB", b"private-book-in-stats");

    for (path, expected) in [
        ("Newt/State/newt-net.nrs", "ERROR forbidden"),
        ("Newt/State/NEWT-NET.NRS", "ERROR forbidden"),
        ("Newt/State/newt-net.nrs.1.bad", "ERROR forbidden"),
        ("Newt/State/newt-net.nrs.tmp", "ERROR forbidden"),
        ("Newt/Stats/newt-net.nrs", "ERROR forbidden"),
        ("Newt/Sync/newt-sync.txt", "ERROR forbidden"),
        ("book.epub", "ERROR forbidden"),
        ("Newt/State/book.epub", "ERROR forbidden"),
        ("Newt/Stats/book.EPUB", "ERROR forbidden"),
        ("Newt/Books/book.epub", "ERROR forbidden"),
        ("Newt/State/sub/file.nrs", "ERROR forbidden"),
        ("Newt/State/../State/newt-selected.nrs", "ERROR name"),
        ("Newt/State/a..b.nrs", "ERROR name"),
        ("../Newt/State/newt-selected.nrs", "ERROR name"),
        ("/Newt/State/newt-hub.nhr", "ERROR name"),
        ("Newt/State\\newt-hub.nhr", "ERROR name"),
        ("Newt/State/NEWT-N~1.NRS", "ERROR name"),
        ("Newt/State/newt-net.nrs.", "ERROR name"),
        ("Newt/State/NEWT.PUT", "ERROR name"),
        ("Newt/State/NEWT.OLD", "ERROR name"),
        ("Newt/State/NEWT.MRK", "ERROR name"),
    ] {
        let out = run_one(&mut card, &format!("SDGET {}", hex(path.as_bytes())));
        assert_eq!(out.bodies(), [BANNER, expected], "{path}");
    }
    assert_eq!(card.count("stat"), 0, "denied paths never touch the card");
    assert_eq!(card.count("open_read"), 0);
}

#[test]
fn sdrm_requires_exact_sha256_match_and_verifies_missing() {
    let cases = [
        ("Newt/State/nb0123456789abc.nrs", pattern(4096)),
        ("Newt/State/newt-hub.nhr", pattern(2048)),
        ("Newt/Stats/newt-stats.nrs", pattern(4096)),
        ("Newt/Stats/sm202611.nrs", pattern(4096)),
        ("Newt/Stats/sb0123456789abc.nrs", pattern(4096)),
        ("Newt/Stats/st0123456789abc.nrs", pattern(4096)),
        ("Newt/Stats/sd0123456789abc.nrs", pattern(4096)),
        ("Newt/Stats/se0123456789abc.nrs", pattern(4096)),
        ("Newt/Stats/sy0123456789abc.bin", pattern(128)),
        ("Newt/Sync/newt-sync.txt", b"invite".to_vec()),
        ("The Small Lantern.epub", pattern(10_000)),
    ];
    let wrong_digest = hex(&sha256(b"wrong-content"));
    for (rel, bytes) in cases {
        let mut card = FakeMaintCard::default();
        let full = format!("/newt-sd/{rel}");
        card.put_file(&full, &bytes);
        // Wrong hash fails closed and leaves the file untouched.
        let bad = run_one(&mut card, &format!("SDRM {} {wrong_digest}", hex(rel.as_bytes())));
        assert_eq!(bad.bodies(), [BANNER, "ERROR hash-mismatch"], "{rel}");
        assert_eq!(card.count("remove"), 0, "wrong hash must never unlink {rel}");
        assert_eq!(card.file(&full), Some(bytes.as_slice()));

        // Exact hash unlinks and verifies missing.
        let right_digest = hex(&sha256(&bytes));
        let ok = run_one(&mut card, &format!("SDRM {} {right_digest}", hex(rel.as_bytes())));
        assert_eq!(ok.bodies(), [BANNER, "OK"], "{rel}");
        assert_eq!(ok.end, End::Kept { last_id: MAINT_ID + 1 });
        assert_eq!(card.file(&full), None, "{rel} removed");
    }

    // If unlink does not make the entry disappear, SDRM must report remove-uncertain, never OK.
    let mut phantom = FakeMaintCard {
        phantom_remove: true,
        ..FakeMaintCard::default()
    };
    let bytes = b"stuck-file";
    phantom.put_file("/newt-sd/Newt/State/newt-hub.nhr", bytes);
    let out = run_one(
        &mut phantom,
        &format!("SDRM {} {}", hex(b"Newt/State/newt-hub.nhr"), hex(&sha256(bytes))),
    );
    assert_eq!(out.bodies(), [BANNER, "ERROR remove-uncertain step=verify code=0"]);
    assert_eq!(phantom.file("/newt-sd/Newt/State/newt-hub.nhr"), Some(bytes.as_slice()));

    // A failing remove call is also reported as remove-uncertain (state on card is unknown).
    let mut failed_rm = FakeMaintCard {
        fail: Some("remove"),
        ..FakeMaintCard::default()
    };
    failed_rm.put_file("/newt-sd/Newt/State/newt-hub.nhr", bytes);
    let out = run_one(
        &mut failed_rm,
        &format!("SDRM {} {}", hex(b"Newt/State/newt-hub.nhr"), hex(&sha256(bytes))),
    );
    assert_eq!(out.bodies(), [BANNER, &format!("ERROR remove-uncertain step=remove code={FAILED}")]);

    // A failing post-unlink verify stat must report remove-uncertain (never generic card error -> unchanged).
    let mut verify_fail = FakeMaintCard {
        fail_on: Some(("stat", 6)),
        ..FakeMaintCard::default()
    };
    verify_fail.put_file("/newt-sd/Newt/State/newt-hub.nhr", bytes);
    let out = run_one(
        &mut verify_fail,
        &format!("SDRM {} {}", hex(b"Newt/State/newt-hub.nhr"), hex(&sha256(bytes))),
    );
    assert_eq!(out.bodies(), [BANNER, &format!("ERROR remove-uncertain step=verify code={FAILED}")]);
    assert_eq!(verify_fail.count("remove"), 1);
    assert_eq!(verify_fail.file("/newt-sd/Newt/State/newt-hub.nhr"), None);

    // Physical press or deadline elapsed AFTER unlink already succeeded must still emit OK (never abandoned -> unchanged).
    for (press_on, late_on) in [
        (Some(("remove", 1)), None),
        (None, Some(("remove", 1, RM_DEADLINE_MS))),
    ] {
        let mut post_rm = FakeMaintCard {
            press_on,
            late_on,
            ..FakeMaintCard::default()
        };
        post_rm.put_file("/newt-sd/Newt/State/newt-hub.nhr", bytes);
        let out = run_one(
            &mut post_rm,
            &format!("SDRM {} {}", hex(b"Newt/State/newt-hub.nhr"), hex(&sha256(bytes))),
        );
        assert_eq!(out.bodies(), [BANNER, "OK"]);
        assert_eq!(post_rm.file("/newt-sd/Newt/State/newt-hub.nhr"), None);
    }

    // Premature EOF during SDRM hashing (stat=4096, file yields 2048 matching digest of 2048) must refuse!
    let mut short_rm = FakeMaintCard::default();
    let short_bytes = pattern(2048);
    short_rm.put_file("/newt-sd/Newt/State/newt-hub.nhr", &short_bytes);
    short_rm.stat_size_override = Some(("/newt-sd/Newt/State/newt-hub.nhr".into(), 4096));
    let short_out = run_one(
        &mut short_rm,
        &format!("SDRM {} {}", hex(b"Newt/State/newt-hub.nhr"), hex(&sha256(&short_bytes))),
    );
    assert_eq!(short_out.bodies(), [BANNER, "ERROR size-mismatch"]);
    assert_eq!(short_rm.count("remove"), 0, "premature EOF must never unlink");

    // Unexpected growth during SDRM hashing (stat=1024, file yields 2048) must refuse!
    let mut grew_rm = FakeMaintCard::default();
    grew_rm.put_file("/newt-sd/Newt/State/newt-hub.nhr", &short_bytes);
    grew_rm.stat_size_override = Some(("/newt-sd/Newt/State/newt-hub.nhr".into(), 1024));
    let grew_out = run_one(
        &mut grew_rm,
        &format!("SDRM {} {}", hex(b"Newt/State/newt-hub.nhr"), hex(&sha256(&short_bytes))),
    );
    assert_eq!(grew_out.bodies(), [BANNER, "ERROR size-mismatch"]);
    assert_eq!(grew_rm.count("remove"), 0, "unexpected growth must never unlink");

    // Unresolved PUT recovery state (NEWT.MRK, NEWT.OLD, or legacy per-dir markers) must refuse SDRM!
    for (marker, expected_step) in [
        ("/newt-sd/NEWT.MRK", "commit"),
        ("/newt-sd/NEWT.OLD", "backup"),
        ("/newt-sd/Newt/State/.newt-old-name", "legacy"),
        ("/newt-sd/Newt/State/.newt-old", "legacy"),
    ] {
        let mut recovery_card = FakeMaintCard::default();
        recovery_card.put_file("/newt-sd/Newt/State/newt-hub.nhr", bytes);
        recovery_card.put_file(marker, b"interrupted-put");
        let rec_out = run_one(
            &mut recovery_card,
            &format!("SDRM {} {}", hex(b"Newt/State/newt-hub.nhr"), hex(&sha256(bytes))),
        );
        assert_eq!(
            rec_out.bodies(),
            [BANNER, &format!("ERROR recovery-needed step={expected_step} code=0")],
            "{marker}"
        );
        assert_eq!(recovery_card.count("remove"), 0, "{marker} must block unlink");
        assert_eq!(recovery_card.file("/newt-sd/Newt/State/newt-hub.nhr"), Some(bytes.as_slice()));
    }
}

#[test]
fn sdrm_refuses_wifi_creds_device_settings_and_disallowed_paths() {
    let mut card = FakeMaintCard::default();
    let payload = b"protected";
    let digest = hex(&sha256(payload));
    for rel in [
        "Newt/State/newt-net.nrs",
        "Newt/State/newt-selected.nrs",
        "Newt/State/newt-zone.nrs",
        "Newt/State/newt-clock.nrs",
        "Newt/State/newt-sleep.nrs",
        "Newt/Sync/newt-net.nrs",
        "Newt/Sync/newt-net.nrs.1.bad",
        "Newt/Sync/newt-net.nrs.tmp",
        "Newt/Books/book.epub",
    ] {
        card.put_file(&format!("/newt-sd/{rel}"), payload);
    }
    for (rel, expected) in [
        ("Newt/State/newt-net.nrs", "ERROR forbidden"),
        ("Newt/State/NEWT-NET.NRS", "ERROR forbidden"),
        ("Newt/State/newt-net.nrs.1.bad", "ERROR forbidden"),
        ("Newt/Sync/newt-net.nrs", "ERROR forbidden"),
        ("Newt/Sync/NEWT-NET.NRS", "ERROR forbidden"),
        ("Newt/Sync/newt-net.nrs.1.bad", "ERROR forbidden"),
        ("Newt/Sync/newt-net.nrs.tmp", "ERROR forbidden"),
        ("Newt/State/newt-selected.nrs", "ERROR forbidden"),
        ("Newt/State/newt-zone.nrs", "ERROR forbidden"),
        ("Newt/State/newt-clock.nrs", "ERROR forbidden"),
        ("Newt/State/newt-sleep.nrs", "ERROR forbidden"),
        ("Newt/Books/book.epub", "ERROR forbidden"),
        ("sub/book.epub", "ERROR forbidden"),
        ("Newt/State/NEWT-N~1.NRS", "ERROR name"),
        ("NEWT.PUT", "ERROR name"),
        ("NEWT.OLD", "ERROR name"),
        ("NEWT.MRK", "ERROR name"),
        ("../book.epub", "ERROR name"),
    ] {
        let out = run_one(&mut card, &format!("SDRM {} {digest}", hex(rel.as_bytes())));
        assert_eq!(out.bodies(), [BANNER, expected], "{rel}");
    }
    assert_eq!(card.count("remove"), 0);
    assert_eq!(card.count("stat"), 0);
    assert_eq!(card.file("/newt-sd/Newt/State/newt-net.nrs"), Some(payload.as_slice()));
}

#[test]
fn end_to_end_sdls_sdget_verify_sdrm_flow() {
    let mut card = FakeMaintCard::default();
    let bytes = pattern(4096);
    card.put_file("/newt-sd/Newt/State/nb0123456789abc.nrs", &bytes);
    card.put_file("/newt-sd/Newt/State/newt-net.nrs", b"keep-wifi");

    let ls1 = run_one(&mut card, &format!("SDLS {}", hex(b"Newt/State")));
    assert_eq!(ls1.last(), "SDLS count=2 truncated=0");

    let get = run_one(&mut card, &format!("SDGET {}", hex(b"Newt/State/nb0123456789abc.nrs")));
    let (downloaded, digest) = parse_sdget(&get);
    assert_eq!(downloaded, bytes);
    assert_eq!(digest, hex(&sha256(&bytes)));

    // Wrong hash keeps file.
    let bad_rm = run_one(
        &mut card,
        &format!("SDRM {} {}", hex(b"Newt/State/nb0123456789abc.nrs"), "0".repeat(64)),
    );
    assert_eq!(bad_rm.last(), "ERROR hash-mismatch");
    assert!(card.file("/newt-sd/Newt/State/nb0123456789abc.nrs").is_some());

    // Exact hash removes file; newt-net.nrs remains untouched.
    let ok_rm = run_one(
        &mut card,
        &format!("SDRM {} {digest}", hex(b"Newt/State/nb0123456789abc.nrs")),
    );
    assert_eq!(ok_rm.last(), "OK");
    let ls2 = run_one(&mut card, &format!("SDLS {}", hex(b"Newt/State")));
    assert_eq!(ls2.last(), "SDLS count=1 truncated=0");
    assert_eq!(card.file("/newt-sd/Newt/State/newt-net.nrs"), Some(&b"keep-wifi"[..]));
}

#[test]
fn interruption_and_protocol_boundaries_close_handles_and_cancel() {
    // Physical input right before unlink (triggered on close after hashing) cancels without unlinking.
    let mut card = FakeMaintCard {
        press_on: Some(("close", 1)),
        ..FakeMaintCard::default()
    };
    let bytes = pattern(2048);
    card.put_file("/newt-sd/Newt/State/newt-hub.nhr", &bytes);
    let out = run_one(
        &mut card,
        &format!("SDRM {} {}", hex(b"Newt/State/newt-hub.nhr"), hex(&sha256(&bytes))),
    );
    assert_eq!(out.end, End::Cancelled);
    assert_eq!(out.last(), "ERROR abandoned reason=physical-input");
    assert_eq!(card.count("remove"), 0, "takeover before unlink keeps file");
    assert_eq!(card.file("/newt-sd/Newt/State/newt-hub.nhr"), Some(bytes.as_slice()));

    // Physical input mid-SDLS closes directory handle cleanly.
    let mut ls_card = FakeMaintCard {
        press_on: Some(("read_dir", 2)),
        ..FakeMaintCard::default()
    };
    ls_card.put_file("/newt-sd/Newt/State/newt-hub.nhr", b"x");
    let ls_out = run_one(&mut ls_card, &format!("SDLS {}", hex(b"Newt/State")));
    assert_eq!(ls_out.end, End::Cancelled);
    assert_eq!(ls_out.last(), "ERROR abandoned reason=physical-input");

    // Missing-directory SDLS must still honor physical press and LS_DEADLINE_MS after stat.
    {
        let mut missing_press = FakeMaintCard {
            press_on: Some(("stat", 1)),
            ..FakeMaintCard::default()
        };
        let out = run_one(&mut missing_press, &format!("SDLS {}", hex(b"Newt/Sync")));
        assert_eq!(out.end, End::Cancelled);
        assert_eq!(out.last(), "ERROR abandoned reason=physical-input");

        let mut missing_late = FakeMaintCard {
            late_on: Some(("stat", 1, newt_core::dev_sd_maint::LS_DEADLINE_MS)),
            ..FakeMaintCard::default()
        };
        let out = run_one(&mut missing_late, &format!("SDLS {}", hex(b"Newt/Sync")));
        assert_eq!(out.end, End::Cancelled);
        assert_eq!(out.last(), "ERROR abandoned reason=timeout");
    }

    // Slow-card SDRM exceeding RM_DEADLINE_MS aborts cleanly before unlink.
    let mut slow_card = FakeMaintCard {
        late_on: Some(("read", 1, RM_DEADLINE_MS)),
        ..FakeMaintCard::default()
    };
    slow_card.put_file("/newt-sd/The Small Lantern.epub", &pattern(2048));
    let slow_out = run_one(
        &mut slow_card,
        &format!(
            "SDRM {} {}",
            hex(b"The Small Lantern.epub"),
            hex(&sha256(&pattern(2048)))
        ),
    );
    assert_eq!(slow_out.end, End::Cancelled);
    assert_eq!(slow_out.last(), "ERROR abandoned reason=timeout");
    assert_eq!(slow_card.count("remove"), 0, "slow SDRM must abort before unlink");
    assert!(slow_card.file("/newt-sd/The Small Lantern.epub").is_some());

    // Physical press while waiting for a command line cancels immediately.
    let mut clean = FakeMaintCard::default();
    let press_idle = run_events(&mut clean, vec![Event::Press]);
    assert_eq!(press_idle.end, End::Cancelled);
    assert_eq!(press_idle.last(), "ERROR abandoned reason=physical-input");

    // HELLO ends lease as End::Hello.
    let hello = run_events(&mut clean, vec![Event::Line("N1 HELLO\n".into())]);
    assert_eq!(hello.end, End::Hello);

    // Timeout and disconnect cancel cleanly.
    let timeout = run_events(&mut clean, vec![Event::Wait(IDLE_MS)]);
    assert_eq!(timeout.end, End::Cancelled);
    assert_eq!(timeout.last(), "ERROR abandoned reason=timeout");
    assert!(timeout
        .wire
        .observations
        .iter()
        .any(|ev| matches!(ev, Observation::Exit(ExitReason::Timeout))));

    let unplug = run_events(&mut clean, vec![Event::Unplug]);
    assert_eq!(unplug.end, End::Cancelled);

    // Slow partial writes during SDGET streaming must hit GET_DEADLINE_MS instead of resetting indefinitely.
    {
        let mut slow_tx_card = FakeMaintCard::default();
        slow_tx_card.put_file("/newt-sd/Newt/State/newt-hub.nhr", &pattern(600));
        let line = format!("N1 {BOOT} {SESSION} {} SDGET {}\n", MAINT_ID + 1, hex(b"Newt/State/newt-hub.nhr"));
        let mut wire = FakeWire::new(vec![Event::Line(line)]);
        wire.write_limit = 8;
        wire.write_clock_step = 400; // < STALL_MS per partial write, but > GET_DEADLINE_MS total
        let mut memory = [0u8; MEMORY_BYTES];
        let session = Session { boot: BOOT, session: SESSION, request: MAINT_ID };
        let end = dev_sd_maint::run(session, &mut memory, &mut wire, &mut slow_tx_card, &mut HostHash::default());
        let text = std::str::from_utf8(&wire.tx).expect("ASCII");
        assert_eq!(end, End::Cancelled);
        assert!(text.contains("ERROR abandoned reason=timeout"), "{text}");
        assert!(!text.contains("SDGET size="), "aborted SDGET must never emit terminal success: {text}");
        assert!(wire.observations.iter().any(|ev| matches!(ev, Observation::Exit(ExitReason::Timeout))));
        assert!(slow_tx_card.handles.is_empty(), "open handle must close on transmit timeout");
    }

    // Physical takeover raised mid-transmission during SDGET aborts immediately without terminal success.
    {
        let mut take_tx_card = FakeMaintCard::default();
        take_tx_card.put_file("/newt-sd/Newt/State/newt-hub.nhr", &pattern(600));
        let line = format!("N1 {BOOT} {SESSION} {} SDGET {}\n", MAINT_ID + 1, hex(b"Newt/State/newt-hub.nhr"));
        let mut wire = FakeWire::new(vec![Event::Line(line)]);
        wire.write_limit = 16;
        wire.press_after_writes = Some(10); // triggers while transmitting SDGET_DATA
        let mut memory = [0u8; MEMORY_BYTES];
        let session = Session { boot: BOOT, session: SESSION, request: MAINT_ID };
        let end = dev_sd_maint::run(session, &mut memory, &mut wire, &mut take_tx_card, &mut HostHash::default());
        let text = std::str::from_utf8(&wire.tx).expect("ASCII");
        assert_eq!(end, End::Cancelled);
        assert!(text.contains("ERROR abandoned reason=physical-input"), "{text}");
        assert!(!text.contains("SDGET size="), "interrupted SDGET must never emit terminal success: {text}");
        assert!(wire.observations.iter().any(|ev| matches!(ev, Observation::Exit(ExitReason::PhysicalInput))));
        assert!(take_tx_card.handles.is_empty(), "open handle must close on transmit takeover");
    }

    // Production admission predicate refuses reading, opening, not-home, restart drain, invalid display, and held touch.
    let home = Facts { home: true, reader_open: false, opening: false };
    let ready = AdmitFacts { writes_allowed: true, display_ready: true, physical_takeover: false, put: home };
    assert_eq!(admit(ready), Ok(()));
    assert_eq!(admit(AdmitFacts { writes_allowed: false, ..ready }), Err(Busy::NotHome));
    assert_eq!(admit(AdmitFacts { display_ready: false, ..ready }), Err(Busy::NotHome));
    assert_eq!(admit(AdmitFacts { physical_takeover: true, ..ready }), Err(Busy::NotHome));
    assert_eq!(admit(AdmitFacts { put: Facts { reader_open: true, ..home }, ..ready }), Err(Busy::Reading));
    assert_eq!(admit(AdmitFacts { put: Facts { opening: true, ..home }, ..ready }), Err(Busy::Opening));
    assert_eq!(admit(AdmitFacts { put: Facts { home: false, ..home }, ..ready }), Err(Busy::NotHome));
}
