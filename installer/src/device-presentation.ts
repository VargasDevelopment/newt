// How the install page presents each registered device. The Rust registry
// (device-registry.ts) says what a device is; this says what the page shows
// for it and whether the public page offers it at all.
import { x3CardPath } from './card-path.ts';
import { deviceRegistry, type TargetId, type TargetProfile } from './device-registry.ts';
import type { NewtOffer } from './offer.ts';

export interface Presentation {
  // Only a released device is offered on the public page, and only offered
  // devices' firmware is bundled (bundle.ts).
  readonly released: boolean;
  // How the device chooser tells this reader apart from the others.
  readonly looks: string;
  // The words for Allow on the device's consent prompt, after "When your X3 asks …,".
  readonly allow: string;
  // How Allow is chosen elsewhere in the steps: "Press Allow on your X3."
  readonly press: 'Press' | 'Tap';
  // The device in install counts, as readnewt.com's endpoint names it.
  readonly counted: 'x3' | 'a4';
  // The device's install guide, linked from every page's footer.
  readonly guide: string | null;
  // Other firmware the device's readers install, linked from "Install another
  // firmware". None: the page offers Newt only.
  readonly otherFirmware: readonly { readonly name: string; readonly url: string }[];
  // The firmware the device comes with, by its descriptor's project, when the
  // page names it. Kept here, not in slots.ts, so public builds strip the name
  // with an unreleased device.
  readonly factoryFirmware: { readonly project: string; readonly name: string } | null;
  // Releases with a generic project name, identified by the descriptor's ELF digest.
  readonly firmwareBuilds: Readonly<Record<string, { readonly name: string; readonly version: string }>>;
  // What a first install over the firmware the device runs promises, when the
  // page does not keep that firmware as a spare: Newt writes the inactive slot
  // as on any device, but its updates use both slots, so the page makes no
  // promise to keep or restore the old firmware (the A4). `replaces` leads the
  // start; `stays` and `replaced` are the consent's notes; `backup` points to
  // the guide's backup section.
  readonly firstInstall: {
    readonly replaces: string;
    readonly stays: string;
    readonly replaced: string;
    readonly backup: { readonly text: string; readonly href: string };
  } | null;
  // The SD card install beside USB, when the device's own firmware offers one.
  readonly cardPath: ((open: boolean, newt: NewtOffer, options?: { readonly concierge?: boolean }) => HTMLElement) | null;
}

// Static device-id keys: public builds strip unreleased entries (vite.config.ts).
export const presentations: Record<TargetId, Presentation> = {
  'xteink-x3': {
    released: true,
    looks: 'Buttons along the bottom edge',
    allow: 'press the second button along the bottom to Allow',
    press: 'Press',
    counted: 'x3',
    guide: 'https://github.com/VargasDevelopment/newt/blob/main/docs/INSTALL.md',
    otherFirmware: [
      { name: 'CrossPoint', url: 'https://github.com/crosspoint-reader/crosspoint-reader/releases' },
      { name: 'CrossInk', url: 'https://github.com/uxjulia/CrossInk/releases' },
    ],
    factoryFirmware: null,
    firmwareBuilds: {},
    firstInstall: null,
    cardPath: x3CardPath,
  },
  'eego-a4': {
    released: true,
    looks: 'Touch screen with a Home button',
    allow: 'tap Allow',
    press: 'Tap',
    counted: 'a4',
    guide: 'https://github.com/VargasDevelopment/newt/blob/main/docs/INSTALL-A4.md',
    otherFirmware: [],
    factoryFirmware: { project: 'eegoread_firmware', name: "EEGO's firmware" },
    firmwareBuilds: {
      // crosspoint-2.1.0-eego_a4.bin reports arduino-lib-builder / ee57070.
      d249e84207b334f5d72b74b7b99a703844027b52fa6757ac3adb38ad7b82f26c: { name: 'CrossPoint', version: '2.1.0' },
    },
    firstInstall: {
      replaces: "This replaces the firmware on your A4.",
      stays: 'Its storage layout, identity, calibration and power settings stay as they are.',
      replaced: "Newt starts in its place, and Newt's first update writes over it.",
      backup: {
        text: "Want to keep a copy of what's on your A4? Back it up before you install.",
        href: 'https://github.com/VargasDevelopment/newt/blob/main/docs/INSTALL-A4.md#back-up-your-a4',
      },
    },
    cardPath: null,
  },
};

// The devices the page installs on: the released ones, in registry order.
export function offeredDevices(
  registry: readonly TargetProfile[] = deviceRegistry.devices,
  shown: Readonly<Record<TargetId, Pick<Presentation, 'released'>>> = presentations,
): readonly TargetProfile[] {
  const offered = registry.filter((profile) => shown[profile.id].released);
  if (offered.length === 0) throw new Error('The install page offers no released device');
  return offered;
}

// The device a page link names (#device=<id>, as readnewt.com/choose writes
// it), when the page offers it. A page that offers one device needs no name.
// null: the reader picks.
export function linkedDevice(offered: readonly TargetProfile[], hash: string): TargetProfile | null {
  if (offered.length === 1) return offered[0]!;
  const requested = new URLSearchParams(hash.replace(/^#/, '')).get('device');
  return offered.find((profile) => profile.id === requested) ?? null;
}

// The page's link for `device` (null: the chooser), keeping every other field.
export function deviceHash(hash: string, device: TargetId | null): string {
  const params = new URLSearchParams(hash.replace(/^#/, ''));
  if (device) params.set('device', device);
  else params.delete('device');
  const text = params.toString();
  return text ? `#${text}` : '';
}
