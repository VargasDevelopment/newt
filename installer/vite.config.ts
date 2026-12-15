// Two builds. The page (default) needs Newt's release for each device it
// offers (offeredDevices): NEWT_RELEASE, the release folder itself (newt.bin,
// newt.manifest and the firmware's NOTICES.txt) when it offers one, or
// NEWT_RELEASES, a folder of <device id>/ release folders. The pair is checked as the page will check
// it and copied into the site (bundle.ts), since browsers cannot read GitHub
// Release assets.
// The gallery (--mode gallery) renders every screen from fixtures, for review.
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { transformWithOxc } from 'vite';
import { defineConfig, type Plugin } from 'vitest/config';
import { firmwareFiles, type Release } from './src/bundle.ts';
import { offeredDevices, presentations } from './src/device-presentation.ts';
import { deviceRegistry, type TargetProfile } from './src/device-registry.ts';

const SRC_DIR = resolve(import.meta.dirname, 'src');
const REGISTRY_FILE = resolve(SRC_DIR, 'device-registry.ts');
const PRESENTATION_FILE = resolve(SRC_DIR, 'device-presentation.ts');

interface EstreeNode {
  type: string;
  start: number;
  end: number;
  name?: string;
  value?: unknown;
  computed?: boolean;
  key?: EstreeNode;
  id?: EstreeNode;
  init?: EstreeNode | null;
  declarations?: EstreeNode[];
  declaration?: EstreeNode | null;
  properties?: EstreeNode[];
  body?: EstreeNode[];
}

function cleanModulePath(id: string): string | null {
  const path = id.split('?', 1)[0];
  return path && !path.startsWith('\0') ? resolve(path) : null;
}

function staticPropertyKey(prop: EstreeNode): string {
  if (prop.type !== 'Property' || prop.computed || !prop.key)
    throw new Error('presentations must use static device-id keys so public builds can exclude unreleased devices');
  if (prop.key.type === 'Literal' && typeof prop.key.value === 'string') return prop.key.value;
  if (prop.key.type === 'Identifier' && typeof prop.key.name === 'string') return prop.key.name;
  throw new Error('presentations must use string or identifier device-id keys');
}

function findPresentationsObject(program: EstreeNode): EstreeNode {
  for (const statement of program.body ?? []) {
    const decl = statement.type === 'ExportNamedDeclaration' ? statement.declaration : statement;
    if (decl?.type !== 'VariableDeclaration') continue;
    for (const declarator of decl.declarations ?? []) {
      if (declarator.id?.type === 'Identifier' && declarator.id.name === 'presentations') {
        if (declarator.init?.type !== 'ObjectExpression')
          throw new Error('presentations must be an object literal so public builds can exclude unreleased devices');
        return declarator.init;
      }
    }
  }
  throw new Error('Could not find presentations in src/device-presentation.ts');
}

// Public builds carry only released devices: device-registry.ts and
// device-presentation.ts stay complete for tests and opt-in builds
// (NEWT_INCLUDE_UNRELEASED=1), while Vite strips unreleased entries here.
function publicDevices(): Plugin {
  const releasedIds = new Set<string>(
    deviceRegistry.devices
      .filter((profile) => presentations[profile.id]?.released === true)
      .map((profile) => profile.id),
  );
  const publicRegistry = {
    ...deviceRegistry,
    devices: deviceRegistry.devices.filter((profile) => releasedIds.has(profile.id)),
  };
  return {
    name: 'newt-public-devices',
    apply: 'build',
    // Strip both files in `load` so unreleased source never enters sourcemaps either.
    async load(id) {
      const modulePath = cleanModulePath(id);
      if (modulePath === REGISTRY_FILE)
        return `export const deviceRegistry = ${JSON.stringify(publicRegistry)};\n`;
      if (modulePath !== PRESENTATION_FILE) return null;
      const raw = readFileSync(PRESENTATION_FILE, 'utf8');
      const { code } = await transformWithOxc(raw, PRESENTATION_FILE, { sourcemap: false });
      const ast = this.parse(code) as unknown as EstreeNode;
      const obj = findPresentationsObject(ast);
      const seen = new Set<string>();
      const kept: string[] = [];
      for (const prop of obj.properties ?? []) {
        const key = staticPropertyKey(prop);
        if (seen.has(key)) throw new Error(`Duplicate presentation entry for ${key}`);
        seen.add(key);
        if (releasedIds.has(key)) kept.push(code.slice(prop.start, prop.end));
      }
      if (kept.length !== releasedIds.size)
        throw new Error(`Expected ${releasedIds.size} released presentation entries, found ${kept.length}`);
      return `${code.slice(0, obj.start)}{\n${kept.join(',\n')}\n}${code.slice(obj.end)}`;
    },
  };
}

// One release folder per offered device. NEWT_RELEASE names the folder itself
// and so fits only a page that offers one device.
function releaseFolders(single: string | undefined, releases: string | undefined): [TargetProfile, string][] {
  const offered = offeredDevices();
  if (single && releases) throw new Error('Set NEWT_RELEASE or NEWT_RELEASES, not both');
  if (single && offered.length === 1) return [[offered[0]!, single]];
  if (single) throw new Error(`The page offers ${offered.length} devices: set NEWT_RELEASES to a folder of <device id>/ release folders`);
  if (releases) return offered.map((device) => [device, resolve(releases, device.id)]);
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
      for (const [device, folder] of releaseFolders(single, releases)) {
        for (const { fileName, source } of await firmwareFiles(readRelease(folder), device))
          this.emitFile({ type: 'asset', fileName, source });
        console.log(`Bundled Newt for ${device.id} from ${folder}`);
      }
      this.emitFile({ type: 'asset', fileName: 'NOTICES.txt', source: readFileSync(resolve(import.meta.dirname, 'NOTICES.txt')) });
    },
  };
}

export default defineConfig(({ command, mode }) => {
  const gallery = mode === 'gallery';
  const includeUnreleased = process.env.NEWT_INCLUDE_UNRELEASED === '1';
  if (includeUnreleased && command === 'build')
    console.warn('NEWT_INCLUDE_UNRELEASED=1: including unreleased device profiles in build');
  return {
    base: './',
    plugins: [
      ...(includeUnreleased ? [] : [publicDevices()]),
      ...(gallery ? [] : [newtRelease(process.env.NEWT_RELEASE, process.env.NEWT_RELEASES)]),
    ],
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
