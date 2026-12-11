// Every screen's words and layout. The page (main.ts) and the screenshot
// gallery (gallery.ts) both render through here, so they cannot drift.
import { firmwareName, type FileProblem } from './image.ts';
import type { NewtOffer } from './offer.ts';
import { FLASH_BYTES, type Problem, type Screen, type Survey, X3_CHIP } from './session.ts';
import { TaskFeedback, taskStage } from './task-feedback.ts';
import { settings } from './settings-contract.ts';
import { changeHref, type Choices, type Ending, type Results, type Saved, type SetupScreen, sent } from './setup.ts';
import { UNKNOWN_FIRMWARE } from './slots.ts';
// Cut from the approved brand source by tools/make-install-wordmark.py.
import wordmark from './newt-wordmark.png';

export interface Actions {
  installNewt(): void;
  chooseOther(): void;
  pickFile(file: File): void;
  installChosen(): void;
  next(): void;
  install(): void;
  cancel(): void;
  restart(): void;
  retry(): void;
  sendChoices(): void;
  showSend(): void;
  showInstall(): void;
  sendSetup(): void;
  cancelSetup(): void;
  join(name: string, password: string): void;
  skipWifi(): void;
}

// The reader's choices from readnewt.com/choose, checked against the contract.
export interface Concierge {
  readonly choices: Choices;
}

// What the start screen knows about the page's own newt.bin.
export type { NewtOffer } from './offer.ts';

export const NEWT_BIN_URL = 'firmware/newt.bin';
const SVG_NS = 'http://www.w3.org/2000/svg';
const USB_FALLBACK_HINT = "Can't connect your X3? You may be able to install Newt from your SD card instead.";
const DOWNLOAD_LOADING = 'Preparing your download…';
const DOWNLOAD_READY_ANNOUNCEMENT = 'Download Newt is ready.';
const DOWNLOAD_FAILED = "Couldn't prepare your download. Refresh this page to try again.";
const CONCIERGE_CARD_NOTE =
  "You'll make your selections on your Newt instead. Installing from the SD card doesn't automatically apply your choices from this page.";
const CROSSPOINT_URL = 'https://github.com/crosspoint-reader/crosspoint-reader/releases';
const CROSSINK_URL = 'https://github.com/uxjulia/CrossInk/releases';
const REPO_URL = 'https://github.com/VargasDevelopment/newt';
const GUIDE_URL = `${REPO_URL}/blob/main/docs/INSTALL.md`;

type Child = Node | string | null | false;

function h<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Partial<Record<'class' | 'href' | 'role' | 'aria-label' | 'aria-live' | 'download' | 'target' | 'rel' | 'src' | 'alt' | 'width' | 'height' | 'for' | 'id', string>> = {},
  ...children: Child[]
): HTMLElementTagNameMap[K] {
  const element = document.createElement(tag);
  for (const [name, value] of Object.entries(props)) element.setAttribute(name, value);
  for (const child of children) if (child) element.append(child);
  return element;
}

function button(label: string, onClick: () => void, kind: 'primary' | 'secondary' = 'primary'): HTMLButtonElement {
  const element = h('button', { class: `button ${kind}` }, label);
  element.type = 'button';
  element.addEventListener('click', onClick);
  return element;
}

function link(label: string, href: string): HTMLAnchorElement {
  return h('a', { href, target: '_blank', rel: 'noopener' }, label);
}

function buttons(...children: Child[]): HTMLElement {
  return h('div', { class: 'buttons' }, ...children);
}

function svgEl<K extends keyof SVGElementTagNameMap>(
  tag: K,
  props: Record<string, string> = {},
  ...children: Child[]
): SVGElementTagNameMap[K] {
  const element = (
    typeof document.createElementNS === 'function' ? document.createElementNS(SVG_NS, tag) : document.createElement(tag)
  ) as SVGElementTagNameMap[K];
  for (const [name, value] of Object.entries(props)) element.setAttribute(name, value);
  for (const child of children) if (child) element.append(child);
  return element;
}

// Original monochrome diagram of the Xteink X3 showing the Power button
// (top-right edge) and the left-side button (upper-left edge), distinct from
// the Reset button on the top edge.
function x3ButtonDiagram(): SVGSVGElement {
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
function cardPath(open: boolean, newt: NewtOffer, options: { readonly concierge?: boolean } = {}): HTMLElement {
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
    x3ButtonDiagram(),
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

function slotRow(label: string, name: string, note?: string): HTMLElement {
  return h('div', { class: 'slot' }, h('div', { class: 'slot-label' }, label), h('div', { class: 'slot-name' }, name), note ? h('div', { class: 'slot-note' }, note) : null);
}

function runningName({ plan }: Survey): string {
  return firmwareName(plan.images[plan.running]);
}

function spareName({ plan }: Survey): string {
  return firmwareName(plan.images[plan.target]);
}

// What a failed install did to the firmware the spare held; null when it held none. It names no
// old firmware: the same image may have been written again, and some have no name.
export function spareNote(code: 'write-stopped' | 'check-failed' | 'not-selected', { firmware, plan }: Survey): string | null {
  const { kind } = plan.images[plan.target];
  if (kind === 'empty' || kind === 'invalid') return null;
  switch (code) {
    case 'write-stopped':
      return "The spare's old firmware may be damaged or gone.";
    case 'check-failed':
      return "The spare's old firmware was written over.";
    case 'not-selected':
      return `The spare now holds ${firmware.name}, written over its old firmware.`;
  }
}

function spareNoteLine(problem: Extract<Problem, { code: 'write-stopped' | 'check-failed' | 'not-selected' }>): Child {
  const note = spareNote(problem.code, problem.survey);
  return note && h('p', {}, note);
}

// A title, with any firmware name in it kept on one line ("0.1.0-alpha.11" never breaks at its hyphen).
function page(title: string | [before: string, name: string, after: string], ...children: Child[]): HTMLElement {
  const heading = typeof title === 'string' ? h('h1', {}, title) : h('h1', {}, title[0], h('span', { class: 'name' }, title[1]), title[2]);
  return h('section', { class: 'screen' }, heading, ...children);
}

// The line class "outcome" marks says where the problem leaves the X3: the
// strongest line on the screen (style.css).
const UNCHANGED = 'Nothing on your X3 changed.';

const FILE_PROBLEMS: Record<FileProblem, [title: string, body: string]> = {
  'not-firmware': ["That file isn't X3 firmware", 'Pick a .bin file made for the Xteink X3.'],
  'too-large': ['That file is too big', "It doesn't fit in the X3's spare."],
  damaged: ['That file is damaged', 'Download it again and pick the new copy.'],
  'other-device-newt': ['This Newt file is for another reader', 'Pick a file made for the Xteink X3.'],
  'extra-data': ['That file holds more than one app', 'Pick the firmware file itself, not a full flash image.'],
};

// Desktop Linux, where using a serial port takes membership of a group
// (docs/INSTALL.md). Browsers freeze this part of the user agent; ChromeOS
// ("X11; CrOS") and Android ("Linux; Android") name themselves instead.
export function desktopLinux(userAgent: string): boolean {
  return /\(X11; Linux\b/.test(userAgent);
}

// Keep troubleshooting details collapsed by default.
function errorDetails(detail: string | undefined): Child {
  return detail !== undefined && h('details', { class: 'details' }, h('summary', {}, 'Details'), h('p', {}, detail));
}

// A command to copy: its own line, never wrapped.
function command(label: string, text: string): HTMLElement {
  return h('div', { class: 'command' }, label, h('code', {}, text));
}

// The browser can't say why a port would not open, so Linux gets the likely
// causes, the one only Linux has first.
function linuxPortHelp(): Child[] {
  return [
    h('p', {}, "The browser couldn't open your X3's port. On Linux, try these:"),
    h(
      'ol',
      {},
      h(
        'li',
        {},
        'Add yourself to the group that can use serial ports, then log out and back in:',
        command('Debian, Ubuntu, Fedora and similar:', 'sudo usermod -aG dialout $USER'),
        command('Arch and similar:', 'sudo usermod -aG uucp $USER'),
      ),
      h('li', {}, 'Close other tabs or apps that use your X3.'),
      h('li', {}, 'Reconnect the cable and wake your X3.'),
    ),
  ];
}

// `linux`: desktopLinux.
function problemPage(problem: Problem, actions: Actions, newt: NewtOffer, linux: boolean, concierge: boolean): HTMLElement {
  const again = buttons(button('Start over', actions.restart));
  switch (problem.code) {
    case 'not-found':
      return page(
        'No X3 picked',
        h('p', {}, "If your X3 wasn't in the list:"),
        h('ol', {}, h('li', {}, 'Use a cable that carries data. Some cables only charge.'), h('li', {}, 'Wake the X3 and keep it on.'), h('li', {}, 'Try again.')),
        buttons(button('Try again', actions.retry), button('Start over', actions.restart, 'secondary')),
        h('p', { class: 'quiet card-hint' }, USB_FALLBACK_HINT),
        cardPath(false, newt, { concierge }),
      );
    case 'no-connection':
      return page(
        "Couldn't talk to your X3",
        ...(linux && !problem.portOpened ? linuxPortHelp() : [h('p', {}, 'Close other tabs or apps that use it, reconnect the cable, then try again.')]),
        h('p', { class: 'outcome' }, UNCHANGED),
        buttons(button('Try again', actions.retry), button('Start over', actions.restart, 'secondary')),
        errorDetails(problem.detail),
        h('p', { class: 'quiet card-hint' }, USB_FALLBACK_HINT),
        cardPath(false, newt, { concierge }),
      );
    case 'not-x3':
      return page("This isn't an X3", h('p', {}, "The connected device isn't an Xteink X3, so nothing was written."), again);
    case 'flash-size-unverified': {
      const { detectedBytes } = problem;
      const mib = 1024 * 1024;
      const expected = `${FLASH_BYTES / mib} MiB`;
      const detected = detectedBytes === null ? 'unavailable' : `${detectedBytes / mib} MiB`;
      return page(
        "Couldn't verify device storage.",
        h('p', {}, detectedBytes === null
          ? "Newt couldn't determine how much flash storage your X3 has."
          : "The connected device reported a different flash storage size than this installer expects for an X3."),
        h('p', { class: 'outcome' }, 'To avoid an unsafe installation, nothing has been written to your device.'),
        h('p', {}, detectedBytes === null
          ? 'Reconnect your X3 and try again.'
          : 'Check that you selected your X3 and try again.'),
        buttons(button('Try again', actions.retry), button('Start over', actions.restart, 'secondary')),
        errorDetails(`Chip: ${X3_CHIP}. Flash storage: ${detected}. Expected: ${expected}.`),
      );
    }
    case 'newt-file':
      return page("Newt's file didn't load", h('p', {}, 'Reload this page and try again.'), h('p', { class: 'outcome' }, UNCHANGED), again);
    case 'bad-file': {
      const [title, body] = FILE_PROBLEMS[problem.problem];
      return page(title, h('p', {}, body), h('p', { class: 'outcome' }, UNCHANGED), again);
    }
    case 'refused':
      if (problem.reason === 'unknown-layout')
        return page(
          'This X3 is set up differently',
          h('p', {}, "Its storage layout isn't one this page knows, so it won't write anything."),
          h('p', { class: 'outcome' }, UNCHANGED),
          again,
          // Newt's Update and Restart into are unproven on this layout (installer/README.md, "Known tables").
          // Do not recommend SD card installation on a positively identified unqualified partition layout.
          h('p', { class: 'quiet' }, "SD card installation isn't tested on this storage layout either."),
        );
      if (problem.reason === 'changing')
        return page('Your X3 is in the middle of a change', h('p', {}, 'Restart it and wait for its home screen, then try again.'), h('p', { class: 'outcome' }, UNCHANGED), again);
      if (problem.reason === 'kept-damaged')
        return page(
          "Your X3's firmware didn't pass its check",
          h('p', {}, "The firmware set to start is damaged, so your X3 may really start the one in its spare. This page won't write anything."),
          h('p', { class: 'outcome' }, UNCHANGED),
          again,
        );
      if (problem.reason === 'sequence-exhausted')
        return page("This page can't switch your X3", h('p', {}, "Its record of which firmware starts can't count any higher, so this page won't write anything."), h('p', { class: 'outcome' }, UNCHANGED), again);
      return page(
        "Can't tell what your X3 runs",
        h('p', {}, "So this page won't write anything. Restart your X3, wait for its home screen, and try again."),
        h('p', { class: 'outcome' }, UNCHANGED),
        again,
        cardPath(false, newt, { concierge }),
      );
    case 'write-stopped':
      return page('Writing stopped', h('p', { class: 'outcome' }, `Your X3 still starts ${runningName(problem.survey)}. Check the cable and try again.`), spareNoteLine(problem), again);
    case 'check-failed':
      return page('The check failed', h('p', { class: 'outcome' }, `What was written couldn't be verified, so it won't be used. Your X3 still starts ${runningName(problem.survey)}.`), spareNoteLine(problem), again);
    case 'not-selected':
      return page(['', problem.survey.firmware.name, " wasn't set to start"], h('p', { class: 'outcome' }, `Your X3 still starts ${runningName(problem.survey)}. Try again.`), spareNoteLine(problem), again);
    case 'unconfirmed':
      return page(
        "Couldn't confirm the last step",
        h('p', { class: 'outcome' }, `Your X3 will start either ${problem.survey.firmware.name} or ${runningName(problem.survey)}. Both are complete.`),
        h('p', {}, 'Reconnect the cable and run the install again to check what is running.'),
        again,
      );
  }
}

// The words for a chosen value: a choice's label, or a set of switches.
function chosenLabel(choices: Choices, id: (typeof settings)[number]['id']): string {
  const setting = settings.find((each) => each.id === id);
  const value: string | readonly string[] | undefined = choices[id];
  if (!setting || value === undefined) return '';
  if (id === 'wifi') return 'Set up after install';
  const label = (choice: string) => setting.choices.find((each) => each.id === choice)?.label ?? choice;
  if (typeof value === 'string') return label(value);
  return value.length ? value.map(label).join(', ') : 'All off';
}

const SAVED_WORDS: Record<Saved | 'skipped', string> = { saved: 'Saved', 'not-saved': 'Not saved', 'not-confirmed': 'Not confirmed', skipped: 'Skipped' };

// One row per choice sent: its name, its value, and what Newt said.
function resultRows(choices: Choices, results: Results | undefined): HTMLElement {
  const ids: (keyof Results)[] = [...sent(choices), ...(choices.wifi ? ['wifi' as const] : [])];
  return h(
    'ul',
    { class: 'choices', 'aria-live': results ? 'polite' : 'off' },
    ...ids.map((id) => {
      const result = results?.[id];
      return h(
        'li',
        { class: result === 'saved' ? 'is-saved' : '' },
        h('span', {}, settings.find((each) => each.id === id)?.name ?? id),
        h('span', { class: 'choice-value' }, chosenLabel(choices, id)),
        results ? h('span', { class: 'choice-result' }, result ? SAVED_WORDS[result] : 'Waiting…') : null,
      );
    }),
  );
}

// The start, when the reader comes from readnewt.com/choose with choices.
function conciergeStart(concierge: Concierge, actions: Actions, newt: NewtOffer): HTMLElement {
  return page(
    'Install Newt with your choices',
    h('p', { class: 'lead' }, 'Newt installs beside the firmware you have now. Then your X3 asks to use these choices. Press Allow on it.'),
    resultRows(concierge.choices, undefined),
    h('p', { class: 'quiet' }, h('a', { href: changeHref(concierge.choices) }, 'Change your choices'), '. Your books and card stay as they are.'),
    h(
      'ol',
      { class: 'steps' },
      h('li', {}, 'Connect your X3 to this computer with its cable, and wake it.'),
      h('li', {}, 'Click Install Newt, then pick your X3 from the list.'),
      h('li', {}, 'Keep the cable connected until your X3 finishes saving.'),
    ),
    buttons(button('Install Newt', actions.installNewt), button('Send to my Newt', actions.showSend, 'secondary')),
    h('p', { class: 'quiet' }, newt.status === 'ready' ? newt.name : newt.status === 'loading' ? 'Loading Newt…' : ''),
    h('p', { class: 'quiet' }, 'Newt already on your X3? Send to my Newt sends only your choices, and installs nothing.'),
    cardPath(false, newt, { concierge: true }),
  );
}

// The returning reader's start: the choices go to the Newt the X3 runs now.
// Newt takes them only while its Quick start is open (computer_setup.rs).
function sendStart(concierge: Concierge, actions: Actions, setupCancelled: boolean): HTMLElement {
  return page(
    'Send your choices to your Newt',
    h('p', { class: 'lead' }, 'Nothing is reinstalled. Your books, your place and your other settings stay as they are.'),
    setupCancelled ? h('p', { class: 'outcome' }, DISMISS_SETUP_PROMPT) : null,
    resultRows(concierge.choices, undefined),
    h('p', { class: 'quiet' }, h('a', { href: changeHref(concierge.choices) }, 'Change your choices'), '.'),
    h(
      'ol',
      { class: 'steps' },
      h('li', {}, 'On your X3, open Settings, then Quick start.'),
      h('li', {}, 'Connect your X3 to this computer with its cable.'),
      h('li', {}, 'Click Send choices, then pick your X3 from the list.'),
      h('li', {}, 'Press Allow on your X3.'),
    ),
    buttons(button('Send choices', actions.sendSetup), button('Install Newt instead', actions.showInstall, 'secondary')),
    h('p', { class: 'quiet' }, QUICK_START_ONLY),
  );
}

const INSTALLED = 'Newt is installed. You can unplug your X3.';
const QUICK_START_ONLY = 'Your X3 takes choices only while Quick start is open.';
const FINISH_QUICK_START = 'Once your X3 shows Saved, follow Next through Quick start.';
// HWCDC cannot detect port close, so a cancelled wait can leave a prompt open on the X3.
const DISMISS_SETUP_PROMPT = 'If your X3 already shows “Set up from your computer?”, choose Not now on your X3 before trying again.';
const DISMISS_WIFI_PROMPT = 'If your X3 already shows “Set up Wi-Fi from your computer?”, choose Not now on your X3 before trying again.';
const SETUP_REPLY_STATUS = {
  silent: 'Your X3 hasn’t answered yet.',
  asking: 'Waiting for you to press Allow on your X3…',
};
const OPEN_QUICK_START = 'Wake your X3 and open Settings, then Quick start.';
const TITLES: Record<Exclude<Ending, 'incomplete'>, string> = {
  'not-now': 'Setup did not start',
  cancelled: 'Setup cancelled',
  'no-answer': "Your X3 didn't answer",
  lost: 'Your X3 stopped answering',
  'wifi-not-now': 'Wi-Fi not set up',
  'wifi-skipped': 'Wi-Fi not set up',
  'wifi-cancelled': 'Wi-Fi not set up',
  'wifi-unavailable': 'Wi-Fi setup is unavailable from this page',
};

// "Your choices are saved" needs at least one choice besides Wi-Fi, and Newt's
// word that every one of them saved. Wi-Fi has its own sentence.
function choicesSaved({ wifi: _, ...rest }: Results): boolean {
  const words = Object.values(rest);
  return words.length > 0 && words.every((result) => result === 'saved');
}

// What an ending says comes from Newt's word on each choice, Wi-Fi included,
// so it never contradicts the rows below it. Not confirmed is never called not saved.
export function endingWords(why: Ending, results: Results): [title: string, body: string] {
  const { wifi, ...rest } = results;
  const words = Object.values(rest);
  const unsaved = words.includes('not-saved');
  const unconfirmed = words.includes('not-confirmed');
  const title =
    why !== 'incomplete' ? TITLES[why] : unsaved || wifi === 'not-saved' ? "Some choices weren't saved" : "Some choices aren't confirmed";
  // The firmware can drop a reply even when a setting saved.
  if (words.length === 0 && wifi === undefined)
    return [
      title,
      why === 'not-now'
        ? 'Nothing was saved. You can choose all of this on your X3, in Settings and in Reading settings.'
        : 'Newt did not confirm your choices. Check them on your X3, in Settings and in Reading settings.',
    ];
  const body = [
    choicesSaved(results) ? 'Your choices are saved.' : null,
    unsaved ? "Change the ones not saved on your X3, in Settings and in Reading settings." : null,
      unconfirmed ? 'Check the ones not confirmed on your X3, in Settings and in Reading settings.' : null,
    wifi === 'not-confirmed' ? 'Check Wi-Fi in Settings on your X3.' : wifi !== undefined && wifi !== 'saved' ? 'You can set up Wi-Fi on your X3, in Settings.' : null,
  ];
  return [title, body.filter((sentence) => sentence !== null).join(' ')];
}

// `direct`: the choices went to a Newt that already ran, so nothing was installed.
function setupPage(screen: SetupScreen, choices: Choices, actions: Actions, direct: boolean): HTMLElement {
  switch (screen.kind) {
    case 'allow': {
      const cancel = button('Cancel', actions.cancelSetup, 'secondary');
      cancel.setAttribute('id', 'cancel-setup');
      cancel.disabled = Boolean(screen.cancelling);
      const silent = screen.reply === 'silent';
      const retry = silent ? button('Try again', actions.sendSetup) : null;
      if (retry) {
        retry.setAttribute('id', 'retry-setup');
        retry.disabled = cancel.disabled;
      }
      const status = screen.cancelling ? 'Cancelling…' : screen.reply ? SETUP_REPLY_STATUS[screen.reply] : 'Waiting for your X3…';
      return page(
        screen.wifi ? 'Press Allow on your X3 once more' : screen.reply === 'asking' ? 'Press Allow on your X3' : 'Set up your X3',
        h(
          'p',
          { class: 'lead' },
          screen.wifi
            ? 'Your X3 restarted to look for Wi-Fi. It asks “Set up Wi-Fi from your computer?” Each Allow covers one request.'
            : silent ? 'If your X3 already shows the setup prompt, press Allow to continue.'
            : 'When your X3 asks “Set up from your computer?”, press the second button along the bottom to Allow, or choose Not now to skip.',
        ),
        h('p', { class: 'status' }, status),
        silent ? h('ol', { class: 'steps' },
          h('li', {}, OPEN_QUICK_START),
          h('li', {}, 'Click Try again to send your choices.'),
        ) : null,
        h('p', { class: 'warn' }, 'Keep the cable on and this page open.'),
        screen.wifi ? null : h('p', {}, FINISH_QUICK_START),
        retry ? buttons(retry, cancel) : buttons(cancel),
      );
    }
    case 'saving':
      return page(
        'Saving your choices…',
        h('p', { class: 'lead' }, 'Newt saves each one, then reads it back.'),
        resultRows(choices, screen.results),
        h('p', { class: 'warn' }, 'Keep the cable on and this page open.'),
      );
    case 'networks': {
      const list = h('div', { class: 'networks', role: 'radiogroup' });
      // Nothing is picked for the reader: only after a wrong password is their own pick kept.
      screen.names.forEach((name, index) => {
        const input = h('input', { id: `net-${index}` });
        input.type = 'radio';
        input.name = 'network';
        input.value = name;
        input.checked = name === screen.failed;
        list.append(h('label', { class: 'network', for: `net-${index}` }, input, name));
      });
      const password = h('input', { id: 'password', class: 'password' });
      password.type = 'password';
      password.autocomplete = 'off';
      const picked = () => list.querySelector<HTMLInputElement>('input:checked');
      const join = button('Join', () => {
        const chosen = picked();
        if (chosen) actions.join(chosen.value, password.value);
      });
      join.disabled = picked() === null;
      list.addEventListener('change', () => (join.disabled = picked() === null));
      return page(
        'Choose your network',
        h('p', { class: 'lead' }, `${choicesSaved(screen.results) ? 'Your choices are saved. ' : ''}Newt joins once to test the network, then saves it.`),
        screen.failed ? h('p', { class: 'outcome' }, `The password didn't work for ${screen.failed}. Nothing else changed.`) : null,
        list,
        h('label', { class: 'field', for: 'password' }, 'Password'),
        password,
        buttons(join, button('Skip Wi-Fi', actions.skipWifi, 'secondary')),
        h('p', { class: 'quiet' }, 'The password goes to your X3 over the cable, and nowhere else.'),
      );
    }
    case 'joining':
      return page(['Checking ', screen.name, ' on your X3…'], h('p', { class: 'lead' }, 'Newt joins once to test it, then saves it.'), h('div', { class: 'spinner', role: 'status' }));
    case 'ended': {
      const anySent = Object.keys(screen.results).length > 0;
      const [title, body] = endingWords(screen.why, screen.results);
      const interrupted = screen.why === 'lost' || screen.why === 'no-answer' || screen.why === 'not-now' || screen.why === 'cancelled';
      const retry = interrupted || screen.why === 'incomplete' ||
        sent(choices).some((id) => screen.results[id] === 'not-saved' || screen.results[id] === 'not-confirmed');
      // A Newt outside Quick start answers Not now, and an older one may not answer at all.
      const unheard = direct && (screen.why === 'not-now' || screen.why === 'no-answer') && !anySent;
      const dismissPrompt = screen.why === 'cancelled' ? DISMISS_SETUP_PROMPT : screen.why === 'wifi-cancelled' ? DISMISS_WIFI_PROMPT : null;
      return page(
        title,
        h('p', { class: 'lead' }, direct || screen.why === 'lost' || screen.why === 'no-answer' ? 'You can unplug your X3.' : INSTALLED),
        h('p', {}, body),
        dismissPrompt ? h('p', { class: 'outcome' }, dismissPrompt) : null,
        anySent ? resultRows(choices, screen.results) : null,
        unheard ? h('ol', { class: 'steps' },
          h('li', {}, OPEN_QUICK_START),
          h('li', {}, 'Click Send again and pick your connected X3 from the list.'),
          h('li', {}, 'Press Allow when your X3 asks “Set up from your computer?”.'),
        ) : retry ? h('p', {}, 'If your X3 shows setup results, follow Next to finish. For another send, keep Quick start open on your X3. You can reopen it from Settings. Then pick your connected X3 from the list.') : null,
        unheard ? h('p', {}, 'No Quick start in Settings? Install Newt instead.') : null,
        retry ? buttons(button(direct ? 'Send again' : 'Try setup again', actions.sendSetup), unheard ? button('Install Newt instead', actions.showInstall, 'secondary') : null) : null,
      );
    }
    case 'ready':
      // The page moves on to readnewt.com/choose's Ready step at once.
      return page('Your Newt is ready', h('p', { class: 'lead' }, direct ? 'Your choices are saved.' : INSTALLED), h('p', {}, FINISH_QUICK_START));
  }
}

const STEPS = { write: 'Writing', check: 'Checking what was written', select: 'Setting it to start', restart: 'Restarting your X3' } as const;

function screenPage(screen: Screen, actions: Actions, newt: NewtOffer, linux: boolean, concierge?: Concierge, setupCancelled = false): HTMLElement {
  switch (screen.kind) {
    case 'start':
      if (concierge) return conciergeStart(concierge, actions, newt);
      return page(
        'Install Newt',
        h('p', { class: 'lead' }, 'Newt is a reading firmware for the Xteink X3. It installs beside the firmware you have now, which stays on your X3.'),
        h(
          'ol',
          { class: 'steps' },
          h('li', {}, 'Connect your X3 to this computer with its cable, and wake it.'),
          h('li', {}, 'Click Install Newt, then pick your X3 from the list.'),
          h('li', {}, 'Keep the cable connected until this page says Done.'),
        ),
        buttons(button('Install Newt', actions.installNewt), button('Install another firmware', actions.chooseOther, 'secondary')),
        h('p', { class: 'quiet' }, newt.status === 'ready' ? newt.name : newt.status === 'loading' ? 'Loading Newt…' : ''),
        cardPath(false, newt),
      );
    case 'unsupported':
      return page(
        "This browser can't install over USB",
        h('p', { class: 'lead' }, 'To install over USB, open this page in Chrome or Edge on a computer. Safari, Firefox, and phone browsers cannot connect to the X3 — you can install from your SD card below.'),
        concierge ? h('p', {}, 'Copy this page’s address to keep your choices when you switch browsers.') : null,
        cardPath(true, newt, { concierge: concierge !== undefined }),
      );
    case 'choose': {
      const input = h('input');
      input.type = 'file';
      input.accept = '.bin';
      input.className = 'file';
      input.addEventListener('change', () => {
        const file = input.files?.[0];
        if (file) actions.pickFile(file);
      });
      const chooser = h('label', { class: `button ${screen.firmware ? 'secondary' : 'primary'}` }, screen.firmware ? 'Choose another file' : 'Choose file', input);
      return page(
        'Install another firmware',
        h('p', { class: 'lead' }, 'Pick a firmware file (.bin) made for the Xteink X3. It goes in the spare; the firmware you run now stays.'),
        h('p', {}, 'Get one from its maker, such as ', link('CrossPoint', CROSSPOINT_URL), ' or ', link('CrossInk', CROSSINK_URL), '.'),
        screen.firmware ? slotRow('Chosen', screen.firmware.name, `${(screen.firmware.image.length / 1e6).toFixed(1)} MB, checked`) : null,
        buttons(screen.firmware ? button(`Install ${screen.firmware.name}`, actions.installChosen) : null, chooser, button('Back', actions.cancel, 'secondary')),
      );
    }
    case 'connecting':
      return page('Connecting…', h('p', { class: 'lead' }, screen.stage ? 'Keep your X3 connected by USB while we check it.' : 'Pick your X3 in the list. It shows as “USB JTAG/serial debug unit”.'), h('div', { class: 'spinner', 'aria-label': 'Working' }));
    case 'checking':
      return page('Checking your X3…', h('p', { class: 'lead' }, 'Reading the firmware it runs now, to make sure it stays whole. The check may take several minutes. Keep the cable connected.'), h('div', { class: 'spinner', 'aria-label': 'Working' }));
    case 'summary':
      return page(
        'Found your X3',
        h('div', { class: 'slots' }, slotRow('Runs now', runningName(screen.survey)), slotRow('Spare', spareName(screen.survey))),
        h('p', { class: 'quiet' }, 'Only the spare changes.'),
        buttons(button('Continue', actions.next), button('Cancel', actions.cancel, 'secondary')),
      );
    case 'consent': {
      const spare = screen.survey.plan.images[screen.survey.plan.target];
      return page(
        ['Install ', screen.survey.firmware.name, '?'],
        h(
          'div',
          { class: 'slots' },
          slotRow('Stays', runningName(screen.survey), 'Your books, settings and card stay as they are.'),
          slotRow('Replaced', spare.kind === 'empty' ? 'Nothing: the spare is empty.' : spareName(screen.survey)),
        ),
        // An unnamed firmware may be the factory one, which its maker may not offer for download.
        spare.kind === 'other' && spare.name === UNKNOWN_FIRMWARE
          ? h('p', {}, "If this is your X3's original firmware, save a copy first. You may not be able to download it again.")
          : null,
        buttons(button('Install', actions.install), button('Cancel', actions.cancel, 'secondary')),
      );
    }
    case 'writing': {
      const bar = h('progress', { class: 'progress' });
      bar.max = 1;
      if (screen.step === 'write') bar.value = screen.fraction;
      bar.setAttribute('aria-label', screen.step === 'write' ? 'Writing the spare' : STEPS[screen.step]);
      const percent = screen.step === 'write' ? ` ${Math.round(screen.fraction * 100)}%` : '';
      return page(
        ['Installing ', screen.survey.firmware.name, '…'],
        bar,
        h('p', { class: 'status' }, `${STEPS[screen.step]}…${percent}`),
        h('p', { class: 'warn' }, 'Keep the cable on and this page open.'),
      );
    }
    case 'starting':
      return page(
        ['Starting ', screen.survey.firmware.name, '…'],
        h('p', { class: 'lead' }, concierge && screen.survey.firmware.identity.kind === 'newt'
          ? 'Your X3 is restarting. Keep the cable connected and leave Quick start open while we reconnect.'
          : 'Your X3 is restarting. Keep the cable connected until this page says Done.'),
        h('p', { class: 'status', 'aria-live': 'polite' }, `Finishing in ${screen.secondsLeft} s`),
      );
    case 'done': {
      const { firmware, plan } = screen.survey;
      const isNewt = firmware.identity.kind === 'newt';
      const kept = plan.images[plan.running];
      return page(
        'Done',
        h('p', { class: 'lead' }, screen.restarted ? `${firmware.name} is installed. You can unplug your X3.` : `${firmware.name} is installed. Restart your X3 to start it.`),
        isNewt ? h('p', {}, 'If Quick start appears on your X3, follow the steps on its screen.') : null,
        isNewt ? h('p', {}, 'To add books, open Books on your X3 and choose Add books. Or copy EPUB books anywhere on the card.') : null,
        h('p', {}, `${runningName(screen.survey)} stays on your X3 as the spare.`),
        // Newt's Settings names the kept firmware the same way (N4).
        isNewt && kept.kind === 'other' ? h('p', {}, `To switch back, use Restart into ${kept.name} in Newt's Settings.`) : null,
        // Setup needs the new Newt running; without the restart nothing was sent.
        concierge && !screen.restarted ? h('p', {}, "Your choices weren't sent. Set them on your X3, in Settings.") : null,
        buttons(button('Start over', actions.restart, 'secondary')),
      );
    }
    case 'already':
      if (concierge)
        return page(
          ['', screen.survey.firmware.name, ' is already installed'],
          h('p', { class: 'lead' }, 'You can send your choices now.'),
          setupCancelled ? h('p', { class: 'outcome' }, DISMISS_SETUP_PROMPT) : null,
          h(
            'ol',
            { class: 'steps' },
            h('li', {}, 'On your X3, open Settings, then Quick start.'),
            h('li', {}, 'Click Send choices.'),
            h('li', {}, 'Press Allow on your X3.'),
          ),
          buttons(button('Send choices', actions.sendChoices), button('Start over', actions.restart, 'secondary')),
          h('p', { class: 'quiet' }, QUICK_START_ONLY),
        );
      return page(['', screen.survey.firmware.name, ' is already installed'], h('p', { class: 'lead' }, 'Your X3 runs it now, so there is nothing to do.'), buttons(button('Start over', actions.restart, 'secondary')));
    case 'error':
      return problemPage(screen.problem, actions, newt, linux, concierge !== undefined);
  }
}

// What the page shows: the install, or once Newt runs, its setup.
export interface View {
  readonly screen: Screen;
  readonly setup?: SetupScreen | undefined;
  readonly concierge?: Concierge | undefined;
  // The reader sends choices to the Newt the X3 runs now, with no install.
  readonly sending?: boolean | undefined;
  // Returned from a cancelled Allow wait: the X3 may still show its consent prompt.
  readonly setupCancelled?: boolean | undefined;
  readonly linux?: boolean | undefined; // desktopLinux(navigator.userAgent)
}

function body({ screen, setup, concierge, sending = false, setupCancelled = false, linux = false }: View, actions: Actions, newt: NewtOffer): HTMLElement {
  if (setup && concierge) return setupPage(setup, concierge.choices, actions, sending);
  // A browser without Web Serial can't send either; its page says what to do.
  if (sending && concierge && screen.kind !== 'unsupported') return sendStart(concierge, actions, setupCancelled);
  return screenPage(screen, actions, newt, linux, concierge, setupCancelled);
}

const feedback = new WeakMap<HTMLElement, { task: TaskFeedback; host: HTMLElement }>();
const activeStage = new WeakMap<HTMLElement, string>();
const activeScreen = new WeakMap<HTMLElement, string>();
const activeOfferStatus = new WeakMap<HTMLElement, NewtOffer['status']>();
const DISCLOSURE_CLASSES = ['.card-path', '.file-details', '.card-troubleshoot', '.card-other-fw'] as const;
const PRESERVED_FOCUS_IDS = new Set(['card-path-summary', 'file-details-summary', 'card-troubleshoot-summary', 'card-other-fw-summary']);

function screenKey(view: View): string {
  if (view.setup && view.concierge) return `setup:${view.setup.kind}`;
  if (view.sending && view.concierge && view.screen.kind !== 'unsupported') return 'send-start';
  if (view.screen.kind === 'error') {
    const reason = view.screen.problem.code === 'refused' ? `:${view.screen.problem.reason}` : '';
    return `error:${view.screen.problem.code}${reason}`;
  }
  return view.concierge && view.screen.kind === 'start' ? 'concierge-start' : view.screen.kind;
}

export function stopFeedback(root: HTMLElement): void {
  feedback.get(root)?.task.stop();
}

export function render(root: HTMLElement, view: View, actions: Actions, newt: NewtOffer, optOutHref?: string): void {
  const stage = view.setup || view.sending ? null : taskStage(view.screen);
  // Keep the live status in place during transfer callbacks and unrelated
  // firmware-fetch renders. Update only the bounded write phase's readout.
  if (stage && activeStage.get(root) === stage) {
    if (view.screen.kind === 'writing' && view.screen.step === 'write') {
      const bar = root.querySelector('progress');
      const status = root.querySelector('.status');
      if (bar) bar.value = view.screen.fraction;
      if (status) status.textContent = `${STEPS.write}… ${Math.round(view.screen.fraction * 100)}%`;
    }
    return;
  }
  if (stage) activeStage.set(root, stage);
  else activeStage.delete(root);
  let parts = feedback.get(root);
  if (!parts) {
    parts = { task: new TaskFeedback(), host: h('div', { class: 'page-host' }) };
    feedback.set(root, parts);
    // This empty live region stays connected for the page's entire lifecycle.
    root.replaceChildren(parts.host, parts.task.announcement);
  }
  const { task, host } = parts;
  const key = screenKey(view);
  const sameScreen = activeScreen.get(root) === key;
  const previousOffer = activeOfferStatus.get(root);
  activeScreen.set(root, key);
  activeOfferStatus.set(root, newt.status);
  const disclosureStates = sameScreen
    ? DISCLOSURE_CLASSES.map((selector) => {
        const element = host.querySelector(selector) as HTMLDetailsElement | null;
        return element ? ([selector, Boolean(element.open || element.attributes?.getNamedItem?.('open'))] as const) : null;
      }).filter((entry): entry is readonly [(typeof DISCLOSURE_CLASSES)[number], boolean] => entry !== null)
    : [];
  const focused = document.activeElement?.id;
  const setupAction = focused === 'retry-setup' || focused === 'cancel-setup' ? focused : undefined;
  const summaryFocus = sameScreen && focused && PRESERVED_FOCUS_IDS.has(focused) ? focused : undefined;
  const content = body(view, actions, newt);
  for (const [selector, wasOpen] of disclosureStates) {
    const element = content.querySelector(selector) as HTMLDetailsElement | null;
    if (element) element.open = wasOpen;
  }
  const status = task.update(stage);
  if (status) content.append(status);
  host.replaceChildren(
    h(
      'header',
      { class: 'brand' },
      h(
        'a',
        { class: 'home-link', href: 'https://readnewt.com/', 'aria-label': 'Newt home' },
        h('img', { class: 'mark', src: wordmark, alt: '', width: '628', height: '210' }),
      ),
      h('span', { class: 'for' }, 'for Xteink X3'),
    ),
    content,
    h(
      'footer',
      {},
      'Newt never erases your books or settings. USB installation runs in your browser. ',
      // Every footer link opens a new tab: leaving mid-install strands the X3.
      link('Install guide', GUIDE_URL),
      ' · ',
      link('Newt on GitHub', REPO_URL),
      ' · ',
      link('Notices', 'NOTICES.txt'),
      optOutHref
        ? h(
            'p',
            {},
            'This page counts: visits, whether you came from another readnewt.com page, and whether your browser can install; ',
            'whether an X3 connected, or why not; that an install started, and how it ended; ',
            'whether it installs Newt, and which of its versions, or another firmware; ',
            'and which firmware your X3 ran before, with its version, if this page recognises it. ',
            'An install counts once it is written, checked, set to start and the restart is sent. ',
            'A page opened with ?internal is marked as a test. ',
            'Your browser sends the counts to readnewt.com, which Cloudflare hosts; your X3 sends nothing. ',
            'They carry no identifier, and no IP address is stored with them. Cloudflare keeps its own security logs of requests to this site. ',
            'To avoid counting, turn on Global Privacy Control or Do Not Track, or ',
            link('open this page without counting', optOutHref),
            '.',
          )
        : h('p', {}, 'This page sends no install counts.'),
    ),
  );
  if (setupAction) {
    const action = host.querySelector<HTMLButtonElement>(`#${setupAction}`) ?? host.querySelector<HTMLButtonElement>('#cancel-setup');
    if (action && !action.disabled) action.focus();
  } else if (summaryFocus) {
    const summary = host.querySelector<HTMLElement>(`#${summaryFocus}`);
    if (summary && typeof summary.focus === 'function') summary.focus();
  }
  if (!stage) {
    const reply = view.setup?.kind === 'allow' && !view.setup.cancelling ? view.setup.reply : undefined;
    const card = host.querySelector('.card-path') as HTMLDetailsElement | null;
    const cardOpen = Boolean(card && (card.open || card.attributes?.getNamedItem?.('open')));
    const offerAnnouncement =
      sameScreen && cardOpen && previousOffer === 'loading' && newt.status !== 'loading'
        ? newt.status === 'ready'
          ? DOWNLOAD_READY_ANNOUNCEMENT
          : DOWNLOAD_FAILED
        : undefined;
    const announcement =
      reply === 'silent'
        ? `${SETUP_REPLY_STATUS.silent} ${OPEN_QUICK_START}`
        : reply
          ? SETUP_REPLY_STATUS[reply]
          : offerAnnouncement ?? '';
    if (task.announcement.textContent !== announcement) task.announcement.textContent = announcement;
  }
}
