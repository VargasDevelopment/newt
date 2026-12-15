#!/usr/bin/env python3
"""Cold boots of the Rust firmware with a measurement fake and real A/B policy."""
from pathlib import Path
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

from host_common import native_fixture_root
import page_turn_fixtures
import preview_driver
import rust_preview
from a4_clock_update_test import OPEN_UPDATE, write_a4_world

VCOM_SOURCE = ROOT / "rust/salamander/board/a4_vcom.rs"
CONTROL_WRAPPER = """
pub struct Board<'a> {
    display: core::ptr::NonNull<core::ffi::c_void>,
    vcom_restored: bool,
    _life: core::marker::PhantomData<&'a mut ()>,
}
#[unsafe(no_mangle)]
extern "C" fn nb_a4_sample_vcom(_: *mut core::ffi::c_void) -> u8 { 0 }
#[unsafe(no_mangle)]
extern "C" fn nb_a4_set_vcom(_: *mut core::ffi::c_void, _: u8) {}
pub struct Error;
impl Board<'_> {
    fn frame(&mut self) -> Result<(), Error> { Err(Error) }
}
#[path = "a4_vcom.rs"]
mod vcom;
fn main() { vcom::verify_vcom_controls(); }
"""
CONTROL_WITNESS = """
pub(super) fn verify_vcom_controls() {
    use newt_core::durable::{BlobRead, DurableWrite, StorageOpen};
    #[derive(Default)]
    struct FakeNvs([Option<[u8; 20]>; 2]);
    impl Backend for FakeNvs {
        fn begin(&mut self, ns: &str, _: bool) -> StorageOpen {
            assert_eq!(ns, "newt_vcom");
            StorageOpen::Opened
        }
        fn end(&mut self) {}
        fn read_blob(&mut self, key: &str, out: &mut [u8]) -> BlobRead {
            match self.0[usize::from(key == "slot1")] {
                None => BlobRead::Missing,
                Some(bytes) => {
                    out.copy_from_slice(&bytes);
                    BlobRead::Present(bytes.len())
                }
            }
        }
        fn put_bytes(&mut self, _: DurableWrite, key: &str, bytes: &[u8]) -> usize {
            self.0[usize::from(key == "slot1")] = Some(bytes.try_into().unwrap());
            bytes.len()
        }
        fn readback_durable(&self) -> bool { true }
    }
    let mut board = crate::Board { display: core::ptr::NonNull::dangling(), vcom_restored: false, _life: core::marker::PhantomData };
    let mut stored = FakeNvs::default();
    assert!(board.calibrate_vcom(&mut stored).is_err() && stored.0 == [None; 2],
            "failed frame consumed calibration");
    assert_eq!(RecordStore::<_, Calibration, 20>::new(&mut stored).save(([0x38, 0x3c, 0x3a], 0)), Commit::Saved);
    let mut cold_boot = FakeNvs(stored.0);
    assert_eq!(calibrate(&mut cold_boot, || panic!("cold boot attempted a fourth AMV")), (0x3a, true));

    let mut failing = FakeNvs::default();
    for _ in 0..3 {
        assert_eq!(calibrate(&mut failing, || 4), (STOCK, false));
    }
    let mut after_cap = FakeNvs(failing.0);
    assert_eq!(calibrate(&mut after_cap, || panic!("sampling continued past failure cap")), (STOCK, false));
}
"""
CONTROLS = (
    ("failed-frame", "self.frame()?;", "", "failed frame consumed calibration"),
    ("durable-restore", "Load::Loaded(state) => state,", "Load::Loaded(_) => ([0; 3], 0),",
     "cold boot attempted a fourth AMV"),
    ("failure-cap", "if failures >= MAX_FAILURES {", "if false && failures >= MAX_FAILURES {",
     "sampling continued past failure cap"),
)


def check_negative_controls():
    source = VCOM_SOURCE.read_text()
    rustc = ROOT / ".toolchain/rust/toolchain/bin/rustc"
    core = max((ROOT / ".build/rust-preview/a4").rglob("libnewt_core-*.rlib"),
               key=lambda p: p.stat().st_mtime)
    with tempfile.TemporaryDirectory(prefix="a4-vcom-controls-", dir=ROOT / ".build") as d:
        directory = Path(d)
        (directory / "proof.rs").write_text(CONTROL_WRAPPER)
        program = directory / "proof"

        def run_case(mutated):
            (directory / "a4_vcom.rs").write_text(mutated + CONTROL_WITNESS)
            subprocess.run([rustc, "-Cpanic=abort", "--edition=2024", "-Adead_code",
                            "--extern", f"newt_core={core}", "-L", f"dependency={core.parent}",
                            "proof.rs", "-o", program], check=True, cwd=directory)
            return subprocess.run([program], capture_output=True, text=True)

        positive = run_case(source)
        assert positive.returncode == 0, positive.stdout + positive.stderr
        for name, before, after, witness in CONTROLS:
            assert source.count(before) == 1, f"missing unique anchor for {name}"
            result = run_case(source.replace(before, after, 1))
            assert result.returncode and witness in result.stderr, (
                f"negative control {name} did not catch mutation: {result.stderr}"
            )
            print(f"PASS A4 VCOM negative control: {name}")


def cold_boot(firmware, world, measurement, boot_kind="power-on", fault=""):
    trace = world / "vcom.txt"
    trace.unlink(missing_ok=True)
    (world / "fixture.conf").write_text(f"a4.vcom={measurement}\n{fault}")
    rust_preview.run(firmware, world, [], boot_kind=boot_kind)
    return trace.read_text().splitlines()


def boot_order(firmware):
    trace = {"card.trace": "/newt-sd", "card.trace.calls": 1, "card.trace.panel": 1, "a4.boot.trace": 1}

    def before_paint(world):
        rows = [line.split()[0] for line in (world / "card-trace.txt").read_text().splitlines()]
        return rows[:rows.index("binary-full")]

    for reading in (False, True):
        for second, bursts in ((15, 1), (59, 2)):
            with native_fixture_root() as world:
                options = preview_driver.parse(["--library-fixture", "empty", "--reader-orientation",
                                                "landscape-ccw", "--telemetry", "sample"])
                preview_driver.world(firmware, world, options, a4=True)
                if reading:
                    # Seed a Pages hit so the Stats anchor precedes first paint.
                    books = world / "card/Newt/Books"
                    books.mkdir(parents=True, exist_ok=True)
                    (books / "small.epub").write_bytes(page_turn_fixtures.build_book("s"))
                    preview_driver.write_conf(world, {"telemetry": "sample", "gray.direct": 1})
                    rust_preview.run(firmware, world, (1, 1, 3, 3, 6))
                (world / "pcf8563.bin").write_bytes(preview_driver.pcf8563(2026, 11, 20, 23, 59, second))
                preview_driver.write_conf(world, trace)
                _, log = rust_preview.run(firmware, world, (), "deep-sleep" if reading else "power-on")
                rows = before_paint(world)
                assert rows[:4] == ["card-mount", "frame", "sample", "vcom"], rows[:4]
                assert ("Reader page: spine=0 page=2" if reading else "CLOCK reason=home") in log
                assert rows.count("rtc") == bursts, (reading, second, rows.count("rtc"))

    with native_fixture_root() as world:
        write_a4_world(world, binary=firmware)
        assert rust_preview.boot(firmware, world, OPEN_UPDATE, "power-on") == ("restart", [])
        preview_driver.write_conf(world, trace)
        assert rust_preview.boot(firmware, world, [], "software") == ("idle", [])
        rows = before_paint(world)
        assert rows[:3] == ["frame", "sample", "vcom"] and "card-mount" in rows[3:], rows[:4]
    print("PASS A4 Reading, Home and Update mount/calibration order and pre-paint RTC bursts")


def main():
    firmware = rust_preview.build(a4=True)
    boot_order(firmware)
    with native_fixture_root() as world:
        slots = world / "nvs/newt_vcom"
        # One transient invalid sample records 1 failure and still lets three
        # subsequent valid boots reach calibration.
        assert cold_boot(firmware, world, 4) == ["sample 4", "apply 50"]
        assert slots.exists()
        assert cold_boot(firmware, world, 58) == ["sample 58", "apply 50"]
        assert cold_boot(firmware, world, 60, "deep-sleep") == ["sample 60", "apply 50"]
        assert cold_boot(firmware, world, 56, fault="store.refuse=nvs-set:newt_vcom\n") == [
            "sample 56", "apply 50"]
        assert cold_boot(firmware, world, 56) == ["sample 56", "apply 58"]
        assert {path.name for path in slots.iterdir()} == {"slot0", "slot1"}
        # Every run starts a fresh process and discards all calibration RAM.
        for boot in ("power-on", "deep-sleep", "software"):
            assert cold_boot(firmware, world, 255, boot) == ["apply 58"], "restored median before paint"

        # Refuse the durable read with both copies still present. A boot that
        # bypasses the durable authority cannot recover the median from RAM.
        assert cold_boot(firmware, world, 255, fault="store.refuse=nvs-get:newt_vcom\n") == ["apply 50"]

        # Corrupting the newest durable copy (seq 4) exercises the older A/B
        # copy (seq 3, two valid samples), so stock stays in use and the failed
        # sample is recorded into the damaged slot.
        newest = max(slots.iterdir(), key=lambda p: int.from_bytes(p.read_bytes()[8:12], "little"))
        damaged = bytearray(newest.read_bytes())
        damaged[-1] ^= 1
        newest.write_bytes(damaged)
        assert cold_boot(firmware, world, 255) == ["sample 255", "apply 50"]
        # Corrupting both A/B copies falls back cleanly to fresh state.
        for slot in slots.iterdir():
            damaged = bytearray(slot.read_bytes())
            damaged[-1] ^= 1
            slot.write_bytes(damaged)
        assert cold_boot(firmware, world, 57) == ["sample 57", "apply 50"]

    # Bounded failure cap: repeated invalid samples stop measuring after 3
    # durable failures so affected units never pay recurring wake/boot AMV lag.
    with native_fixture_root() as world:
        for _ in range(3):
            assert cold_boot(firmware, world, 4) == ["sample 4", "apply 50"]
        for boot in ("power-on", "deep-sleep", "software"):
            assert cold_boot(firmware, world, 4, boot) == ["apply 50"], (
                f"sampling must stop after 3 durable failures on {boot}"
            )
    check_negative_controls()
    print("PASS A4 cold VCOM boots, bounded failure cap, failed save, A/B fallback, median restore and no resampling")


if __name__ == "__main__":
    main()
