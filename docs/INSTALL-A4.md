<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="newt-wordmark-dark.png">
    <img src="newt-wordmark-light.png" alt="Newt" width="347">
  </picture>
</p>

# Install Newt on your A4

Newt is firmware for the EEGO A4. It replaces the firmware on your A4.
Your books on the card stay as they are. So do your A4's storage layout,
identity, calibration and power settings: the install writes only Newt and
the record of which firmware starts.

If you want to keep your current firmware, [back up your A4](#back-up-your-a4)
first. Newt can't restore it for you.

## With the install page

You need a computer with Chrome or Edge, and a USB cable that carries data.

1. Open the install page:
   [readnewt.com/install](https://readnewt.com/install/) and choose
   **EEGO A4**.
2. Connect your A4 and wake it. Click **Install Newt**.
3. Pick your A4 in the list. It shows as "USB JTAG/serial debug unit".
4. The page checks your A4 and shows what stays and what is replaced. Click
   **Install**.
5. Keep the cable on until the page says **Done**.

Safari, Firefox and phones can't connect over USB. The A4 has no SD card
install. If something stops over USB, the page says whether your A4 changed.

**On Linux**, if Chrome sees your A4 but can't open it, add yourself to the
group that owns the serial port (usually `dialout`, or `uucp` on Arch), then
log out and back in.

**To report a problem**, open the page as
[readnewt.com/install/?debug](https://readnewt.com/install/?debug).
It adds a **Save debug log** button. Put the error message in your issue
and keep the log in case we ask for it. Don't post the log publicly: it
holds your A4's hardware address.

## While reading

While reading, tap the left side of the page to go back a page or the right
side to go forward. You can also turn pages with the two side buttons. Tap the
center of the page to open the Reading menu, then tap **Reading settings** to
change the font, text size, or orientation.

## Back up your A4

A backup is a copy of everything in your A4's memory (16 MB). Make it before
you install if you might want your current firmware again. You need Python and
[esptool](https://docs.espressif.com/projects/esptool/).

1. Connect your A4 and wake it.
2. Run:

   ```sh
   esptool --chip esp32s3 read-flash 0 0x1000000 a4-backup.bin
   ```

3. Check that `a4-backup.bin` is exactly 16,777,216 bytes. Keep it somewhere
   safe.

**Keep the backup private.** It holds your A4's own identity key. Don't
upload it or share it.

## Updates

- **Over Wi-Fi:** save your network in Settings, Wi-Fi. Then open Settings,
  Update, and pick Check for updates. Newt downloads the update to the
  card, then offers it to install.
- **From the card:** download `newt-eego-a4.bin` and `newt-eego-a4.manifest`
  from the latest stable release for the A4 on
  [GitHub Releases](https://github.com/VargasDevelopment/newt/releases) (skip
  releases marked **Pre-release**; if Latest is an X3-only release, pick the
  newest stable release that lists `newt-eego-a4.bin`), and rename them to
  `newt.bin` and `newt.manifest`.
  Copy both to the `Newt/Update` folder on the card. Create the folder if
  needed. Then open Settings, Update.

Your books, reading progress and settings stay as they are. Reading never
needs Wi-Fi.

Newt's first update writes over the firmware you were running before you
installed Newt, such as EEGO's firmware or CrossPoint.

## If the page refuses

- **"This looks like an X3, not an A4":** you picked the wrong reader. Click
  **Install on your X3**.
- **"Your A4 is in the middle of a change":** restart it, wait for its home
  screen, then try again.
- **"This A4 is set up differently":** the page didn't recognize its storage
  layout, so nothing was written.
  [Open an issue](https://github.com/VargasDevelopment/newt/issues) with the
  error message, and keep the debug log in case we ask for it.

Something else wrong? [Open an issue](https://github.com/VargasDevelopment/newt/issues).
