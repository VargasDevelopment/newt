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
TIME = CORE / "hub_time.rs"
(CIVIL,) = re.findall(
    r"^pub\(crate\) (?:const )?fn days_from_civil\b.*?^}", (CORE / "stats_clock.rs").read_text(), re.M | re.S
)
BOARD = ROOT / "rust/salamander/board/hub_https.rs"
TEST = Path(__file__).with_suffix(".rs")
RUSTC = ROOT / ".toolchain/rust/toolchain/bin/rustc"

# Only the names the real files use.
CRATES = {
    "newt_core": f"""
#[path = "{CORE}/hub_http.rs"] pub mod hub_http;
#[path = "{CORE}/hub_chain.rs"] pub mod hub_chain;
pub mod hub_time;
#[path = "{CORE}/durable.rs"] pub mod durable;
#[path = "{CORE}/wire.rs"] pub mod wire;
pub mod progress {{ pub const BYTES: usize = 128; }}
mod stats_clock {{ {CIVIL} }}
pub mod update_online {{
    pub trait Clock {{ fn millis(&mut self) -> u32; }}
    pub trait Http {{ fn close(&mut self); }}
}}
""",
    "newt_c3_board": """
pub mod app_frame {
    static mut FRAME: [u8; 64] = [0; 64];
    pub fn logical_addr() -> usize { (&raw const FRAME).addr() }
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
]


def build_and_run(directory, sources):
    (directory / HUB.name).write_text(sources[HUB].replace("use newt_hub_protocol::", "use scripted_trust::"))
    (directory / BOARD.name).write_text(sources[BOARD])
    (directory / TIME.name).write_text(sources[TIME])
    common = [RUSTC, "--edition=2024", "-Awarnings", "-L", directory]
    for name, text in CRATES.items():
        (directory / f"{name}.rs").write_text(text)
        uses = [] if name == "newt_core" else ["--extern", "newt_core"]
        subprocess.run([*common, f"--crate-name={name}", "--crate-type=rlib", *uses,
                        directory / f"{name}.rs", "--out-dir", directory], check=True)
    (directory / "test.rs").write_text(TEST.read_text().replace("/*HUB*/", str(directory / HUB.name)))
    subprocess.run([*common, "--test", *(part for name in CRATES for part in ("--extern", name)),
                    directory / "test.rs", "-o", directory / "test"], check=True)
    return subprocess.run([directory / "test"], capture_output=True, text=True, timeout=60)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scratch_root", type=Path)
    args = parser.parse_args()
    good = {path: path.read_text() for path in (HUB, BOARD, TIME)}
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
