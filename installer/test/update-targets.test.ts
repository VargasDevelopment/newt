import { describe, expect, it, vi } from 'vitest';
import { deviceRegistry, type TargetProfile } from '../src/device-registry.ts';
import { fromHex, sha256Hex } from '../src/digest.ts';
import { A4, romChip, X3 } from '../src/devices.ts';
import { checkFile, checkNewt } from '../src/image.ts';
import { manifestMatches, parseManifest, writeManifest } from '../src/manifest.ts';
import { TABLE_OFFSET, tableBytes } from '../src/partitions.ts';
import { Session } from '../src/session.ts';
import { appImage, CROSSPOINT, NEWT, otadata } from '../src/fixtures.ts';
import { classify, HEAD_BYTES, OtaState } from '../src/slots.ts';
import { FakeX3 } from './fake-device.ts';
import vectors from './update-target-vectors.json';

// Vary flash size and every slot field, including the app0 and otadata
// offsets the factory profiles share, to catch any fallback to X3 values.
vi.mock('../src/device-registry.ts', async (importOriginal) => {
  const real = await importOriginal<typeof import('../src/device-registry.ts')>();
  const [x3, a4] = real.deviceRegistry.devices;
  const slotBytes = 0x700000;
  const moved: Record<string, { offset: number; size?: number }> = {
    nvs: { offset: 0x9000, size: 0x3000 }, otadata: { offset: 0xc000 },
    app0: { offset: 0x20000, size: slotBytes }, app1: { offset: 0x720000, size: slotBytes },
    fonts: { offset: 0xe20000, size: 0xd0000 },
  };
  const a4Moved = {
    ...a4,
    flashBytes: 32 << 20,
    slots: { offsets: [0x20000, 0x720000], bytes: slotBytes, usableBytes: slotBytes - 0x10000, otadata: 0xc000 },
    partitions: a4.partitions.map((entry) => ({ ...entry, ...moved[entry.label] })),
  };
  return { ...real, deviceRegistry: { ...real.deviceRegistry, devices: [x3, a4Moved] } };
});

it("the A4 here shares no flash size or geometry with the X3", () => {
  expect(A4.flashBytes).not.toBe(X3.flashBytes);
  for (const key of ['offsets', 'bytes', 'usableBytes', 'otadata'] as const) expect(A4.slots[key], key).not.toEqual(X3.slots[key]);
});

async function imageFor(vector: (typeof vectors.images)[number], profile: TargetProfile): Promise<Uint8Array> {
  const foreign = profile === X3 ? A4 : X3;
  const image = fromHex(vectors.baseImage);
  const chip = (vector.chip === 'own' ? profile : foreign).chipId;
  const view = new DataView(image.buffer, image.byteOffset);
  view.setUint16(12, chip, true);
  const mark = (target: TargetProfile) => [...target.mark, deviceRegistry.markFormat, 0, 0, 0];
  const label = vector.mark === 'own' ? mark(profile) : vector.mark === 'foreign' ? mark(foreign) :
    vector.mark ? [...vector.mark].map((c) => c.charCodeAt(0)).concat(0) : new Uint8Array(mark(profile).length);
  image.set(label, deviceRegistry.markOffset);
  if (vector.markFormat !== undefined) view.setUint32(deviceRegistry.markOffset + profile.mark.length, vector.markFormat, true);
  image[image.length - 33] = image.subarray(32, -48).reduce((sum, byte) => sum ^ byte, 0xef);
  image.set(fromHex(await sha256Hex(image.subarray(0, -32))), image.length - 32);
  return image;
}

async function wireFor(target: string | null, image: Uint8Array): Promise<string> {
  const targetLine = target === null ? '' : `target=${target}\n`;
  return `format=newt-update-${target === null ? 1 : 2}\nkind=newt\n${targetLine}` +
    `version=${vectors.version}\nbuild=${vectors.build}\nsize=${image.length}\nsha256=${await sha256Hex(image)}\n`;
}

describe.each(deviceRegistry.devices)('$id update targets', (profile) => {
  it.each(vectors.images)('checks $name and all manifest targets', async (vector) => {
    const image = await imageFor(vector, profile);
    expect(classify(image.subarray(0, HEAD_BYTES), profile).kind).toBe(vector.kind);
    const raw = await checkFile(image, profile);
    expect(raw.ok ? 'ok' : raw.problem).toBe(vector.chosen);

    for (const { name, target, accepted } of vectors.manifests) {
      const wire = await wireFor(target, image);
      const parsed = parseManifest(wire);
      expect(parsed, name).not.toBeNull();
      if (!parsed) continue;
      if (target === null || deviceRegistry.devices.some((device) => device.id === target))
      expect(writeManifest(parsed), name).toBe(wire);
    else
      expect(() => writeManifest(parsed), name).toThrow(/Unregistered Newt target/);
      const matches = accepted.includes(profile.id);
      expect(manifestMatches(parsed, profile), name).toBe(matches);
      expect((await checkNewt(wire, image, profile)) !== null, name).toBe(matches && vector.pair === 'ok');
    }
  });
});

it('rejects malformed target manifests', async () => {
  const good = await wireFor(A4.id, fromHex(vectors.baseImage));
  for (const row of vectors.invalidManifests) {
    const bad = good.replace(row.replace, row.with);
    expect(bad, row.name).not.toBe(good);
    expect(parseManifest(bad), row.name).toBeNull();
  }
  expect(parseManifest(good + '\n')).toBeNull();
  expect(parseManifest(good.slice(0, -1))).toBeNull();
});

// An A4 with its table, booting `running` (by default this exact Newt) from app0.
async function a4Reader(running = vectors.images[0]!): Promise<FakeX3> {
  const reader = new FakeX3();
  reader.chip = romChip(A4);
  reader.flashBytes = A4.flashBytes;
  reader.flash.set(tableBytes(A4.partitions), TABLE_OFFSET);
  reader.flash.set(await imageFor(running, A4), A4.slots.offsets[0]);
  return reader;
}

it('recognizes only the selected profile and leaves the app slots untouched on a mismatch', async () => {
  const reader = await a4Reader();
  const image = await imageFor(vectors.images[0]!, X3);
  const verified = await checkNewt(await wireFor(X3.id, image), image, X3);
  expect(verified).not.toBeNull();
  const session = new Session({
    requestPort: async () => 'port', open: async () => reader,
    newt: Promise.resolve(verified), wait: async () => {},
  }, true, A4);
  await session.installNewt();
  expect(session.screen).toEqual({ kind: 'error', problem: { code: 'bad-file', problem: 'other-device-newt' } });
  expect(reader.writes).toEqual([]);
});

describe('a page for one device stops at another before any write', () => {
  async function newtFor(profile: TargetProfile) {
    const image = await imageFor(vectors.images[0]!, profile);
    return checkNewt(await wireFor(profile.id, image), image, profile);
  }

  async function install(reader: FakeX3, profile: TargetProfile) {
    const session = new Session({ requestPort: async () => 'port', open: async () => reader, newt: newtFor(profile), wait: async () => {} }, true, profile);
    await session.installNewt();
    return session.screen;
  }

  it('an X3 page and an A4', async () => {
    const reader = await a4Reader();
    expect(await install(reader, X3)).toEqual({ kind: 'error', problem: { code: 'not-x3', found: A4.id } });
    expect([reader.reads, reader.writes]).toEqual([0, []]);
  });

  it('an A4 page and an X3', async () => {
    const reader = new FakeX3();
    reader.flash.set(tableBytes(X3.partitions), TABLE_OFFSET);
    expect(await install(reader, A4)).toEqual({ kind: 'error', problem: { code: 'not-x3', found: X3.id } });
    expect([reader.reads, reader.writes]).toEqual([0, []]);
  });

  it("an X3's chip with an A4's table", async () => {
    const reader = await a4Reader();
    reader.chip = romChip(X3);
    reader.flashBytes = X3.flashBytes;
    expect(await install(reader, X3)).toEqual({ kind: 'error', problem: { code: 'refused', reason: 'unknown-layout' } });
    expect(reader.writes).toEqual([]);
  });

  it("an X3 whose boot slot runs another device's Newt", async () => {
    const reader = new FakeX3();
    reader.flash.set(tableBytes(X3.partitions), TABLE_OFFSET);
    reader.flash.set(await imageFor(vectors.images[2]!, X3), X3.slots.offsets[0]); // foreign mark, matching chip
    expect(await install(reader, X3)).toEqual({ kind: 'error', problem: { code: 'refused', reason: 'boot-slot-not-app' } });
    expect(reader.writes).toEqual([]);
  });
});

// The A4 path end to end: Newt goes into the spare app slot and one otadata
// sector, and the partition table is never written. Blank otadata takes its
// first record in sector 0; a confirmed record in sector 0 sends the next to sector 1.
it.each([
  ['blank otadata', null, 0xc000],
  ['app0 confirmed in sector 0', otadata([1, OtaState.Valid], null), 0xd000],
])('an A4 page installs on an A4 it identifies (%s), writing only the spare and one selection sector', async (_name, ota, selectionAt) => {
  const reader = await a4Reader(vectors.images[6]!); // third-party firmware boots
  if (ota) reader.flash.set(ota, A4.slots.otadata);
  const table = tableBytes(A4.partitions);
  const image = await imageFor(vectors.images[0]!, A4);
  const session = new Session({
    requestPort: async () => 'port', open: async () => reader,
    newt: checkNewt(await wireFor(A4.id, image), image, A4), wait: async () => {},
  }, true, A4);
  await session.installNewt();
  session.next();
  await session.install();
  expect(session.screen.kind).toBe('done');
  expect(reader.writes).toEqual([[0x720000, image.length], [selectionAt, 4096]]);
  expect(reader.flash.subarray(TABLE_OFFSET, TABLE_OFFSET + table.length)).toEqual(table);
});

// The A4 here has a smaller slot but more usable bytes than the X3: each
// limit must be the A4's own.
describe("the A4's own slot limits", () => {
  it('refuses a chosen file larger than its slot', async () => {
    const image = await appImage({ ...CROSSPOINT, extra: A4.slots.bytes + 0x8000 }, A4);
    expect(image.length).toBeLessThan(X3.slots.bytes);
    expect(await checkFile(image, A4)).toEqual({ ok: false, problem: 'too-large' });
  });

  it("accepts its Newt release above the X3's usable bytes", async () => {
    const image = await appImage({ ...NEWT, extra: X3.slots.usableBytes + 0x8000 }, A4);
    expect(image.length).toBeLessThan(A4.slots.usableBytes);
    const { version, build } = NEWT.newt!;
    const manifest = writeManifest({ target: A4.id, version, build, size: image.length, sha256: await sha256Hex(image) });
    expect(await checkNewt(manifest, image, A4)).not.toBeNull();
  });
});
