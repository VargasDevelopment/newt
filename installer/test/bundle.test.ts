import { describe, expect, it } from 'vitest';
import { firmwareFiles, type Release } from '../src/bundle.ts';
import { sha256Hex } from '../src/digest.ts';
import type { TargetProfile } from '../src/device-registry.ts';
import { A4, X3 } from '../src/devices.ts';
import { appImage, NEWT } from '../src/fixtures.ts';
import { writeManifest } from '../src/manifest.ts';

const text = (value: string) => new TextEncoder().encode(value);

async function newtRelease(target?: string, profile: TargetProfile = X3): Promise<Release> {
  const image = await appImage(NEWT, profile);
  const { version, build } = NEWT.newt!;
  const manifest = writeManifest({ ...(target ? { target } : {}), version, build, size: image.length, sha256: await sha256Hex(image) });
  return { manifest: text(manifest), image, notices: text('notices') };
}

describe("the site's firmware files", () => {
  it("puts the X3's release under its id and at the older firmware/newt.* paths", async () => {
    const release = await newtRelease();
    const files = await firmwareFiles(release, X3);
    expect(files.map((file) => file.fileName)).toEqual([
      'firmware/xteink-x3/newt.manifest', 'firmware/xteink-x3/newt.bin', 'firmware/xteink-x3/NOTICES.txt',
      'firmware/newt.manifest', 'firmware/newt.bin', 'firmware/NOTICES.txt',
    ]);
    expect(files[4]!.source).toBe(release.image);
  });

  it('refuses a release made for another device', async () => {
    await expect(firmwareFiles(await newtRelease('eego-a4'), X3)).rejects.toThrow(/xteink-x3: newt.bin does not match/);
  });

  it("puts the A4's release under its own id only, with no older paths", async () => {
    const files = await firmwareFiles(await newtRelease('eego-a4', A4), A4);
    expect(files.map((file) => file.fileName)).toEqual(['firmware/eego-a4/newt.manifest', 'firmware/eego-a4/newt.bin', 'firmware/eego-a4/NOTICES.txt']);
  });
});
