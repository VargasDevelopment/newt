import { afterEach, expect, it, vi } from 'vitest';
import { appImage, CROSSPOINT, NEWT, otadata, X3_LAYOUT } from '../src/fixtures.ts';
import type { Screen, Survey } from '../src/session.ts';
import type { SetupScreen } from '../src/setup.ts';
import { classify, HEAD_BYTES, OtaState, plan } from '../src/slots.ts';

const page = vi.hoisted(() => {
  const observers: Array<(screen: Screen) => void> = [];
  return {
    screen: { kind: 'start' } as Screen,
    setup: { kind: 'allow', wifi: false } as SetupScreen,
    show(screen: Screen) {
      this.screen = screen;
      for (const observer of observers) observer(screen);
    },
    subscribe: (observer: (screen: Screen) => void) => observers.push(observer),
    // The page's port opener; setup starts only on a port the install opened.
    open: undefined as ((port: SerialPort) => Promise<unknown>) | undefined,
  };
});

vi.mock('../src/session.ts', () => ({
  Session: class {
    constructor(deps: { open: (port: SerialPort) => Promise<unknown> }) { page.open = deps.open; }
    get screen() { return page.screen; }
    subscribe = page.subscribe;
  },
}));

vi.mock('../src/esp.ts', async (importOriginal) => ({
  ...await importOriginal<typeof import('../src/esp.ts')>(),
  openX3: async () => ({}),
}));

vi.mock('../src/setup.ts', async (importOriginal) => ({
  ...await importOriginal<typeof import('../src/setup.ts')>(),
  SETUP_FROM_COMPUTER: true,
  Setup: class {
    get screen() { return page.setup; }
    subscribe() {}
    start() {}
  },
}));

// The page runs in Node here. Record the elements the real view creates.
class Element extends EventTarget {
  readonly attributes = new Map<string, string>();
  children: Array<Element | string> = [];
  constructor(readonly tag: string) { super(); }
  setAttribute(name: string, value: string) { this.attributes.set(name, value); }
  append(child: Element | string) { this.children.push(child); }
  replaceChildren(...children: Element[]) { this.children = children; }
}

afterEach(() => vi.unstubAllGlobals());

it('links home in the same tab and guards leaving only during install or setup work', async () => {
  const root = new Element('main');
  const window = new EventTarget();
  vi.stubGlobal('window', window);
  vi.stubGlobal('document', { getElementById: () => root, createElement: (tag: string) => new Element(tag) });
  vi.stubGlobal('location', new URL('http://127.0.0.1/install/#orientation=portrait'));
  vi.stubGlobal('fetch', async () => ({ ok: false }));
  await import('../src/main.ts');

  const host = root.children[0];
  const header = host instanceof Element && host.children[0];
  expect(header).toBeInstanceOf(Element);
  const home = header instanceof Element && header.children[0];
  expect(home).toMatchObject({ tag: 'a' });
  expect(home instanceof Element && home.attributes.get('href')).toBe('https://readnewt.com/');
  expect(home instanceof Element && home.attributes.get('aria-label')).toBe('Newt home');
  expect(home instanceof Element && home.attributes.has('target')).toBe(false);
  const mark = home instanceof Element && home.children[0];
  expect(mark).toMatchObject({ tag: 'img' });

  const confirmsLeaving = () => !window.dispatchEvent(new Event('beforeunload', { cancelable: true }));
  expect(confirmsLeaving()).toBe(false);

  const image = await appImage(NEWT);
  const survey: Survey = {
    firmware: { name: 'Newt', image, identity: classify(image.subarray(0, HEAD_BYTES)) },
    plan: plan(X3_LAYOUT, otadata([7, OtaState.Valid], [6, OtaState.Valid]), [
      (await appImage(CROSSPOINT)).slice(0, HEAD_BYTES),
      new Uint8Array(HEAD_BYTES).fill(0xff),
    ]),
  };
  page.show({ kind: 'consent', survey });
  expect(confirmsLeaving()).toBe(false);
  page.show({ kind: 'writing', survey, step: 'write', fraction: 0.5 });
  expect(confirmsLeaving()).toBe(true);
  page.show({ kind: 'starting', survey, secondsLeft: 10 });
  expect(confirmsLeaving()).toBe(true);
  page.show({ kind: 'done', survey, restarted: false });
  expect(confirmsLeaving()).toBe(false);

  await page.open?.({} as SerialPort);
  page.show({ kind: 'done', survey, restarted: true });
  expect(confirmsLeaving()).toBe(true); // waiting for Allow
  page.setup = { kind: 'saving', results: {} };
  expect(confirmsLeaving()).toBe(true);
  page.setup = { kind: 'joining', name: 'Home', results: {} };
  expect(confirmsLeaving()).toBe(true);
  page.setup = { kind: 'networks', names: ['Home'], results: {} };
  expect(confirmsLeaving()).toBe(false);
  page.setup = { kind: 'ended', why: 'not-now', results: {} };
  expect(confirmsLeaving()).toBe(false);
});
