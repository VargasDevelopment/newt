// Two builds. The page (default) needs Newt's release for its device
// (pageDevice): NEWT_RELEASE, the release folder itself (newt.bin,
// newt.manifest and the firmware's NOTICES.txt), or NEWT_RELEASES, a folder
// of <device id>/ release folders. The pair is checked as the page will check
// it and copied into the site (bundle.ts), since browsers cannot read GitHub
// Release assets.
// The gallery (--mode gallery) renders every screen from fixtures, for review.
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { defineConfig, type Plugin } from 'vitest/config';
import { firmwareFiles, type Release } from './src/bundle.ts';
import { pageDevice } from './src/device-presentation.ts';

function releaseFolder(single: string | undefined, releases: string | undefined): string {
  if (single && releases) throw new Error('Set NEWT_RELEASE or NEWT_RELEASES, not both');
  if (single) return single;
  if (releases) return resolve(releases, pageDevice().id);
  throw new Error('Set NEWT_RELEASE to a release folder, or NEWT_RELEASES to a folder of <device id>/ release folders');
}

function readRelease(folder: string): Release {
  const read = (name: string) => new Uint8Array(readFileSync(resolve(folder, name)));
  return { manifest: read('newt.manifest'), image: read('newt.bin'), notices: read('NOTICES.txt') };
}

function newtRelease(single: string | undefined, releases: string | undefined): Plugin {
  return {
    name: 'newt-release',
    async generateBundle() {
      const folder = releaseFolder(single, releases);
      for (const { fileName, source } of await firmwareFiles(readRelease(folder)))
        this.emitFile({ type: 'asset', fileName, source });
      this.emitFile({ type: 'asset', fileName: 'NOTICES.txt', source: readFileSync(resolve(import.meta.dirname, 'NOTICES.txt')) });
      console.log(`Bundled Newt for ${pageDevice().id} from ${folder}`);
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
