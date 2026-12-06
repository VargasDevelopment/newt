import { afterEach, expect, it, vi } from 'vitest';
import type { SetupLink, SetupScreen } from '../src/setup.ts';

// Send to my Newt must reach the running Newt without the flasher: no
// install, no survey, only the setup message on the port the reader picked.
const page = vi.hoisted(() => ({
  installNewt: vi.fn(),
  openX3: vi.fn(),
  usbLink: vi.fn(async (): Promise<SetupLink> => ({ send: async () => ({ kind: 'not-now' }), close: async () => {} })),
  setups: [] as Array<{ open: () => Promise<SetupLink>; started: boolean }>,
  setupScreen: { kind: 'allow', wifi: false } as SetupScreen,
  listeners: [] as Array<(screen: SetupScreen) => void>,
}));

vi.mock('../src/session.ts', () => ({
  Session: class {
    get screen() { return { kind: 'start' }; }
    subscribe() {}
    installNewt = page.installNewt;
    restart() {}
  },
}));

vi.mock('../src/esp.ts', async (importOriginal) => ({
  ...await importOriginal<typeof import('../src/esp.ts')>(),
  openX3: page.openX3,
}));

vi.mock('../src/setup-usb.ts', () => ({ usbLink: page.usbLink }));

vi.mock('../src/setup.ts', async (importOriginal) => ({
  ...await importOriginal<typeof import('../src/setup.ts')>(),
  SETUP_FROM_COMPUTER: true,
  Setup: class {
    readonly run: { open: () => Promise<SetupLink>; started: boolean };
    constructor(open: () => Promise<SetupLink>) {
      this.run = { open, started: false };
      page.setups.push(this.run);
    }
    get screen() { return page.setupScreen; }
    subscribe(listener: (screen: SetupScreen) => void) { page.listeners.push(listener); }
    start() { this.run.started = true; }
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

function text(node: Element | string): string {
  return typeof node === 'string' ? node : node.children.map(text).join('');
}

function find(node: Element | string, tag: string, label: string): Element | undefined {
  if (typeof node === 'string') return;
  if (node.tag === tag && text(node) === label) return node;
  for (const child of node.children) {
    const found = find(child, tag, label);
    if (found) return found;
  }
}

afterEach(() => vi.unstubAllGlobals());

it('sends the choices to the picked X3, installs nothing, and survives a cancelled retry', async () => {
  const root = new Element('main');
  const port = {};
  const requestPort = vi.fn(async (): Promise<object | null> => port);
  vi.stubGlobal('window', Object.assign(new EventTarget(), { isSecureContext: true }));
  vi.stubGlobal('navigator', { serial: Object.assign(new EventTarget(), { requestPort }) });
  vi.stubGlobal('document', { getElementById: () => root, createElement: (tag: string) => new Element(tag) });
  vi.stubGlobal('location', new URL('http://127.0.0.1/install/#orientation=portrait&send=1'));
  vi.stubGlobal('fetch', async () => ({ ok: false }));
  await import('../src/main.ts');

  expect(find(root, 'h1', 'Send your choices to your Newt')).toBeDefined();
  find(root, 'button', 'Send choices')?.dispatchEvent(new Event('click'));
  await vi.waitFor(() => expect(page.setups).toHaveLength(1));

  expect(requestPort).toHaveBeenCalledOnce();
  expect(page.setups[0]?.started).toBe(true);
  await page.setups[0]?.open();
  expect(page.usbLink).toHaveBeenCalledWith(port);
  expect(page.installNewt).not.toHaveBeenCalled();
  expect(page.openX3).not.toHaveBeenCalled();

  // Not now, then a cancelled picker: the ending and its Send again stay.
  page.setupScreen = { kind: 'ended', why: 'not-now', results: {} };
  for (const listener of page.listeners) listener(page.setupScreen);
  requestPort.mockResolvedValueOnce(null);
  find(root, 'button', 'Send again')?.dispatchEvent(new Event('click'));
  await vi.waitFor(() => expect(requestPort).toHaveBeenCalledTimes(2));
  await Promise.resolve();
  expect(find(root, 'h1', 'Setup did not start')).toBeDefined();
  find(root, 'button', 'Send again')?.dispatchEvent(new Event('click'));
  await vi.waitFor(() => expect(page.setups).toHaveLength(2));
  expect(page.installNewt).not.toHaveBeenCalled();
  expect(page.openX3).not.toHaveBeenCalled();
});
