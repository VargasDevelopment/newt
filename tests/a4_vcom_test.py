#!/usr/bin/env python3
"""Cold boots of the Rust firmware with a measurement fake and real A/B policy."""
from pathlib import Path
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

from host_common import native_fixture_root
import rust_preview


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
        assert cold_boot(firmware, world, 4) == ["sample 4", "apply 50"]
        assert not slots.exists()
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

        # Removing the newest durable sample exercises the other A/B copy. The older A/B
        # copy still has two valid samples, so the same cold-boot assertion
        # must fail and the stock value remains in use.
        damaged = bytearray((slots / "slot0").read_bytes())
        damaged[-1] ^= 1
        (slots / "slot0").write_bytes(damaged)
        assert cold_boot(firmware, world, 255) == ["sample 255", "apply 50"]
        damaged = bytearray((slots / "slot1").read_bytes())
        damaged[-1] ^= 1
        (slots / "slot1").write_bytes(damaged)
        assert cold_boot(firmware, world, 57) == ["sample 57", "apply 50"]
    print("PASS A4 cold VCOM boots, failed save, A/B fallback, median restore and no resampling")


if __name__ == "__main__":
    main()
