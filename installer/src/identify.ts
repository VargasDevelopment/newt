// Which registered device is connected, from what the page read before any
// write. Every reading must point at the same single profile; anything else
// is null, and the page writes nothing. Nothing here guesses. The slots'
// own Newt marks are the plan's to judge (slots.ts classify).
import { deviceRegistry, type TargetId } from './device-registry.ts';
import type { SlotLayout } from './slots.ts';
import { romChip } from './devices.ts';
import { matchProfileLayout } from './partitions.ts';

// `chip`: the ROM's chip name ('ESP32-C3'). `flashBytes`: 0 when unread.
// `table`: the bytes at 0x8000.
export function identifyTarget(chip: string, flashBytes: number, table: Uint8Array): { id: TargetId; layout: SlotLayout } | null {
  const [only, ...others] = deviceRegistry.devices.flatMap((profile) => {
    if (romChip(profile) !== chip || profile.flashBytes !== flashBytes) return [];
    const layout = matchProfileLayout(table, profile);
    return layout ? [{ id: profile.id, layout }] : [];
  });
  return only && others.length === 0 ? only : null;
}
