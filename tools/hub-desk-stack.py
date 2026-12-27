#!/usr/bin/env python3
"""Private Hub builds: the frames of one `Desk::turn`, so that no branch of a
pass grows back. Compiles the real core, records and wire for the device beside
a card and a cipher of leaves, with the workspace's profile, and walks the
calls. A call the walk cannot follow, a cycle, a pointer to a function that no
table here lists, and a function that nothing here accounts for all fail. Each
control breaks one branch and must fail by that branch's ceiling or that rule.
Not an image's frames, and a card's own code is an allowance: the stack an X3
has left is for the device to say. Run it under the build lock."""
import argparse
import importlib
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

import hub_inputs
import hub_workspace

from linked_code import native_instructions, parse_functions
from rust_app_archive import TARGET, build_environment
from rust_open_stack import frame_bytes

ROOT = Path(__file__).resolve().parents[1]
TOOLCHAIN = ROOT / ".toolchain/rust/toolchain/bin"
OBJDUMP = ROOT / ".toolchain/platformio/packages/toolchain-riscv32-esp/bin/riscv32-esp-elf-objdump"
PASS, DESK, ROWS = "core/src/hub_pass.rs", "core/src/hub_desk.rs", "native-storage/src/hub_records.rs"
IN_PASS, IN_DESK = "newt_core::hub_pass::", "newt_core::hub_desk::"
ROW = "<newt_native_storage::hub_records::CardRecords<N> as newt_core::hub_desk::Records>::row"
# Bytes from each of these down. They grow only with a measured record.
CEILINGS = {
    IN_PASS + "Pass::settle": 304,
    IN_PASS + "Pass::observe": 144,
    IN_PASS + "Pass::version": 3792,
    IN_PASS + "Pass::next": 3952,
    IN_PASS + "save": 768,
    IN_DESK + "Held::open": 1872,
    IN_DESK + "Held::step": 4112,
    IN_DESK + "Held::take": 2912,
    IN_DESK + "Held::sealed": 3264,
    ROW: 3328,
    IN_DESK + "Desk<W,R>::find": 5200,
    IN_DESK + "Desk<W,R>::save": 4816,
    IN_DESK + "Desk<W,R>::step": 4176,
    # 6,064 and 6,512 before `sit` kept whether a save ends the turn: +16 each, so
    # that a moved card costs one more read of the Hub and not a second Sync.
    IN_DESK + "Desk<W,R>::sit": 6080,
    # Tightened from 6,528 after out-of-line Sha256::finish cut sit/turn by ~1 KiB,
    # keeping the inlined-cipher negative controls active.
    IN_DESK + "Desk<W,R>::turn": 5760,
}
# A card's own code below one of its calls, at most: the 5,960 bytes below a turn's
# caller that a Virtual X3 measured on a fresh card, in the turn that makes the
# file, less that image's frames above every card call of the save: `turn` 448,
# `sit` 864 and `Desk::save` 2,128. What lies between the save and a call is so
# counted twice.
CARD = 5960 - 448 - 864 - 2128
COPIED = "let parts = &core::hint::black_box(*book.parts());"
DEEP = """struct Deep;
        impl core::fmt::Display for Deep {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                core::hint::black_box(&mut [0u8; 2048]);
                f.write_str("nh")
            }
        }
        """
# The ceiling that must break or the rule that must fail, the function to break,
# and how.
CONTROLS = (
    (IN_PASS + "Pass::settle", PASS, "fn settle<'a>(", "let parts = book.parts();", COPIED),
    (IN_PASS + "Pass::observe", PASS, "fn observe<'a>(", "let parts = book.parts();", COPIED),
    (IN_PASS + "Pass::version", PASS, "impl<'p> Pass<'p> {",
     "#[inline(never)]\n    fn version<", "fn version<"),
    (IN_PASS + "Pass::next", PASS, "fn next<'a, W: Wire>(", "match &book.parts().pending {",
     "match &core::hint::black_box(*book.parts()).pending {"),
    (IN_PASS + "save", PASS, "fn save<'a>(", "match book.amend(|parts| edit.make(parts)) {",
     "let mut parts = *book.parts();\n    let made = edit.make(&mut parts);\n"
     "    match made.then(|| book.change(parts).ok()).flatten() {"),
    (IN_DESK + "Held::open", DESK, "fn open(&mut self", "*self = Held::Book(book);",
     "core::hint::black_box(&[*book.parts(); 4]);\n            *self = Held::Book(book);"),
    # The book moves before the step is decided.
    (IN_DESK + "Held::step", DESK, "fn step<W: Wire>(",
     "let Held::Book(book) = self else { return Some(Turn::Unread) };\n"
     "        let next = pass.next(wire, book, live, row);",
     "let Held::Book(book) = core::mem::take(self) else { return Some(Turn::Unread) };\n"
     "        let next = pass.next(wire, &book, live, row);\n        *self = Held::Book(book);"),
    (IN_DESK + "Held::take", DESK, "fn take(", "match next.of(book) {",
     "core::hint::black_box(&[*book.parts(); 4]);\n        match next.of(book) {"),
    (IN_DESK + "Held::sealed", DESK, "fn sealed<W: Wire>(",
     "    #[inline(never)]\n    fn finish_sealed(",
     "    #[inline(always)]\n    fn finish_sealed("),
    (ROW, ROWS, "fn row(", "let mut head = [[0; 32]];", "let mut head = [[0; 32]; 8];"),
    (IN_DESK + "Desk<W,R>::save", DESK, "fn save(&mut self", "let saved = change.write::<_, W>(",
     "core::hint::black_box(&[*change.parts(); 4]);\n        let saved = change.write::<_, W>("),
    (IN_DESK + "Desk<W,R>::sit", DESK, "/// cipher or ends.", "#[inline(never)]", "#[inline(always)]"),
    # A cipher at work in the frame that a sitting runs under.
    (IN_DESK + "Desk<W,R>::turn", DESK, "/// Out of line, as is `sealed`", "#[inline(never)]", "#[inline(always)]"),
    (IN_DESK + "Desk<W,R>::turn", DESK, "cipher.open(envelope, bucket)", "#[inline(never)]", "#[inline(always)]"),
    ("Unlisted: newt_core::hub_slots::scan_both::{{closure}}", "core/src/hub_slots.rs", "fn scan_both<", "&mut |_, _| {}",
     "&mut |_, sector| { core::hint::black_box((sector, &mut [0u8; 2048])); }"),
    ("Unlisted: <newt_native_storage::hub_records::RecordFile<N>::book::Deep as core::fmt::Display>::fmt", ROWS, "pub fn book(",
     'let name = format_args!("nh{number:013x}.nhb");', DEEP + 'let name = format_args!("{Deep}{number:013x}.nhb");'),
    ("Origin: ", "native-storage/src/hub_wire.rs", "fn locator(", "Form::Locator", "Form::PinTrust"),
)
TEXT = (
    "<newt_native_storage::text::Text<_> as core::fmt::Write>::write_str",
    "core::fmt::Write::write_char",
    "<core::net::display_buffer::DisplayBuffer<_> as core::fmt::Write>::write_str",
    "<newt_hub_protocol::wire::origin::canonical_ip::Compare as core::fmt::Write>::write_str",
)
SLOTS = "newt_core::hub_slots::"
WIRE = "newt_hub_protocol::wire::"
# How many calls through a pointer a function makes, jump tables among them, and
# every function one can reach.
INDIRECT = {
    SLOTS + "scan": (1, (
        "newt_core::hub_book_state::read_slot::{{closure}}",
        "newt_core::hub_roster_state::heads::{{closure}}",
        SLOTS + "write_slot::{{closure}}",  # sees nothing
    )),
    SLOTS + "fill": (1, (
        "newt_core::hub_book_state::save_against::{{closure}}",
        SLOTS + "put::{{closure}}",  # a mirror's, which paints nothing
    )),
    "<newt_native_storage::hub_records::RecordFile<N> as newt_core::hub_slots::SlotFile>::read": (1, ()),
    "newt_hub_protocol::cbor::Decoder::item_bounded": (1, ()),
    WIRE + "relations::check": (1, ()),  # form match jump table into itself
    IN_DESK + "Held::take": (2, ()),  # jump tables into itself for `Next` and `Step`
    f"<{WIRE}V1Bounds as {WIRE}Bounds>::maximum": (1, ()),
    WIRE + "Codec::field": (6, (
        f"<{WIRE}V1Bounds as {WIRE}Bounds>::maximum",
        f"<{WIRE}V1Bounds as {WIRE}Bounds>::record_bucket",
        "core::ops::function::FnOnce::call_once",  # no point is checked
    )),
    "core::fmt::write": (5, (
        "<&T as core::fmt::Display>::fmt",
        "<core::fmt::Arguments as core::fmt::Display>::fmt",
        "core::fmt::num::<impl core::fmt::LowerHex for u64>::fmt",
        *TEXT,
    )),
    "core::fmt::Formatter::pad": (4, TEXT),
    "core::fmt::Formatter::pad_integral": (6, TEXT),
    "core::fmt::Formatter::pad_integral::write_prefix": (2, TEXT),
}
# How often one may be on a path at once: an envelope holds a header, which
# holds a binding, by a schema that no bytes can change; a file's path holds its
# name. Any other that can reach itself fails.
NESTS = {
    WIRE + "Codec::form": 3,
    WIRE + "Codec::field": 4,
    "newt_hub_protocol::cbor::Decoder::item_bounded": 3,
    "core::fmt::write": 2,
    "<core::fmt::Arguments as core::fmt::Display>::fmt": 1,
}
# Never return.
ENDS = re.compile(r"core::panicking::.*|core::.*_fail(ed)?(::do_panic::runtime)?")
# The calls that check an origin. `origins` proves that no form which a turn
# decodes holds one.
ORIGIN = WIRE + "origin::"
CUT = {
    (WIRE + "Codec::field", ORIGIN + "host"),
    (WIRE + "Codec::field", ORIGIN + "hostname"),
    (WIRE + "relations::match_trust", ORIGIN + "host"),
}
# All that may call what leads to them, below the first, whose form is known.
DECODES = WIRE + "Codec::form"
BELOW = {WIRE + "Codec::field": {DECODES, WIRE + "Codec::field"}, WIRE + "relations::check": {DECODES},
         WIRE + "relations::match_trust": {WIRE + "relations::check"}}
SCHEMA = "crates/hub-protocol/src/wire/schema.rs"
PANICS = "formats the message of a panic, which the handler here never does"
UNUSED = "a slot of a vtable that no call uses"
# Linked and not run: the most bytes of all of one name, and why. Any other
# function that nothing accounts for fails, as does what only these call.
DEAD = {
    "<&T as core::fmt::Debug>::fmt": (80, PANICS),
    "<core::fmt::Error as core::fmt::Debug>::fmt": (0, PANICS),
    "<core::str::error::Utf8Error as core::fmt::Debug>::fmt": (32, PANICS),
    "<core::fmt::builders::PadAdapter as core::fmt::Write>::write_char": (32, PANICS),
    "<core::fmt::builders::PadAdapter as core::fmt::Write>::write_str": (80, PANICS),
    "core::fmt::builders::DebugStruct::field": (80, PANICS),
    "core::fmt::num::<impl core::fmt::Debug for usize>::fmt": (16, PANICS),
    "core::fmt::num::imp::<impl core::fmt::Display for usize>::fmt": (32, PANICS),
    "core::fmt::num::imp::<impl usize>::_fmt_inner": (16, PANICS),
    "core::fmt::Write::write_fmt": (0, UNUSED),
    "core::ops::function::FnOnce::call_once{{vtable.shim}}": (0, UNUSED),
}


MANIFEST = """
[package]
name = "desk-stack"
version = "0.0.0"
edition = "2024"
[[bin]]
name = "desk-stack"
path = "main.rs"
[dependencies]
newt-core = { path = "../worktrees/firmware/rust/core", features = ["hub"] }
newt-native-storage = { path = "../worktrees/firmware/rust/native-storage", features = ["hub"] }
[workspace]
"""

# Every answer is opaque, so no branch is dropped.
SOURCE = r"""
#![no_std]
#![no_main]
use core::{alloc::{GlobalAlloc, Layout}, ffi::CStr, hint::black_box, num::NonZeroU32, panic::PanicInfo};
use newt_core::{
    hub_book_state::Envelope, hub_desk::*, hub_pass::{Pass, Plan}, hub_rules::Gate,
    hub_roster_state::Stored, hub_slots::{Hash, Sector},
};
use newt_native_storage::{
    Error, Native, Open, Result, Stat, hub_records::CardRecords, hub_wire::HubWire, reading_state::StateFacts,
};

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! { loop {} }

/// Other parts of the crates allocate; a turn does not.
struct NoHeap;
unsafe impl GlobalAlloc for NoHeap {
    unsafe fn alloc(&self, _: Layout) -> *mut u8 { core::ptr::null_mut() }
    unsafe fn dealloc(&self, _: *mut u8, _: Layout) {}
}
#[global_allocator]
static HEAP: NoHeap = NoHeap;

#[inline(always)]
fn ends<T>(value: T) -> Result<T> { if black_box(true) { Ok(value) } else { Err(black_box(Error::Missing)) } }

struct Card;
impl Native for Card {
    fn open(&mut self, _: &str, _: Open) -> Result<i32> { unreachable!() }
    #[inline(never)] fn open_cstr(&mut self, path: &CStr, mode: Open) -> Result<i32> { black_box((path, mode)); deep(); ends(black_box(3)) }
    #[inline(never)] fn close(&mut self, fd: i32) -> Result<()> { black_box(fd); deep(); ends(()) }
    #[inline(never)] fn read(&mut self, fd: i32, out: &mut [u8]) -> Result<usize> { black_box((fd, out)); deep(); ends(black_box(512)) }
    #[inline(never)] fn write(&mut self, fd: i32, input: &[u8]) -> Result<usize> { black_box((fd, input)); deep(); ends(black_box(512)) }
    #[inline(never)] fn seek(&mut self, fd: i32, offset: u32) -> Result<u64> { black_box((fd, offset)); deep(); ends(black_box(0)) }
    #[inline(never)] fn truncate(&mut self, fd: i32, bytes: u32) -> Result<()> { black_box((fd, bytes)); deep(); ends(()) }
    #[inline(never)] fn sync(&mut self, fd: i32) -> Result<()> { black_box(fd); deep(); ends(()) }
    #[inline(never)] fn fstat(&mut self, fd: i32) -> Result<Stat> { black_box(fd); deep(); black_box(Err(Error::Missing)) }
    #[inline(never)] fn stat(&mut self, path: &str, _: bool) -> Result<Stat> { black_box(path); deep(); black_box(Err(Error::Missing)) }
    #[inline(never)] fn mkdir(&mut self, path: &str) -> Result<()> { black_box(path); deep(); ends(()) }
    fn unlink(&mut self, _: &str) -> Result<()> { unreachable!() }
    fn rename(&mut self, _: &str, _: &str) -> Result<()> { unreachable!() }
    fn next_nonce(&mut self) -> u32 { unreachable!() }
}
/// What the card's own code may use below one of its calls.
#[inline(always)]
fn deep() { black_box(&mut [0u8; CARD]); }

/// As deep as a real cipher's, if it were in a turn's own frame.
struct Key;
impl Cipher for Key {
    fn open<'b>(&mut self, envelope: &[u8], bucket: &'b mut [u8; BUCKET]) -> Option<&'b [u8]> {
        black_box((envelope, &mut [0u8; 512]));
        bucket.get(..black_box(11))
    }
    fn seal(&mut self, plan: &Plan<'_>, out: &mut [u8; Envelope::MAX]) -> Option<usize> {
        black_box((plan.locator, out, &mut [0u8; 512]));
        black_box(Some(641))
    }
}
const CARD: usize = @CARD@;
/// All that a turn is given.
struct Given<'a> {
    gate: &'a Gate,
    digest: &'a Hash,
    facts: &'a mut StateFacts,
    stored: &'a Stored,
    heads: &'a mut Sector,
}
#[unsafe(no_mangle)]
fn turn(given: Given<'_>, pass: &mut Pass<'_>, live: Option<&[u8]>, room: TurnRoom<'_>, scratch: newt_native_storage::hub_loan::SittingBody<'_>) -> Option<NonZeroU32> {
    let Given { gate, digest, facts, stored, heads } = given;
    let mut records = CardRecords { native: &mut Card, facts, state: "/s", digest, roster: Some((stored, heads)) };
    let mut desk = Desk { wire: &HubWire, gate, digest, records: &mut records };
    match desk.turn(pass, live, &mut Key, room, scratch) { Turn::Send { base, .. } => base, _ => None }
}
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn nb_hub_sha_init(state: *mut u8) -> core::ffi::c_int {
    black_box(state);
    black_box(0)
}
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn nb_hub_sha_update(state: *mut u8, input: *const u8, len: usize) -> core::ffi::c_int {
    black_box((state, input, len));
    black_box(0)
}
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn nb_hub_sha_finish(state: *mut u8, output: *mut u8) -> core::ffi::c_int {
    black_box((state, output));
    black_box(0)
}
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn nb_hub_sha_free(state: *mut u8) {
    black_box(state);
}

#[unsafe(no_mangle)]
extern "C" fn _start() {
    let at: fn(Given<'_>, &mut Pass<'_>, Option<&[u8]>, TurnRoom<'_>, newt_native_storage::hub_loan::SittingBody<'_>) -> Option<NonZeroU32> = turn;
    black_box(at);
}
"""

p256 = importlib.import_module("hub-p256-stack")
calls = p256.calls


def short(name):
    return name.rsplit("::", 1)[1] if ">" in name else name.split("::", 1)[1]


def base(name):
    return name.split("@", 1)[0]


def copies(disassembly):
    """The functions, where each that shares its name has its address too."""
    starts = re.findall(r"^([0-9a-f]+) <(.+)>:$", disassembly, re.M)
    names = [name for _, name in starts]
    shared = {name for name in names if names.count(name) > 1}

    def own(match):
        at, name, offset = match[1], match[2], match[3] or ""
        if name not in shared:
            return match[0]
        return f"{at} <{name}@{int(at, 16) - int(offset[1:] or '0', 16):x}{offset}>{match[4]}"
    text = re.sub(r"\b([0-9a-f]+) <(.+?)(\+0x[0-9a-f]+)?>(:?)$", own, disassembly, flags=re.M)
    return parse_functions(text), {int(at, 16): name if name not in shared else f"{name}@{int(at, 16):x}"
                                   for at, name in starts}


def points(functions, name):
    """The functions whose address the body takes."""
    return {found[1] for opcode, _, line in native_instructions(functions[name])
            if opcode == "addi" and (found := re.search(r"# [0-9a-f]+ <(.+)>$", line)) and found[1] in functions}


def stored(contents, starts):
    """The functions whose address the image's data holds."""
    found, data = set(), False
    for line in contents.splitlines():
        if section := re.match(r"Contents of section (\S+):", line):
            data = section[1].startswith((".rodata", ".data", ".sdata", ".srodata"))
        elif data and (row := re.match(r" [0-9a-f]+ ((?:[0-9a-f]{2,8} ){1,4})", line)):
            values = bytes.fromhex(row[1].replace(" ", ""))
            found |= {starts[word] for at in range(0, len(values), 4)
                      if (word := int.from_bytes(values[at:at + 4], "little")) in starts}
    return found


def closure(edges, roots):
    reached, left = set(), list(roots)
    while left:
        name = left.pop()
        if name not in reached:
            reached.add(name)
            left += edges(name)
    return reached


class Walk:
    """Every call that `roots` can make."""

    def __init__(self, functions, roots, data=()):
        self.functions, self.roots, self.known = functions, set(roots), {}
        self.direct = {name: calls(name, body) for name, body in functions.items()}
        self.taken, self.live, live, self.seen = set(data), set(), None, True
        # A listed target counts only where its address is taken by what runs,
        # and all its copies do where no such pointer is seen.
        while live != self.live or self.seen:
            self.seen = self.seen and live != self.live
            live = self.live
            self.live = closure(self.targets, self.roots)
            self.taken = self.taken | {at for name in self.live for at in points(functions, name)}

    def pointed(self, name):
        """The copies of each listed target."""
        for target in INDIRECT.get(base(name), (0, ()))[1]:
            found = {at for at in self.functions if base(at) == target}
            yield from found & self.taken or (() if self.seen else found)

    def targets(self, name):
        if name not in self.functions:
            raise RuntimeError(f"No code: {name}")
        found, unresolved = self.direct[name]
        if unresolved != INDIRECT.get(base(name), (0, ()))[0]:
            raise RuntimeError(f"{unresolved} indirect calls: {name}")
        return {to for to in (*found, *self.pointed(name))
                if not ENDS.fullmatch(base(to)) and (base(name), base(to)) not in CUT}

    def recursive(self):
        """Those that can reach themselves, however deep: no path or memo decides."""
        edges = {name: self.targets(name) for name in self.live}
        return {name for name in self.live if base(name) not in NESTS
                and name in closure(edges.__getitem__, edges[name])}

    def deepest(self, name, nested=None):
        """The deepest chain of calls from `name`, as (bytes, frames). What lies
        below depends only on the name and how often each nest is above it."""
        nested = nested or dict.fromkeys(NESTS, 0)
        key = name, *nested.values()
        if key not in self.known:
            if base(name) in NESTS:
                if nested[base(name)] == NESTS[base(name)]:
                    return 0, ()
                nested = nested | {base(name): nested[base(name)] + 1}
            below, chain = max((self.deepest(target, nested) for target in sorted(self.targets(name))), default=(0, ()))
            frame = frame_bytes(name, self.functions[name])
            self.known[key] = frame + below, ((name, frame), *chain)
        return self.known[key]

    def unaccounted(self):
        """Pointers that no table lists, and functions that nothing runs, ends in or lists."""
        def direct(name):
            return self.direct[name][0] if name in self.functions else ()

        def named(name):
            return {*direct(name), *(points(self.functions, name) if name in self.functions else ())}
        listed = {target for _, targets in INDIRECT.values() for target in targets}
        ends = closure(direct, {name for name in self.functions if ENDS.fullmatch(base(name))})
        origin = closure(named, {name for name in self.functions if base(name) in {to for _, to in CUT}})
        dead = {}
        for name in self.functions:
            if base(name) in DEAD and name not in self.live:
                dead[base(name)] = dead.get(base(name), 0) + frame_bytes(name, self.functions[name])
        faults = [f"Dead and {held} bytes: {name}" for name, held in dead.items() if held > DEAD[name][0]]
        faults += [f"Unlisted: {name}" for name in sorted(self.taken - self.roots)
                   if base(name) not in listed and base(name) not in DEAD]
        for name in sorted(self.functions.keys() - self.live):
            ours = base(name).lstrip("<&").startswith(("newt_", "desk_stack"))
            apart = name in origin and base(name).startswith(ORIGIN) if ours else name in ends or name in origin
            if not apart and base(name) not in DEAD:
                faults.append(f"Unreached: {name}")
        return faults


def schema(text):
    """Each form's number, and the forms it can hold an origin by, from the source."""
    body = re.search(r"pub enum Form \{(.*?)\n\}", text, re.S)[1]
    forms, number = {}, 0
    for name, value in re.findall(r"(\w+)(?: = (\d+))?,", body):
        number = forms[name] = int(value) if value else number + 1
    consts = dict(re.findall(r"^const (\w+): Field = (.*?);$", text, re.M))
    arms = {}
    table = text[text.index("fn fields(self)"):]
    for names, fields in re.findall(r"^ {12}(\w+(?: \| \w+)*) => &\[(.*?)\],?$", table, re.M | re.S):
        arms |= dict.fromkeys(names.split(" | "), fields)
    if arms.keys() != forms.keys():
        raise RuntimeError(f"Schema: {sorted(arms.keys() ^ forms.keys())}")

    def words(name):
        # A field's label is no field, and a constant is what it stands for.
        fields = re.sub(r"Name::\w+", "", arms[name])
        return closure(lambda word: re.findall(r"\w+", consts.get(word, "")), re.findall(r"\w+", fields))
    held = {name: words(name) for name in forms}
    reach = {name: closure(lambda at: held[at] & forms.keys(), {name}) for name in forms}
    return forms, {name for name in forms if any({"Origin", "Hostname"} & held[at] for at in reach[name])}


def origins(functions, live, text):
    """Why a turn might check an origin, which `CUT` says it does not."""
    forms, holding = schema(text)
    if not {"PinTrust", "CaTrust"} <= holding:
        raise RuntimeError("No form holds an origin")
    plain = {number for name, number in forms.items() if name not in holding}
    faults, decoded = [], set()
    for name in live:
        found, _ = calls(name, functions[name])
        faults += [f"Origin: {name} calls {to}" for to in found
                   if base(to) in BELOW and base(name) not in BELOW[base(to)]]
        faults += [f"Origin: {name} points at {to}" for to in points(functions, name) if base(to) in {DECODES, *BELOW}]
        if base(name) in BELOW or not any(base(to) == DECODES for to in found):
            continue
        body = list(native_instructions(functions[name]))
        entered = {target[1] for _, _, line in body if (target := re.search(r"\b([0-9a-f]+) <.+\+0x[0-9a-f]+>$", line))}

        def starts(line):
            return line.split(":")[0].strip() in entered
        for at, (_, _, line) in enumerate(body):
            if not re.search(rf"<{re.escape(DECODES)}(@[0-9a-f]+)?>$", line):
                continue
            form = None
            for opcode, operands, before in reversed(body[:at]):
                if starts(before) or opcode in ("j", "jr", "jal", "jalr", "ret") or opcode in p256.BRANCHES:
                    break
                if operands.split(",")[0] == "a1":
                    form = int(operands.split(",")[1], 0) if opcode == "li" else None
                    break
            if form not in plain or starts(line):
                faults.append(f"Origin: {name} decodes {form}")
            decoded.add(form)
    print("Forms decoded:", *sorted(name for name, number in forms.items() if number in decoded))
    return faults


def walk_controls():
    """What the walk cannot follow fails."""
    def code(*lines):
        return [f"  {at:x}:\t00000013\t{line}" for at, line in enumerate(lines)]

    def to(*names):
        return code(*(f"jal\t42000000 <{name}>" for name in names))
    once = "<core::fmt::Arguments as core::fmt::Display>::fmt"
    cases = (
        ({"a": to("b")}, "No code"),
        ({"a": code("jalr\ta0")}, "indirect"),
        ({"a": to("b"), "b": to("a")}, "Recursive"),
        # A cycle by a nest, which is at its limit, and was walked, before `b` is.
        ({"a": to(once, "b"), once: to("b"), "b": to(once)}, "Recursive"),
        ({"a": to(), "b": to()}, "Unreached: b"),
        ({"a": code("addi\ta1,a1,0 # 42000000 <b>"), "b": to()}, "Unlisted: b"),
    )
    for functions, said in cases:
        try:
            faults = examine(Walk(functions, {"a"}))
        except RuntimeError as error:
            faults = [str(error)]
        if not any(said in fault for fault in faults):
            raise RuntimeError(f"Control passed: {said}: {faults}")
    return len(cases)


def examine(walk):
    """The faults of a whole walk."""
    recursive = walk.recursive()
    if recursive:
        raise RuntimeError(f"Recursive: {sorted(recursive)}")
    return walk.unaccounted()


def check(elf):
    """The names that are over their ceilings, or not a frame of their own, and
    what the walk cannot account for."""
    def dump(*options):
        return subprocess.run([OBJDUMP, *options, elf], check=True, capture_output=True, text=True).stdout
    functions, starts = copies(dump("-d", "-C"))
    walk = Walk(functions, ("turn", "_start"), stored(dump("-s"), starts))
    over = examine(walk) + origins(functions, walk.live, (hub_inputs.pin_checkout(ROOT) / SCHEMA).read_text())
    print(*over, sep="\n")
    for name, ceiling in CEILINGS.items():
        if name not in functions:
            print(f"No frame of its own: {name}")
            over.append(name)
            continue
        depth, chain = walk.deepest(name)
        print(f"{depth:5} of {ceiling:5}  {short(name)}: "
              + ", ".join(f"{base(called).rsplit('::', 1)[-1]} {frame}" for called, frame in chain if frame))
        if depth > ceiling:
            over.append(name)
    return over


def build(scratch, env):
    """The turn, from the copy of the workspace beside it."""
    crate = scratch / "desk-stack"
    crate.mkdir(exist_ok=True)
    workspace = (scratch / "worktrees/firmware/rust/Cargo.toml").read_text()
    profile = workspace[workspace.index("[profile.release]"):].replace('"../', f'"{ROOT}/')
    (crate / "Cargo.toml").write_text(MANIFEST + profile)
    (crate / "Cargo.lock").write_text((ROOT / "rust/Hub.lock").read_text())
    (crate / "main.rs").write_text(SOURCE.replace("@CARD@", str(CARD)))
    subprocess.run([TOOLCHAIN / "cargo", "build", "--quiet", "--offline", "--release", "--target", TARGET],
                   cwd=crate, env=env, check=True)
    return crate / "target" / TARGET / "release/desk-stack"


def broken(source, function, old, new):
    """`source` with `old` replaced once, below `function`."""
    head, found, rest = source.partition(function)
    if not found or old not in rest:
        raise RuntimeError(f"No such line in {function}: {old}")
    return head + found + rest.replace(old, new, 1)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scratch_root", type=Path)
    args = parser.parse_args()
    walked = walk_controls()
    with tempfile.TemporaryDirectory(prefix="hub-desk-stack-", dir=args.scratch_root) as directory:
        scratch = Path(directory)
        rust = scratch / "worktrees/firmware/rust"
        shutil.copytree(ROOT / "rust", rust, ignore=shutil.ignore_patterns("target"))
        env = build_environment(ROOT, TOOLCHAIN, {})
        hub_workspace.configure(ROOT, rust, env)
        over = check(build(scratch, env))
        if over:
            raise RuntimeError(f"Over their ceilings: {over}")
        for name, file, function, old, new in CONTROLS:
            source = rust / file
            original = source.read_text()
            source.write_text(broken(original, function, old, new))
            print(f"-- {function} must fail: {name}")
            if not any(fault.startswith(name) for fault in check(build(scratch, env))):
                raise RuntimeError(f"Control passed: {function}: {new}")
            source.write_text(original)
    print(f"PASS Hub desk frames, {len(CONTROLS)} controls and {walked} of the walk")


if __name__ == "__main__":
    main()
