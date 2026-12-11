import { deviceRegistry, type TargetProfile } from './device-registry.ts';

export const [X3, A4] = deviceRegistry.devices;

export function romChip(profile: TargetProfile): string {
  return profile.soc.toUpperCase();
}
