#!/usr/bin/env python3
"""Private Hub wire test: the real update_https_hub.rs and hub_https.rs over
scripted leaves, then each control with one line changed, which must fail the
named test. Run this command under the build lock."""
import argparse
from pathlib import Path
import re
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
CORE, HUB = ROOT / "rust/core/src", ROOT / "rust/firmware/update_https_hub.rs"
HTTPS = ROOT / "rust/firmware/update_https.rs"
CLOCK = ROOT / "rust/firmware/update_network_clock.rs"
TIME = CORE / "hub_time.rs"
(CIVIL,) = re.findall(
    r"^pub\(crate\) (?:const )?fn days_from_civil\b.*?^}", (CORE / "stats_clock.rs").read_text(), re.M | re.S
)
(CLOCK_TIME,) = re.findall(
    r"^#\[derive[^\n]+\]\npub struct ClockTime\b.*?^}", (CORE / "time_zone.rs").read_text(), re.M | re.S
)
(FROM_MINUTES,) = re.findall(
    r"^pub\(crate\) fn civil_from_minutes\b.*?^}", (CORE / "time_zone.rs").read_text(), re.M | re.S
)
BOARD = ROOT / "rust/salamander/board/hub_https.rs"
TEST = Path(__file__).with_suffix(".rs")
RUSTC = ROOT / ".toolchain/rust/toolchain/bin/rustc"

# Only the names the real files use.
CRATES = {
    "newt_core": f"""
#[path = "{CORE}/hub_http.rs"] pub mod hub_http;
#[path = "{CORE}/hub_chain.rs"] pub mod hub_chain;
#[path = "{CORE}/ds3231.rs"] pub mod ds3231;
#[path = "{CORE}/network_clock.rs"] pub mod network_clock;
pub mod time_zone {{ {CLOCK_TIME}\n{FROM_MINUTES} }}
pub mod hub_time;
#[path = "{CORE}/durable.rs"] pub mod durable;
#[path = "{CORE}/wire.rs"] pub mod wire;
pub mod progress {{ pub const BYTES: usize = 128; }}
pub mod frame {{ pub type Frame = [u8; 64]; }}
mod stats_clock {{ {CIVIL} }}
pub mod update_online {{
    pub const URL_BYTES: usize = 64;
    pub struct HttpHead {{ pub status: i32, pub length: i64, pub date: u32, pub location_cut: bool }}
    pub trait Clock {{ fn millis(&mut self) -> u32; }}
    pub trait Http {{
        fn limit(&mut self, milliseconds: u32, clock: &mut dyn Clock);
        fn open(&mut self, url: &core::ffi::CStr, head: &mut HttpHead, location: &mut [u8; URL_BYTES], clock: &mut dyn Clock) -> bool;
        fn read(&mut self, bytes: &mut [u8], clock: &mut dyn Clock) -> i32;
        fn close(&mut self);
    }}
}}
""",
    "newt_c3_board": """
pub mod app_frame {
    static mut FRAME: [u8; 64] = [0; 64];
    pub fn logical_addr() -> usize { (&raw const FRAME).addr() }
}
pub mod tls_frame {
    unsafe extern "C" {
        fn test_tls_lend_hub() -> bool;
        fn test_tls_reclaim() -> bool;
    }
    pub fn matches(_: *mut newt_core::frame::Frame) -> bool { true }
    pub unsafe fn lend(_: *mut newt_core::frame::Frame) -> bool { false }
    pub unsafe fn lend_hub(_: *mut newt_core::frame::Frame) -> bool { unsafe { test_tls_lend_hub() } }
    pub unsafe fn reclaim(_: *mut newt_core::frame::Frame, _: &mut usize) -> bool { unsafe { test_tls_reclaim() } }
}
pub mod update_https {
    pub struct HttpClient;
    impl HttpClient {
        pub unsafe fn init(_: &core::ffi::CStr, _: u32) -> Option<Self> { None }
        pub unsafe fn open(&mut self) -> bool { false }
        pub unsafe fn fetch_headers(&mut self, _: &mut newt_core::update_online::HttpHead, _: &mut [u8; newt_core::update_online::URL_BYTES], _: fn() -> !) -> Option<(i64, bool)> { None }
        pub unsafe fn status(&mut self) -> i32 { 0 }
        pub unsafe fn read(&mut self, _: &mut [u8]) -> i32 { -1 }
        pub unsafe fn complete(&mut self) -> bool { false }
        pub unsafe fn close(self) {}
    }
    pub struct SweepTimer;
    impl SweepTimer {
        pub unsafe fn create(_: u32) -> Option<Self> { Some(Self) }
        pub unsafe fn start_periodic(&mut self, _: u64) -> bool { true }
        pub unsafe fn stop(self) {}
    }
}
pub struct ClockSnapshot { pub complete: bool, pub raw: [u8; 16] }
pub struct Board<'a> {
    pub raw: [u8; 16],
    pub complete: bool,
    pub writes: u32,
    pub now_ms: u32,
    _borrow: core::marker::PhantomData<&'a mut ()>,
}
impl Board<'_> {
    pub fn new(raw: [u8; 16], now_ms: u32) -> Self {
        Self { raw, complete: true, writes: 0, now_ms, _borrow: core::marker::PhantomData }
    }
    pub fn millis(&self) -> u32 { self.now_ms }
    pub fn clock_snapshot(&mut self) -> ClockSnapshot {
        ClockSnapshot { complete: self.complete, raw: self.raw }
    }
    pub fn write_clock_registers(&mut self, first: u8, bytes: &[u8]) -> bool {
        let start = usize::from(first);
        let Some(dst) = self.raw.get_mut(start..start + bytes.len()) else { return false };
        dst.copy_from_slice(bytes);
        self.writes += 1;
        true
    }
}
pub mod hub_https;
""",
    "scripted_trust": """
pub mod device {
    pub mod credentials {
        pub struct Origin(pub String);
        impl Origin {
            pub fn as_str(&self) -> &str { &self.0 }
            pub fn host(&self) -> &str {
                let rest = self.0.strip_prefix("https://").unwrap_or_default();
                match rest.strip_prefix('[') {
                    Some(ip) => ip.split_once(']').unwrap().0,
                    None => rest.split(':').next().unwrap(),
                }
            }
        }
        pub enum Trust { Ca, Pin }
    }
    pub mod trust {
        use std::cell::{Cell, RefCell};
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Refusal { Origin, Pin, Ca, Hostname, UntrustedTime }
        pub enum Dates { Unchecked }
        pub struct Handshake<'a> {
            pub origin: &'a str, pub chain: bool, pub hostname: bool, pub dates: Dates, pub leaf_spki: Vec<u8>,
        }
        thread_local! {
            pub static VERDICT: Cell<Result<(), Refusal>> = const { Cell::new(Ok(())) };
            pub static SEEN: RefCell<(String, bool, bool, Vec<u8>)> = RefCell::default();
        }
        pub fn spki_digest(spki: &[u8]) -> Vec<u8> { spki.into() }
        pub fn check(_: &super::credentials::Origin, _: &super::credentials::Trust, seen: &Handshake<'_>) -> Result<(), Refusal> {
            SEEN.set((seen.origin.into(), seen.chain, seen.hostname, seen.leaf_spki.clone()));
            VERDICT.get()
        }
    }
}
""",
}

LEFT, NAMES, REFUSED = "the_time_left_reaches_the_connect", "each_failure_keeps_its_name", "a_refused_endpoint_is_named_and_gets_no_byte"
DECISION, KEPT, PORT = "the_decision_is_about_this_endpoint", "a_kept_frame_starts_nothing", "the_port_is_the_origins"

CONTROLS = [
    # The fixed wait that no slow connect could finish.
    (HUB, "connection.connect(left)", "connection.connect({ let _ = left; 10 })", LEFT),
    (BOARD, "nhub_connect(self.raw.as_ptr(), left)", "nhub_connect(self.raw.as_ptr(), { let _ = left; 10 })", LEFT),
    (BOARD, "-4 => Step::Unverified,", "", NAMES),
    (BOARD, "-2 => Step::WantWrite,", "", LEFT),
    *((HUB, f"Failure::{name} => HubFailure::{name}", f"Failure::{name} => HubFailure::Kept", NAMES)
      for name in ("Deadline", "Connect", "Unverified", "Closed", "Transport", "Oversize")),
    (HUB, "Failure::Status(status, keep) => HubFailure::Status(status, keep)", "Failure::Status(_, keep) => HubFailure::Status(0, keep)", NAMES),
    (HUB, "if !self.lent { return Err(HubFailure::Client); }", "", NAMES),
    (HUB, "Http::close(self);\n        if self.kept { return Err(HubFailure::Kept); }", "Http::close(self);", NAMES),
    (HUB, "drop(pass);", "core::mem::forget(pass);", NAMES),
    (HUB, "if let Some(refusal) = self.refusal.get() {\n            return Err(if self.official { HubFailure::OfficialTrust } else { HubFailure::Trust(refusal) });\n        }", "", REFUSED),
    (HUB, "verdict.is_ok()\n", "true\n", REFUSED),
    (HUB, "origin: origin.as_str(),", 'origin: "",', DECISION),
    (HUB, "chain: seen.chain,", "chain: !seen.chain,", DECISION),
    (HUB, "hostname: seen.hostname,", "hostname: !seen.hostname,", DECISION),
    (HUB, "trust::spki_digest(seen.leaf_spki)", "trust::spki_digest(&[])", DECISION),
    (HUB, "if self.kept { return Err(HubFailure::Kept); }\n        let official", "let official", KEPT),
    (HUB, "map_or(Some(443)", "map_or(Some(80)", PORT),
    (HUB, "authority.rfind(']')", "authority.rfind('\\0')", PORT),
    (TIME, 'leaf.not_after >= self.seen.get()\n            && ', '', "official_floor_refusals_write_nothing"),
    (TIME, 'build.max(stored.filter(|stamp| *stamp <= MAX_TIME).unwrap_or(0))', 'build', "a_floor_advances_only_after_finished_and_survives_cold_boot"),
    (TIME, 'build.max(stored.filter(|stamp| *stamp <= MAX_TIME).unwrap_or(0))', 'stored.unwrap_or(0)', "invalid_or_absent_storage_still_uses_the_build_floor"),
    (TIME, 'check == (!value).to_le_bytes() && ', '', "invalid_or_absent_storage_still_uses_the_build_floor"),
    (HUB, 'matches!(step, Step::Done(_)) && self.hook.accepted()', 'self.hook.accepted()', "a_floor_advances_only_after_finished_and_survives_cold_boot"),
    (HUB, 'seen.chain && seen.hostname && floor.allows(*dates)', 'seen.hostname && floor.allows(*dates)', "official_requires_the_configured_origin_and_verification"),
    (HUB, 'seen.chain && seen.hostname && floor.allows(*dates)', 'seen.chain && floor.allows(*dates)', "official_requires_the_configured_origin_and_verification"),
    (TIME, '== Commit::Saved;', '!= Commit::Saved;', "an_unconfirmed_save_cannot_claim_a_durable_floor"),
    (TIME, 'span <= 398 * DAY', 'span <= 500 * DAY', "invalid_leaf_ranges_write_nothing"),
    (TIME, 'leaf.not_after.checked_sub(leaf.not_before).is_some_and(|span| span <= 398 * DAY)', 'leaf.not_after.saturating_sub(leaf.not_before) <= 398 * DAY', "invalid_leaf_ranges_write_nothing"),
    (HTTPS, 'http.hub_clock = Some(&duty.clock);', '', "official_pass_applies_trusted_date_to_clock"),
    (HTTPS, 'http.hub_floor = duty.floor;', '', "official_pass_applies_trusted_date_to_clock"),
    (HUB, 'if official && refusal.get().is_none() && pass.pass.wire().verified() {', 'if refusal.get().is_none() && pass.pass.wire().verified() {', "pinned_trust_never_sets_network_clock"),
    (HUB, 'if official && refusal.get().is_none() && pass.pass.wire().verified() {', 'if self.hub_floor.is_some() && refusal.get().is_none() && pass.pass.wire().verified() {', "pinned_trust_never_sets_network_clock"),
    (HUB, 'clock.set(time);', 'let _ = (clock, time);', "official_pass_applies_trusted_date_to_clock"),
    (CLOCK, 'if !network_clock::trusted_network_time(report.utc, floor) { return report; }', 'let _ = floor;', "pre_floor_date_on_official_pass_never_writes_clock"),
    (CLOCK, '!radio_off || flash_fenced || time.seconds == 0', 'flash_fenced || time.seconds == 0', "teardown_and_flash_fence_suppress_hub_clock_write"),
    (CLOCK, '!radio_off || flash_fenced || time.seconds == 0', '!radio_off || time.seconds == 0', "teardown_and_flash_fence_suppress_hub_clock_write"),
    (CLOCK, 'let report = set(board, time, floor, now);', 'let _ = (board, time, floor, now); let report = Report { result: Result::NoDate, utc: 0, drift: 0, chip_valid: false, osf: -1 };', "official_pass_applies_trusted_date_to_clock"),
]


def build_and_run(directory, sources):
    (directory / HTTPS.name).write_text(sources[HTTPS])
    (directory / HUB.name).write_text(sources[HUB].replace("use newt_hub_protocol::", "use scripted_trust::"))
    (directory / CLOCK.name).write_text(sources[CLOCK])
    (directory / BOARD.name).write_text(sources[BOARD])
    (directory / TIME.name).write_text(sources[TIME])
    common = [RUSTC, "--edition=2024", "-Awarnings", "-L", directory]
    for name, text in CRATES.items():
        (directory / f"{name}.rs").write_text(text)
        uses = [] if name == "newt_core" else ["--extern", "newt_core"]
        subprocess.run([*common, f"--crate-name={name}", "--crate-type=rlib", *uses,
                        directory / f"{name}.rs", "--out-dir", directory], check=True)
    test_source = (TEST.read_text()
                   .replace("/*HTTPS*/", str(directory / HTTPS.name))
                   .replace("/*CLOCK*/", str(directory / CLOCK.name)))
    (directory / "test.rs").write_text(test_source)
    subprocess.run([*common, "--test", "--cfg", 'feature="hub"',
                    *(part for name in CRATES for part in ("--extern", name)),
                    directory / "test.rs", "-o", directory / "test"], check=True)
    return subprocess.run([directory / "test"], capture_output=True, text=True, timeout=60)


def strip_rust_comments(text):
    """Remove // and nested /* ... */ comments while preserving string literals."""
    out = []
    i, n = 0, len(text)
    block = 0
    in_str = False
    while i < n:
        if block:
            if text[i:i + 2] == "/*":
                block += 1
                i += 2
            elif text[i:i + 2] == "*/":
                block -= 1
                i += 2
            else:
                if text[i] == "\n":
                    out.append("\n")
                i += 1
        elif in_str:
            out.append(text[i])
            if text[i] == "\\" and i + 1 < n:
                out.append(text[i + 1])
                i += 2
            else:
                if text[i] == '"':
                    in_str = False
                i += 1
        elif text[i:i + 2] == "//":
            while i < n and text[i] != "\n":
                i += 1
        elif text[i:i + 2] == "/*":
            block = 1
            i += 2
        else:
            if text[i] == '"':
                in_str = True
            out.append(text[i])
            i += 1
    return "".join(out)


def check_production_duty_wiring(firmware_sources):
    """Every HubDuty owner in rust/firmware/ must bind a single HubDuty and
    apply that binding's captured clock with the radio-off and flash-fence guards."""
    stripped = {name: strip_rust_comments(text) for name, text in firmware_sources.items()}
    owners = sorted(name for name, text in stripped.items() if "HubDuty::new(" in text)
    assert owners == ["hub_bootstrap.rs", "hub_sync.rs"], f"unexpected HubDuty owners: {owners}"
    bind_re = re.compile(r"\blet\s+([A-Za-z_]\w*)\s*=\s*(?:[\w:]+::)?HubDuty::new\s*\(")
    for name in owners:
        text = stripped[name]
        bindings = bind_re.findall(text)
        assert len(bindings) == 1 and text.count("HubDuty::new(") == 1, (
            f"{name} expected exactly one bound HubDuty::new, found {bindings}"
        )
        duty_var = re.escape(bindings[0])
        pattern = re.compile(
            rf"update_network_clock::apply_hub\s*\([^;]*?,\s*{duty_var}\.network_time\(\)\s*,\s*report\.run\.off\s*,\s*sdk\.flash_fenced_for_wifi\(\)\s*,?\s*\)",
            re.S,
        )
        matches = pattern.findall(text)
        assert len(matches) == 1, f"{name} missing guarded update_network_clock::apply_hub({bindings[0]}.network_time(), ...)"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scratch_root", type=Path)
    args = parser.parse_args()
    fw_root = ROOT / "rust/firmware"
    firmware_sources = {
        path.relative_to(fw_root).as_posix(): path.read_text()
        for path in sorted(fw_root.rglob("*.rs"))
    }
    check_production_duty_wiring(firmware_sources)
    call_re = re.compile(r"crate::update_network_clock::apply_hub\s*\([^;]*\);", re.S)
    for target in ("hub_bootstrap.rs", "hub_sync.rs"):
        for label, transform in (
            ("without apply_hub", lambda s: call_re.sub("", s)),
            ("commented apply_hub", lambda s: call_re.sub(lambda m: "/* " + m.group(0) + " */", s)),
            ("dummy duty", lambda s: re.sub(r"\b(?:hub_)?duty\.network_time\(\)", "HubDuty::new(None).network_time()", s)),
        ):
            broken = dict(firmware_sources)
            broken[target] = transform(broken[target])
            assert broken[target] != firmware_sources[target], f"control transform no-op for {label} in {target}"
            try:
                check_production_duty_wiring(broken)
            except AssertionError:
                print(f"PASS control {label} in {target}: fails production wiring check")
            else:
                raise AssertionError(f"production wiring check missed {label} in {target}")
    good = {path: path.read_text() for path in (HTTPS, HUB, CLOCK, BOARD, TIME)}
    with tempfile.TemporaryDirectory(prefix="hub-wire-controls-", dir=args.scratch_root) as name:
        directory = Path(name)
        result = build_and_run(directory, good)
        assert result.returncode == 0, result.stdout + result.stderr
        print("PASS Hub wire:", re.search(r"(\d+) passed", result.stdout)[0])
        for path, before, after, case in CONTROLS:
            assert good[path].count(before) == 1, f"control text moved: {before}"
            result = build_and_run(directory, good | {path: good[path].replace(before, after)})
            failed = re.findall(r"^test (\S+) \.\.\. FAILED", result.stdout, re.M)
            assert case in failed, (before, failed, result.stdout, result.stderr)
            print(f"PASS control {(after.strip() or 'without ' + before.strip())[:70]!r}: fails {case}")


if __name__ == "__main__":
    main()
