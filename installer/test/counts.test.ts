import { afterEach, describe, expect, it, vi } from 'vitest';
import { observeCounts } from '../src/counts.ts';
import { sha256Hex } from '../src/digest.ts';
import { appImage, CROSSINK, CROSSPOINT, NEWT, type AppSpec } from '../src/fixtures.ts';
import { checkFile, checkNewt } from '../src/image.ts';
import { Session } from '../src/session.ts';
import { OtaState } from '../src/slots.ts';
import { FakeX3, x3 } from './fake-device.ts';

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

async function pageFile(identity = NEXT) {
  const image = await appImage({ ...SAME, newt: identity, extra: 8000 });
  return checkNewt(
    `format=newt-update-1\nkind=newt\nversion=${identity.version}\nbuild=${identity.build}\nsize=${image.length}\nsha256=${await sha256Hex(image)}\n`,
    image,
  );
}

async function running(spec: AppSpec = CROSSPOINT) {
  return x3([NEWT, spec], [[5, OtaState.Valid], [6, OtaState.Valid]]);
}

function sessionFor(device: FakeX3, ports: ('port' | null)[] = ['port'], supported = true, newt = pageFile()) {
  return new Session(
    {
      requestPort: async () => ports.shift() ?? null,
      open: async () => device,
      newt,
      wait: async () => {},
    },
    supported,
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
    const { fetch, payloads } = browser(`${SITE}?debug`, { referrer: 'https://www.readnewt.com/books?private=not-sent' });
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

  it('reports a selection as installed even when the restart could not be sent', async () => {
    const { payloads } = browser();
    const device = await running();
    const session = sessionFor(device);
    let atReset: unknown[] = [];
    device.reset = async () => {
      atReset = payloads();
      throw new Error('port gone');
    };
    observeCounts(session);

    await install(session);

    expect(session.screen).toMatchObject({ kind: 'done', restarted: false });
    expect(atReset).toEqual([VISIT, CONNECTED, ATTEMPT, INSTALLED]);
    expect(payloads()).toEqual([...atReset, { event: 'restart_unsent', ...DETAILS }]);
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
    ['CrossInk with a prefixed version', CROSSINK, 'crossink', undefined],
    ['a known project with hostile version text', { ...CROSSPOINT, version: '1.2.3\nMAC=aa:bb' }, 'crosspoint', undefined],
    ['a lookalike project with a numeric version', { project: 'crosspoint-reader USB=serial', version: '1.2.3' }, 'unknown', undefined],
  ] as const)('only sends allowlisted fields and values from %s', async (_name, spec, from, fromVersion) => {
    const { payloads } = browser();
    const device = Object.assign(await running(spec), { mac: 'test-mac', serial: 'test-serial', usb: { product: 'test-usb' } });
    const session = sessionFor(device);
    const checked = await checkFile(await appImage({ ...CROSSPOINT, version: 'free text; serial=test-serial' }));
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

  it('omits the target version of a locally picked Newt image', async () => {
    const { payloads } = browser();
    const session = sessionFor(await running());
    observeCounts(session);
    session.chooseOther();
    session.chosen(await checkFile(await appImage(SAME)));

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
    const href = 'https://www.readnewt.com/install/?internal&debug&other=private';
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

  it('lets the install reach done if the attempt sender throws synchronously, and then stays silent', async () => {
    const { fetch, payloads } = browser();
    fetch
      .mockImplementationOnce(() => Promise.resolve({ ok: true })) // visit
      .mockImplementationOnce(() => Promise.resolve({ ok: true })) // connected
      .mockImplementationOnce(() => { throw new Error('fetch failed'); }); // attempt
    const session = sessionFor(await running(), ['port', null]);
    observeCounts(session);

    await install(session);

    expect(session.screen).toMatchObject({ kind: 'done', restarted: true });
    session.restart();
    await session.installNewt();
    expect(payloads()).toEqual([VISIT, CONNECTED, ATTEMPT]);
  });

  it.each(['rejected', 'HTTP error'])('stops after a %s response', async (failure) => {
    const { fetch, payloads } = browser();
    fetch.mockImplementationOnce(() => failure === 'rejected' ? Promise.reject(new Error('gone')) : Promise.resolve({ ok: false }));
    const session = sessionFor(await running());
    observeCounts(session);

    await install(session);

    expect(session.screen.kind).toBe('done');
    expect(payloads()).toEqual([VISIT]);
  });

  it('does not need fetch to initialize or install', async () => {
    browser();
    vi.stubGlobal('fetch', undefined);
    const session = sessionFor(await running());
    expect(observeCounts(session)).toBeUndefined();
    await install(session);
    expect(session.screen.kind).toBe('done');
  });
});
