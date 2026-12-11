// How the install page presents each registered device. The Rust registry
// (device-registry.ts) says what a device is; this says what the page shows
// for it and whether the public page offers it at all.
import { x3CardPath } from './card-path.ts';
import { deviceRegistry, type TargetId, type TargetProfile } from './device-registry.ts';
import type { NewtOffer } from './offer.ts';

export interface Presentation {
  // Only a released device gets a public page. The build refuses to bundle
  // firmware for any other (bundle.ts).
  readonly released: boolean;
  // The words for Allow on the device's consent prompt, after "When your X3 asks …,".
  readonly allow: string;
  // The SD card install beside USB, when the device's own firmware offers one.
  readonly cardPath: ((open: boolean, newt: NewtOffer, options?: { readonly concierge?: boolean }) => HTMLElement) | null;
}

export const presentations: Record<TargetId, Presentation> = {
  'xteink-x3': {
    released: true,
    allow: 'press the second button along the bottom to Allow',
    cardPath: x3CardPath,
  },
  // Unreleased: the registry holds Newt's development partition table, and the
  // A4's factory table is not yet read from a unit. Until it is, identifyTarget
  // cannot match a factory A4, and no public page offers it.
  'eego-a4': {
    released: false,
    allow: 'tap Allow',
    cardPath: null,
  },
};

// The device the public page installs: the one released device. A second
// release needs a device chooser first, so it fails the build until then.
export function pageDevice(): TargetProfile {
  const [only, ...others] = deviceRegistry.devices.filter((profile) => presentations[profile.id].released);
  if (!only || others.length > 0) throw new Error('The install page offers exactly one released device');
  return only;
}
