import { afterEach, describe, expect, it, vi } from 'vitest';
import { type AppSpec, appImage, CROSSPOINT, NEWT, otadata, X3_LAYOUT } from '../src/fixtures.ts';
import { EEGO_STOCK } from './eego-stock.ts';
import { firmwareName } from '../src/image.ts';
import type { Problem, Screen, Survey } from '../src/session.ts';
import { readChoices } from '../src/setup.ts';
import { classify, HEAD_BYTES, OtaState, plan } from '../src/slots.ts';
import { slotLayout } from '../src/partitions.ts';
import { type Actions, desktopLinux, type NewtOffer, render, renderChooser, type View } from '../src/view.ts';
import { Element } from './fake-dom.ts';
import { deviceRegistry } from '../src/device-registry.ts';
import { deviceHash, linkedDevice, offeredDevices, presentations } from '../src/device-presentation.ts';
import { A4, X3 } from '../src/devices.ts';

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
const actions: Actions = { installNewt: noop, chooseOther: noop, pickFile: noop, installChosen: noop, next: noop, install: noop, cancel: noop, restart: noop, retry: noop, sendChoices: noop, showSend: noop, showInstall: noop, sendSetup: noop, cancelSetup: noop, join: noop, skipWifi: noop, switchDevice: noop };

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

function optOutHref(root: Element): string | undefined {
  return all(root, 'a').find((node) => node.textContent === 'open this page without counting')?.attributes.get('href');
}

// The opt-out reopens this screen uncounted: its link is the screen's own
// checked state, never the incoming link.
describe('the count opt-out link', () => {
  const OPT_OUT = '?nocount&debug&internal';
  const a4Choices = { choices: readChoices('#orientation=portrait&sleep-screen=book-progress,last-7-days&password=x', A4), device: A4.id };

  it.each([
    ['an A4 picked from two', { device: A4, others: [X3] }, '#device=eego-a4'],
    ['an X3 picked from two', { device: X3, others: [A4] }, '#device=xteink-x3'],
    ['the only offered device', { device: X3 }, ''],
    ['Concierge choices', { device: A4, others: [X3], concierge: a4Choices }, '#device=eego-a4&orientation=portrait&sleep-screen=book-progress%2Clast-7-days'],
    ['Send mode', { device: A4, others: [X3], concierge: a4Choices, sending: true }, '#device=eego-a4&orientation=portrait&sleep-screen=book-progress%2Clast-7-days&send=1'],
  ] as const)('keeps %s', (_name, view, hash) => {
    vi.stubGlobal('document', { createElement: (tag: string) => new Element(tag) });
    const root = new Element('main');
    render(root as unknown as HTMLElement, { ...view, screen: { kind: 'start' } }, actions, { status: 'loading' }, OPT_OUT);
    expect(optOutHref(root)).toBe(`${OPT_OUT}${hash}`);
  });

  it('follows a pick on the chooser and each change of Send mode', () => {
    vi.stubGlobal('document', { createElement: (tag: string) => new Element(tag) });
    const root = new Element('main');
    const page = root as unknown as HTMLElement;
    renderChooser(page, [X3, A4], () => {}, { optOut: '?nocount', hash: '#device=xteink-x4&orientation=portrait&password=x' });
    expect(optOutHref(root)).toBe('?nocount#orientation=portrait');
    const concierge = { choices: readChoices('#orientation=portrait', A4), device: A4.id };
    const view = { device: A4, others: [X3], concierge, screen: { kind: 'start' } } as const;
    render(page, view, actions, { status: 'loading' }, '?nocount');
    expect(optOutHref(root)).toBe('?nocount#device=eego-a4&orientation=portrait');
    render(page, { ...view, sending: true }, actions, { status: 'loading' }, '?nocount');
    expect(optOutHref(root)).toBe('?nocount#device=eego-a4&orientation=portrait&send=1');
    render(page, view, actions, { status: 'loading' }, '?nocount');
    expect(optOutHref(root)).toBe('?nocount#device=eego-a4&orientation=portrait');
  });

  it('is absent when the page does not count', () => {
    const root = renderView({ device: A4, others: [X3], screen: { kind: 'start' } });
    expect(optOutHref(root)).toBeUndefined();
    expect(root.textContent).toContain('This page sends no install counts.');
  });
});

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
  it('offers every released device and excludes any unreleased device', () => {
    expect(offeredDevices()).toEqual([X3, A4]);
    expect(Object.entries(presentations).filter(([, shown]) => shown.released).map(([id]) => id)).toEqual([X3.id, A4.id]);
    expect(offeredDevices(deviceRegistry.devices, { ...presentations, [A4.id]: { released: false } })).toEqual([X3]);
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

function click(element: Element | null | undefined): void {
  if (!element) throw new Error('Nothing to click');
  element.dispatchEvent(new Event('click'));
}

describe('a page for more than one device', () => {
  it('opens the device its link names, or lets the reader pick', () => {
    // One offered device needs no name, and a link never opens one the page does not offer.
    expect(linkedDevice([X3], '#device=eego-a4')).toBe(X3);
    expect(linkedDevice([X3, A4], '#orientation=portrait&device=eego-a4')).toBe(A4);
    expect(linkedDevice([X3, A4], '')).toBeNull();
    expect(linkedDevice([X3, A4], '#device=xteink-x4')).toBeNull();
  });

  it("names the device in the link and keeps the reader's choices", () => {
    expect(deviceHash('#orientation=portrait&send=1', 'eego-a4')).toBe('#orientation=portrait&send=1&device=eego-a4');
    expect(deviceHash('#device=eego-a4&orientation=portrait', null)).toBe('#orientation=portrait');
    expect(deviceHash('', null)).toBe('');
  });

  it('shows one choice per device, and a pick opens that device', () => {
    vi.stubGlobal('document', { createElement: (tag: string) => new Element(tag) });
    const root = new Element('main');
    const picked: string[] = [];
    renderChooser(root as unknown as HTMLElement, [X3, A4], (device) => picked.push(device.id), { optOut: undefined, hash: '' });
    const readers = all(root, 'button').filter((node) => node.className === 'reader');
    // Literal copy: each hint names what sets that reader apart at a glance.
    expect(readers.map((node) => node.textContent)).toEqual([`${X3.name}Buttons along the bottom edge`, `${A4.name}Touch screen with a Home button`]);
    expect(root.querySelector('.quiet')?.textContent).toBe(
      'USB installation runs from this computer in Chrome or Edge. Xteink X3 can also install from an SD card.',
    );
    click(readers[1]);
    expect(picked).toEqual([A4.id]);
    expect(root.querySelector('.for')).toBeNull();
    expect(root.textContent).toContain('This page sends no install counts.');
  });

  it('offers the count opt-out on the chooser, before any count', () => {
    vi.stubGlobal('document', { createElement: (tag: string) => new Element(tag) });
    const root = new Element('main');
    renderChooser(root as unknown as HTMLElement, [X3, A4], () => {}, { optOut: '?nocount', hash: '' });
    expect(optOutHref(root)).toBe('?nocount');
  });

  it('sends a reader who connected another offered device to its install', () => {
    const switched: (string | null)[] = [];
    const root = renderView({ device: A4, screen: { kind: 'error', problem: { code: 'not-x3', found: X3.id } }, others: [X3] }, { switchDevice: (id) => switched.push(id) });
    expect(all(root, 'h1').map((node) => node.textContent)).toEqual(['This looks like an X3, not an A4']);
    click(all(root, 'button').find((node) => node.textContent === 'Install on your X3'));
    expect(switched).toEqual([X3.id]);
  });

  it('names no device the page does not offer', () => {
    const text = renderView({ device: X3, screen: { kind: 'error', problem: { code: 'not-x3', found: A4.id } } }).textContent;
    expect(text).toContain("This isn't an X3");
    expect(text).not.toMatch(/\bA4|EEGO/);
  });

  it('offers the chooser from the start only beside another device', () => {
    const switched: (string | null)[] = [];
    const root = renderView({ device: A4, screen: { kind: 'start' }, others: [X3] }, { switchDevice: (id) => switched.push(id) });
    click(root.querySelector('.text-button'));
    expect(switched).toEqual([null]);
    expect(renderView({ device: X3, screen: { kind: 'start' } }).querySelector('.text-button')).toBeNull();
  });

  it('offers the chooser from every start a wrong pick can land on', () => {
    const concierge = { choices: readChoices('#orientation=portrait', A4), device: A4.id };
    for (const view of [
      { screen: { kind: 'unsupported' } },
      { screen: { kind: 'start' }, concierge },
      { screen: { kind: 'start' }, concierge, sending: true },
    ] as const) {
      const switched: (string | null)[] = [];
      click(renderView({ device: A4, others: [X3], ...view }, { switchDevice: (id) => switched.push(id) }).querySelector('.text-button'));
      expect(switched).toEqual([null]);
    }
  });
});

describe("the A4's first install", () => {
  // Newt for the A4 against what its factory layout holds: `running` in app0, `spare` in app1.
  async function a4Survey(running: AppSpec, spare: AppSpec | null = null): Promise<Survey> {
    const image = await appImage(NEWT, A4);
    const identity = classify(image.slice(0, HEAD_BYTES), A4);
    const head = async (spec: AppSpec | null) => (spec ? (await appImage(spec, A4)).slice(0, HEAD_BYTES) : new Uint8Array(HEAD_BYTES).fill(0xff));
    const found = plan(slotLayout(A4), otadata([1, OtaState.Valid], null), [await head(running), await head(spare)], A4);
    return { firmware: { name: firmwareName(identity), image, identity, target: A4.id }, plan: found };
  }

  it('says what it replaces before the reader connects, and offers no other firmware', () => {
    const a4 = renderView({ device: A4, screen: { kind: 'start' } });
    expect(a4.textContent).toContain("This replaces the firmware on your A4. Its storage layout, identity, calibration and power settings stay as they are.");
    expect(all(a4, 'button').map((node) => node.textContent)).toEqual(['Install Newt']);
    expect(all(a4, 'a').map((node) => node.attributes.get('href'))).toContain(`${presentations[A4.id].guide}#back-up-your-a4`);
    const x3 = renderView({ device: X3, screen: { kind: 'start' } });
    expect(x3.textContent).toContain('which stays on your X3');
    expect(all(x3, 'button').map((node) => node.textContent)).toContain('Install another firmware');
  });

  it('names CrossPoint through consent without assuming factory firmware or a permanent spare', async () => {
    const descriptor = { project: 'arduino-lib-builder', version: 'ee57070' };
    const survey = await a4Survey({ ...descriptor, elfSha256: 'd249e84207b334f5d72b74b7b99a703844027b52fa6757ac3adb38ad7b82f26c' });
    const unknown = await a4Survey(descriptor);
    expect(renderView({ device: A4, screen: { kind: 'summary', survey: unknown } }).textContent).toContain('Another firmware');
    for (const kind of ['summary', 'consent'] as const) {
      const text = renderView({ device: A4, screen: { kind, survey } }).textContent;
      expect(text).toContain('CrossPoint 2.1.0');
      expect(text).toContain("Newt's first update writes over it");
      expect(text).not.toMatch(/EEGO's firmware|\bHub\b/);
    }
  });

  it("names EEGO's firmware as replaced, and promises no spare", async () => {
    const survey = await a4Survey(EEGO_STOCK);
    const rows = (screen: Screen) => all(renderView({ device: A4, screen }), 'div').filter((node) => node.className === 'slot').map((node) => node.textContent);
    expect(rows({ kind: 'summary', survey })).toEqual(["Runs nowEEGO's firmware V1.1.7", "After the installNewt 0.1.0-alpha.11Newt starts in its place, and Newt's first update writes over it."]);
    expect(rows({ kind: 'consent', survey })).toEqual([
      "StaysYour books and your A4's own settingsIts storage layout, identity, calibration and power settings stay as they are.",
      "ReplacedEEGO's firmware V1.1.7Newt starts in its place, and Newt's first update writes over it.",
    ]);
    const done = renderView({ device: A4, screen: { kind: 'done', survey, restarted: true } }).textContent;
    expect(done).not.toMatch(/spare|Restart into/);
  });

  it('names what the spare holds, since the install writes over it at once', async () => {
    const survey = await a4Survey(EEGO_STOCK, CROSSPOINT);
    const rows = all(renderView({ device: A4, screen: { kind: 'consent', survey } }), 'div').filter((node) => node.className === 'slot');
    expect(rows.map((node) => node.textContent.slice(0, 13))).toEqual(['StaysYour boo', 'ReplacedEEGO\'', 'Also replaced']);
    expect(rows[2]?.textContent).toMatch(/^Also replacedCrossPoint .+Newt is written over it now\.$/);
  });

  it('keeps the firmware that runs as the spare once Newt runs', async () => {
    const survey = await a4Survey(NEWT, EEGO_STOCK);
    const consent = renderView({ device: A4, screen: { kind: 'consent', survey } });
    expect(consent.textContent).not.toContain('Newt starts in its place');
    expect(consent.textContent).toContain("ReplacedEEGO's firmware V1.1.7");
    expect(all(consent, 'a').map((node) => node.attributes.get('href'))).toContain(`${presentations[A4.id].guide}#back-up-your-a4`);
    expect(renderView({ device: A4, screen: { kind: 'done', survey, restarted: true } }).textContent).toContain('stays on your A4 as the spare');
  });
});
