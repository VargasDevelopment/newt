import { deviceRegistry, type TargetProfile } from './device-registry.ts';
import type { Setting } from './settings-contract.ts';

export const [X3, A4] = deviceRegistry.devices;

export function romChip(profile: TargetProfile): string {
  return profile.soc.toUpperCase();
}

// Whether `profile` offers `setting`: the firmware's
// rust/core/src/settings_contract.rs `supported`, on the generated copies.
export function supported(setting: Setting, profile: TargetProfile): boolean {
  return setting.requires === null || profile.capabilities[setting.requires];
}
