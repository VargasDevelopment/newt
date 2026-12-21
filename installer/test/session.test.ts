import { describe, expect, it, vi } from 'vitest';
import { md5Hex, sha256Hex, toHex } from '../src/digest.ts';
import { appImage, CROSSINK, CROSSPOINT, NEWT, otadata, STOCK, X3_LAYOUT, type AppSpec } from '../src/fixtures.ts';
import { checkFile, checkNewt, type Firmware, firmwareName } from '../src/image.ts';
import { TABLE_OFFSET, tableBytes } from '../src/partitions.ts';
import { bootSlot, classify, HEAD_BYTES, OtaState, readRecords, SECTOR } from '../src/slots.ts';
import { CONFIRM_SECONDS, PortNotOpened, type Problem, type Screen, Session, type Survey } from '../src/session.ts';
import { spareNote } from '../src/view.ts';
import { FakeX3, x3 } from './fake-device.ts';
import { A4, romChip, X3 } from '../src/devices.ts';
import { writeManifest } from '../src/manifest.ts';

const { Invalid, PendingVerify, Valid } = OtaState;
const isOtadata = (offset: number) => offset >= X3_LAYOUT.otadata && offset < X3_LAYOUT.otadata + 2 * SECTOR;
const NEXT_NEWT: AppSpec = { ...NEWT, version: 'abc1234', newt: { version: '0.1.0-alpha.12', build: 'abc1234abc12' } };

async function newtFirmware(spec: AppSpec = NEXT_NEWT): Promise<Firmware> {
  const image = await appImage({ ...spec, extra: 9000 }); // three sectors
  const identity = classify(image.subarray(0, HEAD_BYTES), X3);
  return { name: firmwareName(identity), image, identity, version: spec.newt!.version, build: spec.newt!.build, target: X3.id };
}

interface Harness {
  session: Session<'port'>;
  screens: Screen[];
  waits: number[];
  opened: number;
}

function harness(device: FakeX3, newt: Promise<Firmware | null>, options: { port?: 'port' | null; openFails?: Error } = {}): Harness {
  const result: Harness = { session: undefined!, screens: [], waits: [], opened: 0 };
  result.session = new Session<'port'>(
    {
      requestPort: async () => (options.port === undefined ? 'port' : options.port),
      open: async () => {
        result.opened++;
        if (options.openFails) throw options.openFails;
        return device;
      },
      newt,
      wait: async (milliseconds) => void result.waits.push(milliseconds),
    },
    true, X3,
  );
  result.session.subscribe((screen) => result.screens.push(screen));
  return result;
}

// Everything outside the spare slot's image and the one selection sector.
function untouched(before: Uint8Array, after: Uint8Array, firmware: Firmware, slot: number, sector: number): boolean {
  const changed = (at: number) => (at >= slot && at < slot + Math.ceil(firmware.image.length / SECTOR) * SECTOR) || (at >= sector && at < sector + SECTOR);
  for (let at = 0; at < before.length; at += SECTOR)
    if (!changed(at) && !before.subarray(at, at + SECTOR).every((byte, i) => byte === after[at + i])) return false;
  return true;
}

async function toConsent(h: Harness, start: () => Promise<void> = () => h.session.installNewt()): Promise<void> {
  await start();
  expect(h.session.screen.kind).toBe('summary');
  h.session.next();
  expect(h.session.screen.kind).toBe('consent');
}

function problem(h: Harness): Problem | null {
  const screen = h.session.screen;
  return screen.kind === 'error' ? screen.problem : null;
}

describe('A4 layouts', () => {
  async function release(image: Uint8Array) {
    const manifest = writeManifest({ target: A4.id, ...NEWT.newt!, size: image.length, sha256: await sha256Hex(image) });
    return checkNewt(manifest, image, A4);
  }

  const crosspoint = A4.alternateLayouts[0];
  const crosspointImage = () => appImage({ ...CROSSPOINT, version: '2.1.0', extra: 5_350_400 - 639 }, A4);

  function a4Session(device: FakeX3, newt: Promise<Firmware | null>): Session<'port'> {
    device.chip = romChip(A4);
    return new Session<'port'>({ requestPort: async () => 'port', open: async () => device, newt, wait: async () => {} }, true, A4);
  }

  it.each([
    { running: 0, from: 0x10000, target: 1, to: 0x650000 },
    { running: 1, from: 0x650000, target: 0, to: 0x10000 },
  ])('preserves CrossPoint 2.1.0 in app$running and selects Newt in app$target', async ({ running, from, target, to }) => {
    const device = new FakeX3();
    device.flash.set(tableBytes(crosspoint.partitions), TABLE_OFFSET);
    device.flash.set(otadata([running + 1, Valid], null), 0xe000);
    const kept = await crosspointImage();
    expect(kept.length).toBe(5_350_400);
    device.flash.set(kept, from);
    const before = device.flash.slice();
    const image = await appImage(NEWT, A4);
    const firmware = await release(image);
    if (!firmware) throw new Error('invalid A4 fixture');
    const session = a4Session(device, Promise.resolve(firmware));
    await session.installNewt();
    expect(session.screen).toMatchObject({ kind: 'summary', survey: { plan: {
      running, target, layout: { otadata: 0xe000, slots: [{ offset: 0x10000, size: 0x640000 }, { offset: 0x650000, size: 0x640000 }] },
    } } });
    expect(device.writes).toEqual([]);
    session.next();
    await session.install();
    expect(session.screen.kind).toBe('done');
    expect(device.writes).toEqual([[to, image.length], [0xf000, SECTOR]]);
    expect(device.flash.slice(to, to + image.length)).toEqual(image);
    expect(bootSlot(readRecords(device.ota()))).toBe(target);
    expect(untouched(before, device.flash, firmware, to, 0xf000)).toBe(true);
  });

  it.each([
    { layout: A4, outcome: 'error' },
    { layout: crosspoint, outcome: 'summary' },
  ])('checks another chosen image against the connected slot ($outcome)', async ({ layout, outcome }) => {
    const { device, session } = await factoryA4(Promise.resolve(null));
    device.flash.set(tableBytes(layout.partitions), TABLE_OFFSET);
    session.chooseOther();
    session.chosen(await checkFile(await crosspointImage(), A4));
    expect(session.screen.kind).toBe('choose');
    await session.installChosen();
    expect(session.screen.kind).toBe(outcome);
    if (outcome === 'error') expect(session.screen).toMatchObject({ problem: { code: 'bad-file', problem: 'too-large' } });
    expect(device.writes).toEqual([]);
  });

  it('refuses the same oversized running image on factory A4', async () => {
    const { device, session } = await factoryA4(release(await appImage(NEWT, A4)));
    device.flash.set(await crosspointImage(), 0x10000);
    await session.installNewt();
    expect(session.screen).toMatchObject({ kind: 'error', problem: { code: 'refused', reason: 'kept-damaged' } });
    expect(device.writes).toEqual([]);
  });

  const mutated = tableBytes(crosspoint.partitions);
  mutated[mutated.length - 1] = 0xfe;
  it.each([
    ['one changed tail byte', mutated],
    ['X3', tableBytes(X3.partitions)],
    ['custom with a valid MD5', tableBytes(crosspoint.partitions.map(p => p.label === 'spiffs' ? { ...p, label: 'custom' } : p))],
  ] as const)('refuses %s before reading slots or writing', async (_, table) => {
    const device = new FakeX3();
    device.flash.set(table, TABLE_OFFSET);
    const session = a4Session(device, release(await appImage(NEWT, A4)));
    await session.installNewt();
    expect(session.screen).toMatchObject({ kind: 'error', problem: { code: 'refused', reason: 'unknown-layout' } });
    expect(device.reads).toBe(1);
    expect(device.writes).toEqual([]);
  });

  it('preserves stock in app0 and writes only app1 and the first selection sector', async () => {
    const device = new FakeX3();
    const table = tableBytes(A4.partitions);
    expect(toHex(table.subarray(240, 256))).toBe('0f2a0cc907fcda503e18d4969a7f193b');
    device.flash.set(table, TABLE_OFFSET);
    const stock = await appImage({ project: 'eegoread_firmware', version: 'V1.1.7' }, A4);
    device.flash.set(stock, 0x10000);
    const image = await appImage(NEWT, A4);
    const session = a4Session(device, release(image));
    await session.installNewt();
    session.next();
    await session.install();
    expect(session.screen.kind).toBe('done');
    expect(device.writes).toEqual([[0x510000, image.length], [0xe000, SECTOR]]);
    expect(device.flash.subarray(0x10000, 0x10000 + stock.length)).toEqual(stock);
  });

  it('rejects a Newt release that would use the reserve inside the 5 MiB slot', async () => {
    const image = await appImage({ ...NEWT, extra: 4_718_592 }, A4);
    expect(image.length).toBeLessThan(0x500000);
    expect(await release(image)).toBeNull();
  });

  // appImage's fixed parts take 639 bytes; images end on 16-byte boundaries,
  // so the first whole image past the usable bytes is 16 bytes longer.
  const newtOf = (bytes: number) => appImage({ ...NEWT, extra: bytes - 639 }, A4);
  // A factory A4 running stock; the ceilings are the survey's, so these
  // cases stop at consent and leave the size-blind writes to the cases above.
  async function factoryA4(newt: Promise<Firmware | null>): Promise<{ device: FakeX3; session: Session<'port'> }> {
    const device = new FakeX3();
    device.flash.set(tableBytes(A4.partitions), TABLE_OFFSET);
    device.flash.set(await appImage({ project: 'eegoread_firmware', version: 'V1.1.7' }, A4), 0x10000);
    return { device, session: a4Session(device, newt) };
  }
  const consentToApp1 = { kind: 'consent', survey: { plan: { target: 1 } } };

  it('offers a Newt release of exactly the usable 4,718,592 bytes', async () => {
    const image = await newtOf(4_718_592);
    expect(image.length).toBe(A4.slots.usableBytes);
    const { session } = await factoryA4(release(image));
    await session.installNewt();
    session.next();
    expect(session.screen).toMatchObject(consentToApp1);
  });

  it('keeps a Newt image out of the reserve however it arrives', async () => {
    const image = await newtOf(4_718_592 + 16);
    expect(image.length).toBeLessThan(A4.slots.bytes);
    expect(await checkFile(image, A4)).toEqual({ ok: false, problem: 'too-large' });
    // The survey holds the line for a firmware no file check produced.
    const identity = classify(image.subarray(0, HEAD_BYTES), A4);
    const { device, session } = await factoryA4(Promise.resolve({ name: firmwareName(identity), image, identity, target: A4.id }));
    await session.installNewt();
    expect(session.screen).toEqual({ kind: 'error', problem: { code: 'bad-file', problem: 'too-large' } });
    expect(device.writes).toEqual([]);
  });

  it('offers another firmware that fills the whole slot', async () => {
    const image = await appImage({ ...CROSSPOINT, extra: A4.slots.bytes - 639 }, A4);
    expect(image.length).toBe(A4.slots.bytes);
    const { session } = await factoryA4(Promise.resolve(null));
    session.chooseOther();
    session.chosen(await checkFile(image, A4));
    await session.installChosen();
    session.next();
    expect(session.screen).toMatchObject(consentToApp1);
  });
});

describe('installing', () => {
  const starts: [string, [AppSpec | null, AppSpec | null], Parameters<typeof x3>[1], 0 | 1, 0 | 1][] = [
    ['CrossPoint in app0, empty spare', [CROSSPOINT, null], [[7, Valid], [6, Valid]], 0, 1],
    ['CrossInk in app1, an older Newt spare', [NEWT, CROSSINK], [[5, Valid], [6, Valid]], 1, 0],
    ['stock, never switched (blank otadata)', [STOCK, null], [null, null], 0, 1],
    ['Newt in app0, CrossInk spare', [NEWT, CROSSINK], [[3, Valid], null], 0, 1],
  ];

  it.each(starts)('from %s: the spare, its MD5, one selection sector, one reset', async (_name, slots, records, running, target) => {
    const device = await x3(slots, records);
    const before = device.flash.slice();
    const firmware = await newtFirmware();
    const h = harness(device, Promise.resolve(firmware));
    await toConsent(h);
    const consent = h.session.screen;
    if (consent.kind !== 'consent') throw new Error('not at consent');
    expect([consent.survey.plan.running, consent.survey.plan.target]).toEqual([running, target]);
    const sector = consent.survey.plan.selection.offset;

    await h.session.install();

    expect(h.session.screen).toMatchObject({ kind: 'done', restarted: true });
    expect(device.writes).toEqual([
      [X3_LAYOUT.slots[target].offset, firmware.image.length],
      [sector, SECTOR],
    ]);
    expect(device.events).toEqual([`write 0x${X3_LAYOUT.slots[target].offset.toString(16)}`, `write 0x${sector.toString(16)}`, 'reset', 'close']);
    expect(md5Hex(device.flash.subarray(X3_LAYOUT.slots[target].offset, X3_LAYOUT.slots[target].offset + firmware.image.length))).toBe(md5Hex(firmware.image));
    expect(bootSlot(readRecords(device.ota()))).toBe(target);
    expect(untouched(before, device.flash, firmware, X3_LAYOUT.slots[target].offset, sector)).toBe(true);
    // The port stays open through the confirmation window, counted down to the user.
    expect(h.waits).toEqual(new Array(CONFIRM_SECONDS).fill(1000));
    expect(h.screens.filter((s) => s.kind === 'starting').map((s) => s.kind === 'starting' && s.secondsLeft)).toEqual(
      Array.from({ length: CONFIRM_SECONDS }, (_, i) => CONFIRM_SECONDS - i),
    );
    expect(h.screens.map((s) => s.kind).filter((kind, i, all) => kind !== all[i - 1])).toEqual([
      'connecting',
      'checking',
      'summary',
      'consent',
      'writing',
      'starting',
      'done',
    ]);
  });

  it('opens the port list before waiting for anything', async () => {
    let requested = false;
    let release: (firmware: Firmware | null) => void = () => {};
    const session = new Session<'port'>(
      {
        requestPort: async () => {
          requested = true;
          return 'port';
        },
        open: async () => await x3([CROSSPOINT, null], [[7, Valid], null]),
        newt: new Promise((resolve) => (release = resolve)),
        wait: async () => {},
      },
      true, X3,
    );
    const running = session.installNewt();
    expect(requested).toBe(true); // still inside the click
    release(await newtFirmware());
    await running;
    expect(session.screen.kind).toBe('summary');
  });

  it('tries the port list again after no X3 was picked, for the same firmware', async () => {
    const device = await x3([CROSSPOINT, null], [[7, Valid], null]);
    const ports: ('port' | null)[] = [null, 'port'];
    const session = new Session<'port'>(
      { requestPort: async () => ports.shift() ?? null, open: async () => device, newt: newtFirmware(), wait: async () => {} },
      true, X3,
    );
    await session.installNewt();
    expect(session.screen).toMatchObject({ kind: 'error', problem: { code: 'not-found' } });
    await session.retry();
    expect(session.screen).toMatchObject({ kind: 'summary', survey: { firmware: { name: 'Newt 0.1.0-alpha.12' } } });
    await session.retry(); // a summary doesn't offer retry
    expect(session.screen.kind).toBe('summary');
  });

  it('installs a chosen firmware the same way (N2)', async () => {
    const device = await x3([NEWT, CROSSINK], [[5, Valid], [6, Valid]]);
    const h = harness(device, Promise.resolve(null));
    h.session.chooseOther();
    const checked = await checkFile(await appImage(CROSSPOINT), X3);
    h.session.chosen(checked);
    expect(h.session.screen).toMatchObject({ kind: 'choose', firmware: { name: 'CrossPoint 2.0.0' } });
    await toConsent(h, () => h.session.installChosen());
    await h.session.install();
    expect(h.session.screen.kind).toBe('done');
    expect(device.writes.map(([offset]) => offset)).toEqual([X3_LAYOUT.slots[0].offset, X3_LAYOUT.otadata]);
    expect(bootSlot(readRecords(device.ota()))).toBe(0);
  });

  it('refuses a bad chosen file before connecting', async () => {
    const h = harness(new FakeX3(), Promise.resolve(null));
    h.session.chooseOther();
    h.session.chosen({ ok: false, problem: 'damaged' });
    expect(problem(h)).toEqual({ code: 'bad-file', problem: 'damaged' });
    expect(h.opened).toBe(0);
  });

  it('writes nothing when Newt already runs, exactly this build', async () => {
    const device = await x3([NEXT_NEWT, CROSSINK], [[3, Valid], null]);
    const h = harness(device, newtFirmware());
    await h.session.installNewt();
    expect(h.session.screen.kind).toBe('already');
    expect(device.writes).toEqual([]);
    expect(device.events).toEqual(['reset', 'close']);
  });

  it('cancels at consent without writing', async () => {
    const device = await x3([CROSSPOINT, null], [[7, Valid], null]);
    const h = harness(device, newtFirmware());
    await toConsent(h);
    await h.session.cancel();
    expect(h.session.screen.kind).toBe('start');
    expect(device.writes).toEqual([]);
    expect(device.events).toEqual(['reset', 'close']);
  });

  // Decision 3 (concierge): the reader chose to install on the concierge's Review.
  it('from the concierge, carries on past consent only when the spare is empty', async () => {
    const empty = await x3([CROSSPOINT, null], [[7, Valid], null]);
    const h = harness(empty, newtFirmware());
    await h.session.installNewt(true);
    expect(h.session.screen).toMatchObject({ kind: 'done', restarted: true });
    expect(empty.writes).toHaveLength(2);

    const full = await x3([NEWT, CROSSINK], [[5, Valid], [6, Valid]]);
    const asked = harness(full, newtFirmware());
    await asked.session.installNewt(true);
    expect(asked.session.screen.kind).toBe('summary'); // the spare holds CrossInk: the reader is asked
    expect(full.writes).toEqual([]);
  });

  it('from the concierge, asks when the spare has bytes past an erased header', async () => {
    const device = await x3([CROSSPOINT, null], [[7, Valid], null]);
    device.flash[X3_LAYOUT.slots[1].offset + 2 * SECTOR] = 0x00; // inside the new image's write range
    const h = harness(device, newtFirmware());
    await h.session.installNewt(true);
    expect(h.session.screen.kind).toBe('summary');
    expect(device.writes).toEqual([]);
  });

  it('from the concierge, Try again still carries on to an empty spare', async () => {
    const device = await x3([CROSSPOINT, null], [[7, Valid], null]);
    const options: { port: 'port' | null } = { port: null };
    const h = harness(device, newtFirmware(), options);
    await h.session.installNewt(true);
    expect(problem(h)).toEqual({ code: 'not-found' });
    options.port = 'port';
    await h.session.retry();
    expect(h.session.screen).toMatchObject({ kind: 'done', restarted: true });
  });

  it("from the concierge, a late MD5 from a cancelled X3 never writes to the next one", async () => {
    const first = await x3([CROSSPOINT, null], [[7, Valid], null]);
    const second = await x3([NEWT, CROSSINK], [[5, Valid], [6, Valid]]);
    let release: () => void = () => {};
    const held = new Promise<void>((resolve) => (release = resolve));
    const md5 = first.md5.bind(first);
    first.md5 = async (offset, length) => {
      await held;
      return md5(offset, length);
    };
    const devices = [first, second];
    const session = new Session<'port'>(
      { requestPort: async () => 'port', open: async () => devices.shift()!, newt: newtFirmware(), wait: async () => {} },
      true, X3,
    );
    const late = session.installNewt(true); // waits on the first X3's MD5
    await vi.waitFor(() => expect(session.screen.kind).toBe('summary'));
    await session.cancel();
    await session.installNewt(true);
    expect(session.screen.kind).toBe('summary'); // the second X3's spare holds CrossInk
    release();
    await late;
    expect(session.screen.kind).toBe('summary');
    expect(second.writes).toEqual([]);
    expect(first.writes).toEqual([]);
  });

  it('ignores a second Install while one runs', async () => {
    const device = await x3([CROSSPOINT, null], [[7, Valid], null]);
    const h = harness(device, newtFirmware());
    await toConsent(h);
    await Promise.all([h.session.install(), h.session.install()]);
    expect(device.writes).toHaveLength(2);
  });
});

describe('refusing before any write', () => {
  async function refused(prepare: (device: FakeX3) => void, options: Parameters<typeof harness>[2] = {}, newt: Promise<Firmware | null> = newtFirmware()) {
    const device = await x3([CROSSPOINT, null], [[7, Valid], null]);
    prepare(device);
    const h = harness(device, newt, options);
    await h.session.installNewt();
    expect(device.writes).toEqual([]);
    return { problem: problem(h), device, h };
  }

  it('no X3 picked', async () => expect((await refused(() => {}, { port: null })).problem).toEqual({ code: 'not-found' }));

  it("the port won't open: the browser's own error, as Chrome gives it for denied and busy ports alike", async () => {
    const failed = new DOMException("Failed to execute 'open' on 'SerialPort': Failed to open serial port.", 'NetworkError');
    expect((await refused(() => {}, { openFails: new PortNotOpened(failed) })).problem).toEqual({
      code: 'no-connection',
      portOpened: false,
      detail: `NetworkError: ${failed.message}`,
    });
  });

  it("the port opens but the X3 doesn't answer: no detail outside a browser error", async () =>
    expect((await refused(() => {}, { openFails: new Error('Failed to connect with the device') })).problem).toEqual({ code: 'no-connection', portOpened: true }));

  it("the page's newt.bin failed its manifest: the port is never opened", async () => {
    const { problem: found, h } = await refused(() => {}, {}, Promise.resolve(null));
    expect(found).toEqual({ code: 'newt-file' });
    expect(h.opened).toBe(0);
  });

  it('identifies a different chip even without a flash size', async () => {
    const { problem: found } = await refused((d) => {
      d.chip = 'ESP32';
      d.flashBytes = 0;
    });
    expect(found).toEqual({ code: 'not-x3' });
  });

  it.each([['unreadable', 0], ['unexpected', 4 << 20]] as const)('refuses before reading or writing with %s flash size', async (_name, size) => {
    const { problem: found, device } = await refused((d) => { d.flashBytes = size; });
    expect(found).toEqual({ code: 'flash-size-unverified', detectedBytes: size || null });
    expect(device.reads).toBe(0);
    expect(device.events).toEqual(['reset', 'close']);
  });

  it('reopens and checks the X3 for the same chosen firmware on retry', async () => {
    const device = await x3([CROSSPOINT, null], [[7, Valid], null]);
    const h = harness(device, Promise.resolve(null));
    const checked = await checkFile(await appImage(CROSSINK), X3);
    if (!checked.ok) throw new Error('invalid firmware fixture');
    h.session.chooseOther();
    h.session.chosen(checked);
    device.flashBytes = 0;
    await h.session.installChosen();
    expect(problem(h)).toEqual({ code: 'flash-size-unverified', detectedBytes: null });

    device.flashBytes = X3.flashBytes;
    await h.session.retry();
    expect(h.opened).toBe(2);
    expect(h.session.screen).toMatchObject({ kind: 'summary', survey: { firmware: checked.firmware } });
    expect(device.writes).toEqual([]);
  });

  it('an unknown partition table', async () => {
    const { problem: found, device } = await refused((d) => {
      const table = X3.partitions.map((p) => (p.label === 'app1' ? { ...p, offset: 0x790000 } : p));
      d.flash.set(tableBytes(table), TABLE_OFFSET);
    });
    expect(found).toEqual({ code: 'refused', reason: 'unknown-layout' });
    expect(device.events).toEqual(['reset', 'close']);
  });

  it('a change in progress', async () => {
    const { problem: found } = await refused((d) => d.flash.set(otadata([7, Valid], [8, PendingVerify]), X3_LAYOUT.otadata));
    expect(found).toEqual({ code: 'refused', reason: 'changing' });
  });

  it('records that select nothing', async () => {
    const { problem: found } = await refused((d) => d.flash.set(otadata([7, Invalid], null), X3_LAYOUT.otadata));
    expect(found).toEqual({ code: 'refused', reason: 'no-selection' });
  });

  it('a read that fails', async () => {
    const { problem: found } = await refused((d) => (d.faults.read = () => true));
    expect(found).toEqual({ code: 'no-connection', portOpened: true });
  });

  it('a start sequence with no number left for the spare', async () => {
    // app1 runs at 0xfffffffe; only the reserved 0xffffffff would select app0.
    const device = await x3([CROSSINK, CROSSPOINT], [[0xfffffffe, Valid], [0xfffffffd, Valid]]);
    const h = harness(device, newtFirmware());
    await h.session.installNewt();
    expect(problem(h)).toEqual({ code: 'refused', reason: 'sequence-exhausted' });
    expect(device.writes).toEqual([]);
  });
});

// otadata 7/6 selects app0. When app0 fails the bootloader's whole-image
// check, the bootloader starts app1 instead: app1 is no spare.
describe('the firmware that stays is checked whole', () => {
  const flip = (bytes: Uint8Array, at: number) => void (bytes[at] = bytes[at]! ^ 1);
  const KEPT = { ...CROSSPOINT, extra: 20000 };
  const damages: [string, (image: Uint8Array) => void][] = [
    ['a segment byte', (image) => flip(image, 0x1000)],
    ['its digest', (image) => flip(image, image.length - 1)],
    ['an erased tail', (image) => void image.fill(0xff, 0x2000)],
  ];

  it.each(damages)('refuses when the running image fails on %s, writing nothing', async (_name, damage) => {
    const device = await x3([KEPT, CROSSINK], [[7, Valid], [6, Valid]]);
    damage(device.flash.subarray(X3_LAYOUT.slots[0].offset, X3_LAYOUT.slots[0].offset + (await appImage(KEPT)).length));
    const h = harness(device, newtFirmware());
    await h.session.installNewt();
    expect(problem(h)).toEqual({ code: 'refused', reason: 'kept-damaged' });
    expect(device.writes).toEqual([]);
    expect(device.events).toEqual(['reset', 'close']);
  });

  it('reads the kept image once, and nothing of the spare past its head', async () => {
    const device = await x3([KEPT, CROSSINK], [[7, Valid], [6, Valid]]);
    const length = (await appImage(KEPT)).length;
    const read: [number, number][] = [];
    const original = device.read.bind(device);
    device.read = (offset, count) => (read.push([offset, count]), original(offset, count));
    const h = harness(device, newtFirmware());
    await h.session.installNewt();
    expect(h.session.screen.kind).toBe('summary');
    const inSlot = (slot: 0 | 1) => read.filter(([offset]) => offset >= X3_LAYOUT.slots[slot].offset && offset < X3_LAYOUT.slots[slot].offset + X3_LAYOUT.slots[slot].size);
    expect(inSlot(0).reduce((sum, [, count]) => sum + count, 0)).toBe(length);
    expect(inSlot(1)).toEqual([[X3_LAYOUT.slots[1].offset, HEAD_BYTES]]);
  });

  it('installs over a damaged spare', async () => {
    const device = await x3([KEPT, { ...CROSSINK, extra: 20000 }], [[7, Valid], [6, Valid]]);
    flip(device.flash, X3_LAYOUT.slots[1].offset + 0x1000);
    const h = harness(device, newtFirmware());
    await toConsent(h);
    await h.session.install();
    expect(h.session.screen.kind).toBe('done');
  });
});

describe('failures while installing', () => {
  async function failed(faults: FakeX3['faults']) {
    const device = await x3([CROSSPOINT, null], [[7, Valid], [6, Valid]]);
    const otaBefore = device.ota();
    const h = harness(device, newtFirmware());
    await toConsent(h);
    device.faults = faults;
    await h.session.install();
    return { device, h, otaBefore, found: problem(h) };
  }

  const slot1 = X3_LAYOUT.slots[1].offset;

  async function surveyed(specs: Parameters<typeof x3>[0]): Promise<{ survey: Survey }> {
    const h = harness(await x3(specs, [[7, Valid], [6, Valid]]), newtFirmware());
    await toConsent(h);
    if (h.session.screen.kind !== 'consent') throw new Error(`at ${h.session.screen.kind}`);
    return { survey: h.session.screen.survey };
  }

  it('a write that stops: no selection, the old firmware still starts', async () => {
    const { device, found, otaBefore } = await failed({ write: (offset) => offset === slot1, tearAt: 100 });
    expect(found?.code).toBe('write-stopped');
    expect(device.writes.map(([offset]) => offset)).toEqual([slot1]);
    expect(device.ota()).toEqual(otaBefore);
    expect(device.events.slice(-2)).toEqual(['reset', 'close']);
  });

  it('offers a fresh install after releasing the failed connection', async () => {
    const device = await x3([CROSSPOINT, null], [[7, Valid], [6, Valid]]);
    const h = harness(device, newtFirmware());
    await toConsent(h);
    device.faults = { write: (offset) => offset === slot1, tearAt: 100 };
    const visible = new Promise<string | undefined>((resolve) => {
      h.session.subscribe((screen) => {
        if (screen.kind === 'error') resolve(device.events.at(-1));
      });
    });
    await h.session.install();
    expect(await visible).toBe('close');

    device.faults = {};
    h.session.restart();
    await toConsent(h);
    await h.session.install();
    expect(h.session.screen).toMatchObject({ kind: 'done', restarted: true });
  });

  it.each(['wrong', 'throw'] as const)('an MD5 that is %s: never selected', async (md5) => {
    const { device, found, otaBefore } = await failed({ md5 });
    expect(found?.code).toBe('check-failed');
    expect(device.writes.map(([offset]) => offset)).toEqual([slot1]);
    expect(device.ota()).toEqual(otaBefore);
  });

  it('a selection write that fails and did not land: unchanged, said so', async () => {
    const { found, device, otaBefore } = await failed({ write: isOtadata });
    expect(found?.code).toBe('not-selected');
    expect(device.writes).toHaveLength(2);
    expect(device.ota()).toEqual(otaBefore);
    expect(bootSlot(readRecords(device.ota()))).toBe(0);
  });

  it.each([
    ['write-stopped', "The spare's old firmware may be damaged or gone."],
    ['check-failed', "The spare's old firmware was written over."],
    ['not-selected', 'The spare now holds Newt 0.1.0-alpha.12, written over its old firmware.'],
  ] as const)('%s: says what the spare lost, whatever it held, and nothing when it held none', async (code, sentence) => {
    for (const held of [CROSSINK, NEXT_NEWT]) expect(spareNote(code, (await surveyed([CROSSPOINT, held])).survey)).toBe(sentence);
    expect(spareNote(code, (await surveyed([CROSSPOINT, null])).survey)).toBeNull();
  });

  it('a selection write that reports failure but landed: done', async () => {
    const { h, device } = await failed({ write: isOtadata, selectionLands: true });
    expect(device.writes).toHaveLength(2);
    expect(h.session.screen.kind).toBe('done');
    expect(bootSlot(readRecords(device.ota()))).toBe(1);
  });

  it('a selection that cannot be read back: unconfirmed, never "unsaved", and the port held', async () => {
    let reads = 0;
    const { found, h, device } = await failed({ read: (offset) => offset === X3_LAYOUT.otadata && ++reads > 0 });
    expect(found?.code).toBe('unconfirmed');
    expect(h.waits).toEqual([CONFIRM_SECONDS * 1000]);
    expect(device.events.slice(-2)).toEqual(['reset', 'close']);
    expect(reads).toBe(2); // bounded readback
  });

  it('a readback that shows neither the old nor the new records: unconfirmed', async () => {
    const device = await x3([CROSSPOINT, null], [[7, Valid], [6, Valid]]);
    const h = harness(device, newtFirmware());
    await toConsent(h);
    const write = device.write.bind(device);
    device.write = async (offset, data, progress) => {
      await write(offset, data, progress);
      if (offset === X3_LAYOUT.otadata + SECTOR) device.flash[offset + 4] = 0; // a torn record
    };
    await h.session.install();
    expect(problem(h)?.code).toBe('unconfirmed');
  });

  it('a reset that fails still finishes, and says to restart', async () => {
    const device = await x3([CROSSPOINT, null], [[7, Valid], null]);
    const h = harness(device, newtFirmware());
    await toConsent(h);
    device.reset = async () => {
      throw new Error('gone');
    };
    await h.session.install();
    expect(h.session.screen).toMatchObject({ kind: 'done', restarted: false });
  });
});

describe('without Web Serial', () => {
  it('starts on the unsupported screen and stays there', async () => {
    const session = new Session<'port'>({ requestPort: async () => 'port', open: async () => new FakeX3(), newt: Promise.resolve(null), wait: async () => {} }, false, X3);
    expect(session.screen.kind).toBe('unsupported');
    await session.installNewt();
    session.chooseOther();
    expect(session.screen.kind).toBe('unsupported');
  });
});

it('reports survey milestones without a guessed total, then settles before a failed read closes', async () => {
  const device = await x3([CROSSPOINT, null], [[7, Valid], [6, Valid]]);
  const read = device.read.bind(device);
  let interrupt!: () => void;
  const paused = new Promise<void>((_resolve, reject) => { interrupt = () => reject(new Error('cable removed')); });
  vi.spyOn(device, 'read').mockImplementation((offset, length) =>
    offset === X3_LAYOUT.slots[0].offset + HEAD_BYTES ? paused.then(() => new Uint8Array()) : read(offset, length));
  let finishClose!: () => void;
  vi.spyOn(device, 'close').mockImplementation(() => new Promise<void>((resolve) => { finishClose = resolve; }));
  const h = harness(device, newtFirmware());
  const connecting = h.session.installNewt();
  await vi.waitFor(() => expect(h.session.screen.kind).toBe('checking'));
  expect(h.screens.filter((s) => s.kind === 'connecting').map((s) => s.kind === 'connecting' && s.stage)).toEqual([
    undefined, 'opening', 'layout', 'records',
  ]);
  expect(h.session.screen).toEqual({ kind: 'checking' });
  expect(device.writes).toEqual([]);
  interrupt();
  await vi.waitFor(() => expect(h.session.screen).toEqual({ kind: 'checking', settling: true }));
  finishClose();
  await connecting;
  expect(h.session.screen).toMatchObject({ kind: 'error', problem: { code: 'no-connection' } });
  expect(device.writes).toEqual([]);
});
