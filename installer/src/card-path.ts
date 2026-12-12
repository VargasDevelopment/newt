// The Xteink X3's SD card install: its stock firmware's update.bin shortcut,
// or CrossPoint and CrossInk's own SD card update. Every word here is about the
// X3's stock firmware, so it is the X3's install section (device-presentation.ts),
// not copy any other device shares.
import { type Child, h, svgEl } from './dom.ts';
import type { NewtOffer } from './offer.ts';

export const DOWNLOAD_READY_ANNOUNCEMENT = 'Download Newt is ready.';
export const DOWNLOAD_FAILED = "Couldn't prepare your download. Refresh this page to try again.";
const DOWNLOAD_LOADING = 'Preparing your download…';
const CONCIERGE_CARD_NOTE =
  "You'll make your selections on your Newt instead. Installing from the SD card doesn't automatically apply your choices from this page.";

// Original monochrome diagram of the Xteink X3 showing the Power button
// (top-right edge) and the left-side button (upper-left edge), distinct from
// the Reset button on the top edge.
function buttonDiagram(): SVGSVGElement {
  return svgEl(
    'svg',
    {
      class: 'x3-diagram',
      viewBox: '0 0 256 176',
      width: '256',
      height: '176',
      role: 'img',
      'aria-label': 'Diagram of the Xteink X3 showing the Power button on the top-right edge and the left-side button on the left edge.',
    },
    // Device body
    svgEl('rect', { class: 'x3-body', x: '90', y: '30', width: '84', height: '132', rx: '9' }),
    // Screen area
    svgEl('rect', { class: 'x3-screen', x: '97', y: '39', width: '70', height: '101', rx: '2' }),
    // Subtle top pill where "Updating..." appears
    svgEl('rect', { class: 'x3-pill', x: '115', y: '44', width: '34', height: '7', rx: '2' }),
    // Front bottom button bars (subtle reference for front-facing orientation)
    svgEl('rect', { class: 'x3-front-btn', x: '100', y: '148', width: '28', height: '5', rx: '2' }),
    svgEl('rect', { class: 'x3-front-btn', x: '136', y: '148', width: '28', height: '5', rx: '2' }),
    // Right-side button (unpressed, shown quietly for left/right orientation)
    svgEl('rect', { class: 'x3-side-muted', x: '174', y: '56', width: '4', height: '24', rx: '1.5' }),
    // Highlighted: Power button on top-right edge
    svgEl('rect', { class: 'x3-btn-hold', x: '144', y: '25', width: '18', height: '5', rx: '1.5' }),
    // Highlighted: Left-side button (Up) on left edge
    svgEl('rect', { class: 'x3-btn-hold', x: '85', y: '56', width: '5', height: '26', rx: '1.5' }),
    // Leader line + label for Power
    svgEl('path', { class: 'x3-leader', d: 'M153 23 V13 H178' }),
    svgEl('circle', { class: 'x3-dot', cx: '153', cy: '23', r: '2' }),
    svgEl('text', { class: 'x3-label', x: '183', y: '17', 'text-anchor': 'start' }, 'Power'),
    // Leader line + label for Left-side button
    svgEl('path', { class: 'x3-leader', d: 'M82 69 H70' }),
    svgEl('circle', { class: 'x3-dot', cx: '82', cy: '69', r: '2' }),
    svgEl('text', { class: 'x3-label', x: '65', y: '66', 'text-anchor': 'end' }, 'Left-side'),
    svgEl('text', { class: 'x3-label', x: '65', y: '80', 'text-anchor': 'end' }, 'button'),
  );
}

function cardDownload(newt: NewtOffer): HTMLElement {
  if (newt.status === 'loading') {
    return h('div', { class: 'card-download' }, h('p', { class: 'quiet card-status' }, DOWNLOAD_LOADING));
  }
  if (newt.status === 'failed') {
    return h('div', { class: 'card-download' }, h('p', { class: 'card-download-error' }, DOWNLOAD_FAILED));
  }
  const fileDetails = h(
    'details',
    { class: 'details file-details' },
    h('summary', { id: 'file-details-summary' }, 'File details'),
    h('p', {}, 'Same verified release file as the USB installer.'),
    h('p', {}, `Size: ${newt.size.toLocaleString('en-US')} bytes`),
    h('p', {}, 'SHA-256: ', h('code', {}, newt.sha256)),
  );
  return h(
    'div',
    { class: 'card-download' },
    h(
      'div',
      { class: 'card-download-row' },
      h('a', { class: 'button secondary', href: newt.downloadUrl, download: 'update.bin' }, 'Download Newt'),
      h('p', { class: 'quiet card-meta' }, `${newt.name} · `, h('code', {}, 'update.bin')),
    ),
    fileDetails,
  );
}

function troubleshootItem(title: string, ...body: Child[]): HTMLElement {
  return h('div', { class: 'troubleshoot-item' }, h('p', { class: 'troubleshoot-title' }, title), h('p', {}, ...body));
}

// The fallback for USB-locked X3s and browsers without Web Serial.
export function x3CardPath(open: boolean, newt: NewtOffer, options: { readonly concierge?: boolean } = {}): HTMLElement {
  const ready = newt.status === 'ready';
  const step4 = h(
    'li',
    { class: 'card-step-buttons' },
    h(
      'div',
      { class: 'card-step-text' },
      'Hold ',
      h('strong', {}, 'Power'),
      ' and the ',
      h('strong', {}, 'left-side button'),
      ' together for about 5 seconds until ',
      h('code', {}, 'Updating...'),
      ' appears at the top of the screen, then let go.',
    ),
    buttonDiagram(),
  );

  const troubleshooting = h(
    'details',
    { class: 'details card-troubleshoot' },
    h('summary', { id: 'card-troubleshoot-summary' }, 'If something went wrong'),
    troubleshootItem(
      'Nothing happened (your X3 started its original home screen)',
      'Check that the file is named exactly ',
      h('code', {}, 'update.bin'),
      ' (not ',
      h('code', {}, 'update (1).bin'),
      ' or ',
      h('code', {}, 'newt.bin'),
      ') at the top level of the card, unplug USB, power your X3 completely off, and hold Power and the left-side button for about 5 seconds. Stock firmware expects a standard FAT32 card with an MBR partition table (how most microSD cards up to 32 GB ship) — do not reformat your card just to try the first time. Some stock X3 versions may not support this shortcut.',
    ),
    troubleshootItem(
      'Screen says Unable to load update.bin from the SD root directory',
      'Your X3 may not have read the card or found ',
      h('code', {}, 'update.bin'),
      ' at the top level. Power your X3 completely off, remove and re-insert the card, check the filename and location, and confirm the card is FAT32 (MBR).',
    ),
    troubleshootItem(
      'Screen shows Error: 9',
      'The ',
      h('code', {}, 'update.bin'),
      ' file may be incomplete or unreadable — for example, if the card was removed before copying finished. In simulator tests of stock v5.2.13, an incomplete file returned to stock without switching slots; other stock versions and real hardware may differ. Wait for your X3 to finish returning to its stock home screen, unplug USB, and power it completely off before removing the card. Delete ',
      h('code', {}, 'update.bin'),
      ', download a fresh copy, copy it to the top level of the card, wait for copying to finish, safely eject the card, put it back in, and try again.',
    ),
    troubleshootItem(
      'Power cut or battery died during Updating...',
      'In simulator tests of stock v5.2.13, an interrupted install returned to stock without switching slots; other stock versions and real hardware may differ. Charge your X3, unplug USB, power it completely off, and repeat Step 4.',
    ),
    troubleshootItem(
      'Updating Newt later replaces the spare firmware',
      'The first time you later update Newt (over Wi-Fi or from ',
      h('code', {}, '/Newt/Update/'),
      '), Newt installs into the spare slot and replaces your original Xteink firmware — Newt asks before doing this. To go back to stock after a Newt update, you will need a stock ',
      h('code', {}, '.bin'),
      ' file in ',
      h('code', {}, '/Newt/Update/'),
      '.',
    ),
  );

  const otherFirmware =
    ready
      ? h(
          'details',
          { class: 'details card-other-fw' },
          h('summary', { id: 'card-other-fw-summary' }, 'Already running CrossPoint or CrossInk?'),
          h(
            'ol',
            {},
            h('li', {}, h('a', { href: newt.downloadUrl, download: 'newt.bin' }, 'Download newt.bin'), '.'),
            h('li', {}, 'Power your X3 off, remove the card, copy ', h('code', {}, 'newt.bin'), ' to it, safely eject the card, and put it back in your X3.'),
            h('li', {}, 'On your X3, open Settings → System → SD Card Firmware Update, and pick ', h('code', {}, 'newt.bin'), '.'),
          ),
          h('p', { class: 'quiet' }, 'Only for readers who already run CrossPoint or CrossInk. Stock X3 readers do not need either.'),
        )
      : null;

  const details = h(
    'details',
    { class: 'card-path' },
    h('summary', { id: 'card-path-summary' }, 'Install from your SD card'),
    h(
      'p',
      {},
      "For an X3 running its original Xteink software — including units that don't connect over USB, or when using Safari, Firefox, or a phone with a card reader.",
    ),
    options.concierge ? h('p', { class: 'quiet card-concierge-note' }, CONCIERGE_CARD_NOTE) : null,
    cardDownload(newt),
    ready
      ? h(
          'ol',
          { class: 'card-steps' },
          h(
            'li',
            {},
            'Download ',
            h('code', {}, 'update.bin'),
            ' above. If your browser saves it as ',
            h('code', {}, 'update (1).bin'),
            ', rename it to ',
            h('code', {}, 'update.bin'),
            '.',
          ),
          h('li', {}, 'Charge your X3 first, unplug any USB cable, and turn your X3 completely off (hold Power until it shuts down).'),
          h(
            'li',
            {},
            "Remove your X3's microSD card, copy ",
            h('code', {}, 'update.bin'),
            ' to the top level of the card (not inside any folder), safely eject the card, and put it back in your X3. Your books stay on the card.',
          ),
          step4,
          h(
            'li',
            {},
            'Wait about 20 seconds without pressing buttons or removing the card. Your X3 will show ',
            h('code', {}, 'Update completed / automatic restart in progress'),
            ', then restart into Newt.',
          ),
          h('li', {}, 'Next time you power your X3 off and connect its card to a computer, delete ', h('code', {}, 'update.bin'), ' and safely eject the card so you do not start an install by mistake later.'),
        )
      : null,
    ready
      ? h(
          'p',
          { class: 'quiet' },
          "Your original firmware stays in the X3's spare slot. To switch back, open Settings → Restart into the other firmware. Verified on an Xteink X3 running stock v5.2.13; other stock versions may behave differently.",
        )
      : null,
    ready ? troubleshooting : null,
    otherFirmware,
  );
  details.open = open;
  return details;
}
