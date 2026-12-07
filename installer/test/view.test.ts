import { afterEach, describe, expect, it, vi } from 'vitest';
import { appImage, NEWT, otadata, X3_LAYOUT } from '../src/fixtures.ts';
import { firmwareName } from '../src/image.ts';
import type { Problem, Survey } from '../src/session.ts';
import { readChoices } from '../src/setup.ts';
import { classify, HEAD_BYTES, OtaState, plan } from '../src/slots.ts';
import { type Actions, desktopLinux, render, type View } from '../src/view.ts';
import { Element } from './fake-dom.ts';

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
  render(root as unknown as HTMLElement, { screen: { kind: 'error', problem }, linux }, actions, { status: 'loading' });
  return root;
}

describe('a port that would not open', () => {
  const failed: Problem = { code: 'no-connection', portOpened: false, detail: 'NetworkError: Failed to open serial port.' };

  function commands(problem: Problem, linux: boolean): (Element | string)[][] {
    return all(renderError(problem, linux), 'code').map((code) => code.children);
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
  const view = { screen: { kind: 'checking' } } as const;
  render(root as unknown as HTMLElement, view, actions, { status: 'loading' });
  const content = all(root, 'section')[0];
  const announcement = all(root, 'p').find((node) => node.attributes.get('role') === 'status');
  vi.advanceTimersByTime(6000);
  render(root as unknown as HTMLElement, view, actions, { status: 'failed' });
  expect(all(root, 'section')[0]).toBe(content);
  expect(all(root, 'p').find((node) => node.attributes.get('role') === 'status')).toBe(announcement);
  render(root as unknown as HTMLElement, { screen: { kind: 'start' } }, actions, { status: 'failed' });
  vi.runAllTimers();
  expect(vi.getTimerCount()).toBe(0);
  vi.useRealTimers();
});


it('attaches an empty announcement host before updating it, and keeps it across screens', () => {
  vi.useFakeTimers();
  vi.stubGlobal('document', { createElement: (tag: string) => new Element(tag) });
  const root = new Element('main');
  const show = (screen: import('../src/session.ts').Screen) =>
    render(root as unknown as HTMLElement, { screen }, actions, { status: 'loading' });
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
  const identity = classify(head);
  const empty = new Uint8Array(HEAD_BYTES).fill(0xff);
  const found = plan(X3_LAYOUT, otadata([7, OtaState.Valid], [6, OtaState.Valid]), [head, empty]);
  return { firmware: { name: firmwareName(identity), image, identity }, plan: found };
}

function renderView(view: View, overrides: Partial<Actions> = {}): Element {
  vi.stubGlobal('document', { createElement: (tag: string) => new Element(tag) });
  const root = new Element('main');
  render(root as unknown as HTMLElement, view, { ...actions, ...overrides }, { status: 'loading' });
  return root;
}

describe('already installed screen', () => {
  it('shows numbered Quick start steps and quiet note when concierge choices are present', async () => {
    const survey = await newtSurvey();
    const concierge = { choices: readChoices('#orientation=portrait') };
    const root = renderView({ screen: { kind: 'already', survey }, concierge });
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
    const root = renderView({ screen: { kind: 'already', survey } });
    expect(all(root, 'ol')).toEqual([]);
    expect(all(root, 'p').map((node) => node.textContent)).toContain('Your X3 runs it now, so there is nothing to do.');
    expect(all(root, 'button').map((node) => node.textContent)).toEqual(['Start over']);
  });
});

describe('setup Allow and Saving screens', () => {
  const concierge = { choices: readChoices('#orientation=portrait') };

  it('offers a secondary Cancel button while waiting for Allow, and disables it while cancelling', () => {
    const cancelSetup = vi.fn();
    const waiting = renderView({ screen: { kind: 'start' }, setup: { kind: 'allow', wifi: false }, concierge }, { cancelSetup });
    const [cancel] = all(waiting, 'button');
    expect(cancel?.textContent).toBe('Cancel');
    expect(cancel?.className).toBe('button secondary');
    expect((cancel as unknown as HTMLButtonElement).disabled).toBe(false);
    cancel?.dispatchEvent(new Event('click'));
    expect(cancelSetup).toHaveBeenCalledOnce();

    const cancelling = renderView({ screen: { kind: 'start' }, setup: { kind: 'allow', wifi: false, cancelling: true }, concierge }, { cancelSetup });
    const [disabled] = all(cancelling, 'button');
    expect((disabled as unknown as HTMLButtonElement).disabled).toBe(true);
    expect(cancelling.querySelector('.status')?.textContent).toBe('Cancelling…');
  });

  it('removes the Cancel button once saving has started', () => {
    const saving = renderView({ screen: { kind: 'start' }, setup: { kind: 'saving', results: { orientation: 'saved' } }, concierge });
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
      { screen: { kind: 'start' }, setup: { kind: 'allow', wifi: false, ...(reply ? { reply } : {}) }, concierge },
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
  const concierge = { choices: readChoices('#orientation=portrait&wifi=set-up') };
  const SETUP_NOTICE = 'If your X3 already shows “Set up from your computer?”, choose Not now on your X3 before trying again.';
  const WIFI_NOTICE = 'If your X3 already shows “Set up Wi-Fi from your computer?”, choose Not now on your X3 before trying again.';

  it('shows the notice on already and sendStart only when returning from a cancelled wait', async () => {
    const survey = await newtSurvey();
    const alreadyNormal = renderView({ screen: { kind: 'already', survey }, concierge });
    expect(alreadyNormal.textContent).not.toContain(SETUP_NOTICE);
    expect(alreadyNormal.querySelector('.outcome')).toBeNull();

    const alreadyCancelled = renderView({ screen: { kind: 'already', survey }, concierge, setupCancelled: true });
    expect(alreadyCancelled.querySelector('.outcome')?.textContent).toBe(SETUP_NOTICE);

    const sendNormal = renderView({ screen: { kind: 'start' }, concierge, sending: true });
    expect(sendNormal.textContent).not.toContain(SETUP_NOTICE);
    expect(sendNormal.querySelector('.outcome')).toBeNull();

    const sendCancelled = renderView({ screen: { kind: 'start' }, concierge, sending: true, setupCancelled: true });
    expect(sendCancelled.querySelector('.outcome')?.textContent).toBe(SETUP_NOTICE);
  });

  it('shows the notice on cancelled ended screens and omits it on non-cancelled endings', () => {
    const postInstallCancelled = renderView({ screen: { kind: 'start' }, setup: { kind: 'ended', why: 'cancelled', results: {} }, concierge });
    expect(postInstallCancelled.querySelector('.outcome')?.textContent).toBe(SETUP_NOTICE);

    const wifiCancelled = renderView({
      screen: { kind: 'start' },
      setup: { kind: 'ended', why: 'wifi-cancelled', results: { orientation: 'saved', wifi: 'skipped' } },
      concierge,
    });
    expect(wifiCancelled.querySelector('.outcome')?.textContent).toBe(WIFI_NOTICE);

    for (const why of ['not-now', 'no-answer', 'lost', 'wifi-skipped', 'wifi-not-now'] as const) {
      const other = renderView({
        screen: { kind: 'start' },
        setup: { kind: 'ended', why, results: why.startsWith('wifi') ? { orientation: 'saved', wifi: 'skipped' } : {} },
        concierge,
      });
      expect(other.querySelector('.outcome')).toBeNull();
      expect(other.textContent).not.toContain('choose Not now on your X3 before trying again');
    }
  });
});
