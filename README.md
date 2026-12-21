<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/newt-wordmark-dark.png">
    <img src="docs/newt-wordmark-light.png" alt="Newt" width="347">
  </picture>
</p>

<p align="center">Strange software for dedicated readers.</p>

<p align="center">
  <img src="docs/photo-desk-sleep.jpg" alt="An X3 running Newt asleep on a desk beside a notebook and a mug" width="720">
</p>

Newt is offline-first reading firmware for the Xteink X3 and the EEGO A4. On
an X3, it installs into the spare app slot, so the firmware you run today stays
on the device and Newt's Settings can restart into it. On an A4, Newt replaces
your current firmware, such as EEGO's firmware or CrossPoint.

Newt is actively developed.
[Suggestions, feedback and bug reports](https://github.com/VargasDevelopment/newt/issues)
are always welcome.

<p align="center">
  <img src="docs/photo-hand-sleep.jpg" alt="A hand beside the X3 on Newt's sleep screen" height="240">
  <img src="docs/photo-reading.jpg" alt="A finger on the X3's page button while reading" height="240">
  <img src="docs/photo-desk-reading.jpg" alt="The X3 open to a book on a desk" height="240">
</p>

<p align="center">
  <img src="docs/photo-home.jpg" alt="Home, held in hand: the book being read, with Books, Apps and Settings" width="200">
  <img src="docs/photo-books.jpg" alt="Books: a grid of covers" width="200">
  <img src="docs/photo-reading-settings.jpg" alt="Reading settings over a page: orientation, slim progress bar and full refresh" width="200">
  <img src="docs/photo-whats-new.jpg" alt="What's new after an update" width="200">
</p>

<p align="center"><sub>Home, Books, Reading settings and What's new on an X3.</sub></p>

## What works today

- **Reading.** EPUB books from anywhere on the card. Chapters, a reading
  menu, portrait or landscape, a choice of Fen (sans serif) or Axotl (serif),
  an optional slim progress bar, and Mark as finished. Each book remembers
  its page. Put the reader to sleep while reading,
  and it wakes on that page. Book covers show on Home and in Books, but
  pictures inside the chapters aren't shown yet. In their place you see the
  picture's description in italics, or "[Picture]" when it has none.
  Pictures the book marks as decoration are left out.
- **Home.** The book you are reading, plus Books, Stats and Settings.
- **Reading statistics.** Days read and time of day, per book and overall.
  If the card holds CrossInk or CrossPoint 2.1 reading history, Newt imports
  it automatically once without modifying your existing files.
  Stats keeps titles and authors on the card even after you remove a book
  or clear the cache. Deleting the `Newt/Stats` folder clears those saved
  titles and authors. Your reading positions stay in `Newt/State`.
- **Sleep screen.** Optional extras, off until you turn them on in
  Settings, Sleep screen.
- **Clock.** Time zone and 12- or 24-hour time. Newt sets the clock when it
  checks for updates.
- **Updates.** Over Wi-Fi from GitHub, or from the card. After each update,
  What's new says what changed.
- **Other firmware (X3).** Install any X3 firmware from the card, and restart
  into it from Settings.
- **One small app.** Pocket Pause, under Settings, Apps: a short breathing,
  movement or water break.

Reading never needs a network. Wi-Fi is used only when you choose to check
for updates or send books directly from your phone or computer (Books → Add
books).

## Device support

Newt runs on the Xteink X3 and the EEGO A4.

## Install

The easiest way is the install page, in Chrome or Edge on a computer:
[readnewt.com/install](https://readnewt.com/install/).
Pick your reader and follow the steps:

- **Xteink X3:** works from the stock firmware and others, on an X3 with its
  usual storage layout. Your current firmware stays as the spare until Newt's
  first update. If your X3 runs CrossInk or CrossPoint, you can also install
  from the card with `newt.bin` from the latest stable release for your X3 on
  [GitHub Releases](https://github.com/VargasDevelopment/newt/releases) (skip
  releases marked **Pre-release**; if Latest is an A4-only release, pick the
  newest stable release that lists `newt.bin`).
  [INSTALL.md](docs/INSTALL.md) walks through both.
- **EEGO A4:** replaces your current firmware while keeping your books on the card
  and your A4's storage layout, identity, calibration and power settings. If
  you might want it back, back up your A4 before installing. The
  A4 has no SD card install. [INSTALL-A4.md](docs/INSTALL-A4.md) walks through
  installing and backing up.

Copy EPUB books anywhere on the card.

**Updating Newt**

- **Over Wi-Fi:** save your network in Settings, Wi-Fi. Then open
  Settings, Update, and pick Check GitHub for updates (X3) or Check for updates
  (A4).
- **From the card:** download the files from the latest stable release for
  your device on
  [GitHub Releases](https://github.com/VargasDevelopment/newt/releases) (skip
  releases marked **Pre-release**; if Latest is for the other reader, pick the
  newest stable release that includes your device's files). On an X3, copy
  `newt.bin` and `newt.manifest` to the
  `Newt/Update` folder on the card. On an A4, download `newt-eego-a4.bin` and
  `newt-eego-a4.manifest`, rename them to `newt.bin` and `newt.manifest`, and
  copy both to `Newt/Update`.
  Create the folder if needed. Then open Settings, Update.

Your books, reading progress and settings stay as they are.

## Apps from your card (experimental)

Apps holds one small app. It is Pocket Pause unless you install another.

1. Copy one `.newt` app file to the `Newt/Apps` folder on the card (make the
   folder if it isn't there).
2. On your reader, open Settings, Apps. Newt shows the app, its version and what it
   can do.
3. Pick Install to replace the app in Apps, or Later to keep the current one.

Newt reads `Newt/Apps` only when you open Apps, and it writes nothing until
you pick Install. It stores the app on the reader and never changes files on the
card, so you can delete the file afterwards. With no file there, Apps opens
as usual.

To get Pocket Pause back, install its `pocket-pause.newt` file the same way.
After a firmware update, an older `pocket-pause.newt` may look different
from the built-in Pocket Pause, because Newt draws it as a card app.

## Going back

On an **Xteink X3**, your old firmware stays in the spare slot until Newt's
first update, which installs into that slot and replaces it (Newt asks first).
To go back after that, you need its `.bin` file, so get it before you update.

- **Restart into the other firmware** (while it is still installed): Settings, Restart into (its name).
  Newt stays in its own slot. If that firmware updates itself, it replaces
  Newt. Install Newt again the same way.
- **Install another firmware:** copy its `.bin` file to the `Newt/Update`
  folder on the card. If it isn't there, create `Newt/Update`.
  Then open Settings, Update, and pick it. It replaces
  the spare; Newt stays in its own slot, and the X3 restarts into the new firmware.

To come back to Newt from another firmware, install it the same way you
first did.

On an **EEGO A4**, Newt can't restore your previous firmware. Make a full
backup before installing if you might want it again
([INSTALL-A4.md](docs/INSTALL-A4.md#back-up-your-a4)).

## Build from source

```sh
git clone https://github.com/VargasDevelopment/newt.git
cd newt
git submodule update --init vendor/freeink-sdk
```

Only the FreeInk SDK submodule is needed; skip its nested submodules.

Newt builds with a pinned, project-local toolchain (Rust, ESP32-C3 GCC, the
Arduino-ESP32 core, LLVM for host tests, Python 3.12.6), about 2.6 GB to
download. CI sets it up today; [docs/CI.md](docs/CI.md) describes how. A
one-command setup for your own machine is not written yet.

The gate also tests the install page, which needs Node 22.12 or later and
pnpm 9 or later (tested with Node 22.22 and pnpm 11.10; `package.json` pins
neither). Install its locked packages once:

```sh
cd installer && pnpm install --frozen-lockfile && cd ..
```

With the toolchain and those packages in place:

```sh
python3 tools/check.py                                   # the local gate
python3 tools/firmware-build.py --clean --health-report  # the firmware
```

The gate builds and runs the host tests. Its previews (`tools/preview.py`)
run the real firmware, compiled for the host over C fakes of the board, card
and radio (`rust/host/preview`). Previews, compiles and tests on a
real X3 are separate evidence: a passing host test says nothing about the
device.

The install page lives in [installer/](installer/README.md).

## Name and logo

Newt's code is MIT licensed, but the Newt name and the Newt wordmark and logo
images are not covered by the MIT license. You may use the name to refer to
this project, but a modified version you distribute must use its own name and
logo. The images are listed in
[docs/provenance.md](docs/provenance.md#name-and-logo).

## Support Newt

Newt is free and open source. If it has earned a place in your reading, you
can support its development through
[GitHub Sponsors](https://github.com/sponsors/VargasDevelopment) or
[Buy Me a Coffee](https://buymeacoffee.com/ByVargas).

## More

- [CONTRIBUTING](CONTRIBUTING.md): how to report issues and send changes.
- [SECURITY](SECURITY.md): how to report a vulnerability privately.
- [LICENSE](LICENSE): Newt is MIT licensed. Third-party parts keep their
  own licenses: [docs/NOTICES.txt](docs/NOTICES.txt) and
  [docs/provenance.md](docs/provenance.md).

Newt is built on [FreeInk](https://github.com/Free-Ink/freeink-sdk).

<p align="center">Quite readable.</p>
