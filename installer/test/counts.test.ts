import { afterEach, describe, expect, it, vi } from 'vitest';
import { countsOptOut, observeCounts } from '../src/counts.ts';
import { sha256Hex } from '../src/digest.ts';
import { appImage, CROSSINK, CROSSPOINT, NEWT, otadata, X3_LAYOUT, type AppSpec } from '../src/fixtures.ts';
import { EEGO_STOCK } from './eego-stock.ts';
import { checkFile, checkNewt } from '../src/image.ts';
import { PortNotOpened, type Screen, Session } from '../src/session.ts';
import { OtaState } from '../src/slots.ts';
import { FakeX3, type Faults, x3 } from './fake-device.ts';
import { A4, romChip, X3 } from '../src/devices.ts';
import { writeManifest } from '../src/manifest.ts';
import { TABLE_OFFSET, tableBytes } from '../src/partitions.ts';

const SPARE = X3_LAYOUT.slots[0].offset; // running() boots app1
const SITE = 'https://readnewt.com/install/';
const NEXT = { version: '0.1.0-alpha.12', build: 'abc1234abc12' };
const SAME = { ...NEWT, newt: NEXT };
const VISIT = { event: 'visit', result: 'supported', arrived: 'elsewhere', traffic: 'public' };
const DETAILS = { device: 'x3', target: 'newt', version: NEXT.version, from: 'crosspoint', from_version: '2.0.0', traffic: 'public' };
const CONNECTED = { event: 'connected', result: 'ready', ...DETAILS };
const ATTEMPT = { event: 'attempt', ...DETAILS };
const INSTALLED = { event: 'installed', ...DETAILS };

function browser(href = SITE, { referrer = '', privacy = {}, legacy = {} } = {}) {
  const send = (_url: string, _init: RequestInit) => Promise.resolve({ ok: true });
  const fetch = vi.fn(send);
  vi.stubGlobal('location', new URL(href));
  vi.stubGlobal('document', { referrer });
  vi.stubGlobal('navigator', privacy);
  vi.stubGlobal('window', legacy);
  vi.stubGlobal('fetch', fetch);
  const payloads = (): unknown[] => fetch.mock.calls.map(([, { body }]) => {
    if (typeof body !== 'string') throw new Error('Expected JSON body');
    return JSON.parse(body);
  });
  return { fetch, payloads };
}

afterEach(() => vi.unstubAllGlobals());

// The chooser shows it before any count, so it must send nothing.
it('offers the opt-out without counting', () => {
  const { fetch } = browser(`${SITE}?debug&internal`);
  expect(countsOptOut()).toBe('?nocount&debug&internal');
  browser(SITE, { privacy: { globalPrivacyControl: true } });
  expect(countsOptOut()).toBeUndefined();
  browser('http://127.0.0.1/install/');
  expect(countsOptOut()).toBeUndefined();
  expect(fetch).not.toHaveBeenCalled();
});

async function pageFile(identity = NEXT) {
  const image = await appImage({ ...SAME, newt: identity, extra: 8000 });
  return checkNewt(
    `format=newt-update-1\nkind=newt\nversion=${identity.version}\nbuild=${identity.build}\nsize=${image.length}\nsha256=${await sha256Hex(image)}\n`,
    image, X3,
  );
}

async function running(spec: AppSpec = CROSSPOINT) {
  return x3([NEWT, spec], [[5, OtaState.Valid], [6, OtaState.Valid]]);
}

function sessionFor(devices: FakeX3 | FakeX3[], ports: ('port' | null)[] = ['port'], supported = true, newt = pageFile()) {
  const queue = [devices].flat();
  return new Session(
    {
      requestPort: async () => ports.shift() ?? null,
      open: async () => (queue.length > 1 ? queue.shift() : queue[0]) ?? new FakeX3(),
      newt,
      wait: async () => {},
    },
    supported, X3,
  );
}

async function install(session: Session<'port'>) {
  await session.installNewt();
  expect(session.screen.kind).toBe('summary');
  session.next();
  await session.install();
}

describe('install counts', () => {
  it('counts a successful install once, without waiting for any response', async () => {
    const { fetch, payloads } = browser(`${SITE}?debug`, { referrer: 'https://readnewt.com/books?private=not-sent' });
    fetch.mockImplementation(() => new Promise(() => {}));
    const device = await running();
    const session = sessionFor(device);
    expect(observeCounts(session)).toBe('?nocount&debug');

    await install(session);

    expect(session.screen).toMatchObject({ kind: 'done', restarted: true });
    expect(payloads()).toEqual([{ ...VISIT, arrived: 'site' }, CONNECTED, ATTEMPT, INSTALLED]);
    expect(fetch.mock.calls.map(([url]) => url)).toEqual(Array(4).fill('/install/event'));
    expect(fetch.mock.calls[0]?.[1]).toMatchObject({
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      cache: 'no-store',
      credentials: 'omit',
      referrerPolicy: 'no-referrer',
      mode: 'same-origin',
      redirect: 'error',
      keepalive: true,
    });
  });

  it('counts a failed attempt and a fresh attempt after Start over, with one visit', async () => {
    const { payloads } = browser();
    const device = await running();
    const session = sessionFor(device, ['port', 'port']);
    observeCounts(session);

    device.faults.md5 = 'wrong';
    await install(session);
    expect(session.screen).toMatchObject({ kind: 'error', problem: { code: 'check-failed' } });

    session.restart();
    device.faults = {};
    await install(session);
    expect(session.screen.kind).toBe('done');

    expect(payloads()).toEqual([
      VISIT, CONNECTED, ATTEMPT, { event: 'failed', result: 'check-failed', ...DETAILS },
      CONNECTED, ATTEMPT, INSTALLED,
    ]);
  });

  it.each([
    ['write-stopped', { write: () => true }],
    ['not-selected', { write: (offset) => offset !== SPARE }],
    ['unconfirmed', { read: (offset) => offset === X3_LAYOUT.otadata }],
  ] satisfies [string, Faults][])('counts %s as failed, never as installed', async (result, faults) => {
    const { payloads } = browser();
    const device = await running();
    const session = sessionFor(device);
    observeCounts(session);

    await session.installNewt();
    session.next();
    device.faults = faults;
    await session.install();

    expect(session.screen).toMatchObject({ kind: 'error', problem: { code: result } });
    expect(payloads()).toEqual([VISIT, CONNECTED, ATTEMPT, { event: 'failed', result, ...DETAILS }]);
  });

  it.each([
    ['no-connection', (device: FakeX3) => { device.faults.read = () => true; }],
    ['not-x3', (device: FakeX3) => { device.chip = 'ESP32-S3'; }],
    ['refused', (device: FakeX3) => { device.flash.fill(0, 0x8000, 0x9000); }],
    ['refused', (device: FakeX3) => { device.flashBytes = 0; }],
  ] as const)('counts %s without a survey', async (result, prepare) => {
    const { payloads } = browser();
    const device = await running();
    prepare(device);
    const session = sessionFor(device);
    observeCounts(session);

    await session.installNewt();

    expect(payloads()).toEqual([VISIT, { event: 'connect_failed', result, traffic: 'public' }]);
  });

  it("counts a port that won't open as no-connection, without the browser's error", async () => {
    const { payloads } = browser();
    const session = new Session(
      {
        requestPort: async () => 'port',
        open: async () => { throw new PortNotOpened(new DOMException('Failed to open serial port.', 'NetworkError')); },
        newt: pageFile(),
        wait: async () => {},
      },
      true, X3,
    );
    observeCounts(session);

    await session.installNewt();

    expect(session.screen).toMatchObject({ kind: 'error', problem: { code: 'no-connection', portOpened: false } });
    expect(payloads()).toEqual([VISIT, { event: 'connect_failed', result: 'no-connection', traffic: 'public' }]);
  });

  it('counts no attempt for a cancelled install, and the second X3 with its own firmware', async () => {
    const { payloads } = browser();
    const devices = [await running(), await running(CROSSINK)];
    const session = sessionFor(devices, ['port', 'port']);
    observeCounts(session);

    await session.installNewt();
    session.next();
    await session.cancel();
    await install(session);

    const second = { ...DETAILS, from: 'crossink', from_version: '1.6.1' };
    expect(payloads()).toEqual([
      VISIT, CONNECTED,
      { event: 'connected', result: 'ready', ...second }, { event: 'attempt', ...second }, { event: 'installed', ...second },
    ]);
  });

  it('never throws into the session', async () => {
    const { payloads } = browser();
    const session = sessionFor(await running());
    let listener: ((screen: Screen) => void) | undefined;
    observeCounts({ screen: session.screen, subscribe: (added) => ((listener = added), () => true) });
    await session.installNewt();
    if (session.screen.kind !== 'summary') throw new Error(session.screen.kind);
    const { firmware, plan } = session.screen.survey;
    const broken = { firmware, get plan(): typeof plan { throw new Error('gone'); } };

    expect(() => listener?.({ kind: 'summary', survey: broken })).not.toThrow();
    expect(payloads()).toEqual([VISIT]);
  });

  it('never throws into the page when it starts', () => {
    browser();
    vi.stubGlobal('document', undefined);
    expect(observeCounts(sessionFor(new FakeX3()))).toBeUndefined();
  });

  it('counts one outcome per attempt, only when the page is done', async () => {
    const { payloads } = browser();
    const device = await running();
    const session = sessionFor(device, ['port', 'port']);
    observeCounts(session);
    let beforeDone: unknown[] = [];
    session.subscribe(({ kind }) => {
      if (kind === 'starting') beforeDone = payloads();
    });

    await install(session);
    expect(beforeDone).toEqual([VISIT, CONNECTED, ATTEMPT]);
    expect(payloads()).toEqual([...beforeDone, INSTALLED]);

    session.restart();
    device.flash.set(otadata([5, OtaState.Valid], [6, OtaState.Valid]), X3_LAYOUT.otadata);
    device.reset = () => Promise.reject(new Error('port gone'));
    await install(session);
    expect(session.screen).toMatchObject({ kind: 'done', restarted: false });
    expect(payloads()).toEqual([VISIT, CONNECTED, ATTEMPT, INSTALLED, CONNECTED, ATTEMPT, { event: 'restart_unsent', ...DETAILS }]);
  });

  it('counts not-picked, then an already-running survey on Try again without an attempt', async () => {
    const { payloads } = browser();
    const device = await running(SAME);
    const session = sessionFor(device, [null, 'port']);
    observeCounts(session);

    await session.installNewt();
    expect(session.screen).toMatchObject({ kind: 'error', problem: { code: 'not-found' } });
    await session.retry();

    expect(session.screen.kind).toBe('already');
    expect(device.writes).toEqual([]);
    expect(payloads()).toEqual([
      VISIT,
      { event: 'connect_failed', result: 'not-picked', traffic: 'public' },
      { ...CONNECTED, result: 'already', from: 'newt', from_version: NEXT.version },
    ]);
  });

  it.each([
    ['CrossPoint', CROSSPOINT, 'crosspoint', '2.0.0'],
    ['CrossInk', { ...CROSSINK, version: '1.6.1' }, 'crossink', '1.6.1'],
    ['CrossInk with a prefixed version', CROSSINK, 'crossink', '1.6.1'],
    ['a known project with hostile version text', { ...CROSSPOINT, version: '1.2.3\nMAC=aa:bb' }, 'crosspoint', undefined],
    ['a known project with too long a version', { ...CROSSPOINT, version: '1.2.3456' }, 'crosspoint', undefined],
    ['a lookalike project with a numeric version', { project: 'crosspoint-reader USB=serial', version: '1.2.3' }, 'unknown', undefined],
  ] as const)('only sends allowlisted fields and values from %s', async (_name, spec, from, fromVersion) => {
    const { payloads } = browser();
    const device = Object.assign(await running(spec), { mac: 'test-mac', serial: 'test-serial', usb: { product: 'test-usb' } });
    const session = sessionFor(device);
    const checked = await checkFile(await appImage({ ...CROSSPOINT, version: 'free text; serial=test-serial' }), X3);
    if (!checked.ok) throw new Error(checked.problem);
    const firmware = {
      ...checked.firmware,
      fileName: 'test-file.bin',
      digest: 'test-digest',
      imageName: 'test-image',
    };
    observeCounts(session);
    session.chooseOther();
    session.chosen({ ok: true, firmware });

    await session.installChosen();
    session.next();
    await session.install();

    const details = { device: 'x3', target: 'other', from, traffic: 'public', ...(fromVersion ? { from_version: fromVersion } : {}) };
    expect(session.screen.kind).toBe('done');
    expect(payloads()).toEqual([
      VISIT,
      { event: 'connected', result: 'ready', ...details },
      { event: 'attempt', ...details },
      { event: 'installed', ...details },
    ]);
  });

  it("counts an A4 install as the A4's, from firmware it does not name", async () => {
    const { payloads } = browser();
    const device = new FakeX3();
    device.chip = romChip(A4);
    device.flash.set(tableBytes(A4.partitions), TABLE_OFFSET);
    device.flash.set(await appImage(EEGO_STOCK, A4), A4.slots.offsets[0]);
    const image = await appImage(SAME, A4);
    const newt = checkNewt(writeManifest({ target: A4.id, ...NEXT, size: image.length, sha256: await sha256Hex(image) }), image, A4);
    const session = new Session<'port'>({ requestPort: async () => 'port', open: async () => device, newt, wait: async () => {} }, true, A4);
    observeCounts(session);

    await install(session);

    const details = { device: 'a4', target: 'newt', version: NEXT.version, from: 'unknown', traffic: 'public' };
    expect(payloads()).toEqual([VISIT, { event: 'connected', result: 'ready', ...details }, { event: 'attempt', ...details }, { event: 'installed', ...details }]);
  });

  it('omits the target version of a locally picked Newt image', async () => {
    const { payloads } = browser();
    const session = sessionFor(await running());
    observeCounts(session);
    session.chooseOther();
    session.chosen(await checkFile(await appImage(SAME), X3));

    await session.installChosen();

    const { version: _version, ...connected } = CONNECTED;
    expect(payloads()).toEqual([VISIT, connected]);
  });

  it('omits a page-file version outside the counting format', async () => {
    const { payloads } = browser();
    const newt = pageFile({ ...NEXT, version: '1.2.3+private' });
    const session = sessionFor(await running(), ['port'], true, newt);
    observeCounts(session);

    await session.installNewt();

    const { version: _version, ...connected } = CONNECTED;
    expect(session.screen.kind).toBe('summary');
    expect(payloads()).toEqual([VISIT, connected]);
  });

  it('counts a missing page file and a bad chosen file separately, without a survey', async () => {
    const { payloads } = browser();
    const session = sessionFor(new FakeX3(), ['port'], true, Promise.resolve(null));
    observeCounts(session);

    await session.installNewt();
    session.restart();
    session.chooseOther();
    session.chosen({ ok: false, problem: 'damaged' });

    expect(payloads()).toEqual([
      VISIT,
      { event: 'connect_failed', result: 'page-file', traffic: 'public' },
      { event: 'connect_failed', result: 'bad-file', traffic: 'public' },
    ]);
  });

  it('counts an unsupported visit and keeps internal and debug in the opt-out link', () => {
    const href = 'https://readnewt.com/install/?internal&debug&other=private';
    const { payloads } = browser(href, { referrer: 'https://readnewt.com.example.org/' });
    const session = sessionFor(new FakeX3(), [], false);
    const optOut = observeCounts(session);

    expect(payloads()).toEqual([{ ...VISIT, result: 'unsupported', traffic: 'internal' }]);
    expect(optOut).toBe('?nocount&debug&internal');
    if (!optOut) throw new Error('Missing opt-out link');
    const optedOut = browser(new URL(optOut, href).href);
    expect(observeCounts(session)).toBeUndefined();
    expect(optedOut.fetch).not.toHaveBeenCalled();
  });

  it.each([
    ['GitHub Pages', 'https://vargasdevelopment.github.io/newt/', {}, {}],
    ['localhost', 'http://localhost:4173/', {}, {}],
    ['the screenshot gallery host', 'file:///dist-gallery/gallery.html', {}, {}],
    ['a lookalike host', 'https://readnewt.com.example.org/install/', {}, {}],
    ['a lookalike ending', 'https://notreadnewt.com/install/', {}, {}],
    ['a subdomain', 'https://www.readnewt.com/install/', {}, {}],
    ['nocount', `${SITE}?nocount&internal`, {}, {}],
    ['Global Privacy Control', SITE, { globalPrivacyControl: true }, {}],
    ['Do Not Track', SITE, { doNotTrack: '1' }, {}],
    ['legacy Do Not Track', SITE, {}, { doNotTrack: 'yes' }],
  ] as const)('does not count on %s', async (_reason, href, privacy, legacy) => {
    const { fetch } = browser(href, { privacy, legacy });
    const session = sessionFor(await running());
    expect(observeCounts(session)).toBeUndefined();
    await install(session);
    expect(fetch).not.toHaveBeenCalled();
  });

  it.each(['throws', 'rejects', 'answers with an error'])('finishes the install and keeps counting if a send %s', async (failure) => {
    const { fetch, payloads } = browser();
    const fail = () => {
      if (failure === 'throws') throw new Error('gone');
      return failure === 'rejects' ? Promise.reject(new Error('gone')) : Promise.resolve({ ok: false });
    };
    fetch.mockImplementationOnce(fail).mockImplementationOnce(fail).mockImplementationOnce(fail); // visit, connected, attempt
    const session = sessionFor(await running());
    observeCounts(session);

    await install(session);

    expect(session.screen).toMatchObject({ kind: 'done', restarted: true });
    expect(payloads()).toEqual([VISIT, CONNECTED, ATTEMPT, INSTALLED]);
  });

  it('does not need fetch to initialize or install', async () => {
    browser();
    vi.stubGlobal('fetch', undefined);
    const session = sessionFor(await running());
    expect(observeCounts(session)).toBeUndefined();
    await install(session);
    expect(session.screen.kind).toBe('done');
  });

  it('maintains A4/X3 parity under Concierge carryOn, rapid double-click, and retry', async () => {
    const { payloads } = browser(`${SITE}#device=eego-a4`, { referrer: 'https://readnewt.com/choose/' });
    const device = new FakeX3();
    device.chip = romChip(A4);
    device.flash.set(tableBytes(A4.partitions), TABLE_OFFSET);
    device.flash.set(await appImage(EEGO_STOCK, A4), A4.slots.offsets[0]);
    const image = await appImage(SAME, A4);
    const newt = checkNewt(writeManifest({ target: A4.id, ...NEXT, size: image.length, sha256: await sha256Hex(image) }), image, A4);
    const ports: ('port' | null)[] = [null, 'port'];
    const session = new Session<'port'>({ requestPort: async () => ports.shift() ?? null, open: async () => device, newt, wait: async () => {} }, true, A4);
    observeCounts(session);

    await Promise.all([session.installNewt(true), session.installNewt(true)]);
    expect(session.screen).toMatchObject({ kind: 'error', problem: { code: 'not-found' } });
    await Promise.all([session.retry(), session.retry()]);

    const details = { device: 'a4', target: 'newt', version: NEXT.version, from: 'unknown', traffic: 'public' };
    expect(session.screen).toMatchObject({ kind: 'done', restarted: true });
    expect(payloads()).toEqual([
      { ...VISIT, arrived: 'site' },
      { event: 'connect_failed', result: 'not-picked', traffic: 'public' },
      { event: 'connected', result: 'ready', ...details },
      { event: 'attempt', ...details },
      { event: 'installed', ...details },
    ]);
  });

  it('emits at most one outcome per attempt even if done or attempt-error fires twice', async () => {
    const { payloads } = browser();
    const device = await running();
    const session = sessionFor(device, ['port', 'port']);
    let listener: ((screen: Screen) => void) | undefined;
    observeCounts({
      get screen() { return session.screen; },
      subscribe: (added) => ((listener = added), session.subscribe(added)),
    });

    await install(session);
    const doneScreen = session.screen;
    expect(doneScreen).toMatchObject({ kind: 'done', restarted: true });
    if (doneScreen.kind !== 'done') throw new Error(doneScreen.kind);
    // Synthetic duplicate done and post-done failed emissions must be suppressed.
    listener?.(doneScreen);
    listener?.({ kind: 'error', problem: { code: 'unconfirmed', survey: doneScreen.survey } });
    expect(payloads()).toEqual([VISIT, CONNECTED, ATTEMPT, INSTALLED]);

    // A fresh attempt after Start over resets the latch and counts its own single outcome.
    session.restart();
    device.flash.set(otadata([5, OtaState.Valid], [6, OtaState.Valid]), X3_LAYOUT.otadata);
    device.faults.md5 = 'wrong';
    await install(session);
    const failed = session.screen;
    expect(failed).toMatchObject({ kind: 'error', problem: { code: 'check-failed' } });
    listener?.(failed);
    if (failed.kind === 'error' && 'survey' in failed.problem) {
      listener?.({ kind: 'done', survey: failed.problem.survey, restarted: true });
    }
    expect(payloads()).toEqual([
      VISIT, CONNECTED, ATTEMPT, INSTALLED,
      CONNECTED, ATTEMPT, { event: 'failed', result: 'check-failed', ...DETAILS },
    ]);
  });
});
