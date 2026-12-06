import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Problem } from '../src/session.ts';
import { type Actions, desktopLinux, render } from '../src/view.ts';

// Chrome's reduced user agents. Only desktop Linux needs a serial group.
it.each([
  ['desktop Linux', 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36', true],
  ['ChromeOS', 'Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36', false],
  ['Android', 'Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Mobile Safari/537.36', false],
  ['Windows', 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36', false],
  ['macOS', 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36', false],
] as const)('%s', (_name, userAgent, linux) => expect(desktopLinux(userAgent)).toBe(linux));

// The view runs in Node here. Record the elements it creates.
class Element extends EventTarget {
  readonly attributes = new Map<string, string>();
  children: Array<Element | string> = [];
  textContent = '';
  constructor(readonly tag: string) { super(); }
  setAttribute(name: string, value: string) { this.attributes.set(name, value); }
  append(child: Element | string) { this.children.push(child); }
  replaceChildren(...children: Element[]) { this.children = children; }
}

function all(element: Element, tag: string): Element[] {
  return element.children.flatMap((child) => (typeof child === 'string' ? [] : [...(child.tag === tag ? [child] : []), ...all(child, tag)]));
}

afterEach(() => vi.unstubAllGlobals());

const noop = () => {};
const actions: Actions = { installNewt: noop, chooseOther: noop, pickFile: noop, installChosen: noop, next: noop, install: noop, cancel: noop, restart: noop, retry: noop, sendChoices: noop, showSend: noop, showInstall: noop, sendDirect: noop, retrySetup: noop, join: noop, skipWifi: noop };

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
