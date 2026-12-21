<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="newt-wordmark-dark.png">
    <img src="newt-wordmark-light.png" alt="Newt" width="347">
  </picture>
</p>

# Install Newt on your X3

Newt is firmware for the Xteink X3. It installs into the X3's spare slot, so
the firmware you run now stays on the X3 and you can go back to it (see
[Going back](#going-back)). Your books and card stay as they are.

You can install it from the stock Xteink firmware, CrossPoint, CrossInk or
another, on an X3 with its usual storage layout (see
[If the page refuses](#if-the-page-refuses)).

## With the install page

You need a computer with Chrome or Edge, and a USB cable that carries data.

1. Open the install page:
   [readnewt.com/install](https://readnewt.com/install/) and choose
   **Xteink X3**.
2. Connect your X3 and wake it. Click **Install Newt**.
3. Pick your X3 in the list. It shows as "USB JTAG/serial debug unit".
4. The page checks your X3 and shows what stays and what it replaces. Click
   **Install**.
5. Keep the cable on until Newt's Home appears.

Safari, Firefox and phones can't connect over USB, and some newer X3s do not
connect over USB either. In either case, you may be able to
[install from your SD card](#from-your-sd-card) instead. If something stops
over USB, the page says whether your X3 changed.

**On Linux**, if Chrome sees your X3 but can't open it, add yourself to the
group that owns the serial port (usually `dialout`, or `uucp` on Arch), then
log out and back in.

**To report a problem**, open the page as
[readnewt.com/install/?debug](https://readnewt.com/install/?debug).
It adds a **Save debug log** button. Put the error message in your issue
and keep the log in case we ask for it. Don't post the log publicly: it
holds your X3's hardware address.

## From your SD card

### Stock Xteink firmware

If your X3 runs its original Xteink software — including units that don't
connect over USB, or when using Safari, Firefox, or a phone with a card reader:

1. Open [readnewt.com/install](https://readnewt.com/install/), choose
   **Xteink X3**, expand **Install from your SD card**, and click
   **Download Newt** to save `update.bin` (or download `newt.bin` from the
   latest stable release for the X3 on
   [GitHub Releases](https://github.com/VargasDevelopment/newt/releases) — skip
   releases marked **Pre-release**; if Latest is an A4-only release, pick the
   newest stable release that lists `newt.bin` —
   and rename it to `update.bin`). If your browser saves it as
   `update (1).bin`, rename it to `update.bin`.
2. Charge your X3 first, unplug any USB cable, and turn your X3 completely off
   (hold Power until it shuts down).
3. Remove your X3's microSD card, copy `update.bin` to the top level of the
   card (not inside any folder), safely eject the card, and put it back in your
   X3. Your books stay on the card.
4. Hold **Power** and the **left-side button** together for about 5 seconds
   until `Updating...` appears at the top of the screen, then let go.
5. Wait about 20 seconds without pressing buttons or removing the card. Your X3
   shows `Update completed / automatic restart in progress`, then restarts into
   Newt.
6. Next time you power your X3 off and connect its card to a computer, delete
   `update.bin` and safely eject the card so you do not start an install by
   mistake later.

Your original firmware stays in the X3's spare slot. To switch back, open
**Settings → Restart into the other firmware**. Verified on an Xteink X3
running stock v5.2.13; other stock versions may behave differently.

- **Nothing happened (your X3 started its original home screen):** check that
  the file is named exactly `update.bin` at the top level of the card, unplug
  USB, power the X3 completely off, and hold Power and the left-side button for
  about 5 seconds. Stock firmware expects a FAT32 card with an MBR partition
  table (how most microSD cards up to 32 GB ship) — do not reformat your card
  just to try the first time. Some stock X3 versions may not support this
  shortcut.
- **`Unable to load update.bin from the SD root directory`:** your X3 may not
  have read the card or found `update.bin` at the top level. Power your X3
  completely off, remove and re-insert the card, check the filename and
  location, and confirm the card is FAT32 (MBR).
- **`Error: 9`:** `update.bin` may be incomplete or unreadable (for example, if
  the card was removed before copying finished). In simulator tests of stock
  v5.2.13, an incomplete file returned to stock without switching slots; other
  stock versions and real hardware may differ. Wait for your X3 to finish
  returning to its stock home screen, unplug USB, and power it completely off
  before removing the card. Delete `update.bin`, download a fresh copy, copy it
  to the top level of the card, wait for copying to finish, safely eject the
  card, put it back in your X3, and try again.
- **Power cut or battery died during `Updating...`:** in simulator tests of
  stock v5.2.13, an interrupted install returned to stock without switching
  slots; other stock versions and real hardware may differ. Charge your X3,
  unplug USB, power it completely off, and repeat Step 4.

### Already running CrossPoint or CrossInk

1. Download `newt.bin` from the latest stable release for the X3 on
   [GitHub Releases](https://github.com/VargasDevelopment/newt/releases) (skip
   releases marked **Pre-release**; if Latest is an A4-only release, pick the
   newest stable release that lists `newt.bin`;
   or use **Already running CrossPoint or CrossInk?** after choosing **Xteink X3**
   on [readnewt.com/install](https://readnewt.com/install/)).
2. Power your X3 off, remove the card, copy `newt.bin` to it, safely eject the
   card, and put it back in your X3.
3. On the X3, open Settings → System → SD Card Firmware Update, and pick
   `newt.bin`.

Copy EPUB books anywhere on the card.

## Updates

- **Over Wi-Fi:** save your network in Settings, Wi-Fi. Then open Settings,
  Update, and pick Check GitHub for updates. Newt downloads the update to the
  card, then offers it to install. If an older X3 build (v0.14.1 or earlier)
  finds no update while an A4-only release is Latest, update once from the card
  below.
- **From the card:** copy `newt.bin` and `newt.manifest` from the latest
  stable release for the X3 on
  [GitHub Releases](https://github.com/VargasDevelopment/newt/releases) (skip
  releases marked **Pre-release**; if Latest is an A4-only release, pick the
  newest stable release that lists `newt.bin`)
  to the `Newt/Update` folder on the card.
  Create the folder if needed. Then open Settings, Update.

Your books, reading progress and settings stay as they are. Reading never
needs Wi-Fi.

## Going back

Your old firmware stays in the spare slot until Newt's first update. An
update installs into that slot, so it replaces your old firmware (Newt asks
first). To go back after that, you need your old firmware's `.bin` file, so
get it before you update.

- **Restart into your other firmware** (while it is still installed): Settings, Restart into (its name).
  Newt stays in its own slot. If that firmware updates itself, it replaces
  Newt. Install Newt again the same way.
- **Install another firmware:** on the install page, click **Install another
  firmware** and pick its `.bin` file. Or copy the file to the `Newt/Update`
  folder on the card. If it isn't there, create `Newt/Update`.
  Then open Settings, Update, and pick it. It replaces
  the spare; Newt stays in its own slot.
- **Come back to Newt** from another firmware the same way you installed it.

## If the page refuses

- **"This X3 is set up differently":** its storage layout is not the X3's
  usual one, which some other installers write. SD card installation is not
  tested on that layout either, so the page does not recommend it.
- **"Your X3 is in the middle of a change":** restart it, wait for its home
  screen, then try again.

Something else wrong? [Open an issue](https://github.com/VargasDevelopment/newt/issues).
