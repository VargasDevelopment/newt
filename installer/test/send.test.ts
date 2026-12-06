import { afterEach, expect, it, vi } from 'vitest';
import { sha256Hex } from '../src/digest.ts';
import { appImage, NEWT, STOCK } from '../src/fixtures.ts';
import type { Dependencies } from '../src/session.ts';
import type { SetupLink } from '../src/setup.ts';
import { x3 } from './fake-device.ts';

const { openX3, usbLink } = vi.hoisted(() => ({
  openX3: vi.fn(),
  usbLink: vi.fn(async (): Promise<SetupLink> => ({ send: async () => ({ kind: 'not-now' }), close: async () => {} })),
}));

vi.mock('../src/esp.ts', async (importOriginal) => ({
  ...await importOriginal<typeof import('../src/esp.ts')>(),
  openX3,
}));

vi.mock('../src/setup-usb.ts', () => ({ usbLink }));

vi.mock('../src/setup.ts', async (importOriginal) => ({
  ...await importOriginal<typeof import('../src/setup.ts')>(),
  SETUP_FROM_COMPUTER: true,
}));

// Keep the real install state machine and skip only the device's boot wait.
vi.mock('../src/session.ts', async (importOriginal) => {
  const real = await importOriginal<typeof import('../src/session.ts')>();
  return {
    ...real,
    Session: class extends real.Session<SerialPort> {
      constructor(deps: Dependencies<SerialPort>, serialSupported: boolean) {
        super({ ...deps, wait: async () => {} }, serialSupported);
      }
    },
  };
});

// The page runs in Node here. Record the elements the real view creates.
class Element extends EventTarget {
  readonly attributes = new Map<string, string>();
  children: Array<Element | string> = [];
  textContent = '';
  className = '';
  constructor(readonly tag: string) { super(); }
  setAttribute(name: string, value: string) { this.attributes.set(name, value); }
  append(...children: Array<Element | string>) { this.children.push(...children); }
  replaceChildren(...children: Element[]) { this.children = children; }
  querySelector(selector: string): Element | undefined {
    return find(this, (node) => selector === node.tag ||
      (node.attributes.get('class') ?? node.className).split(/\s+/).some((name) => selector === `.${name}`));
  }
}

function text(node: Element | string): string {
  return typeof node === 'string' ? node : node.textContent + node.children.map(text).join('');
}

function find(node: Element | string, match: (node: Element) => boolean): Element | undefined {
  if (typeof node === 'string') return;
  if (match(node)) return node;
  for (const child of node.children) {
    const found = find(child, match);
    if (found) return found;
  }
}

const nextTurn = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
  vi.resetModules();
});

it.each([
  { source: 'Send to my Newt', hash: '&send=1', first: 'Send choices', retry: 'Send again', romOpens: 0 },
  { source: 'a successful install', hash: '', first: 'Install Newt', retry: 'Try setup again', romOpens: 1 },
])('retries setup from $source without opening the flasher', async ({ hash, first, retry, romOpens }) => {
  const root = new Element('main');
  const labelled = (tag: string, label: string) => find(root, (node) => node.tag === tag && text(node) === label);
  const announcement = () => find(root, (node) => node.attributes.get('role') === 'status')?.textContent;
  const click = (label: string) => {
    const node = labelled('button', label);
    if (!node) throw new Error(`No button labelled ${label}`);
    node.dispatchEvent(new Event('click'));
  };
  const device = await x3([STOCK, null], [null, null]);
  let openingFeedback: Element | undefined;
  let openingAnnouncement: string | undefined;
  openX3.mockImplementation(async () => {
    openingFeedback = root.querySelector('.task-feedback');
    await nextTurn();
    openingAnnouncement = announcement();
    return device;
  });
  usbLink.mockResolvedValueOnce({
    send: async (_message, on) => {
      on({ kind: 'allowed' });
      on({ kind: 'result', setting: 'orientation', result: 'saved' });
      return { kind: 'lost' };
    },
    close: async () => {},
  });
  const image = await appImage(NEWT);
  const { version, build } = NEWT.newt!;
  const manifest = `format=newt-update-1\nkind=newt\nversion=${version}\nbuild=${build}\nsize=${image.length}\nsha256=${await sha256Hex(image)}\n`;
  const initialPort = { name: 'first' };
  const retryPort = { name: 'picked on retry' };
  const requestPort = vi.fn().mockResolvedValue(initialPort);
  vi.stubGlobal('window', Object.assign(new EventTarget(), { isSecureContext: true }));
  vi.stubGlobal('navigator', { serial: Object.assign(new EventTarget(), { requestPort }) });
  vi.stubGlobal('document', { getElementById: () => root, createElement: (tag: string) => new Element(tag) });
  vi.stubGlobal('location', new URL(`http://127.0.0.1/install/#orientation=portrait&text-size=24${hash}`));
  vi.stubGlobal('fetch', async (url: string) => new Response(url.endsWith('.manifest') ? manifest : new Uint8Array(image)));
  await import('../src/main.ts');

  if (hash) {
    click(first);
    click('Install Newt instead');
    click('Send to my Newt');
    click(first);
    await nextTurn();
    expect(requestPort).toHaveBeenCalledOnce();
    expect(usbLink).not.toHaveBeenCalled();
    expect(labelled('h1', 'Send your choices to your Newt')).toBeDefined();
    requestPort.mockClear();
  }

  click(first);
  const noInstallProgress = () => {
    expect(root.querySelector('.task-feedback')).toBeUndefined();
    expect(announcement()).toBe('');
  };
  await vi.waitFor(() => expect(labelled('h1', 'Your X3 stopped answering')).toBeDefined());
  noInstallProgress();
  expect(labelled('span', 'Saved')).toBeDefined();
  expect(labelled('span', 'Not confirmed')).toBeDefined();
  if (romOpens) {
    expect(openingFeedback).toBeDefined();
    expect(openingAnnouncement).toBe('Connecting to your X3.');
  }
  expect(requestPort).toHaveBeenCalledOnce();
  expect(usbLink).toHaveBeenCalledExactlyOnceWith(initialPort);
  expect(openX3).toHaveBeenCalledTimes(romOpens);
  expect(device.writes).toHaveLength(romOpens * 2);
  expect(text(root)).toContain('keep Quick start open on your X3');
  const reads = device.reads;
  const ending = text(root);

  requestPort.mockRejectedValueOnce(new DOMException('Picker cancelled', 'NotFoundError'));
  click(retry);
  click(retry);
  expect(requestPort).toHaveBeenCalledTimes(2);
  await nextTurn();
  expect(text(root)).toBe(ending);
  expect(usbLink).toHaveBeenCalledOnce();

  requestPort.mockResolvedValueOnce(retryPort);
  click(retry);
  expect(labelled('span', 'Saved')).toBeDefined();
  await vi.waitFor(() => expect(usbLink).toHaveBeenCalledTimes(2));
  expect(requestPort).toHaveBeenCalledTimes(3);
  expect(usbLink).toHaveBeenLastCalledWith(retryPort);
  await vi.waitFor(() => expect(labelled('h1', 'Setup did not start')).toBeDefined());
  noInstallProgress();
  expect(labelled('span', 'Saved')).toBeUndefined();
  expect(text(root).includes('Newt is installed.')).toBe(romOpens === 1);
  expect(openX3).toHaveBeenCalledTimes(romOpens);
  expect(device.reads).toBe(reads);
  expect(device.writes).toHaveLength(romOpens * 2);
});
