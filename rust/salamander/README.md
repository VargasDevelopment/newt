# Salamander

Salamander is Newt's device layer. Shared code uses its hardware capabilities
and geometry.

| Crate | Package | Role |
|---|---|---|
| `board` | `newt-c3-board` | Board acquisition, panel, SD, clock, DEV USB |
| `input` | `newt-input-policy` | Button decode policy |
| `input-owner` | `newt-native-input-owner` | Native input task owner |
| `native_io` | `newt-native-io` | SD file and directory natives |
| `nvs_guard` | `newt-nvs-guard` | Guarded NVS records |
| `sdk-heap` | `newt-sdk-heap` | Rust allocator over the SDK heap |
| `device` | `salamander-device` | What the device is, as plain data (no natives) |

`device` holds the device's plain facts: panel geometry (which
`newt_core::frame` derives Newt's portrait frame from), orientation notes, and
the SoC's app-image layout (chip ID and flash-mapped segment windows for
`newt_core::update_card::slot_installer`). The root exports the X3 facts by
default. Enable `salamander-device/a4` to compile portable crates with A4 facts.

The A4 native I²C port owns the controller shared by touch, the clock and the
optional frontlight. It uses synchronous ESP-IDF register transfers and a
FreeRTOS mutex for both transfers and bus recovery. A4 firmware integration
must initialize the port on the boot task and route all three peripherals
through it.

## Natives stay here

`rust-health` fails any `extern` ABI, `#[link]`, `no_mangle` or `export_name`
outside the native owners (`baseline.json` `native_owners`). Files that declare
natives today are counted in `native_exceptions`; a count may only shrink.

## Not yet

Step 1 only grouped and named the layer. Still open:

- move the firmware crate's natives (Wi-Fi, TLS, update, fonts, NVS leaf,
  power) behind Salamander and shrink `native_exceptions`;
- a host adapter for the preview fakes;
- A4 startup and native device integration.
