// The firmware files the page's build copies into the site: each released
// device's checked release under firmware/<device id>/, where the page loads
// it, and the older firmware/newt.* paths for the device the registry keeps
// them for (legacyReleaseAlias), which links and the site's deploy check use.
import { deviceRegistry, type TargetId } from './device-registry.ts';
import { presentations } from './device-presentation.ts';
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

// Throws unless every released device has a release that checks as Newt for
// it, and no unreleased device has one.
export async function firmwareFiles(releases: Partial<Record<TargetId, Release>>): Promise<SiteFile[]> {
  const files: SiteFile[] = [];
  for (const profile of deviceRegistry.devices) {
    const release = releases[profile.id];
    if (!presentations[profile.id].released) {
      if (release) throw new Error(`${profile.id} is not released: its firmware stays off the public page`);
      continue;
    }
    if (!release) throw new Error(`No release for ${profile.id}`);
    const firmware = await checkNewt(new TextDecoder('latin1').decode(release.manifest), release.image, profile);
    if (!firmware) throw new Error(`${profile.id}: newt.bin does not match newt.manifest, or is not an intact Newt image for it`);
    const folders = profile.legacyReleaseAlias ? [`firmware/${profile.id}`, 'firmware'] : [`firmware/${profile.id}`];
    for (const folder of folders)
      files.push(
        { fileName: `${folder}/newt.manifest`, source: release.manifest },
        { fileName: `${folder}/newt.bin`, source: release.image },
        { fileName: `${folder}/NOTICES.txt`, source: release.notices },
      );
  }
  return files;
}
