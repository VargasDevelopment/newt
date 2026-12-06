import { afterEach, expect, it, vi } from 'vitest';
import { sha256Hex } from '../src/digest.ts';
import { appImage, NEWT, STOCK } from '../src/fixtures.ts';
import type { Dependencies } from '../src/session.ts';
import type { SetupLink } from '../src/setup.ts';
import { x3 } from './fake-device.ts';
import { Element } from './fake-dom.ts';

const { openX3, usbLink } = vi.hoisted(() => ({
  openX3: vi.fn(),
  usbLink: vi.fn<() => Promise<SetupLink>>(),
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

const nextTurn = () => new Promise<void>((resolve) => setTimeout(resolve, 0));
let root: Element;

afterEach(() => {
  globalThis.window?.dispatchEvent(new Event('pagehide'));
  vi.unstubAllGlobals();
  vi.resetAllMocks();
  vi.resetModules();
});

async function mountPage(requestPort: () => Promise<unknown>, direct: boolean) {
  root = new Element('main');
  const image = await appImage(NEWT);
  const { version, build } = NEWT.newt!;
  const manifest = `format=newt-update-1\nkind=newt\nversion=${version}\nbuild=${build}\nsize=${image.length}\nsha256=${await sha256Hex(image)}\n`;
  vi.stubGlobal('window', Object.assign(new EventTarget(), { isSecureContext: true }));
  vi.stubGlobal('navigator', { serial: Object.assign(new EventTarget(), { requestPort }) });
  vi.stubGlobal('document', { getElementById: () => root, createElement: (tag: string) => new Element(tag) });
  vi.stubGlobal('location', new URL(`http://127.0.0.1/install/#orientation=portrait&text-size=24${direct ? '&send=1' : ''}`));
  vi.stubGlobal('fetch', async (url: string) => direct
    ? new Response(null, { status: 404 })
    : new Response(url.endsWith('.manifest') ? manifest : new Uint8Array(image)));
  await import('../src/main.ts');
  await nextTurn();
}

function labelled(tag: string, label: string) {
  return [...root.descendants()].find((node) => node.tag === tag && node.textContent === label);
}

function click(label: string) {
  const node = labelled('button', label);
  if (!node) throw new Error(`No button labelled ${label}`);
  node.dispatchEvent(new Event('click'));
}

function announcement() {
  return [...root.descendants()].find((node) => node.attributes.get('role') === 'status')?.textContent;
}

it('drops a pending send picker after switching modes and ignores duplicate clicks', async () => {
  let selectPort!: (port: object) => void;
  const pending = new Promise<object>((resolve) => { selectPort = resolve; });
  const requestPort = vi.fn(() => pending);
  await mountPage(requestPort, true);

  click('Send choices');
  click('Install Newt instead');
  click('Send to my Newt');
  click('Send choices');
  expect(requestPort).toHaveBeenCalledOnce();

  selectPort({ name: 'abandoned picker' });
  await nextTurn();
  expect(usbLink).not.toHaveBeenCalled();
  expect(labelled('h1', 'Send your choices to your Newt')).toBeDefined();
});

it.each([
  { source: 'Send to my Newt', direct: true, first: 'Send choices', retry: 'Send again' },
  { source: 'a successful install', direct: false, first: 'Install Newt', retry: 'Try setup again' },
])('retries setup from $source without opening the flasher', async ({ direct, first, retry }) => {
  const device = await x3([STOCK, null], [null, null]);
  let duringOpen: string | undefined;
  let statusDuringOpen: string | undefined;
  openX3.mockImplementation(async () => {
    duringOpen = root.querySelector('.task-feedback')?.textContent;
    await nextTurn();
    statusDuringOpen = announcement();
    return device;
  });
  usbLink
    .mockResolvedValueOnce({
      send: async (_message, on) => {
        on({ kind: 'allowed' });
        on({ kind: 'result', setting: 'orientation', result: 'saved' });
        return { kind: 'lost' };
      },
      close: async () => {},
    })
    .mockResolvedValueOnce({ send: async () => ({ kind: 'not-now' }), close: async () => {} });
  const initialPort = { name: 'first' };
  const retryPort = { name: 'picked on retry' };
  const requestPort = vi.fn()
    .mockResolvedValueOnce(initialPort)
    .mockRejectedValueOnce(new DOMException('Picker cancelled', 'NotFoundError'))
    .mockResolvedValueOnce(retryPort);
  await mountPage(requestPort, direct);

  click(first);
  await vi.waitFor(() => expect(labelled('h1', 'Your X3 stopped answering')).toBeDefined());
  expect(usbLink).toHaveBeenCalledExactlyOnceWith(initialPort);
  expect(openX3).toHaveBeenCalledTimes(direct ? 0 : 1);
  expect(device.writes).toHaveLength(direct ? 0 : 2);
  if (!direct) {
    expect(duringOpen).toBe('Connecting to your X3.');
    expect(statusDuringOpen).toBe(duringOpen);
  }
  expect(root.querySelector('.task-feedback')).toBeNull();
  expect(announcement()).toBe('');
  expect(labelled('span', 'Saved')).toBeDefined();
  expect(labelled('span', 'Not confirmed')).toBeDefined();
  expect(root.textContent).toContain('keep Quick start open on your X3');
  const { reads } = device;
  const writes = device.writes.length;
  const ending = root.textContent;

  click(retry);
  click(retry);
  await nextTurn();
  expect(requestPort).toHaveBeenCalledTimes(2);
  expect(root.textContent).toBe(ending);
  expect(usbLink).toHaveBeenCalledOnce();

  click(retry);
  expect(root.textContent).toBe(ending);
  await vi.waitFor(() => expect(labelled('h1', 'Setup did not start')).toBeDefined());
  expect(requestPort).toHaveBeenCalledTimes(3);
  expect(usbLink).toHaveBeenCalledTimes(2);
  expect(usbLink).toHaveBeenLastCalledWith(retryPort);
  expect(root.querySelector('.task-feedback')).toBeNull();
  expect(announcement()).toBe('');
  expect(labelled('span', 'Saved')).toBeUndefined();
  expect(root.textContent.includes('Newt is installed.')).toBe(!direct);
  expect(openX3).toHaveBeenCalledTimes(direct ? 0 : 1);
  expect(device.reads).toBe(reads);
  expect(device.writes).toHaveLength(writes);
});
