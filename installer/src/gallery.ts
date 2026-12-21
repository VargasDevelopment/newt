// Every screen of the page from fixtures, through the page's own view, for
// screenshots and review. `?state=NAME` shows one; no parameter lists them.
// `?device=ID` picks the device (the registry's first by default); a build
// with more than one device (NEWT_INCLUDE_UNRELEASED=1) adds the chooser.
import './style.css';
import { sha256Hex } from './digest.ts';
import { deviceRegistry } from './device-registry.ts';
import { appImage, CROSSINK, CROSSPOINT, NEWT, otadata, STOCK, type AppSpec } from './fixtures.ts';
import { type Firmware, firmwareName } from './image.ts';
import type { Problem, Screen, Survey } from './session.ts';
import { readChoices, type SetupScreen } from './setup.ts';
import { slotLayout } from './partitions.ts';
import { classify, HEAD_BYTES, OtaState, plan } from './slots.ts';
import { type Actions, type Concierge, type NewtOffer, render, renderChooser, type View } from './view.ts';
import { presentations } from './device-presentation.ts';

const params = new URLSearchParams(location.search);
const device = deviceRegistry.devices.find((profile) => profile.id === params.get('device')) ?? deviceRegistry.devices[0];
// The other devices in this build, as the page would offer them.
const others = deviceRegistry.devices.filter((profile) => profile !== device);
const NEWT_NAME = 'Newt 0.1.0-alpha.11';
// What Chrome on Linux says when the port would not open, for any reason.
const OPEN_FAILED = "NetworkError: Failed to execute 'open' on 'SerialPort': Failed to open serial port.";
const noop = () => {};
const actions: Actions = { installNewt: noop, chooseOther: noop, pickFile: noop, installChosen: noop, next: noop, install: noop, cancel: noop, restart: noop, retry: noop, sendChoices: noop, showSend: noop, showInstall: noop, sendSetup: noop, cancelSetup: noop, join: noop, skipWifi: noop, switchDevice: noop };

// A reader's choices from readnewt.com/choose, as its link carries them.
const HASH = 'orientation=portrait&text-size=24&sleep-screen=book-progress,last-7-days&time-zone=us-pacific&time-format=12h&wifi=set-up';
const concierge: Concierge = { choices: readChoices(HASH, device), device: others.length > 0 ? device.id : undefined };

async function firmware(spec: AppSpec): Promise<Firmware> {
  const image = await appImage({ ...spec, extra: 3_300_000 }, device);
  const identity = classify(image.subarray(0, HEAD_BYTES), device);
  return { name: firmwareName(identity), image, identity, target: device.id };
}

async function survey(running: AppSpec, spare: AppSpec | null, chosen: Firmware): Promise<Survey> {
  const head = async (spec: AppSpec | null) => (spec ? (await appImage(spec, device)).slice(0, HEAD_BYTES) : new Uint8Array(HEAD_BYTES).fill(0xff));
  const found = plan(slotLayout(device), otadata([7, OtaState.Valid], [6, OtaState.Valid]), [await head(running), await head(spare)], device);
  return { firmware: chosen, plan: found };
}

// A first install over the factory firmware, on a device that promises no
// spare for it (Presentation.firstInstall). The firmware comes from the
// presentation, so public builds strip it with an unreleased device.
async function firstInstallScreens(newt: Firmware): Promise<[name: string, screen: Screen][]> {
  const { factoryFirmware, firstInstall } = presentations[device.id];
  if (!factoryFirmware || !firstInstall) return [];
  const first = await survey({ project: factoryFirmware.project, version: 'V1.1.7' }, null, newt);
  return [
    ['summary-first-install', { kind: 'summary', survey: first }],
    ['consent-first-install', { kind: 'consent', survey: first }],
    ['done-first-install', { kind: 'done', survey: first, restarted: true }],
    ['error-write-stopped-first-install', { kind: 'error', problem: { code: 'write-stopped', survey: first } }],
  ];
}

// Setup from the computer, after Newt starts: each step and each quiet end.
function setupViews(done: Screen): [name: string, view: Shown][] {
  const reading = { orientation: 'saved', 'text-size': 'saved', 'sleep-screen': 'saved', 'time-zone': 'saved', 'time-format': 'saved' } as const;
  const steps: [string, SetupScreen][] = [
    ['setup-allow', { kind: 'allow', wifi: false }],
    ['setup-asking', { kind: 'allow', wifi: false, reply: 'asking' }],
    ['setup-saving', { kind: 'saving', results: { orientation: 'saved', 'text-size': 'saved' } }],
    ['setup-allow-wifi', { kind: 'allow', wifi: true }],
    ['setup-networks', { kind: 'networks', names: ['HomeNet', 'Pond 5G', 'Library guest'], results: reading }],
    ['setup-networks-wrong-password', { kind: 'networks', names: ['HomeNet', 'Pond 5G', 'Library guest'], results: reading, failed: 'Pond 5G' }],
    ['setup-joining', { kind: 'joining', name: 'HomeNet', results: reading }],
    ['setup-ended-not-now', { kind: 'ended', why: 'not-now', results: {} }],
    ['setup-ended-cancelled', { kind: 'ended', why: 'cancelled', results: {} }],
    ['setup-ended-no-answer', { kind: 'ended', why: 'no-answer', results: {} }],
    ['setup-ended-lost', { kind: 'ended', why: 'lost', results: { orientation: 'saved', 'text-size': 'saved', 'sleep-screen': 'not-confirmed', 'time-zone': 'not-confirmed', 'time-format': 'not-confirmed', wifi: 'not-saved' } }],
    ['setup-ended-wifi-not-now', { kind: 'ended', why: 'wifi-not-now', results: { ...reading, wifi: 'skipped' } }],
    ['setup-ended-wifi-skipped', { kind: 'ended', why: 'wifi-skipped', results: { ...reading, wifi: 'skipped' } }],
    ['setup-ended-wifi-cancelled', { kind: 'ended', why: 'wifi-cancelled', results: { ...reading, wifi: 'skipped' } }],
    ['setup-ended-wifi-unavailable', { kind: 'ended', why: 'wifi-unavailable', results: { ...reading, wifi: 'not-saved' } }],
    ['setup-ended-incomplete', { kind: 'ended', why: 'incomplete', results: { ...reading, 'sleep-screen': 'not-saved', wifi: 'saved' } }],
  ];
  return steps.map(([name, setup]) => [name, { screen: done, setup, concierge }]);
}

async function screens(): Promise<[name: string, screen: Screen | Shown, offer?: NewtOffer][]> {
  const newt = await firmware(NEWT);
  const crossInk = await firmware(CROSSINK);
  const fresh = await survey(CROSSPOINT, null, newt);
  const replacing = await survey(CROSSINK, STOCK, newt);
  const error = (problem: Problem): Screen => ({ kind: 'error', problem });
  return [
    ['start', { kind: 'start' }],
    ['start-loading', { kind: 'start' }, { status: 'loading' }],
    ['start-download-failed', { kind: 'start' }, { status: 'failed' }],
    ['unsupported', { kind: 'unsupported' }],
    ['choose', { kind: 'choose' }],
    ['choose-chosen', { kind: 'choose', firmware: crossInk }],
    ['connecting', { kind: 'connecting' }],
    ['connecting-opening', { kind: 'connecting', stage: 'opening' }],
    ['connecting-layout', { kind: 'connecting', stage: 'layout' }],
    ['connecting-records', { kind: 'connecting', stage: 'records' }],
    ['checking', { kind: 'checking' }],
    ['summary', { kind: 'summary', survey: fresh }],
    ['consent', { kind: 'consent', survey: fresh }],
    ['consent-replaces', { kind: 'consent', survey: replacing }],
    ['writing', { kind: 'writing', survey: fresh, step: 'write', fraction: 0.42 }],
    ['writing-check', { kind: 'writing', survey: fresh, step: 'check', fraction: 1 }],
    ['starting', { kind: 'starting', survey: fresh, secondsLeft: 23 }],
    ['done', { kind: 'done', survey: fresh, restarted: true }],
    ['done-from-crossink', { kind: 'done', survey: replacing, restarted: true }],
    ['done-from-stock', { kind: 'done', survey: await survey(STOCK, null, newt), restarted: true }],
    ['done-other-firmware', { kind: 'done', survey: await survey(NEWT, CROSSINK, crossInk), restarted: true }],
    ['already', { kind: 'already', survey: fresh }],
    ['error-not-found', error({ code: 'not-found' })],
    ['error-no-connection', error({ code: 'no-connection', portOpened: true })],
    ['error-no-connection-port', error({ code: 'no-connection', portOpened: false, detail: OPEN_FAILED })],
    ['error-no-connection-linux', { screen: error({ code: 'no-connection', portOpened: false, detail: OPEN_FAILED }), linux: true }],
    ['error-no-connection-linux-talk', { screen: error({ code: 'no-connection', portOpened: true }), linux: true }],
    ['error-not-x3', error({ code: 'not-x3' })],
    ...others.map((other): [string, Screen] => [`error-not-x3-found-${other.shortName.toLowerCase()}`, error({ code: 'not-x3', found: other.id })]),
    ['error-flash-size-unverified', error({ code: 'flash-size-unverified', detectedBytes: null })],
    ['error-flash-size-unexpected', error({ code: 'flash-size-unverified', detectedBytes: 4 << 20 })],
    ['error-newt-file', error({ code: 'newt-file' })],
    ['error-bad-file-not-firmware', error({ code: 'bad-file', problem: 'not-firmware' })],
    ['error-bad-file-damaged', error({ code: 'bad-file', problem: 'damaged' })],
    ['error-bad-file-too-large', error({ code: 'bad-file', problem: 'too-large' })],
    ['error-bad-file-extra-data', error({ code: 'bad-file', problem: 'extra-data' })],
    ['error-unknown-layout', error({ code: 'refused', reason: 'unknown-layout' })],
    ['error-changing', error({ code: 'refused', reason: 'changing' })],
    ['error-no-selection', error({ code: 'refused', reason: 'no-selection' })],
    ['error-boot-slot-not-app', error({ code: 'refused', reason: 'boot-slot-not-app' })],
    ['error-kept-damaged', error({ code: 'refused', reason: 'kept-damaged' })],
    ['error-sequence-exhausted', error({ code: 'refused', reason: 'sequence-exhausted' })],
    ['error-write-stopped', error({ code: 'write-stopped', survey: replacing })],
    ['error-check-failed', error({ code: 'check-failed', survey: replacing })],
    ['error-not-selected', error({ code: 'not-selected', survey: replacing })],
    ['error-unconfirmed', error({ code: 'unconfirmed', survey: fresh })],
    ...(await firstInstallScreens(newt)),
    ['concierge-start', { screen: { kind: 'start' }, concierge }],
    ['concierge-already', { screen: { kind: 'already', survey: fresh }, concierge }],
    ['concierge-already-cancelled', { screen: { kind: 'already', survey: fresh }, concierge, setupCancelled: true }],
    ['concierge-done-not-restarted', { screen: { kind: 'done', survey: fresh, restarted: false }, concierge }],
    ...setupViews({ kind: 'done', survey: fresh, restarted: true }),
    // Send to my Newt: the same setup, on a Newt that already runs.
    ['send-start', { screen: { kind: 'start' }, concierge, sending: true }],
    ['send-start-cancelled', { screen: { kind: 'start' }, concierge, sending: true, setupCancelled: true }],
    ['send-waiting-for-reply', { screen: { kind: 'start' }, setup: { kind: 'allow', wifi: false, reply: 'silent' }, concierge, sending: true }],
    ['send-ended-not-now', { screen: { kind: 'start' }, setup: { kind: 'ended', why: 'not-now', results: {} }, concierge, sending: true }],
    ['send-ended-no-answer', { screen: { kind: 'start' }, setup: { kind: 'ended', why: 'no-answer', results: {} }, concierge, sending: true }],
    ['send-ready', { screen: { kind: 'start' }, setup: { kind: 'ready', books: true, place: true }, concierge, sending: true }],
  ];
}

// Every screen is the page's own device's.
type Shown = Omit<View, 'device'>;

function asView(entry: Screen | Shown): View {
  return 'kind' in entry ? { device, screen: entry, others } : { device, others, ...entry };
}

// The chooser, which only a page offering more than one device shows.
function chooser(root: HTMLElement): void {
  renderChooser(root, deviceRegistry.devices, noop, { optOut: undefined, hash: '' });
}

async function main(): Promise<void> {
  const root = document.getElementById('app');
  if (!root) return;
  const wanted = params.get('state');
  const openSet = new Set((params.get('open') ?? '').split(',').filter(Boolean));
  const newt = await firmware(NEWT);
  const all = await screens();
  const ready: NewtOffer = {
    status: 'ready',
    name: NEWT_NAME,
    version: NEWT.version ?? '0.1.0-alpha.11',
    size: newt.image.byteLength,
    sha256: await sha256Hex(newt.image),
    downloadUrl: '#verified-newt-blob',
  };
  const applyOpen = (container: HTMLElement) => {
    const selectors: Record<string, string> = {
      card: '.card-path',
      details: '.file-details',
      troubleshoot: '.card-troubleshoot',
      other: '.card-other-fw',
    };
    for (const key of openSet) {
      const selector = selectors[key];
      const details = selector ? container.querySelector<HTMLDetailsElement>(selector) : null;
      if (details) details.open = true;
    }
  };
  if (wanted === 'chooser' && others.length > 0) {
    chooser(root);
  } else if (wanted) {
    const found = all.find(([name]) => name === wanted);
    if (!found) throw new Error(`No screen named ${wanted}`);
    render(root, asView(found[1]), actions, found[2] ?? ready);
    applyOpen(root);
  } else {
    const chooserFrame = document.createElement('div');
    chooserFrame.id = 'chooser';
    if (others.length > 0) chooser(chooserFrame);
    root.replaceChildren(
      ...(others.length > 0 ? [chooserFrame] : []),
      ...all.map(([name, screen, offer]) => {
        const frame = document.createElement('div');
        frame.id = name;
        render(frame, asView(screen), actions, offer ?? ready);
        applyOpen(frame);
        return frame;
      }),
    );
  }
  document.body.dataset.ready = String(all.length);
}

void main();
