import { afterEach, expect, it, vi } from 'vitest';
import { sha256Hex } from '../src/digest.ts';
import { appImage, NEWT, STOCK } from '../src/fixtures.ts';
import type { Dependencies } from '../src/session.ts';
import type { SetupLink } from '../src/setup.ts';
import { x3 } from './fake-device.ts';
import { Element } from './fake-dom.ts';
import { X3 } from '../src/devices.ts';

const { openX3, usbLink } = vi.hoisted(() => ({
  openX3: vi.fn(),
  usbLink: vi.fn<() => Promise<SetupLink>>(),
}));

vi.mock('../src/esp.ts', async (importOriginal) => ({
  ...await importOriginal<typeof import('../src/esp.ts')>(),
  openX3,
}));

vi.mock('../src/setup-usb.ts', () => ({ usbLink }));

// Keep the real install state machine and skip only the device's boot wait.
vi.mock('../src/session.ts', async (importOriginal) => {
  const real = await importOriginal<typeof import('../src/session.ts')>();
  return {
    ...real,
    Session: class extends real.Session<SerialPort> {
      constructor(deps: Dependencies<SerialPort>, serialSupported: boolean) {
        super({ ...deps, wait: async () => {} }, serialSupported, X3);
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

async function mountPage(requestPort: () => Promise<unknown>, direct: boolean, hash = 'orientation=portrait&text-size=24') {
  root = new Element('main');
  const image = await appImage(NEWT);
  const { version, build } = NEWT.newt!;
  const manifest = `format=newt-update-1\nkind=newt\nversion=${version}\nbuild=${build}\nsize=${image.length}\nsha256=${await sha256Hex(image)}\n`;
  vi.stubGlobal('window', Object.assign(new EventTarget(), { isSecureContext: true }));
  vi.stubGlobal('navigator', { serial: Object.assign(new EventTarget(), { requestPort }) });
  vi.stubGlobal('document', { getElementById: () => root, createElement: (tag: string) => new Element(tag) });
  const page = new URL(`http://127.0.0.1/install/#device=xteink-x3&${hash}${direct ? '&send=1' : ''}`);
  vi.stubGlobal('location', page);
  vi.stubGlobal('history', { replaceState: (_state: unknown, _unused: string, url: string) => (page.href = new URL(url, page).href) });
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

it('finishes a plain install without sending setup when the link has no valid choices', async () => {
  openX3.mockResolvedValue(await x3([STOCK, null], [null, null]));
  const requestPort = vi.fn().mockResolvedValue({ name: 'plain-install' });
  await mountPage(requestPort, false, 'send=1&orientation=unknown');

  expect(labelled('button', 'Send choices')).toBeUndefined();
  click('Install Newt');
  await vi.waitFor(() => expect(labelled('h1', 'Found your X3')).toBeDefined());
  click('Continue');
  click('Install');
  await vi.waitFor(() => expect(labelled('h1', 'Done')).toBeDefined());
  expect(usbLink).not.toHaveBeenCalled();
});

it('drops a pending send picker after switching modes and ignores duplicate clicks', async () => {
  let selectPort!: (port: object) => void;
  const pending = new Promise<object>((resolve) => { selectPort = resolve; });
  const requestPort = vi.fn(() => pending);
  await mountPage(requestPort, true);

  click('Send choices');
  click('Install Newt instead');
  // A reload (another device) must not bring Send back.
  expect(location.hash).not.toContain('send=1');
  click('Send to my Newt');
  expect(location.hash).toContain('send=1');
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

function hangingLink(onClose: () => void): { link: SetupLink; getSignal: () => AbortSignal | undefined } {
  let signal: AbortSignal | undefined;
  return {
    getSignal: () => signal,
    link: {
      send: (_message, _on, abort) => {
        signal = abort;
        return new Promise((resolve) => {
          abort?.addEventListener('abort', () => resolve({ kind: 'cancelled' }), { once: true });
        });
      },
      close: async () => { onClose(); },
    },
  };
}

it('shows Quick start guidance and retries on the same port while waiting for a reply', async () => {
  const closed = vi.fn();
  const first = hangingLink(closed);
  usbLink
    .mockResolvedValueOnce({
      ...first.link,
      send: (message, on, signal) => {
        on({ kind: 'silent' });
        return first.link.send(message, on, signal);
      },
    })
    .mockResolvedValueOnce({
      send: async () => {
        expect(closed).toHaveBeenCalledOnce();
        return { kind: 'not-now' };
      },
      close: async () => {},
    });
  const port = { name: 'reader-a' };
  const requestPort = vi.fn().mockResolvedValue(port);
  await mountPage(requestPort, true);

  click('Send choices');
  await vi.waitFor(() => expect(labelled('button', 'Try again')).toBeDefined());
  expect(root.textContent).toContain('Your X3 hasn’t answered yet.');
  expect(root.textContent).toContain('open Settings, then Quick start');
  expect(announcement()).toContain('Your X3 hasn’t answered yet. Wake your X3 and open Settings, then Quick start.');
  expect(labelled('button', 'Cancel')).toBeDefined();
  expect([...root.descendants()].filter((node) => node.className === 'warn')).toHaveLength(1);
  click('Try again');

  await vi.waitFor(() => expect(labelled('h1', 'Setup did not start')).toBeDefined());
  expect(first.getSignal()?.aborted).toBe(true);
  expect(requestPort).toHaveBeenCalledOnce();
  expect(usbLink.mock.calls).toEqual([[port], [port]]);
});

it('cancels setup wait from already-installed and lets the reader retry immediately', async () => {
  const device = await x3([NEWT, null], [null, null]);
  openX3.mockResolvedValue(device);
  const closed = vi.fn();
  const first = hangingLink(closed);
  usbLink
    .mockResolvedValueOnce(first.link)
    .mockResolvedValueOnce({ send: async () => ({ kind: 'not-now' }), close: async () => {} });
  const port = { name: 'reader-a' };
  const requestPort = vi.fn().mockResolvedValue(port);
  await mountPage(requestPort, false);

  click('Install Newt');
  await vi.waitFor(() => expect(labelled('button', 'Send choices')).toBeDefined());
  expect(root.textContent).toContain('On your X3, open Settings, then Quick start.');
  expect(root.textContent).not.toContain('choose Not now on your X3 before trying again');

  click('Send choices');
  await vi.waitFor(() => expect(labelled('h1', 'Set up your X3')).toBeDefined());
  expect(labelled('button', 'Cancel')).toBeDefined();

  click('Cancel');
  await vi.waitFor(() => expect(labelled('button', 'Send choices')).toBeDefined());
  expect(first.getSignal()?.aborted).toBe(true);
  expect(closed).toHaveBeenCalledOnce();
  expect(usbLink).toHaveBeenCalledExactlyOnceWith(port);
  expect(root.querySelector('.outcome')?.textContent).toContain('choose Not now on your X3 before trying again');

  // Immediately retrying reopens the same port cleanly.
  click('Send choices');
  await vi.waitFor(() => expect(labelled('h1', 'Setup did not start')).toBeDefined());
  expect(usbLink).toHaveBeenCalledTimes(2);
  expect(usbLink).toHaveBeenLastCalledWith(port);
  expect(openX3).toHaveBeenCalledOnce();
  expect(root.querySelector('.outcome')).toBeNull();
});

it('cancels setup wait from Send to my Newt and returns to the Send start screen', async () => {
  const closed = vi.fn();
  const first = hangingLink(closed);
  usbLink
    .mockResolvedValueOnce(first.link)
    .mockResolvedValueOnce({ send: async () => ({ kind: 'not-now' }), close: async () => {} });
  const port = { name: 'direct-x3' };
  const requestPort = vi.fn().mockResolvedValue(port);
  await mountPage(requestPort, true);
  expect(root.textContent).not.toContain('choose Not now on your X3 before trying again');

  click('Send choices');
  await vi.waitFor(() => expect(labelled('h1', 'Set up your X3')).toBeDefined());

  click('Cancel');
  await vi.waitFor(() => expect(labelled('h1', 'Send your choices to your Newt')).toBeDefined());
  expect(first.getSignal()?.aborted).toBe(true);
  expect(closed).toHaveBeenCalledOnce();
  expect(root.querySelector('.outcome')?.textContent).toContain('choose Not now on your X3 before trying again');

  // Switching back to Install and returning to Send clears the stale cancel notice.
  click('Install Newt instead');
  click('Send to my Newt');
  expect(root.querySelector('.outcome')).toBeNull();

  click('Send choices');
  await vi.waitFor(() => expect(labelled('h1', 'Setup did not start')).toBeDefined());
  expect(usbLink).toHaveBeenCalledTimes(2);
  expect(openX3).not.toHaveBeenCalled();
});

it('cancels post-install setup wait to a retryable screen without re-opening the flasher', async () => {
  const device = await x3([STOCK, null], [null, null]);
  openX3.mockResolvedValue(device);
  const closed = vi.fn();
  const first = hangingLink(closed);
  usbLink
    .mockResolvedValueOnce(first.link)
    .mockResolvedValueOnce({ send: async () => ({ kind: 'not-now' }), close: async () => {} });
  const initialPort = { name: 'post-install' };
  const retryPort = { name: 'post-install-retry' };
  const requestPort = vi.fn()
    .mockResolvedValueOnce(initialPort)
    .mockResolvedValueOnce(retryPort);
  await mountPage(requestPort, false);

  click('Install Newt');
  await vi.waitFor(() => expect(labelled('h1', 'Set up your X3')).toBeDefined());

  click('Cancel');
  await vi.waitFor(() => expect(labelled('h1', 'Setup cancelled')).toBeDefined());
  expect(first.getSignal()?.aborted).toBe(true);
  expect(closed).toHaveBeenCalledOnce();
  expect(root.textContent).toContain('Newt is installed. You can unplug your X3.');
  expect(root.querySelector('.outcome')?.textContent).toContain('choose Not now on your X3 before trying again');
  expect(labelled('button', 'Try setup again')).toBeDefined();

  click('Try setup again');
  await vi.waitFor(() => expect(labelled('h1', 'Setup did not start')).toBeDefined());
  expect(usbLink).toHaveBeenCalledTimes(2);
  expect(usbLink).toHaveBeenLastCalledWith(retryPort);
  expect(openX3).toHaveBeenCalledOnce();
  expect(root.querySelector('.outcome')).toBeNull();
});

it('cancels Wi-Fi Allow wait and guides the reader to dismiss the Wi-Fi prompt on the X3', async () => {
  const closed = vi.fn();
  let wifiSignal: AbortSignal | undefined;
  usbLink.mockResolvedValueOnce({
    send: async (_message, on) => {
      on({ kind: 'allowed' });
      on({ kind: 'result', setting: 'orientation', result: 'saved' });
      on({ kind: 'result', setting: 'text-size', result: 'saved' });
      return { kind: 'done', books: false, place: false };
    },
    wifi: {
      ask: (signal) => {
        wifiSignal = signal;
        return new Promise((resolve) => {
          signal?.addEventListener('abort', () => resolve({ kind: 'cancelled' }), { once: true });
        });
      },
      join: async () => ({ kind: 'saved' }),
    },
    close: async () => { closed(); },
  });
  const requestPort = vi.fn().mockResolvedValue({ name: 'wifi-x3' });
  await mountPage(requestPort, true, 'orientation=portrait&text-size=24&wifi=set-up');

  click('Send choices');
  await vi.waitFor(() => expect(labelled('h1', 'Press Allow on your X3 once more')).toBeDefined());

  click('Cancel');
  await vi.waitFor(() => expect(labelled('h1', 'Wi-Fi not set up')).toBeDefined());
  expect(wifiSignal?.aborted).toBe(true);
  expect(closed).toHaveBeenCalledOnce();
  expect(root.querySelector('.outcome')?.textContent).toBe(
    'If your X3 already shows “Set up Wi-Fi from your computer?”, choose Not now on your X3 before trying again.',
  );
  expect(labelled('span', 'Saved')).toBeDefined();
  expect(labelled('span', 'Skipped')).toBeDefined();
});
