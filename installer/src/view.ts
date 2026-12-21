// Every screen's words and layout. The page (main.ts) and the screenshot
// gallery (gallery.ts) both render through here, so they cannot drift.
import { DOWNLOAD_FAILED, DOWNLOAD_READY_ANNOUNCEMENT } from './card-path.ts';
import type { TargetId, TargetProfile } from './device-registry.ts';
import { type Presentation, presentations } from './device-presentation.ts';
import { romChip } from './devices.ts';
import { button, buttons, type Child, h, link } from './dom.ts';
import { firmwareName, type FileProblem } from './image.ts';
import type { NewtOffer } from './offer.ts';
import type { Problem, Screen, Survey } from './session.ts';
import { TaskFeedback, taskStage } from './task-feedback.ts';
import { settings } from './settings-contract.ts';
import { changeHref, chooserHash, type Choices, type Ending, pageHash, type Results, type Saved, type SetupScreen, sent } from './setup.ts';
import { type SlotImage, UNKNOWN_FIRMWARE } from './slots.ts';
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
  // Install on another offered device instead; null: back to the chooser.
  switchDevice(device: TargetId | null): void;
}

// The reader's choices from readnewt.com/choose, checked against the contract.
export interface Concierge {
  readonly choices: Choices;
  // Set when the page offers more than one device, so links back keep it.
  readonly device?: TargetId | undefined;
}

// What the start screen knows about the page's own newt.bin.
export type { NewtOffer } from './offer.ts';

// "Get one from its maker, such as CrossPoint or CrossInk.", when the device has any.
function otherFirmwareLinks(device: TargetProfile): Child {
  const makers = presentations[device.id].otherFirmware;
  if (makers.length === 0) return null;
  const named = makers.flatMap(({ name, url }, i) => (i === 0 ? [link(name, url)] : [i === makers.length - 1 ? ' or ' : ', ', link(name, url)]));
  return h('p', {}, 'Get one from its maker, such as ', ...named, '.');
}

// Points to the SD card install below, when the device has one.
const usbFallbackHint = (device: TargetProfile): Child =>
  presentations[device.id].cardPath !== null &&
  h('p', { class: 'quiet card-hint' }, `Can't connect your ${device.shortName}? You may be able to install Newt from your SD card instead.`);
const REPO_URL = 'https://github.com/VargasDevelopment/newt';

function slotRow(label: string, name: string, note?: string): HTMLElement {
  return h('div', { class: 'slot' }, h('div', { class: 'slot-label' }, label), h('div', { class: 'slot-name' }, name), note ? h('div', { class: 'slot-note' }, note) : null);
}

// Display names never determine the layout or the slot that boots.
function slotImage({ firmware, plan }: Survey, slot: 0 | 1): SlotImage {
  const image = plan.images[slot];
  if (image.kind !== 'other') return image;
  const { factoryFirmware, firmwareBuilds } = presentations[firmware.target];
  if (image.project === factoryFirmware?.project) return { ...image, name: factoryFirmware.name };
  const build = firmwareBuilds[image.elfSha256];
  return build ? { ...image, ...build } : image;
}

const runningName = (survey: Survey) => firmwareName(slotImage(survey, survey.plan.running));
const spareName = (survey: Survey) => firmwareName(slotImage(survey, survey.plan.target));

// The device's first-install promises when this install puts Newt over the
// firmware it runs. Null once Newt runs: then, as on every device, the
// firmware that runs now stays as the spare.
function firstInstall({ firmware, plan }: Survey): Presentation['firstInstall'] {
  if (firmware.identity.kind !== 'newt' || plan.images[plan.running].kind === 'newt') return null;
  return presentations[firmware.target].firstInstall;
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
const unchanged = (device: TargetProfile) => `Nothing on your ${device.shortName} changed.`;

const fileProblems = (device: TargetProfile): Record<FileProblem, [title: string, body: string]> => ({
  'not-firmware': [`That file isn't ${device.shortName} firmware`, `Pick a .bin file made for the ${device.name}.`],
  'too-large': ['That file is too big', `It doesn't fit in the ${device.shortName}'s spare.`],
  damaged: ['That file is damaged', 'Download it again and pick the new copy.'],
  'other-device-newt': ['This Newt file is for another reader', `Pick a file made for the ${device.name}.`],
  'extra-data': ['That file holds more than one app', 'Pick the firmware file itself, not a full flash image.'],
});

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
function linuxPortHelp(device: TargetProfile): Child[] {
  return [
    h('p', {}, `The browser couldn't open your ${device.shortName}'s port. On Linux, try these:`),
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
      h('li', {}, `Close other tabs or apps that use your ${device.shortName}.`),
      h('li', {}, `Reconnect the cable and wake your ${device.shortName}.`),
    ),
  ];
}

function problemPage({ device, concierge: chosen, linux = false, others = [] }: View, problem: Problem, actions: Actions, newt: NewtOffer): HTMLElement {
  const concierge = chosen !== undefined;
  const again = buttons(button('Start over', actions.restart));
  switch (problem.code) {
    case 'not-found':
      return page(
        `No ${device.shortName} picked`,
        h('p', {}, `If your ${device.shortName} wasn't in the list:`),
        h('ol', {}, h('li', {}, 'Use a cable that carries data. Some cables only charge.'), h('li', {}, `Wake the ${device.shortName} and keep it on.`), h('li', {}, 'Try again.')),
        buttons(button('Try again', actions.retry), button('Start over', actions.restart, 'secondary')),
        usbFallbackHint(device),
        cardPath(device, false, newt, { concierge }),
      );
    case 'no-connection':
      return page(
        `Couldn't talk to your ${device.shortName}`,
        ...(linux && !problem.portOpened ? linuxPortHelp(device) : [h('p', {}, 'Close other tabs or apps that use it, reconnect the cable, then try again.')]),
        h('p', { class: 'outcome' }, unchanged(device)),
        buttons(button('Try again', actions.retry), button('Start over', actions.restart, 'secondary')),
        errorDetails(problem.detail),
        usbFallbackHint(device),
        cardPath(device, false, newt, { concierge }),
      );
    case 'not-x3': {
      // The connected device has the chip of a reader this page also installs on: one click to
      // its install. Only the chip is known (session.ts deviceWithChip), so the words hedge.
      const found = others.find((other) => other.id === problem.found);
      if (found)
        return page(
          `This looks like an ${found.shortName}, not an ${device.shortName}`,
          h('p', {}, `The connected device has the chip an ${found.name} uses. This install is for the ${device.name}, so nothing was written.`),
          h('p', { class: 'outcome' }, 'Nothing on the connected device changed.'),
          buttons(button(`Install on your ${found.shortName}`, () => actions.switchDevice(found.id)), button('Start over', actions.restart, 'secondary')),
        );
      return page(`This isn't an ${device.shortName}`, h('p', {}, `The connected device isn't an ${device.name}, so nothing was written.`), again);
    }
    case 'flash-size-unverified': {
      const { detectedBytes } = problem;
      const mib = 1024 * 1024;
      const expected = `${device.flashBytes / mib} MiB`;
      const detected = detectedBytes === null ? 'unavailable' : `${detectedBytes / mib} MiB`;
      return page(
        "Couldn't verify device storage.",
        h('p', {}, detectedBytes === null
          ? `Newt couldn't determine how much flash storage your ${device.shortName} has.`
          : `The connected device reported a different flash storage size than this installer expects for an ${device.shortName}.`),
        h('p', { class: 'outcome' }, 'To avoid an unsafe installation, nothing has been written to your device.'),
        h('p', {}, detectedBytes === null
          ? `Reconnect your ${device.shortName} and try again.`
          : `Check that you selected your ${device.shortName} and try again.`),
        buttons(button('Try again', actions.retry), button('Start over', actions.restart, 'secondary')),
        errorDetails(`Chip: ${romChip(device)}. Flash storage: ${detected}. Expected: ${expected}.`),
      );
    }
    case 'newt-file':
      return page("Newt's file didn't load", h('p', {}, 'Reload this page and try again.'), h('p', { class: 'outcome' }, unchanged(device)), again);
    case 'bad-file': {
      const [title, body] = fileProblems(device)[problem.problem];
      return page(title, h('p', {}, body), h('p', { class: 'outcome' }, unchanged(device)), again);
    }
    case 'refused':
      if (problem.reason === 'unknown-layout')
        return page(
          `This ${device.shortName} is set up differently`,
          h('p', {}, "Its storage layout isn't one this page knows, so it won't write anything."),
          h('p', { class: 'outcome' }, unchanged(device)),
          again,
          // Newt's Update and Restart into are unproven on this layout (installer/README.md, "Known tables").
          // Do not recommend SD card installation on a positively identified unqualified partition layout.
          presentations[device.id].cardPath !== null && h('p', { class: 'quiet' }, "SD card installation isn't tested on this storage layout either."),
        );
      if (problem.reason === 'changing')
        return page(`Your ${device.shortName} is in the middle of a change`, h('p', {}, 'Restart it and wait for its home screen, then try again.'), h('p', { class: 'outcome' }, unchanged(device)), again);
      if (problem.reason === 'kept-damaged')
        return page(
          `Your ${device.shortName}'s firmware didn't pass its check`,
          h('p', {}, `The firmware set to start is damaged, so your ${device.shortName} may really start the one in its spare. This page won't write anything.`),
          h('p', { class: 'outcome' }, unchanged(device)),
          again,
        );
      if (problem.reason === 'sequence-exhausted')
        return page(`This page can't switch your ${device.shortName}`, h('p', {}, "Its record of which firmware starts can't count any higher, so this page won't write anything."), h('p', { class: 'outcome' }, unchanged(device)), again);
      return page(
        `Can't tell what your ${device.shortName} runs`,
        h('p', {}, `So this page won't write anything. Restart your ${device.shortName}, wait for its home screen, and try again.`),
        h('p', { class: 'outcome' }, unchanged(device)),
        again,
        cardPath(device, false, newt, { concierge }),
      );
    case 'write-stopped':
      return page('Writing stopped', h('p', { class: 'outcome' }, `Your ${device.shortName} still starts ${runningName(problem.survey)}. Check the cable and try again.`), spareNoteLine(problem), again);
    case 'check-failed':
      return page('The check failed', h('p', { class: 'outcome' }, `What was written couldn't be verified, so it won't be used. Your ${device.shortName} still starts ${runningName(problem.survey)}.`), spareNoteLine(problem), again);
    case 'not-selected':
      return page(['', problem.survey.firmware.name, " wasn't set to start"], h('p', { class: 'outcome' }, `Your ${device.shortName} still starts ${runningName(problem.survey)}. Try again.`), spareNoteLine(problem), again);
    case 'unconfirmed':
      return page(
        "Couldn't confirm the last step",
        h('p', { class: 'outcome' }, `Your ${device.shortName} will start either ${problem.survey.firmware.name} or ${runningName(problem.survey)}. Both are complete.`),
        h('p', {}, 'Reconnect the cable and run the install again to check what is running.'),
        again,
      );
  }
}

// The words for a chosen value: a choice's label, or a set of switches.
function chosenLabel(choices: Choices, id: keyof Choices): string {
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

// What installing does to the firmware the device runs now: `beside` on a
// device that keeps it as the spare.
function startPromise(device: TargetProfile, beside: string): string {
  const first = presentations[device.id].firstInstall;
  return first ? `${first.replaces} ${first.stays}` : beside;
}

// Where to back up the firmware the device came with, when the page links one.
function backupNote(device: TargetProfile): Child {
  const backup = presentations[device.id].firstInstall?.backup;
  return backup ? h('p', { class: 'quiet' }, backup.text, ' ', link('How to back it up', backup.href)) : null;
}

// Before the spare's firmware is written over, when the reader may not get it back.
function keepCopyNote(device: TargetProfile, spare: SlotImage): Child {
  if (spare.kind !== 'other') return null;
  if (spare.project === presentations[device.id].factoryFirmware?.project) return backupNote(device);
  // An unnamed firmware may be the factory one, which its maker may not offer for download.
  return spare.name === UNKNOWN_FIRMWARE && h('p', {}, `If this is your ${device.shortName}'s original firmware, save a copy first. You may not be able to download it again.`);
}

// The start, when the reader comes from readnewt.com/choose with choices.
function conciergeStart(device: TargetProfile, concierge: Concierge, actions: Actions, newt: NewtOffer, others: readonly TargetProfile[]): HTMLElement {
  return page(
    'Install Newt with your choices',
    h('p', { class: 'lead' }, `${startPromise(device, 'Newt installs beside the firmware you have now.')} Then your ${device.shortName} asks to use these choices. ${presentations[device.id].press} Allow on it.`),
    resultRows(concierge.choices, undefined),
    h('p', { class: 'quiet' }, h('a', { href: changeHref(concierge.choices, concierge.device) }, 'Change your choices'), '. Your books and card stay as they are.'),
    backupNote(device),
    h(
      'ol',
      { class: 'steps' },
      h('li', {}, `Connect your ${device.shortName} to this computer with its cable, and wake it.`),
      h('li', {}, `Click Install Newt, then pick your ${device.shortName} from the list.`),
      h('li', {}, `Keep the cable connected until your ${device.shortName} finishes saving.`),
    ),
    buttons(button('Install Newt', actions.installNewt), button('Send to my Newt', actions.showSend, 'secondary')),
    h('p', { class: 'quiet' }, newt.status === 'ready' ? newt.name : newt.status === 'loading' ? 'Loading Newt…' : ''),
    h('p', { class: 'quiet' }, `Newt already on your ${device.shortName}? Send to my Newt sends only your choices, and installs nothing.`),
    otherReaders(device, others, actions),
    cardPath(device, false, newt, { concierge: true }),
  );
}

// The returning reader's start: the choices go to the Newt the X3 runs now.
// Newt takes them only while its Quick start is open (computer_setup.rs).
function sendStart(device: TargetProfile, concierge: Concierge, actions: Actions, setupCancelled: boolean, others: readonly TargetProfile[]): HTMLElement {
  return page(
    'Send your choices to your Newt',
    h('p', { class: 'lead' }, 'Nothing is reinstalled. Your books, your place and your other settings stay as they are.'),
    setupCancelled ? h('p', { class: 'outcome' }, dismissSetupPrompt(device)) : null,
    resultRows(concierge.choices, undefined),
    h('p', { class: 'quiet' }, h('a', { href: changeHref(concierge.choices, concierge.device) }, 'Change your choices'), '.'),
    h(
      'ol',
      { class: 'steps' },
      h('li', {}, `On your ${device.shortName}, open Settings, then Quick start.`),
      h('li', {}, `Connect your ${device.shortName} to this computer with its cable.`),
      h('li', {}, `Click Send choices, then pick your ${device.shortName} from the list.`),
      h('li', {}, `${presentations[device.id].press} Allow on your ${device.shortName}.`),
    ),
    buttons(button('Send choices', actions.sendSetup), button('Install Newt instead', actions.showInstall, 'secondary')),
    h('p', { class: 'quiet' }, quickStartOnly(device)),
    otherReaders(device, others, actions),
  );
}

const installed = (device: TargetProfile) => `Newt is installed. You can unplug your ${device.shortName}.`;
const quickStartOnly = (device: TargetProfile) => `Your ${device.shortName} takes choices only while Quick start is open.`;
const finishQuickStart = (device: TargetProfile) => `Once your ${device.shortName} shows Saved, follow Next through Quick start.`;
// HWCDC cannot detect port close, so a cancelled wait can leave a prompt open on the X3.
const dismissSetupPrompt = (device: TargetProfile) => `If your ${device.shortName} already shows “Set up from your computer?”, choose Not now on your ${device.shortName} before trying again.`;
const dismissWifiPrompt = (device: TargetProfile) => `If your ${device.shortName} already shows “Set up Wi-Fi from your computer?”, choose Not now on your ${device.shortName} before trying again.`;
const setupReplyStatus = (device: TargetProfile) => ({
  silent: `Your ${device.shortName} hasn’t answered yet.`,
  asking: `Waiting for you to ${presentations[device.id].press.toLowerCase()} Allow on your ${device.shortName}…`,
});
const openQuickStart = (device: TargetProfile) => `Wake your ${device.shortName} and open Settings, then Quick start.`;
const titles = (device: TargetProfile): Record<Exclude<Ending, 'incomplete'>, string> => ({
  'not-now': 'Setup did not start',
  cancelled: 'Setup cancelled',
  'no-answer': `Your ${device.shortName} didn't answer`,
  lost: `Your ${device.shortName} stopped answering`,
  'wifi-not-now': 'Wi-Fi not set up',
  'wifi-skipped': 'Wi-Fi not set up',
  'wifi-cancelled': 'Wi-Fi not set up',
  'wifi-unavailable': 'Wi-Fi setup is unavailable from this page',
});

// "Your choices are saved" needs at least one choice besides Wi-Fi, and Newt's
// word that every one of them saved. Wi-Fi has its own sentence.
function choicesSaved({ wifi: _, ...rest }: Results): boolean {
  const words = Object.values(rest);
  return words.length > 0 && words.every((result) => result === 'saved');
}

// What an ending says comes from Newt's word on each choice, Wi-Fi included,
// so it never contradicts the rows below it. Not confirmed is never called not saved.
export function endingWords(device: TargetProfile, why: Ending, results: Results): [title: string, body: string] {
  const { wifi, ...rest } = results;
  const words = Object.values(rest);
  const unsaved = words.includes('not-saved');
  const unconfirmed = words.includes('not-confirmed');
  const title =
    why !== 'incomplete' ? titles(device)[why] : unsaved || wifi === 'not-saved' ? "Some choices weren't saved" : "Some choices aren't confirmed";
  // The firmware can drop a reply even when a setting saved.
  if (words.length === 0 && wifi === undefined)
    return [
      title,
      why === 'not-now'
        ? `Nothing was saved. You can choose all of this on your ${device.shortName}, in Settings and in Reading settings.`
        : `Newt did not confirm your choices. Check them on your ${device.shortName}, in Settings and in Reading settings.`,
    ];
  const body = [
    choicesSaved(results) ? 'Your choices are saved.' : null,
    unsaved ? `Change the ones not saved on your ${device.shortName}, in Settings and in Reading settings.` : null,
      unconfirmed ? `Check the ones not confirmed on your ${device.shortName}, in Settings and in Reading settings.` : null,
    wifi === 'not-confirmed' ? `Check Wi-Fi in Settings on your ${device.shortName}.` : wifi !== undefined && wifi !== 'saved' ? `You can set up Wi-Fi on your ${device.shortName}, in Settings.` : null,
  ];
  return [title, body.filter((sentence) => sentence !== null).join(' ')];
}

// `direct`: the choices went to a Newt that already ran, so nothing was installed.
function setupPage(device: TargetProfile, screen: SetupScreen, choices: Choices, actions: Actions, direct: boolean): HTMLElement {
  switch (screen.kind) {
    case 'allow': {
      const cancel = button('Cancel', actions.cancelSetup, 'secondary');
      cancel.setAttribute('id', 'cancel-setup');
      cancel.disabled = Boolean(screen.cancelling);
      const silent = screen.reply === 'silent';
      const { press } = presentations[device.id];
      const retry = silent ? button('Try again', actions.sendSetup) : null;
      if (retry) {
        retry.setAttribute('id', 'retry-setup');
        retry.disabled = cancel.disabled;
      }
      const status = screen.cancelling ? 'Cancelling…' : screen.reply ? setupReplyStatus(device)[screen.reply] : `Waiting for your ${device.shortName}…`;
      return page(
        screen.wifi ? `${press} Allow on your ${device.shortName} once more` : screen.reply === 'asking' ? `${press} Allow on your ${device.shortName}` : `Set up your ${device.shortName}`,
        h(
          'p',
          { class: 'lead' },
          screen.wifi
            ? `Your ${device.shortName} restarted to look for Wi-Fi. It asks “Set up Wi-Fi from your computer?” Each Allow covers one request.`
            : silent ? `If your ${device.shortName} already shows the setup prompt, ${press.toLowerCase()} Allow to continue.`
            : `When your ${device.shortName} asks “Set up from your computer?”, ${presentations[device.id].allow}, or choose Not now to skip.`,
        ),
        h('p', { class: 'status' }, status),
        silent ? h('ol', { class: 'steps' },
          h('li', {}, openQuickStart(device)),
          h('li', {}, 'Click Try again to send your choices.'),
        ) : null,
        h('p', { class: 'warn' }, 'Keep the cable on and this page open.'),
        screen.wifi ? null : h('p', {}, finishQuickStart(device)),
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
        h('p', { class: 'quiet' }, `The password goes to your ${device.shortName} over the cable, and nowhere else.`),
      );
    }
    case 'joining':
      return page(['Checking ', screen.name, ` on your ${device.shortName}…`], h('p', { class: 'lead' }, 'Newt joins once to test it, then saves it.'), h('div', { class: 'spinner', role: 'status' }));
    case 'ended': {
      const anySent = Object.keys(screen.results).length > 0;
      const [title, body] = endingWords(device, screen.why, screen.results);
      const interrupted = screen.why === 'lost' || screen.why === 'no-answer' || screen.why === 'not-now' || screen.why === 'cancelled';
      const retry = interrupted || screen.why === 'incomplete' ||
        sent(choices).some((id) => screen.results[id] === 'not-saved' || screen.results[id] === 'not-confirmed');
      // A Newt outside Quick start answers Not now, and an older one may not answer at all.
      const unheard = direct && (screen.why === 'not-now' || screen.why === 'no-answer') && !anySent;
      const dismissPrompt = screen.why === 'cancelled' ? dismissSetupPrompt(device) : screen.why === 'wifi-cancelled' ? dismissWifiPrompt(device) : null;
      return page(
        title,
        h('p', { class: 'lead' }, direct || screen.why === 'lost' || screen.why === 'no-answer' ? `You can unplug your ${device.shortName}.` : installed(device)),
        h('p', {}, body),
        dismissPrompt ? h('p', { class: 'outcome' }, dismissPrompt) : null,
        anySent ? resultRows(choices, screen.results) : null,
        unheard ? h('ol', { class: 'steps' },
          h('li', {}, openQuickStart(device)),
          h('li', {}, `Click Send again and pick your connected ${device.shortName} from the list.`),
          h('li', {}, `${presentations[device.id].press} Allow when your ${device.shortName} asks “Set up from your computer?”.`),
        ) : retry ? h('p', {}, `If your ${device.shortName} shows setup results, follow Next to finish. For another send, keep Quick start open on your ${device.shortName}. You can reopen it from Settings. Then pick your connected ${device.shortName} from the list.`) : null,
        unheard ? h('p', {}, 'No Quick start in Settings? Install Newt instead.') : null,
        retry ? buttons(button(direct ? 'Send again' : 'Try setup again', actions.sendSetup), unheard ? button('Install Newt instead', actions.showInstall, 'secondary') : null) : null,
      );
    }
    case 'ready':
      // The page moves on to readnewt.com/choose's Ready step at once.
      return page('Your Newt is ready', h('p', { class: 'lead' }, direct ? 'Your choices are saved.' : installed(device)), h('p', {}, finishQuickStart(device)));
  }
}

const steps = (device: TargetProfile) => ({ write: 'Writing', check: 'Checking what was written', select: 'Setting it to start', restart: `Restarting your ${device.shortName}` }) as const;

function screenPage(view: View, actions: Actions, newt: NewtOffer): HTMLElement {
  const { device, screen, concierge, setupCancelled = false, others = [] } = view;
  switch (screen.kind) {
    case 'start':
      if (concierge) return conciergeStart(device, concierge, actions, newt, others);
      return page(
        'Install Newt',
        h('p', { class: 'lead' }, `Newt is a reading firmware for the ${device.name}. ${startPromise(device, `It installs beside the firmware you have now, which stays on your ${device.shortName}.`)}`),
        h(
          'ol',
          { class: 'steps' },
          h('li', {}, `Connect your ${device.shortName} to this computer with its cable, and wake it.`),
          h('li', {}, `Click Install Newt, then pick your ${device.shortName} from the list.`),
          h('li', {}, 'Keep the cable connected until this page says Done.'),
        ),
        buttons(button('Install Newt', actions.installNewt), presentations[device.id].otherFirmware.length > 0 ? button('Install another firmware', actions.chooseOther, 'secondary') : null),
        h('p', { class: 'quiet' }, newt.status === 'ready' ? newt.name : newt.status === 'loading' ? 'Loading Newt…' : ''),
        backupNote(device),
        otherReaders(device, others, actions),
        cardPath(device, false, newt),
      );
    case 'unsupported':
      return page(
        "This browser can't install over USB",
        h('p', { class: 'lead' }, `To install over USB, open this page in Chrome or Edge on a computer. Safari, Firefox, and phone browsers cannot connect to the ${device.shortName}${presentations[device.id].cardPath ? ' — you can install from your SD card below' : ''}.`),
        concierge ? h('p', {}, 'Copy this page’s address to keep your choices when you switch browsers.') : null,
        otherReaders(device, others, actions),
        cardPath(device, true, newt, { concierge: concierge !== undefined }),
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
        h('p', { class: 'lead' }, `Pick a firmware file (.bin) made for the ${device.name}. It goes in the spare; the firmware you run now stays.`),
        otherFirmwareLinks(device),
        screen.firmware ? slotRow('Chosen', screen.firmware.name, `${(screen.firmware.image.length / 1e6).toFixed(1)} MB, checked`) : null,
        buttons(screen.firmware ? button(`Install ${screen.firmware.name}`, actions.installChosen) : null, chooser, button('Back', actions.cancel, 'secondary')),
      );
    }
    case 'connecting':
      return page('Connecting…', h('p', { class: 'lead' }, screen.stage ? `Keep your ${device.shortName} connected by USB while we check it.` : `Pick your ${device.shortName} in the list. It shows as “USB JTAG/serial debug unit”.`), h('div', { class: 'spinner', 'aria-label': 'Working' }));
    case 'checking':
      return page(`Checking your ${device.shortName}…`, h('p', { class: 'lead' }, 'Reading the firmware it runs now, to make sure it stays whole. The check may take several minutes. Keep the cable connected.'), h('div', { class: 'spinner', 'aria-label': 'Working' }));
    case 'summary': {
      const first = firstInstall(screen.survey);
      return page(
        `Found your ${device.shortName}`,
        h(
          'div',
          { class: 'slots' },
          slotRow('Runs now', runningName(screen.survey)),
          first ? slotRow('After the install', screen.survey.firmware.name, first.replaced) : slotRow('Spare', spareName(screen.survey)),
        ),
        h('p', { class: 'quiet' }, first ? 'Nothing has been written yet.' : 'Only the spare changes.'),
        buttons(button('Continue', actions.next), button('Cancel', actions.cancel, 'secondary')),
      );
    }
    case 'consent': {
      const { survey } = screen;
      const spare = slotImage(survey, survey.plan.target);
      const first = firstInstall(survey);
      // A first install replaces the firmware that runs, and at once whatever the spare holds;
      // any other install, the spare.
      const rows = first
        ? [
            slotRow('Stays', `Your books and your ${device.shortName}'s own settings`, first.stays),
            slotRow('Replaced', runningName(survey), first.replaced),
            spare.kind !== 'empty' && spare.kind !== 'invalid' ? slotRow('Also replaced', firmwareName(spare), 'Newt is written over it now.') : null,
          ]
        : [slotRow('Stays', runningName(survey), 'Your books, settings and card stay as they are.'), slotRow('Replaced', spare.kind === 'empty' ? 'Nothing: the spare is empty.' : firmwareName(spare))];
      return page(
        ['Install ', survey.firmware.name, '?'],
        h('div', { class: 'slots' }, ...rows),
        first ? backupNote(device) : keepCopyNote(device, spare),
        buttons(button('Install', actions.install), button('Cancel', actions.cancel, 'secondary')),
      );
    }
    case 'writing': {
      const bar = h('progress', { class: 'progress' });
      bar.max = 1;
      if (screen.step === 'write') bar.value = screen.fraction;
      bar.setAttribute('aria-label', screen.step === 'write' ? 'Writing the spare' : steps(device)[screen.step]);
      const percent = screen.step === 'write' ? ` ${Math.round(screen.fraction * 100)}%` : '';
      return page(
        ['Installing ', screen.survey.firmware.name, '…'],
        bar,
        h('p', { class: 'status' }, `${steps(device)[screen.step]}…${percent}`),
        h('p', { class: 'warn' }, 'Keep the cable on and this page open.'),
      );
    }
    case 'starting':
      return page(
        ['Starting ', screen.survey.firmware.name, '…'],
        h('p', { class: 'lead' }, concierge && screen.survey.firmware.identity.kind === 'newt'
          ? `Your ${device.shortName} is restarting. Keep the cable connected and leave Quick start open while we reconnect.`
          : `Your ${device.shortName} is restarting. Keep the cable connected until this page says Done.`),
        h('p', { class: 'status', 'aria-live': 'polite' }, `Finishing in ${screen.secondsLeft} s`),
      );
    case 'done': {
      const { firmware, plan } = screen.survey;
      const isNewt = firmware.identity.kind === 'newt';
      const kept = plan.images[plan.running];
      // A first install promises no spare (Presentation.firstInstall).
      const spareKept = firstInstall(screen.survey) === null;
      return page(
        'Done',
        h('p', { class: 'lead' }, screen.restarted ? `${firmware.name} is installed. You can unplug your ${device.shortName}.` : `${firmware.name} is installed. Restart your ${device.shortName} to start it.`),
        isNewt ? h('p', {}, `If Quick start appears on your ${device.shortName}, follow the steps on its screen.`) : null,
        isNewt ? h('p', {}, `To add books, open Books on your ${device.shortName} and choose Add books. Or copy EPUB books anywhere on the card.`) : null,
        spareKept ? h('p', {}, `${runningName(screen.survey)} stays on your ${device.shortName} as the spare.`) : null,
        // Newt's Settings names the kept firmware the same way (N4).
        isNewt && kept.kind === 'other' && spareKept ? h('p', {}, `To switch back, use Restart into ${kept.name} in Newt's Settings.`) : null,
        // Setup needs the new Newt running; without the restart nothing was sent.
        concierge && !screen.restarted ? h('p', {}, `Your choices weren't sent. Set them on your ${device.shortName}, in Settings.`) : null,
        buttons(button('Start over', actions.restart, 'secondary')),
      );
    }
    case 'already':
      if (concierge)
        return page(
          ['', screen.survey.firmware.name, ' is already installed'],
          h('p', { class: 'lead' }, 'You can send your choices now.'),
          setupCancelled ? h('p', { class: 'outcome' }, dismissSetupPrompt(device)) : null,
          h(
            'ol',
            { class: 'steps' },
            h('li', {}, `On your ${device.shortName}, open Settings, then Quick start.`),
            h('li', {}, 'Click Send choices.'),
            h('li', {}, `${presentations[device.id].press} Allow on your ${device.shortName}.`),
          ),
          buttons(button('Send choices', actions.sendChoices), button('Start over', actions.restart, 'secondary')),
          h('p', { class: 'quiet' }, quickStartOnly(device)),
        );
      return page(['', screen.survey.firmware.name, ' is already installed'], h('p', { class: 'lead' }, `Your ${device.shortName} runs it now, so there is nothing to do.`), buttons(button('Start over', actions.restart, 'secondary')));
    case 'error':
      return problemPage(view, screen.problem, actions, newt);
  }
}

// The device's SD card install, when it has one.
function cardPath(device: TargetProfile, open: boolean, newt: NewtOffer, options: { readonly concierge?: boolean } = {}): Child {
  return presentations[device.id].cardPath?.(open, newt, options) ?? null;
}

// What the page shows: the install, or once Newt runs, its setup.
export interface View {
  readonly device: TargetProfile; // the device this page installs on (device-presentation.ts)
  readonly screen: Screen;
  readonly setup?: SetupScreen | undefined;
  readonly concierge?: Concierge | undefined;
  // The reader sends choices to the Newt the X3 runs now, with no install.
  readonly sending?: boolean | undefined;
  // Returned from a cancelled Allow wait: the X3 may still show its consent prompt.
  readonly setupCancelled?: boolean | undefined;
  readonly linux?: boolean | undefined; // desktopLinux(navigator.userAgent)
  // The other devices the page offers, for the chooser link and a wrong device.
  readonly others?: readonly TargetProfile[] | undefined;
}

function body(view: View, actions: Actions, newt: NewtOffer): HTMLElement {
  const { device, screen, setup, concierge, sending = false, setupCancelled = false, others = [] } = view;
  if (setup && concierge) return setupPage(device, setup, concierge.choices, actions, sending);
  // A browser without Web Serial can't send either; its page says what to do.
  if (sending && concierge && screen.kind !== 'unsupported') return sendStart(device, concierge, actions, setupCancelled, others);
  return screenPage(view, actions, newt);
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

// "Not an <device>? Choose your reader", when the page offers other devices.
function otherReaders(device: TargetProfile, others: readonly TargetProfile[], actions: Actions): Child {
  if (others.length === 0) return null;
  const choose = h('button', { class: 'text-button' }, 'Choose your reader');
  choose.type = 'button';
  choose.addEventListener('click', () => actions.switchDevice(null));
  return h('p', { class: 'quiet' }, `Not an ${device.shortName}? `, choose, '.');
}

// The first screen when the page offers more than one device and the link names none.
function chooserPage(devices: readonly TargetProfile[], pick: (device: TargetProfile) => void): HTMLElement {
  const card = (device: TargetProfile) => {
    const choice = h('button', { class: 'reader' }, h('span', { class: 'reader-name' }, device.name), h('span', { class: 'reader-looks' }, presentations[device.id].looks));
    choice.type = 'button';
    choice.addEventListener('click', () => pick(device));
    return choice;
  };
  const cardDevices = devices.filter((device) => presentations[device.id].cardPath !== null);
  const cardNote = cardDevices.length > 0
    ? ` ${cardDevices.map((device) => device.name).join(' and ')} can also install from an SD card.`
    : '';
  return page(
    'Install Newt',
    h('p', { class: 'lead' }, 'Newt is a reading firmware. Which reader are you installing it on?'),
    h('div', { class: 'readers' }, ...devices.map(card)),
    h('p', { class: 'quiet' }, `USB installation runs from this computer in Chrome or Edge.${cardNote}`),
  );
}

// The chooser in the page's frame, before any install renders. It counts
// nothing: counting starts with a device. `link.optOut`: countsOptOut's query;
// `link.hash`: the page's fragment, which the footer keeps only as chooserHash
// checks it. Both are required, so no caller can drop the fragment by omission.
export function renderChooser(
  root: HTMLElement,
  devices: readonly TargetProfile[],
  pick: (device: TargetProfile) => void,
  link: { readonly optOut: string | undefined; readonly hash: string },
): void {
  root.replaceChildren(...frame(null, chooserPage(devices, pick), link.optOut && `${link.optOut}${chooserHash(link.hash, devices)}`));
}

// The page around a screen: the wordmark, the screen, and the footer.
// `device` null: the chooser, before the reader picks a device.
function frame(device: TargetProfile | null, content: HTMLElement, optOutHref: string | undefined): HTMLElement[] {
  const guide = device ? presentations[device.id].guide : null;
  return [
    h(
      'header',
      { class: 'brand' },
      h(
        'a',
        { class: 'home-link', href: 'https://readnewt.com/', 'aria-label': 'Newt home' },
        h('img', { class: 'mark', src: wordmark, alt: '', width: '628', height: '210' }),
      ),
      device && h('span', { class: 'for' }, `for ${device.name}`),
    ),
    content,
    h(
      'footer',
      {},
      'Newt never erases your books or settings. USB installation runs in your browser. ',
      // Every footer link opens a new tab: leaving mid-install strands the device.
      ...(guide ? [link('Install guide', guide), ' · '] : []),
      link('Newt on GitHub', REPO_URL),
      ' · ',
      link('Notices', 'NOTICES.txt'),
      optOutHref
        ? h(
            'p',
            {},
            'This page counts: visits, whether you came from another readnewt.com page, and whether your browser can install; ',
            `whether ${device ? `an ${device.shortName}` : 'a reader'} connected, or why not; that an install started, and how it ended; `,
            'whether it installs Newt, and which of its versions, or another firmware; ',
            `and which firmware your ${device ? device.shortName : 'reader'} ran before, with its version, if this page recognises it. `,
            'An install counts once it is written, checked, set to start and the restart is sent. ',
            'A page opened with ?internal is marked as a test. ',
            `Your browser sends the counts to readnewt.com, which Cloudflare hosts; your ${device ? device.shortName : 'reader'} sends nothing. `,
            'They carry no identifier, and no IP address is stored with them. Cloudflare keeps its own security logs of requests to this site. ',
            'To avoid counting, turn on Global Privacy Control or Do Not Track, or ',
            link('open this page without counting', optOutHref),
            '.',
          )
        : h('p', {}, 'This page sends no install counts.'),
    ),
  ];
}

// `optOut`: countsOptOut's query. The footer link adds this screen's own
// fragment, so opting out keeps the device, the choices and Send mode.
export function render(root: HTMLElement, view: View, actions: Actions, newt: NewtOffer, optOut?: string): void {
  const { device } = view;
  const stage = view.setup || view.sending ? null : taskStage(view.screen, device);
  // Keep the live status in place during transfer callbacks and unrelated
  // firmware-fetch renders. Update only the bounded write phase's readout.
  if (stage && activeStage.get(root) === stage) {
    if (view.screen.kind === 'writing' && view.screen.step === 'write') {
      const bar = root.querySelector('progress');
      const status = root.querySelector('.status');
      if (bar) bar.value = view.screen.fraction;
      if (status) status.textContent = `${steps(device).write}… ${Math.round(view.screen.fraction * 100)}%`;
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
  // The device is named as the page's links name it: only when it offers others.
  const hash = pageHash(view.concierge?.choices ?? {}, view.others?.length ? device.id : undefined, Boolean(view.sending));
  host.replaceChildren(...frame(device, content, optOut && `${optOut}${hash}`));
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
        ? `${setupReplyStatus(device).silent} ${openQuickStart(device)}`
        : reply
          ? setupReplyStatus(device)[reply]
          : offerAnnouncement ?? '';
    if (task.announcement.textContent !== announcement) task.announcement.textContent = announcement;
  }
}
