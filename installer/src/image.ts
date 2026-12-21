// Firmware images: the whole-image check the bootloader relies on (ported
// from x3_slots.image_intact / appImageIntact), the checks a chosen file must
// pass, and Newt's own release pair, newt.bin and newt.manifest.
import { sha256Hex, toHex } from './digest.ts';
import type { TargetProfile } from './device-registry.ts';
import { profileLayouts } from './partitions.ts';
import { manifestMatches, parseManifest } from './manifest.ts';
export { parseManifest } from './manifest.ts';
import { classify, HEAD_BYTES, type SlotImage, UNKNOWN_FIRMWARE } from './slots.ts';

const APP_MAGIC = 0xe9;

// As the bootloader's verify_segment_header (segmentPlaced in
// app_slot_identity.h): a length that is a multiple of 4, and a segment the
// cache maps (DROM or IROM) at the same offset in its 64 KiB MMU page as its
// data. Both slots start on a page, so the offset in the slot counts.
function segmentPlaced(load: number, dataAt: number, length: number, profile: TargetProfile): boolean {
  const { pageBytes, mappedRanges } = profile.appImage;
  const mapped = mappedRanges.some(([start, end]) => load >= start && load < end);
  return length % 4 === 0 && (!mapped || load % pageBytes === dataAt % pageBytes);
}

interface Walk {
  readonly digestAt: number; // ends the checksum's 16-byte block
  readonly checksum: number;
  readonly end: number; // past the appended SHA-256, or digestAt without one
}

// The bytes a walk needs next: its read reached past `data` but stays inside the slot.
interface Short {
  readonly need: number;
}

// The digest offset, XOR checksum and end of an ESP app image with 1 to 16
// segments inside `slotBytes`, its SHA-256 appended when header byte 23 is 1
// (0: none; anything else is refused); Short when `data` ends before the walk
// does; else null.
function walk(data: Uint8Array, slotBytes: number, profile: TargetProfile): Walk | Short | null {
  const read = (at: number, count: number): Uint8Array | Short | null =>
    at + count > slotBytes ? null : at + count > data.length ? { need: at + count } : data.subarray(at, at + count);
  const header = read(0, 24);
  if (!(header instanceof Uint8Array)) return header;
  const view = new DataView(header.buffer, header.byteOffset, header.byteLength);
  const segments = header[1]!;
  if (header[0] !== APP_MAGIC || segments === 0 || segments > 16 || view.getUint16(12, true) !== profile.chipId || header[23]! > 1)
    return null;
  let at = 24;
  let checksum = 0xef;
  for (let i = 0; i < segments; ++i) {
    const entry = read(at, 8);
    if (!(entry instanceof Uint8Array)) return entry;
    at += 8;
    const fields = new DataView(entry.buffer, entry.byteOffset, 8);
    const length = fields.getUint32(4, true);
    if (!segmentPlaced(fields.getUint32(0, true), at, length, profile)) return null;
    const segment = read(at, length);
    if (!(segment instanceof Uint8Array)) return segment;
    for (const byte of segment) checksum ^= byte;
    at += length;
  }
  const digestAt = (Math.floor(at / 16) + 1) * 16;
  const end = digestAt + (header[23] === 1 ? 32 : 0);
  return end > slotBytes ? null : { digestAt, checksum, end };
}

// A complete walk of `data` alone: reads past it fail, as the firmware's
// failed flash reads do (x3_slots._walk).
function walked(data: Uint8Array, slotBytes: number, profile: TargetProfile): Walk | null {
  const result = walk(data, slotBytes, profile);
  return result && 'end' in result ? result : null;
}

// The structure walk checks, the XOR checksum as the last byte of its 16-byte
// block and, when appended, the SHA-256 of every byte before the digest.
export async function imageIntact(data: Uint8Array, slotBytes: number, profile: TargetProfile): Promise<boolean> {
  const found = walked(data, slotBytes, profile);
  if (!found || found.end > data.length || data[found.digestAt - 1] !== found.checksum) return false;
  if (found.end === found.digestAt) return true;
  const digest = await sha256Hex(data.subarray(0, found.digestAt));
  return digest === toHex(data.subarray(found.digestAt, found.digestAt + 32));
}

// The bytes the image at the start of `data` occupies, through its appended
// SHA-256 when it has one, or null when its structure is not complete inside `data`.
export function imageLength(data: Uint8Array, profile: TargetProfile): number | null {
  const found = walked(data, data.length, profile);
  return found ? found.end : null;
}

// Whether a chosen file holds bytes other than erased padding (0xff) after the
// image at its start (x3_slots.extra_data). The page writes the image alone,
// so padding is dropped; anything else is not the image its digest describes.
export function extraData(data: Uint8Array, profile: TargetProfile): boolean {
  const length = imageLength(data, profile);
  return length !== null && hasNonErasedTail(data, length);
}

function hasNonErasedTail(data: Uint8Array, length: number): boolean {
  return !data.subarray(length).every((byte) => byte === 0xff);
}

// Whether the app at the start of a slot is whole, as the bootloader checks it
// before starting it: header, segments, checksum and any appended SHA-256. Reads
// only the image's own bytes, starting from its already read `head`: one read
// per segment header and per segment, so the cable carries the image's size
// (3.3 MB for Newt 0.1.0-alpha.11, 6.3 MB for CrossInk v1.6.1).
export async function slotImageIntact(
  read: (offset: number, length: number) => Promise<Uint8Array>,
  slot: { readonly offset: number; readonly size: number },
  head: Uint8Array,
  profile: TargetProfile,
): Promise<boolean> {
  let data = head;
  for (;;) {
    const found = walk(data, slot.size, profile);
    if (!found) return false;
    if ('end' in found && found.end <= data.length) return imageIntact(data.subarray(0, found.end), slot.size, profile);
    const end = 'need' in found ? found.need : found.end;
    const more = await read(slot.offset + data.length, end - data.length);
    if (more.length !== end - data.length) return false;
    const joined = new Uint8Array(end);
    joined.set(data);
    joined.set(more, data.length);
    data = joined;
  }
}

export interface Firmware {
  readonly name: string; // what the page calls it: "Newt 0.1.0-alpha.11", "CrossPoint 2.0.0"
  readonly image: Uint8Array; // exactly the app image, through its digest
  readonly identity: SlotImage;
  readonly version?: string; // Newt's manifest version, build and digest
  readonly build?: string;
  readonly sha256?: string;
  readonly target: TargetProfile['id']; // the device it was checked for
}

// The name a slot or file goes by: Newt by its own mark, another firmware by
// the slot rule's name table (CrossInk, CrossPoint). Stock Xteink firmware
// reports "arduino-lib-builder", so anything unnamed is not guessed at.
export function firmwareName(image: SlotImage): string {
  const versioned = (name: string, version: string) => (version ? `${name} ${version}` : name);
  switch (image.kind) {
    case 'newt':
      return versioned('Newt', image.newtVersion);
    case 'other':
      return image.name === UNKNOWN_FIRMWARE ? 'Another firmware' : versioned(image.name, image.version);
    case 'empty':
      return 'Empty';
    case 'wrong-device':
      return 'Newt for another reader';
    case 'invalid':
      return 'Unfinished or damaged data';
  }
}

// The most of a slot an image may fill. Newt keeps its build's reserve
// (usableBytes) however it arrives; another firmware may fill the slot, as its
// own updater would.
export function imageCeiling(identity: SlotImage, profile: TargetProfile, slotBytes: number): number {
  return identity.kind === 'newt' ? profile.slots.usableBytes : slotBytes;
}

export type FileProblem = 'not-firmware' | 'damaged' | 'too-large' | 'extra-data' | 'other-device-newt';
export type Checked = { readonly ok: true; readonly firmware: Firmware } | { readonly ok: false; readonly problem: FileProblem };

// A chosen .bin: one ESP app image (with an app descriptor, so never a
// bootloader or a merged flash image), intact, and small enough for a slot.
// Only erased padding may follow it; the page writes the image alone.
export async function checkFile(data: Uint8Array, profile: TargetProfile): Promise<Checked> {
  if (data.length < HEAD_BYTES) return { ok: false, problem: 'not-firmware' };
  const identity = classify(data.subarray(0, HEAD_BYTES), profile);
  if (identity.kind === 'wrong-device') return { ok: false, problem: 'other-device-newt' };
  if (identity.kind === 'empty' || identity.kind === 'invalid') return { ok: false, problem: 'not-firmware' };
  const length = imageLength(data, profile);
  if (length === null) return { ok: false, problem: 'not-firmware' };
  // A file is chosen before connection. Survey enforces the actual destination.
  const largest = Math.max(...profileLayouts(profile).map((layout) => layout.slots.bytes));
  if (length > imageCeiling(identity, profile, largest)) return { ok: false, problem: 'too-large' };
  if (hasNonErasedTail(data, length)) return { ok: false, problem: 'extra-data' };
  const image = data.subarray(0, length);
  if (!(await imageIntact(image, length, profile))) return { ok: false, problem: 'damaged' };
  return { ok: true, firmware: { name: firmwareName(identity), image, identity, target: profile.id } };
}

// The manifest and app must both describe Newt for this profile.
export async function checkNewt(manifestText: string, data: Uint8Array, profile: TargetProfile): Promise<Firmware | null> {
  const manifest = parseManifest(manifestText);
  if (!manifest || !manifestMatches(manifest, profile) || data.length !== manifest.size ||
      data.length < HEAD_BYTES || data.length > profile.slots.usableBytes) return null;
  const identity = classify(data.subarray(0, HEAD_BYTES), profile);
  if (identity.kind !== 'newt' || identity.newtVersion !== manifest.version || identity.newtBuild !== manifest.build)
    return null;
  if (imageLength(data, profile) !== data.length || !(await imageIntact(data, data.length, profile))) return null;
  if ((await sha256Hex(data)) !== manifest.sha256) return null;
  return { name: firmwareName(identity), image: data, identity, version: manifest.version, build: manifest.build,
    sha256: manifest.sha256, target: profile.id };
}
