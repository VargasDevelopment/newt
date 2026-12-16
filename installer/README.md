# Newt install page

A static page that installs Newt over Web Serial on the Xteink X3 and EEGO A4
(and another X3 firmware into the X3's spare app slot), with no tools to
install. On `readnewt.com` it sends install counts to `/install/event`. The
page's footer describes the counts and links to an opt-out.

The counts contain no identifiers and use no cookies or browser storage.
They are off on every other host, such as localhost, and when
the URL contains `?nocount` or the browser enables Global Privacy Control or
Do Not Track. `?internal` marks test traffic and `?debug` alone counts as
public traffic. A counted install means the page wrote, checked and
selected the firmware, sent the restart and reached Done. It doesn't confirm a
boot. The reader sends no counts.

Everything stays in this folder: `node_modules/` here, the pnpm store under
the worktree's `.build/pnpm-store` (`pnpm-workspace.yaml`). Versions are exact
and locked (`pnpm-lock.yaml`).

## What a stranger sees

1. **Start.** "Install Newt" and "Install another firmware", three short
   steps, and a fold-out "Install from your SD card" for USB-locked X3s and
   browsers without Web Serial. Safari, Firefox and phones get "This browser
   can't install over USB" with the SD card path open.
2. **Pick the X3** in the browser's port list (the X3 shows as "USB
   JTAG/serial debug unit").
3. **Checking your X3:** the page reads the firmware that stays and checks
   it whole (see "The firmware that stays").
   **Found your X3:** what runs now and what is in the spare slot.
4. **Consent:** "Install Newt VERSION?" with **Stays** (the running
   firmware; "Your books, settings and card stay as they are.") and
   **Replaced** (the spare's app by name, or "Nothing: the spare is empty.").
5. **Writing** with a progress bar, then checking, setting it to start,
   restarting, and "Finishing in N s".
6. **Done**, naming what was installed and what stays as the spare.

"Install another firmware" adds one step before 2: pick a `.bin`. The page
checks it is an ESP32-C3 app image that fits a slot, then names it
("CrossInk v1.6.1", "CrossPoint 2.0.0", or "Another firmware").

Every failure has its own screen in plain words. It says what the X3 starts
and, after a write began, what happened to the firmware in the spare.

## Safety rules

The page writes exactly two things, both checked by one guard
(`guardWrite`, `src/slots.ts`) that throws on anything else:

- the **spare app slot**, from its start, within its size; and
- **one 4 KiB otadata sector**, after the slot is verified.

It never erases, never writes the bootloader, partition table, NVS, spiffs or
coredump, and never takes an address from the user.

Before writing, the page reads and must accept:

- **The device:** its chip, flash size and partition table at 0x8000 must
  all name the page's device and no other (`identifyTarget`,
  `src/identify.ts`). For the X3 that is an ESP32-C3 with 16 MiB and, byte
  for byte, the X3 factory table (`rust/firmware/x3_existing_partitions.csv`),
  its MD5 entry and erased filler included. Any disagreement is unknown, and
  the page writes nothing. Another chip does not even get the flasher stub.
- **Which slot boots**, from otadata, by the ESP-IDF bootloader's rule as
  `tools/x3_slots.py` ports it. The followed record must be the newest usable
  one and settled (valid, or undefined without rollback). A pending change is
  refused ("Your X3 is in the middle of a change").
- **The slot that boots holds an app.** The page always writes the other one.
- **That app is whole** (see "The firmware that stays").
- **A sequence is left.** The record that selects the spare takes the
  smallest higher sequence for it; 0xffffffff marks an erased record, so
  when only that number would do, the page refuses ("This page can't switch
  your X3") before writing anything. Without this, the readback would match,
  the page would say Done, and the X3 would keep starting the old firmware.

The order of writes:

1. Write the image to the spare slot (esptool-js, compressed, no erase-all).
2. Ask the chip for the MD5 of the written range. A mismatch, or no answer,
   stops here; the X3 still boots what it ran.
3. Write one selection record (Newt's `otaSelect`: the smallest higher
   sequence that boots the spare, state *new*) into the sector the next boot
   does **not** follow, so a torn write leaves the old record booting.
4. Read otadata back, twice at most: the planned bytes mean selected; the old
   bytes mean not selected (the boot selection is unchanged); anything else,
   or no read, means *unconfirmed*. The page never calls that "not saved": it
   says either firmware may start and both are whole.
5. Reset once, then keep the port open for 30 s, so a page closing early does
   not reset the X3 before Newt confirms its new slot (`CONFIRM_SECONDS`, as
   `tools/bench_device.py`).

**Blank otadata** (both sectors erased: a unit that never switched slots)
boots app0. The page writes sequence 2 into sector 0 to select app1. The
CrossPoint web flasher writes sequence 1 there, which boots app0 again; the
page must not copy that, and a negative control proves its tests catch it.

**Newt's own image** comes from the page's own files:
`firmware/xteink-x3/newt.bin` and `firmware/xteink-x3/newt.manifest`, as
`tools/update_publish.py` writes them. The page fetches only these.
The X3 copies at `firmware/newt.*` serve older links (see Build). Both the
build and the page check the size, SHA-256, the whole-image digest and that
the identity block names the manifest's version and build. If Newt already
runs at exactly that version and build, the page says so and writes nothing.

**A chosen file** must be one ESP32-C3 app image with an app descriptor (so
never a bootloader or a merged flash image), intact (segments placed as the
bootloader requires, checksum and, when present, the appended SHA-256), fit
the slot, and carry nothing but erased padding after it.

## The firmware that stays

Otadata names the slot the bootloader tries first, not the one that runs.
The ESP-IDF bootloader checks that image whole before it starts it, and when
the check fails it starts the other slot (`bootloader_utility.c`, ESP-IDF
v5.5.4). Then the "spare" is the firmware that really runs, and writing it
can leave the X3 with two broken images.

So before it shows anything to consent to, the page reads the image in the
slot otadata selects and checks it as the bootloader does: header, segments
and their placement (each length a multiple of 4; a cache-mapped segment at
the same offset in its 64 KiB MMU page as its data), the XOR checksum and the
appended SHA-256 when the header says one is there (`slotImageIntact`,
`src/image.ts`; the same rule as `x3_slots.image_intact` and the firmware's
`appImageIntact`, checked by shared vectors). If it fails, the page refuses
("Your X3's firmware didn't pass its check") and writes nothing.

The read takes only the image's own bytes, following its segment headers,
plus one small read per segment header. That can be several MB, so the
screen says "This can take a minute."

Flash reads use blocks of up to 384 bytes with one in flight (`readFlash`,
`src/esp.ts`). On macOS, Chrome opens the port with PARMRK, so the kernel
queues each 0xFF byte twice and drops bytes that overflow its 1024-byte input
queue. With SLIP framing, a 384-byte block takes at most 770 bytes in that
queue. The stream reader wakes the packet decoder as bytes arrive. Each
packet's length and the stub's closing MD5 are checked.

The page restarts the X3 with esptool's hard reset (RTS pulsed while DTR is
released), after a failed connect too. esptool-js 0.7.1's
`after('hard_reset')` never asserts RTS, so it leaves the chip in the flasher
stub (espressif/esptool-js#279); on macOS the X3 then stays frozen until it
is power-cycled.

Opening the page with `?debug` logs esptool-js's steps, the bytes of the
connect and small reads, and each operation's result and time. A "Save debug
log" button saves the log as one file.

## Known tables

Each device's table is its profile's `partitions` in the generated registry
(`src/device-registry.ts`, from `rust/salamander/device/registry.rs`). Only
the X3 factory table is accepted on an X3. The CrossPoint flasher also accepts
the X4 table on an X3 (app1 at 0x650000), so some X3s may carry it. The page
refuses those ("This X3 is set up differently") and withholds the SD card
recommendation: Newt's Update, Restart into another firmware, and SD card
installation are untested on that layout.

## Devices

The page installs on the registered devices marked released,
`offeredDevices()` (`src/device-presentation.ts`). With one, it opens that
device's install. With more, it opens the device its link names
(`#device=<id>`, as readnewt.com/choose writes it) or shows a chooser first.
Every check and every screen takes the picked device's profile; nothing
assumes the X3. `src/device-presentation.ts` holds what the registry does not:
whether the public page offers the device, how the chooser tells it apart, the
words for Allow on its prompt, its install guide, other firmware for it, what
its first install promises, and its SD card install, if any
(`src/card-path.ts` is the X3's).

The registry matches the factory table measured on an EEGO A4 running
V1.1.7. A unit with that chip, flash size and table passes identification.
The A4 installs on that factory layout, as the X3 does on its own: with stock
running from app0, an install writes app1 at `0x510000` and the selection
sector, and nothing else (`guardWrite`). A Newt image may fill at most the
4,718,592 usable bytes of the 5 MiB slot. The page never writes the partition
table, bootloader or NVS. Newt's updates use both slots, so the A4's first
install promises no spare: the page says Newt replaces EEGO's firmware,
offers no other firmware, and links the guide's backup section
(`docs/INSTALL-A4.md`).

Both `xteink-x3` and `eego-a4` are released (`released: true`) and offered on
the public page. Production Vite builds exclude any device marked
`released: false` — its profile and presentation metadata — from the bundle
(`vite.config.ts`). Local builds with `NEWT_INCLUDE_UNRELEASED=1`, Vitest and
`vite dev` include all registered devices.

Setup choices are read only for settings the device offers
(`supported`, `src/devices.ts`, the same rule as the firmware's
`rust/core/src/settings_contract.rs`): a setting's `requires` names a
capability the device's profile must have.

## The slot rule's single source

`src/slots.ts` is a TypeScript copy of `tools/x3_slots.py`'s rule.
`tests/installer_test.py` exports `tests/x3_slots_test.py`'s byte vectors,
with the Python rule's answers, to `test/x3-slot-vectors.json` and fails when
that file is stale, so the two cannot drift silently.
`tests/slot_vectors_test.py` holds the firmware's Rust copy
(`rust/core/src/slot_installer/identity.rs`, `slot_installer.rs`,
`update_card.rs`) to the same file, with negative controls.

## Set up

```sh
cd installer
pnpm install --frozen-lockfile
```

## Test

```sh
pnpm test          # vitest: slot rule, table, images, the state machine on a fake X3
pnpm typecheck     # tsc --noEmit
```

The gate runs both through `tests/installer_test.py`, which also checks that
`test/x3-slot-vectors.json` still matches `tools/x3_slots.py` and runs the
wordmark check. After a reviewed change to the Python rule or its vectors:

```sh
python3 tests/installer_test.py --write
```

## CI

With `--negative-controls`, `tests/installer_test.py` runs its `CONTROLS`,
each breaking one rule in a scratch copy and expecting a test of that file to
fail: among them blank otadata selecting with sequence 1, a write guard that
allows any write, the firmware that stays left unchecked, a device the page
did not identify reaching the survey, an unreleased device on the public page,
and another device's release in its build. Public CI installs the locked
packages first, so it runs all of it. A CI runner without
`installer/node_modules` (under `GITHUB_ACTIONS`) runs only the vector and
wordmark checks and skips the rest with a loud line.
Locally a missing `installer/node_modules` fails the gate.

## Build the page

The page serves its own `newt.bin`, so a build needs the Newt release folder
for the page's device, holding `newt.bin`, `newt.manifest` and the firmware's
`NOTICES.txt` (as `tools/update_publish.py` writes them). The build refuses a
pair whose size, SHA-256 or identity disagree, or one made for another device,
and bundles no other device's release (`src/bundle.ts`).

```sh
NEWT_RELEASES=/path/to/releases pnpm build          # takes <device id>/ from a folder of device folders (required with multiple released devices)
NEWT_RELEASE=/path/to/release/vVERSION pnpm build   # single-device builds only (when one device is offered)
```

`dist/` is the whole site: `index.html`, `assets/`, the page's `NOTICES.txt`
and `firmware/<device id>/newt.bin`, `newt.manifest` and `NOTICES.txt`, which
the page loads. The X3's files are also at
`firmware/newt.bin`, `firmware/newt.manifest` and `firmware/NOTICES.txt`, the
paths older links and readnewt.com's deploy check use.
A browser cannot download GitHub Release assets (no CORS header), so the site
carries its own copy. readnewt.com builds it the same way, from a chosen commit
of this folder and each published release (docs/RELEASING.md, "Install page").
`redirect/` is the page at the old GitHub Pages address.

## Try the site locally

The same site readnewt.com serves at `/install/`, from a folder containing one
release subfolder per offered device (`xteink-x3/` and `eego-a4/`), each
holding `newt.bin`, `newt.manifest` and `NOTICES.txt`. Download the latest
stable release for each device (`gh release download --repo
VargasDevelopment/newt --dir DIR ...`, renaming `newt-eego-a4.bin` and
`newt-eego-a4.manifest` to `newt.bin` and `newt.manifest` inside `eego-a4/`):

```sh
NEWT_RELEASES=/path/to/releases pnpm build
pnpm preview       # http://127.0.0.1:4173 (Web Serial needs a secure context; 127.0.0.1 counts)
```

Stop it when done. Never bind another address.

## Setup choices over USB

If the `/choose` link includes valid choices, the page reopens the selected
X3's port after a successful Newt install and the 30-second boot confirmation
window. It sends one newline-terminated JSON message. Newt accepts it during
Quick start and requires a physical Allow press before it saves any choices.
The page reports Newt's per-choice results. A missing reply leaves the save
unconfirmed.

If setup ends before every choice is confirmed, the reader can reconnect
and try again. After a reload or reconnect, an exact match with the running
Newt version and build offers **Send choices** without writing firmware.
For an X3 that is already set up, open **Settings → Quick start** before
sending choices.

The link carries settings from the contract. If it also asks for Wi-Fi,
the page reports that Wi-Fi setup is unavailable here and keeps the other
choices' results.

## Every screen

```sh
pnpm gallery    # writes dist-gallery/gallery.html; open it from disk
```

`gallery.html` lists every screen from fixtures; `gallery.html?state=consent`
shows one.

## The wordmark

The header shows Newt's wordmark: the approved crop `[200,951,628,210]`
(Stage Home's `WORDMARK_CROP` in `tools/make-stage-backdrop.py`) of the frozen
`assets/frosted-home/source/assets/newt-brand-reference.png`.
`tools/make-install-wordmark.py` cuts it with the standard library after the
source's freeze-manifest SHA-256 check, keeping its RGB pixels unchanged, and
writes `src/newt-wordmark.png`. The page multiplies it over the paper colour.
Never edit the PNG by hand:

```sh
python3 tools/make-install-wordmark.py           # regenerate
python3 tools/make-install-wordmark.py --check   # the gate's check
```

## Device checks (by hand)

Web Serial asks a person to pick the port, so these run by hand, in a real
browser with the X3 on USB and the page served as above:

- Another firmware in app0, Newt's slot app1: Install Newt writes app1, the
  X3 starts Newt, and the other firmware stays in app0.
- Newt running: Install another firmware with its `.bin` writes the spare,
  and the X3 starts that firmware.
- Cancel at the consent screen: nothing is written, and the X3 restarts into
  what it ran.
