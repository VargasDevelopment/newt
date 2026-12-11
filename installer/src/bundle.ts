// The firmware files the page's build copies into the site: the page device's
// checked release under firmware/<device id>/, where the page loads it, and
// at the older firmware/newt.* paths when the registry keeps them for it
// (legacyReleaseAlias), which links and the site's deploy check use. Only the
// page's own device is ever bundled, so an unreleased device's firmware
// cannot reach the public site.
import { pageDevice } from './device-presentation.ts';
import { checkNewt } from './image.ts';

export interface Release {
  readonly manifest: Uint8Array;
  readonly image: Uint8Array;
  readonly notices: Uint8Array; // the firmware's own NOTICES.txt
}

export interface SiteFile {
  readonly fileName: string;
  readonly source: Uint8Array;
}

// Throws unless the release checks as Newt for the page's device.
export async function firmwareFiles(release: Release): Promise<SiteFile[]> {
  const device = pageDevice();
  const firmware = await checkNewt(new TextDecoder('latin1').decode(release.manifest), release.image, device);
  if (!firmware) throw new Error(`${device.id}: newt.bin does not match newt.manifest, or is not an intact Newt image for it`);
  const folders = device.legacyReleaseAlias ? [`firmware/${device.id}`, 'firmware'] : [`firmware/${device.id}`];
  return folders.flatMap((folder) => [
    { fileName: `${folder}/newt.manifest`, source: release.manifest },
    { fileName: `${folder}/newt.bin`, source: release.image },
    { fileName: `${folder}/NOTICES.txt`, source: release.notices },
  ]);
}
