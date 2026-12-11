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
import rust_preview

VCOM_SOURCE = ROOT / "rust/salamander/board/a4_vcom.rs"
CONTROL_WRAPPER = """
pub struct Board<'a> {
    display_ready: bool,
    display: core::ptr::NonNull<core::ffi::c_void>,
    _life: core::marker::PhantomData<&'a mut ()>,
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
    let mut stored = FakeNvs::default();
    assert_eq!(RecordStore::<_, Calibration, 20>::new(&mut stored).save(([0x38, 0x3c, 0x3a], 0)), Commit::Saved);
    let mut cold_boot = FakeNvs(stored.0);
    assert_eq!(calibrate(&mut cold_boot, || panic!("cold boot attempted a fourth AMV")), 0x3a);

    let mut failing = FakeNvs::default();
    for _ in 0..3 {
        assert_eq!(calibrate(&mut failing, || 4), STOCK);
    }
    let mut after_cap = FakeNvs(failing.0);
    assert_eq!(calibrate(&mut after_cap, || panic!("sampling continued past failure cap")), STOCK);
}
"""
CONTROLS = (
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


def main():
    firmware = rust_preview.build(a4=True)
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
