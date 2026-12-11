import { describe, expect, it } from 'vitest';
import { firmwareFiles, type Release } from '../src/bundle.ts';
import { sha256Hex } from '../src/digest.ts';
import { appImage, NEWT } from '../src/fixtures.ts';
import { writeManifest } from '../src/manifest.ts';

const text = (value: string) => new TextEncoder().encode(value);

async function x3Release(target?: string): Promise<Release> {
  const image = await appImage(NEWT);
  const { version, build } = NEWT.newt!;
  const manifest = writeManifest({ ...(target ? { target } : {}), version, build, size: image.length, sha256: await sha256Hex(image) });
  return { manifest: text(manifest), image, notices: text('notices') };
}

describe("the site's firmware files", () => {
  it("puts the X3's release under its id and at the older firmware/newt.* paths", async () => {
    const release = await x3Release();
    const files = await firmwareFiles({ 'xteink-x3': release });
    expect(files.map((file) => file.fileName)).toEqual([
      'firmware/xteink-x3/newt.manifest', 'firmware/xteink-x3/newt.bin', 'firmware/xteink-x3/NOTICES.txt',
      'firmware/newt.manifest', 'firmware/newt.bin', 'firmware/NOTICES.txt',
    ]);
    expect(files[4]!.source).toBe(release.image);
  });

  it('refuses a missing release, one made for another device, and any unreleased device', async () => {
    await expect(firmwareFiles({})).rejects.toThrow(/No release for xteink-x3/);
    await expect(firmwareFiles({ 'xteink-x3': await x3Release('eego-a4') })).rejects.toThrow(/xteink-x3: newt.bin does not match/);
    await expect(firmwareFiles({ 'xteink-x3': await x3Release(), 'eego-a4': await x3Release() })).rejects.toThrow(/eego-a4 is not released/);
  });
});
