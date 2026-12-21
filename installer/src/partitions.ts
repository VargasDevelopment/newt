// The page reads the device's partition table at 0x8000 and never writes it.
// Each verified table owns its own slot addresses and physical capacity.
import { fromHex, md5Hex, toHex } from './digest.ts';
import type { SlotLayout } from './slots.ts';
import type { TargetProfile } from './device-registry.ts';

export const TABLE_OFFSET = 0x8000;
export const TABLE_BYTES = 0xc00; // ESP-IDF's largest table
const ENTRY_MAGIC = 0x50aa;
const MD5_MAGIC = 0xebeb;

export interface Partition {
  readonly type: number;
  readonly subtype: number;
  readonly offset: number;
  readonly size: number;
  readonly label: string;
  readonly flags: number;
}

// The entries of a well-formed table: 32-byte entries, then the MD5 entry
// over them, then erased bytes. Anything else is null.
export function parseTable(bytes: Uint8Array): Partition[] | null {
  if (bytes.length !== TABLE_BYTES) return null;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const entries: Partition[] = [];
  for (let at = 0; at + 32 <= bytes.length; at += 32) {
    const magic = view.getUint16(at, true);
    if (magic === MD5_MAGIC) {
      const md5 = toHex(bytes.subarray(at + 16, at + 32));
      const rest = bytes.subarray(at + 32);
      const filler = bytes.subarray(at + 2, at + 16);
      return md5 === md5Hex(bytes.subarray(0, at)) && filler.every((b) => b === 0xff) && rest.every((b) => b === 0xff)
        ? entries
        : null;
    }
    if (magic !== ENTRY_MAGIC) return null;
    const labelBytes = bytes.subarray(at + 12, at + 28);
    const end = labelBytes.indexOf(0);
    entries.push({
      type: bytes[at + 2]!,
      subtype: bytes[at + 3]!,
      offset: view.getUint32(at + 4, true),
      size: view.getUint32(at + 8, true),
      label: String.fromCharCode(...(end < 0 ? labelBytes : labelBytes.subarray(0, end))),
      flags: view.getUint32(at + 28, true),
    });
  }
  return null;
}

export function profileLayouts(profile: TargetProfile) {
  return [profile, ...profile.alternateLayouts] as const;
}

// Match the entire table, including label padding, the MD5 entry and erased tail.
// Only the matched registry entry supplies addresses, never the device bytes.
export function matchProfileLayout(bytes: Uint8Array, profile: TargetProfile): SlotLayout | null {
  if (bytes.length !== TABLE_BYTES) return null;
  for (const layout of profileLayouts(profile)) {
    if (tableBytes(layout.partitions).every((byte, i) => byte === bytes[i])) return slotLayout(layout);
  }
  return null;
}

export function slotLayout(layout: ReturnType<typeof profileLayouts>[number]): SlotLayout {
  const { otadata, bytes: size, offsets: [app0, app1] } = layout.slots;
  return { otadata, slots: [{ offset: app0, size }, { offset: app1, size }] };
}

// A table's bytes as ESP-IDF's gen_esp32part writes them (tests and the gallery).
export function tableBytes(entries: readonly Partition[]): Uint8Array {
  const bytes = new Uint8Array(TABLE_BYTES).fill(0xff);
  const view = new DataView(bytes.buffer);
  entries.forEach((p, i) => {
    const at = 32 * i;
    view.setUint16(at, ENTRY_MAGIC, true);
    bytes[at + 2] = p.type;
    bytes[at + 3] = p.subtype;
    view.setUint32(at + 4, p.offset, true);
    view.setUint32(at + 8, p.size, true);
    bytes.fill(0, at + 12, at + 28);
    bytes.set([...p.label].map((c) => c.charCodeAt(0)), at + 12);
    view.setUint32(at + 28, p.flags, true);
  });
  const at = 32 * entries.length;
  view.setUint16(at, MD5_MAGIC, true);
  bytes.set(fromHex(md5Hex(bytes.subarray(0, at))), at + 16);
  return bytes;
}
