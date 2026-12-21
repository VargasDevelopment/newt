import { describe, expect, it, vi } from 'vitest';
import { deviceRegistry } from '../src/device-registry.ts';
import { A4, romChip, X3 } from '../src/devices.ts';
import { identifyTarget } from '../src/identify.ts';
import { profileLayouts, tableBytes } from '../src/partitions.ts';

const X3_TABLE = tableBytes(X3.partitions);
const A4_TABLE = tableBytes(A4.partitions);
const C3 = romChip(X3);
const S3 = romChip(A4);

describe('identifyTarget', () => {
  it('names the device every reading agrees on', () => {
    expect(identifyTarget(C3, X3.flashBytes, X3_TABLE)).toMatchObject({ id: 'xteink-x3' });
    expect(identifyTarget(S3, A4.flashBytes, A4_TABLE)).toMatchObject({ id: 'eego-a4' });
  });

  it.each([
    ["an A4's table on the X3's chip", C3, X3.flashBytes, A4_TABLE],
    ["an X3's table on the A4's chip", S3, A4.flashBytes, X3_TABLE],
    ['an unregistered chip', 'ESP32', X3.flashBytes, X3_TABLE],
    ['an unread flash size', C3, 0, X3_TABLE],
    ['another flash size', C3, 4 << 20, X3_TABLE],
    ['an erased table', C3, X3.flashBytes, new Uint8Array(X3_TABLE.length).fill(0xff)],
    ['a short table read', C3, X3.flashBytes, X3_TABLE.subarray(1)],
  ])('is unknown for %s', (_name, chip, flash, table) => {
    expect(identifyTarget(chip, flash, table)).toBeNull();
  });

  it('is unknown when two registered devices match', async () => {
    vi.resetModules();
    vi.doMock('../src/device-registry.ts', async (importOriginal) => {
      const real = await importOriginal<typeof import('../src/device-registry.ts')>();
      return { ...real, deviceRegistry: { ...real.deviceRegistry, devices: [X3, { ...X3, id: 'xteink-x3-twin' }] } };
    });
    try {
      const { identifyTarget: twinIdentify } = await import('../src/identify.ts');
      expect(twinIdentify(C3, X3.flashBytes, X3_TABLE)).toBeNull();
    } finally {
      vi.doUnmock('../src/device-registry.ts');
      vi.resetModules();
    }
  });

  // Otherwise a device could match two profiles, and identifyTarget would refuse it.
  it('no two registered devices share a chip, flash size and table', () => {
    const keys = deviceRegistry.devices.flatMap((profile) =>
      profileLayouts(profile).map((layout) => `${romChip(profile)} ${profile.flashBytes} ${layout.partitionTableSha256}`));
    expect(new Set(keys).size).toBe(keys.length);
  });
});
