// Which registered device is connected, from what the page read before any
// write. Every reading must point at the same single profile; anything else
// is 'unknown', and the page writes nothing. Nothing here guesses.
import { deviceRegistry, type TargetId } from './device-registry.ts';
import { romChip } from './devices.ts';
import { isProfileTable } from './partitions.ts';
import { classify, HEAD_BYTES } from './slots.ts';

// `chip`: the ROM's chip name ('ESP32-C3'). `flashBytes`: 0 when unread.
// `table`: the bytes at 0x8000. `runningHead`, when read: the first bytes of
// the slot that boots, whose Newt mark (if any) must be this device's.
export function identifyTarget(chip: string, flashBytes: number, table: Uint8Array, runningHead?: Uint8Array): TargetId | 'unknown' {
  if (runningHead !== undefined && runningHead.length < HEAD_BYTES) return 'unknown';
  const [only, ...others] = deviceRegistry.devices.filter(
    (profile) =>
      romChip(profile) === chip &&
      profile.flashBytes === flashBytes &&
      isProfileTable(table, profile) &&
      (runningHead === undefined || classify(runningHead, profile).kind !== 'wrong-device'),
  );
  return only && others.length === 0 ? only.id : 'unknown';
}
