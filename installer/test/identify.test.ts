import { describe, expect, it } from 'vitest';
import { deviceRegistry } from '../src/device-registry.ts';
import { A4, romChip, X3 } from '../src/devices.ts';
import { appImage, CROSSPOINT, NEWT } from '../src/fixtures.ts';
import { identifyTarget } from '../src/identify.ts';
import { tableBytes } from '../src/partitions.ts';
import { HEAD_BYTES } from '../src/slots.ts';

const X3_TABLE = tableBytes(X3.partitions);
const A4_TABLE = tableBytes(A4.partitions);
const C3 = romChip(X3);
const S3 = romChip(A4);

// An X3 Newt head carrying another device's mark.
async function headMarked(mark: readonly number[]): Promise<Uint8Array> {
  const head = (await appImage(NEWT)).slice(0, HEAD_BYTES);
  head.set(mark, deviceRegistry.markOffset);
  return head;
}

describe('identifyTarget', () => {
  it('names the device every reading agrees on', async () => {
    expect(identifyTarget(C3, X3.flashBytes, X3_TABLE)).toBe('xteink-x3');
    expect(identifyTarget(S3, A4.flashBytes, A4_TABLE)).toBe('eego-a4');
    expect(identifyTarget(C3, X3.flashBytes, X3_TABLE, (await appImage(NEWT)).slice(0, HEAD_BYTES))).toBe('xteink-x3');
    expect(identifyTarget(C3, X3.flashBytes, X3_TABLE, (await appImage(CROSSPOINT)).slice(0, HEAD_BYTES))).toBe('xteink-x3');
    expect(identifyTarget(S3, A4.flashBytes, A4_TABLE, await headMarked(A4.mark))).toBe('eego-a4');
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
    expect(identifyTarget(chip, flash, table)).toBe('unknown');
  });

  it("is unknown when the running slot holds another device's Newt, or too few bytes", async () => {
    expect(identifyTarget(C3, X3.flashBytes, X3_TABLE, await headMarked(A4.mark))).toBe('unknown');
    expect(identifyTarget(S3, A4.flashBytes, A4_TABLE, await headMarked(X3.mark))).toBe('unknown');
    expect(identifyTarget(C3, X3.flashBytes, X3_TABLE, (await appImage(NEWT)).slice(0, HEAD_BYTES - 1))).toBe('unknown');
  });

  // Otherwise a device could match two profiles, and identifyTarget would refuse it.
  it('no two registered devices share a chip, flash size and table', () => {
    const keys = deviceRegistry.devices.map((profile) => `${romChip(profile)} ${profile.flashBytes} ${tableBytes(profile.partitions).join(',')}`);
    expect(new Set(keys).size).toBe(keys.length);
  });
});
