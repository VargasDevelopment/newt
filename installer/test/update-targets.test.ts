import { describe, expect, it, vi } from 'vitest';
import { deviceRegistry, type TargetProfile } from '../src/device-registry.ts';
import { fromHex, sha256Hex } from '../src/digest.ts';
import { A4, romChip, X3 } from '../src/devices.ts';
import { checkFile, checkNewt } from '../src/image.ts';
import { manifestMatches, parseManifest, writeManifest } from '../src/manifest.ts';
import { TABLE_OFFSET, tableBytes } from '../src/partitions.ts';
import { Session } from '../src/session.ts';
import { classify, HEAD_BYTES } from '../src/slots.ts';
import { FakeX3 } from './fake-device.ts';
import vectors from './update-target-vectors.json';

// The A4 shares the X3's slot geometry. Here its otadata and app slots move,
// so an A4 install that wrote at the X3's addresses would fail these tests.
vi.mock('../src/device-registry.ts', async (importOriginal) => {
  const real = await importOriginal<typeof import('../src/device-registry.ts')>();
  const [x3, a4] = real.deviceRegistry.devices;
  const moved: Record<string, { offset: number; size?: number }> = {
    nvs: { offset: 0x9000, size: 0x3000 }, otadata: { offset: 0xc000 }, app0: { offset: 0x20000 }, app1: { offset: 0x790000 },
  };
  const a4Moved = {
    ...a4,
    slots: { ...a4.slots, otadata: 0xc000, offsets: [0x20000, 0x790000] },
    partitions: a4.partitions.map((entry) => ({ ...entry, ...moved[entry.label] })),
  };
  return { ...real, deviceRegistry: { ...real.deviceRegistry, devices: [x3, a4Moved] } };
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

it('recognizes only the selected profile and leaves the app slots untouched on a mismatch', async () => {
  const reader = new FakeX3();
  reader.chip = romChip(A4);
  reader.flash.set(tableBytes(A4.partitions), TABLE_OFFSET);
  reader.flash.set(await imageFor(vectors.images[0]!, A4), A4.slots.offsets[0]);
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
  async function a4Reader(): Promise<FakeX3> {
    const reader = new FakeX3();
    reader.chip = romChip(A4);
    reader.flash.set(tableBytes(A4.partitions), TABLE_OFFSET);
    reader.flash.set(await imageFor(vectors.images[0]!, A4), A4.slots.offsets[0]);
    return reader;
  }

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
    expect(await install(reader, X3)).toEqual({ kind: 'error', problem: { code: 'not-x3' } });
    expect([reader.reads, reader.writes]).toEqual([0, []]);
  });

  it('an A4 page and an X3', async () => {
    const reader = new FakeX3();
    reader.flash.set(tableBytes(X3.partitions), TABLE_OFFSET);
    expect(await install(reader, A4)).toEqual({ kind: 'error', problem: { code: 'not-x3' } });
    expect([reader.reads, reader.writes]).toEqual([0, []]);
  });

  it("an X3's chip with an A4's table", async () => {
    const reader = await a4Reader();
    reader.chip = romChip(X3);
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
// sector, and the partition table is never written.
it('an A4 page installs on an A4 it identifies, writing only the spare and one selection sector', async () => {
  const reader = new FakeX3();
  reader.chip = romChip(A4);
  const table = tableBytes(A4.partitions);
  reader.flash.set(table, TABLE_OFFSET);
  reader.flash.set(await imageFor(vectors.images[6]!, A4), A4.slots.offsets[0]); // third-party firmware boots
  const image = await imageFor(vectors.images[0]!, A4);
  const session = new Session({
    requestPort: async () => 'port', open: async () => reader,
    newt: checkNewt(await wireFor(A4.id, image), image, A4), wait: async () => {},
  }, true, A4);
  await session.installNewt();
  session.next();
  await session.install();
  expect(session.screen.kind).toBe('done');
  expect(reader.writes).toEqual([[0x790000, image.length], [0xc000, 4096]]);
  expect(reader.flash.subarray(TABLE_OFFSET, TABLE_OFFSET + table.length)).toEqual(table);
});
