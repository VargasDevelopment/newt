import { X3 } from './devices.ts';
import { deviceRegistry, type TargetProfile } from './device-registry.ts';

export interface NewtManifest {
  readonly target?: string; // Missing means format 1, whose target is always X3.
  readonly version: string;
  readonly build: string;
  readonly size: number;
  readonly sha256: string;
}

// The SemVer grammar shared with the publisher and firmware.
const number = '(?:0|[1-9][0-9]*)';
const pre = `(?:${number}|[0-9]*[A-Za-z-][0-9A-Za-z-]*)`;
const semver = new RegExp(`^${number}\\.${number}\\.${number}(?:-${pre}(?:\\.${pre})*)?(?:\\+[0-9A-Za-z-]+(?:\\.[0-9A-Za-z-]+)*)?$`);
const wire = /^format=newt-update-(1|2)\nkind=newt\n(?:target=([a-z0-9]+(?:-[a-z0-9]+)*)\n)?version=([0-9A-Za-z.+-]{1,23})\nbuild=([0-9a-f]{12})\nsize=([1-9][0-9]{0,9})\nsha256=([0-9a-f]{64})\n$/;

export function parseManifest(text: string): NewtManifest | null {
  if (text.length > 512) return null;
  const match = wire.exec(text);
  if (!match || match[0].length !== text.length) return null;
  const [, format, target, version = '', build = '', size = '', sha256 = ''] = match;
  const bytes = Number(size);
  if ((format === '2') !== (target !== undefined) || !semver.test(version) || bytes > 0xffffffff) return null;
  const fields = { version, build, size: bytes, sha256 };
  return target === undefined ? fields : { ...fields, target };
}

export function manifestMatches(manifest: NewtManifest, profile: TargetProfile): boolean {
  return (manifest.target ?? X3.id) === profile.id;
}

export function writeManifest(manifest: NewtManifest): string {
  const { target, version, build, size, sha256 } = manifest;
  if (target !== undefined && !deviceRegistry.devices.some((profile) => profile.id === target))
    throw new Error('Unregistered Newt target');
  const text = `format=newt-update-${target === undefined ? 1 : 2}\nkind=newt\n` +
    (target === undefined ? '' : `target=${target}\n`) +
    `version=${version}\nbuild=${build}\nsize=${size}\nsha256=${sha256}\n`;
  if (!parseManifest(text)) throw new Error('Invalid Newt manifest');
  return text;
}
