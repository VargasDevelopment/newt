# EEGO A4 development build

The EEGO A4 build uses the pinned FreeInk SDK and targets the ESP32-S3
N16R8 (16 MiB flash and 8 MiB octal PSRAM). It enables offline reading,
the embedded sample and, in the Wi-Fi build, online updates. Physical acceptance is tracked
in NEWT-109.

The A4 build uses the factory partition table. Its two 5 MiB app slots
start at `0x10000` and `0x510000`. Newt reserves 10% rounded up to whole
4 KiB sectors, leaving 4,718,592 bytes per image. The stock fonts begin
immediately after app1 at `0xa10000`, followed by SPIFFS at `0xef0000` and
the core dump at `0xff0000`. The build verifies `partitions.bin` against
the device registry. Never flash it onto an A4. The [bench tool](bench-flash.md#eego-a4)
can inspect factory slots and install the reviewed `a4-wifi-update` image with
`--target eego-a4`. It verifies the boot without DEV USB.

The web installer and on-device updater also recognize the exact CrossPoint
2.1.0 A4 table at `0x8000`. It has two 6.25 MiB slots at `0x10000` and
`0x650000`. They leave that table in place. The same 4,718,592-byte Newt
image limit applies to both layouts.

Use the project's pinned PlatformIO view and an already provisioned S3 toolchain
store. The store contains its provenance receipt, the Xtensa GCC 14.2.0 toolchain
under `gcc/xtensa-esp-elf`, the Arduino 3.3.7 ESP32-S3 libraries under
`idf/esp32-arduino-libs/esp32s3`, and the Xtensa Rust compiler and prepared
`xtensa-esp32s3-none-elf` sysroot under `rust`. `docs/toolchain-a4-linux-lock.json`
pins the four official upstream archives by HTTPS URL, byte size, and SHA-256;
`python3 -B tools/ci_a4_toolchain.py --plan` prints the read-only inventory, and
`tools/ci_a4_toolchain.py --prepare` reuses a verified local `A4_COMPILER_STORE`
offline without network access or materializes the locked store in public CI.

```sh
A4_COMPILER_STORE=/path/to/s3-toolchain \
  .toolchain/platformio/penv/bin/python -B tools/firmware-build-a4.py
# Opt-in Wi-Fi/TLS/Update build lane:
A4_COMPILER_STORE=/path/to/s3-toolchain \
  .toolchain/platformio/penv/bin/python -B tools/firmware-build-a4.py --wifi-update
```

After a successful verification, `.build/a4/build/newt_a4/` contains
`bootloader.bin`, `partitions.bin`, `firmware.elf`, `firmware.bin`,
the link map, and native compiler stack reports. The build checks the ESP32-S3
image headers and digests, the Newt app descriptor and source identity, the app
partition, and the linked ELF for Arduino Wire symbols. A dirty build leaves
the descriptor's Git build field empty.

The bundle can boot on Virtual A4 with `newt-sim run --profile eegoread-a4
--firmware-dir .build/a4/build/newt_a4`. The simulator's GSL1680 demo model
needs register support for the Newt touch initialization sequence, full contact
reports and the capacitive Home key to exercise the complete touch journey.
