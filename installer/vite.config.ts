// Two builds. The page (default) needs Newt's release: NEWT_RELEASES, a
// folder holding one folder per released device (<device id>/newt.bin,
// newt.manifest and the firmware's NOTICES.txt), or NEWT_RELEASE, one such
// folder for the page's own device. Each pair is checked as the page will
// check it and copied into the site (bundle.ts), since browsers cannot read
// GitHub Release assets.
// The gallery (--mode gallery) renders every screen from fixtures, for review.
import { readdirSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { defineConfig, type Plugin } from 'vitest/config';
import { firmwareFiles, type Release } from './src/bundle.ts';
import { pageDevice } from './src/device-presentation.ts';
import { deviceRegistry, type TargetId } from './src/device-registry.ts';

function readRelease(folder: string): Release {
  const read = (name: string) => new Uint8Array(readFileSync(resolve(folder, name)));
  return { manifest: read('newt.manifest'), image: read('newt.bin'), notices: read('NOTICES.txt') };
}

// Every device folder in `releases` must be a registered device's.
function releasesFrom(single: string | undefined, releases: string | undefined): Partial<Record<TargetId, Release>> {
  if (single && releases) throw new Error('Set NEWT_RELEASE or NEWT_RELEASES, not both');
  if (single) return { [pageDevice().id]: readRelease(single) };
  if (!releases) throw new Error('Set NEWT_RELEASES to a folder of <device id>/ release folders, or NEWT_RELEASE to one release folder');
  const found: Partial<Record<TargetId, Release>> = {};
  for (const name of readdirSync(releases)) {
    const profile = deviceRegistry.devices.find((each) => each.id === name);
    if (!profile) throw new Error(`${releases}/${name} is not a registered device`);
    found[profile.id] = readRelease(resolve(releases, name));
  }
  return found;
}

function newtRelease(single: string | undefined, releases: string | undefined): Plugin {
  return {
    name: 'newt-release',
    async generateBundle() {
      for (const { fileName, source } of await firmwareFiles(releasesFrom(single, releases)))
        this.emitFile({ type: 'asset', fileName, source });
      this.emitFile({ type: 'asset', fileName: 'NOTICES.txt', source: readFileSync(resolve(import.meta.dirname, 'NOTICES.txt')) });
      console.log(`Bundled Newt for ${pageDevice().id} from ${single ?? releases}`);
    },
  };
}

export default defineConfig(({ mode }) => {
  const gallery = mode === 'gallery';
  return {
    base: './',
    plugins: gallery ? [] : [newtRelease(process.env.NEWT_RELEASE, process.env.NEWT_RELEASES)],
    build: {
      outDir: gallery ? 'dist-gallery' : 'dist',
      emptyOutDir: true,
      // The gallery is opened from disk for screenshots: one classic script.
      rolldownOptions: gallery ? { input: resolve(import.meta.dirname, 'gallery.html'), output: { format: 'iife' } } : {},
      modulePreload: !gallery,
      // From disk the gallery's asset URLs would resolve against the page: inline them.
      assetsInlineLimit: gallery ? 1 << 20 : 4096,
    },
    test: { include: ['test/**/*.test.ts'], environment: 'node' },
  };
});
