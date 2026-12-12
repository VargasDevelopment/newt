import { afterEach, describe, expect, it, vi } from 'vitest';
import { appImage, NEWT, otadata, X3_LAYOUT } from '../src/fixtures.ts';
import { firmwareName } from '../src/image.ts';
import type { Problem, Survey } from '../src/session.ts';
import { readChoices } from '../src/setup.ts';
import { classify, HEAD_BYTES, OtaState, plan } from '../src/slots.ts';
import { type Actions, desktopLinux, type NewtOffer, render, type View } from '../src/view.ts';
import { Element } from './fake-dom.ts';
import { deviceRegistry } from '../src/device-registry.ts';
import { pageDevice, presentations } from '../src/device-presentation.ts';
import { X3 } from '../src/devices.ts';

// Chrome's reduced user agents. Only desktop Linux needs a serial group.
it.each([
  ['desktop Linux', 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36', true],
  ['ChromeOS', 'Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36', false],
  ['Android', 'Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Mobile Safari/537.36', false],
  ['Windows', 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36', false],
  ['macOS', 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36', false],
] as const)('%s', (_name, userAgent, linux) => expect(desktopLinux(userAgent)).toBe(linux));

function all(element: Element, tag: string): Element[] {
  return [...element.descendants()].filter((child) => child.tag === tag);
}

afterEach(() => vi.unstubAllGlobals());

const noop = () => {};
const actions: Actions = { installNewt: noop, chooseOther: noop, pickFile: noop, installChosen: noop, next: noop, install: noop, cancel: noop, restart: noop, retry: noop, sendChoices: noop, showSend: noop, showInstall: noop, sendSetup: noop, cancelSetup: noop, join: noop, skipWifi: noop };

function renderError(problem: Problem, linux = false): Element {
  vi.stubGlobal('document', { createElement: (tag: string) => new Element(tag) });
  const root = new Element('main');
  render(root as unknown as HTMLElement, { device: X3, screen: { kind: 'error', problem }, linux }, actions, { status: 'loading' });
  return root;
}

describe('a port that would not open', () => {
  const failed: Problem = { code: 'no-connection', portOpened: false, detail: 'NetworkError: Failed to open serial port.' };

  function commands(problem: Problem, linux: boolean): (Element | string)[][] {
    return [...renderError(problem, linux).descendants()]
      .filter((node) => node.className.split(/\s+/).includes('command'))
      .flatMap((block) => all(block, 'code').map((code) => code.children));
  }

  it('gives Linux each group command whole, as one line to copy', () =>
    expect(commands(failed, true)).toEqual([['sudo usermod -aG dialout $USER'], ['sudo usermod -aG uucp $USER']]));

  it.each([
    ['another platform', failed, false],
    ['Linux, once the port opened', { code: 'no-connection', portOpened: true }, true],
  ] as const)('gives %s no commands', (_name, problem, linux) => expect(commands(problem, linux)).toEqual([]));
});

it.each([
  [null, 'Reconnect your X3 and try again.', 'unavailable'],
  [4 << 20, 'Check that you selected your X3 and try again.', '4 MiB'],
] as const)('explains what to try when the storage check reports %s bytes', (detectedBytes, advice, detected) => {
  const root = renderError({ code: 'flash-size-unverified', detectedBytes });
  expect(all(root, 'h1').map((heading) => heading.children)).toEqual([["Couldn't verify device storage."]]);
  const [details] = all(root, 'details');
  if (!details) throw new Error('Missing storage details');
  expect(details.attributes.has('open')).toBe(false);
  expect(all(details, 'p').map((paragraph) => paragraph.children)).toEqual([[
    `Chip: ESP32-C3. Flash storage: ${detected}. Expected: 16 MiB.`,
  ]]);
  expect(all(root, 'p').some((paragraph) => paragraph.children.includes(advice))).toBe(true);
});

it('keeps the task status and page in place during unrelated renders', () => {
  vi.useFakeTimers();
  vi.stubGlobal('document', { createElement: (tag: string) => new Element(tag) });
  const root = new Element('main');
  const view = { device: X3, screen: { kind: 'checking' } } as const;
  render(root as unknown as HTMLElement, view, actions, { status: 'loading' });
  const content = all(root, 'section')[0];
  const announcement = all(root, 'p').find((node) => node.attributes.get('role') === 'status');
  vi.advanceTimersByTime(6000);
  render(root as unknown as HTMLElement, view, actions, { status: 'failed' });
  expect(all(root, 'section')[0]).toBe(content);
  expect(all(root, 'p').find((node) => node.attributes.get('role') === 'status')).toBe(announcement);
  render(root as unknown as HTMLElement, { device: X3, screen: { kind: 'start' } }, actions, { status: 'failed' });
  vi.runAllTimers();
  expect(vi.getTimerCount()).toBe(0);
  vi.useRealTimers();
});


it('attaches an empty announcement host before updating it, and keeps it across screens', () => {
  vi.useFakeTimers();
  vi.stubGlobal('document', { createElement: (tag: string) => new Element(tag) });
  const root = new Element('main');
  const show = (screen: import('../src/session.ts').Screen) =>
    render(root as unknown as HTMLElement, { device: X3, screen }, actions, { status: 'loading' });
  show({ kind: 'connecting', stage: 'opening' });
  const announcement = all(root, 'p').find((node) => node.attributes.get('role') === 'status')!;
  expect(announcement.textContent).toBe('');
  vi.advanceTimersByTime(0);
  expect(announcement.textContent).toBe('Connecting to your X3.');
  show({ kind: 'checking' });
  expect(all(root, 'p').find((node) => node.attributes.get('role') === 'status')).toBe(announcement);
  vi.advanceTimersByTime(0);
  expect(announcement.textContent).toContain('Nothing has been written.');
  show({ kind: 'error', problem: { code: 'not-found' } });
  expect(vi.getTimerCount()).toBe(0);
  expect(announcement.textContent).toBe('');
  vi.useRealTimers();
});

async function newtSurvey(): Promise<Survey> {
  const image = await appImage(NEWT);
  const head = image.slice(0, HEAD_BYTES);
  const identity = classify(head, X3);
  const empty = new Uint8Array(HEAD_BYTES).fill(0xff);
  const found = plan(X3_LAYOUT, otadata([7, OtaState.Valid], [6, OtaState.Valid]), [head, empty], X3);
  return { firmware: { name: firmwareName(identity), image, identity, target: X3.id }, plan: found };
}

function renderView(view: View, overrides: Partial<Actions> = {}, offer: NewtOffer = { status: 'loading' }): Element {
  vi.stubGlobal('document', { createElement: (tag: string) => new Element(tag) });
  const root = new Element('main');
  render(root as unknown as HTMLElement, view, { ...actions, ...overrides }, offer);
  return root;
}

describe('already installed screen', () => {
  it('shows numbered Quick start steps and quiet note when concierge choices are present', async () => {
    const survey = await newtSurvey();
    const concierge = { choices: readChoices('#orientation=portrait', X3) };
    const root = renderView({ device: X3, screen: { kind: 'already', survey }, concierge });
    const [steps] = all(root, 'ol');
    expect(steps?.className).toBe('steps');
    expect(all(root, 'li').map((item) => item.textContent)).toEqual([
      'On your X3, open Settings, then Quick start.',
      'Click Send choices.',
      'Press Allow on your X3.',
    ]);
    expect(all(root, 'button').map((node) => node.textContent)).toEqual(['Send choices', 'Start over']);
    expect(all(root, 'p').some((node) => node.className === 'quiet' && node.textContent === 'Your X3 takes choices only while Quick start is open.')).toBe(true);
  });

  it('keeps the plain already-installed screen unchanged without concierge choices', async () => {
    const survey = await newtSurvey();
    const root = renderView({ device: X3, screen: { kind: 'already', survey } });
    expect(all(root, 'ol')).toEqual([]);
    expect(all(root, 'p').map((node) => node.textContent)).toContain('Your X3 runs it now, so there is nothing to do.');
    expect(all(root, 'button').map((node) => node.textContent)).toEqual(['Start over']);
  });
});

describe('setup Allow and Saving screens', () => {
  const concierge = { choices: readChoices('#orientation=portrait', X3) };

  it('offers a secondary Cancel button while waiting for Allow, and disables it while cancelling', () => {
    const cancelSetup = vi.fn();
    const waiting = renderView({ device: X3, screen: { kind: 'start' }, setup: { kind: 'allow', wifi: false }, concierge }, { cancelSetup });
    const [cancel] = all(waiting, 'button');
    expect(cancel?.textContent).toBe('Cancel');
    expect(cancel?.className).toBe('button secondary');
    expect((cancel as unknown as HTMLButtonElement).disabled).toBe(false);
    cancel?.dispatchEvent(new Event('click'));
    expect(cancelSetup).toHaveBeenCalledOnce();

    const cancelling = renderView({ device: X3, screen: { kind: 'start' }, setup: { kind: 'allow', wifi: false, cancelling: true }, concierge }, { cancelSetup });
    const [disabled] = all(cancelling, 'button');
    expect((disabled as unknown as HTMLButtonElement).disabled).toBe(true);
    expect(cancelling.querySelector('.status')?.textContent).toBe('Cancelling…');
  });

  it('removes the Cancel button once saving has started', () => {
    const saving = renderView({ device: X3, screen: { kind: 'start' }, setup: { kind: 'saving', results: { orientation: 'saved' } }, concierge });
    expect(all(saving, 'button')).toEqual([]);
  });

  it.each([
    ['cancel-setup', 'silent', 'cancel-setup'],
    ['retry-setup', 'silent', 'retry-setup'],
    ['retry-setup', 'asking', 'cancel-setup'],
  ] as const)('preserves focus from %s when the reply state becomes %s', (focused, reply, expected) => {
    class Focusable extends Element {
      focus() { documentStub.activeElement = this; }
    }
    const documentStub = { createElement: (tag: string) => new Focusable(tag), activeElement: null as Focusable | null };
    vi.stubGlobal('document', documentStub);
    const root = new Element('main');
    const paint = (reply: 'silent' | 'asking' | undefined) => render(
      root as unknown as HTMLElement,
      { device: X3, screen: { kind: 'start' }, setup: { kind: 'allow', wifi: false, ...(reply ? { reply } : {}) }, concierge },
      actions,
      { status: 'loading' },
    );
    paint(focused === 'retry-setup' ? 'silent' : undefined);
    (root.querySelector(`#${focused}`) as Focusable).focus();
    paint(reply);
    expect(documentStub.activeElement).toBe(root.querySelector(`#${expected}`));
  });
});

describe('pending consent dismissal guidance after cancel', () => {
  const concierge = { choices: readChoices('#orientation=portrait&wifi=set-up', X3) };
  const SETUP_NOTICE = 'If your X3 already shows “Set up from your computer?”, choose Not now on your X3 before trying again.';
  const WIFI_NOTICE = 'If your X3 already shows “Set up Wi-Fi from your computer?”, choose Not now on your X3 before trying again.';

  it('shows the notice on already and sendStart only when returning from a cancelled wait', async () => {
    const survey = await newtSurvey();
    const alreadyNormal = renderView({ device: X3, screen: { kind: 'already', survey }, concierge });
    expect(alreadyNormal.textContent).not.toContain(SETUP_NOTICE);
    expect(alreadyNormal.querySelector('.outcome')).toBeNull();

    const alreadyCancelled = renderView({ device: X3, screen: { kind: 'already', survey }, concierge, setupCancelled: true });
    expect(alreadyCancelled.querySelector('.outcome')?.textContent).toBe(SETUP_NOTICE);

    const sendNormal = renderView({ device: X3, screen: { kind: 'start' }, concierge, sending: true });
    expect(sendNormal.textContent).not.toContain(SETUP_NOTICE);
    expect(sendNormal.querySelector('.outcome')).toBeNull();

    const sendCancelled = renderView({ device: X3, screen: { kind: 'start' }, concierge, sending: true, setupCancelled: true });
    expect(sendCancelled.querySelector('.outcome')?.textContent).toBe(SETUP_NOTICE);
  });

  it('shows the notice on cancelled ended screens and omits it on non-cancelled endings', () => {
    const postInstallCancelled = renderView({ device: X3, screen: { kind: 'start' }, setup: { kind: 'ended', why: 'cancelled', results: {} }, concierge });
    expect(postInstallCancelled.querySelector('.outcome')?.textContent).toBe(SETUP_NOTICE);

    const wifiCancelled = renderView({ device: X3,
      screen: { kind: 'start' },
      setup: { kind: 'ended', why: 'wifi-cancelled', results: { orientation: 'saved', wifi: 'skipped' } },
      concierge,
    });
    expect(wifiCancelled.querySelector('.outcome')?.textContent).toBe(WIFI_NOTICE);

    for (const why of ['not-now', 'no-answer', 'lost', 'wifi-skipped', 'wifi-not-now'] as const) {
      const other = renderView({ device: X3,
        screen: { kind: 'start' },
        setup: { kind: 'ended', why, results: why.startsWith('wifi') ? { orientation: 'saved', wifi: 'skipped' } : {} },
        concierge,
      });
      expect(other.querySelector('.outcome')).toBeNull();
      expect(other.textContent).not.toContain('choose Not now on your X3 before trying again');
    }
  });
});

describe('SD card fallback path (NEWT-353)', () => {
  const readyOffer: NewtOffer = {
    status: 'ready',
    name: 'Newt 0.13.1',
    version: '0.13.1',
    size: 4_145_440,
    sha256: '6d40d52fdaba77c85390b28350f761829d4b1c8d1daee9a7bcac034e8700110b',
    downloadUrl: 'blob:https://readnewt.com/verified-newt',
  };
  const concierge = { choices: readChoices('#orientation=portrait', X3) };
  const USB_HINT = "Can't connect your X3? You may be able to install Newt from your SD card instead.";
  const CONCIERGE_NOTE =
    "You'll make your selections on your Newt instead. Installing from the SD card doesn't automatically apply your choices from this page.";

  it('places collapsed SD card disclosure on start, conciergeStart, not-found, and no-connection, and open on unsupported', () => {
    for (const [view, expectOpen, expectHint, expectConcierge] of [
      [{ device: X3, screen: { kind: 'start' } }, false, false, false],
      [{ device: X3, screen: { kind: 'start' }, concierge }, false, false, true],
      [{ device: X3, screen: { kind: 'unsupported' } }, true, false, false],
      [{ device: X3, screen: { kind: 'unsupported' }, concierge }, true, false, true],
      [{ device: X3, screen: { kind: 'error', problem: { code: 'not-found' } } }, false, true, false],
      [{ device: X3, screen: { kind: 'error', problem: { code: 'not-found' } }, concierge }, false, true, true],
      [{ device: X3, screen: { kind: 'error', problem: { code: 'no-connection', portOpened: true } } }, false, true, false],
      [{ device: X3, screen: { kind: 'error', problem: { code: 'no-connection', portOpened: true } }, concierge }, false, true, true],
      [{ device: X3, screen: { kind: 'error', problem: { code: 'no-connection', portOpened: false, detail: 'err' } }, linux: true }, false, true, false],
    ] as [View, boolean, boolean, boolean][]) {
      const root = renderView(view, {}, readyOffer);
      const card = root.querySelector('.card-path') as (Element & { open?: boolean }) | null;
      expect(card).not.toBeNull();
      expect(Boolean(card?.open)).toBe(expectOpen);
      expect(card?.querySelector('summary')?.textContent).toBe('Install from your SD card');
      expect(root.textContent.includes(USB_HINT)).toBe(expectHint);
      expect(card?.textContent.includes(CONCIERGE_NOTE)).toBe(expectConcierge);
    }
  });

  it('withholds SD card recommendation on positively identified unqualified partition layout', () => {
    const root = renderView({ device: X3, screen: { kind: 'error', problem: { code: 'refused', reason: 'unknown-layout' } } }, {}, readyOffer);
    expect(root.querySelector('.card-path')).toBeNull();
    expect(all(root, 'a').some((link) => link.attributes.has('download'))).toBe(false);
    expect(root.textContent).not.toContain('Download Newt');
    expect(root.textContent).not.toContain('Install from your SD card');
  });

  it('serves verified Blob URL as update.bin when ready, puts technical metadata in collapsed File details, and fails closed when loading or failed', () => {
    const loading = renderView({ device: X3, screen: { kind: 'start' } }, {}, { status: 'loading' });
    const loadingText = loading.querySelector('.card-path')?.textContent ?? '';
    expect(loadingText).toContain('Preparing your download…');
    expect(loadingText).not.toContain('Download update.bin above');
    expect(loading.querySelector('.card-steps')).toBeNull();
    expect(all(loading, 'a').filter((a) => a.attributes.has('download'))).toEqual([]);

    const failed = renderView({ device: X3, screen: { kind: 'start' } }, {}, { status: 'failed' });
    const failedText = failed.querySelector('.card-path')?.textContent ?? '';
    expect(failedText).toContain("Couldn't prepare your download. Refresh this page to try again.");
    expect(failedText).not.toContain('Download update.bin above');
    expect(failed.querySelector('.card-steps')).toBeNull();
    expect(all(failed, 'a').filter((a) => a.attributes.has('download'))).toEqual([]);

    const ready = renderView({ device: X3, screen: { kind: 'start' } }, {}, readyOffer);
    const downloads = all(ready, 'a').filter((a) => a.attributes.has('download'));
    const stockBtn = downloads.find((a) => a.attributes.get('download') === 'update.bin');
    expect(stockBtn?.textContent).toBe('Download Newt');
    expect(stockBtn?.attributes.get('href')).toBe(readyOffer.downloadUrl);
    expect(ready.querySelector('.card-meta')?.textContent).toBe('Newt 0.13.1 · update.bin');

    const fileDetails = ready.querySelector('.file-details') as (Element & { open?: boolean }) | null;
    expect(fileDetails).not.toBeNull();
    expect(Boolean(fileDetails?.open)).toBe(false);
    expect(fileDetails?.querySelector('summary')?.textContent).toBe('File details');
    expect(fileDetails?.textContent).toContain('4,145,440 bytes');
    expect(fileDetails?.textContent).toContain(readyOffer.sha256);

    const otherBtn = downloads.find((a) => a.attributes.get('download') === 'newt.bin');
    expect(otherBtn?.attributes.get('href')).toBe(readyOffer.downloadUrl);
  });

  it('powers off before card removal, uses verified button combo and timings, and never says top-left', () => {
    const root = renderView({ device: X3, screen: { kind: 'start' } }, {}, readyOffer);
    const card = root.querySelector('.card-path')!;
    const steps = all(card.querySelector('.card-steps')!, 'li').map((item) => item.textContent);
    expect(steps[1]).toContain('Charge your X3 first');
    expect(steps[1]).toContain('turn your X3 completely off');
    expect(steps[2]).toContain("Remove your X3's microSD card");
    expect(steps[3]).toContain('Power and the left-side button');
    expect(steps[3]).toContain('about 5 seconds');
    expect(steps[4]).toContain('about 20 seconds');
    const text = card.textContent;
    expect(text.toLowerCase()).not.toContain('top-left');
    expect(text.toLowerCase()).not.toContain('top left');
    expect(text).toContain('In simulator tests of stock v5.2.13');
    expect(text).toContain('Power your X3 completely off, remove and re-insert the card');
    expect(card.querySelector('.x3-diagram')?.tag).toBe('svg');
    expect(card.querySelector('.card-other-fw')?.querySelector('summary')?.textContent).toBe('Already running CrossPoint or CrossInk?');
  });

  it('preserves open state, summary focus, and announces readiness or failure when the offer settles on the same screen', () => {
    class Focusable extends Element {
      focus() { documentStub.activeElement = this; }
    }
    const documentStub = { createElement: (tag: string) => new Focusable(tag), activeElement: null as Focusable | null };
    vi.stubGlobal('document', documentStub);
    const root = new Element('main');
    render(root as unknown as HTMLElement, { device: X3, screen: { kind: 'start' } }, actions, { status: 'loading' });
    const cardBefore = root.querySelector('.card-path') as Focusable & { open?: boolean };
    cardBefore.open = true;
    (root.querySelector('#card-path-summary') as Focusable).focus();

    render(root as unknown as HTMLElement, { device: X3, screen: { kind: 'start' } }, actions, readyOffer);
    const cardAfter = root.querySelector('.card-path') as Focusable & { open?: boolean };
    expect(cardAfter.open).toBe(true);
    expect(documentStub.activeElement).toBe(root.querySelector('#card-path-summary'));
    expect(all(root, 'p').find((node) => node.attributes.get('role') === 'status')?.textContent).toBe('Download Newt is ready.');

    // Also verify failure transition announcement while open.
    const rootFail = new Element('main');
    render(rootFail as unknown as HTMLElement, { device: X3, screen: { kind: 'start' } }, actions, { status: 'loading' });
    (rootFail.querySelector('.card-path') as Focusable & { open?: boolean }).open = true;
    render(rootFail as unknown as HTMLElement, { device: X3, screen: { kind: 'start' } }, actions, { status: 'failed' });
    expect(all(rootFail, 'p').find((node) => node.attributes.get('role') === 'status')?.textContent).toBe(
      "Couldn't prepare your download. Refresh this page to try again.",
    );

    // Navigating to a different screen does not carry open state over.
    render(root as unknown as HTMLElement, { device: X3, screen: { kind: 'error', problem: { code: 'not-found' } } }, actions, readyOffer);
    const cardNext = root.querySelector('.card-path') as Focusable & { open?: boolean };
    expect(Boolean(cardNext.open)).toBe(false);
  });
});

describe('the device the page is for', () => {
  it('is the one released device; the A4 stays off the public page', () => {
    expect(pageDevice()).toBe(X3);
    expect(Object.entries(presentations).filter(([, shown]) => shown.released).map(([id]) => id)).toEqual([X3.id]);
  });

  it.each(deviceRegistry.devices)("names only $shortName on every screen, with only its own install paths", async (device) => {
    vi.stubGlobal('document', { createElement: (tag: string) => new Element(tag) });
    const survey = await newtSurvey();
    const problems: Problem[] = [
      { code: 'not-found' }, { code: 'no-connection', portOpened: false }, { code: 'not-x3' }, { code: 'flash-size-unverified', detectedBytes: null },
      { code: 'bad-file', problem: 'not-firmware' }, { code: 'refused', reason: 'unknown-layout' }, { code: 'refused', reason: 'no-selection' },
      { code: 'write-stopped', survey }, { code: 'unconfirmed', survey },
    ];
    const views: View[] = [
      ...(['start', 'unsupported', 'choose', 'checking'] as const).map((kind) => ({ device, screen: { kind } })),
      { device, screen: { kind: 'connecting', stage: 'opening' } },
      { device, screen: { kind: 'summary', survey } },
      { device, screen: { kind: 'writing', survey, step: 'restart', fraction: 1 } },
      { device, screen: { kind: 'done', survey, restarted: true } },
      ...problems.map((problem) => ({ device, screen: { kind: 'error', problem } }) as const),
      { device, screen: { kind: 'start' }, setup: { kind: 'allow', wifi: false }, concierge: { choices: readChoices('#orientation=portrait', device) } },
    ];
    const others = deviceRegistry.devices.filter((each) => each !== device);
    for (const view of views) {
      const text = renderView(view, {}, { status: 'loading' }).textContent;
      expect(text, view.screen.kind).toContain(device.shortName);
      // The fake DOM joins text without spaces: only a name's start is a word boundary.
      for (const other of others) expect(text, view.screen.kind).not.toMatch(new RegExp(`\\b(${other.shortName}|${other.name})`));
    }
    expect(renderView({ device, screen: { kind: 'start' } }).querySelector('.card-path') !== null).toBe(presentations[device.id].cardPath !== null);
    // The screens' own instructions, where the header's device name cannot answer for them.
    const { press, otherFirmware, guide } = presentations[device.id];
    const footer = renderView({ device, screen: { kind: 'start' } }).querySelector('footer')?.textContent;
    expect(footer?.includes('Install guide')).toBe(guide !== null);
    const chooser = renderView({ device, screen: { kind: 'choose' } }).textContent;
    for (const maker of Object.values(presentations).flatMap((each) => each.otherFirmware)) expect(chooser.includes(maker.name), maker.name).toBe(otherFirmware.includes(maker));
    const asking = renderView({ device, screen: { kind: 'start' }, setup: { kind: 'allow', wifi: false, reply: 'asking' }, concierge: { choices: readChoices('#orientation=portrait', device) } }).textContent;
    expect(asking).toContain(`${press} Allow on your ${device.shortName}`);
    expect(asking).not.toMatch(press === 'Press' ? /tap Allow/i : /press Allow/i);
  });
});
