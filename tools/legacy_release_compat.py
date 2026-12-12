"""Run shipped X3 parsers on the GitHub draft before anything becomes public."""
from pathlib import Path
import subprocess
import tempfile

from bench_candidate import json_bytes, require
from release_assets import LEGACY_ASSETS
from rust_app_archive import verify_toolchain

RELEASE_LIMIT = 512 * 1024
LEGACY_TAGS = ('v0.12.0', 'v0.13.0', 'v0.13.1', 'v0.14.0', 'v0.14.1')
PARSERS = ('update_release.rs', 'update_release/parser.rs', 'update_manifest.rs', 'update_manifest/semver.rs')

HARNESS = r'''
#![allow(dead_code, unused_imports)]
mod update_release;
mod update_manifest;
use std::{env, fs};
use update_manifest::{UpdateKind, UpdateManifest, parse_update_manifest};
use update_release::ReleaseJson;

fn c_string(bytes: &[u8]) -> &[u8] {
    bytes.split(|&b| b == 0).next().unwrap()
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let json = fs::read("draft.json").unwrap();
    let mut listed = Vec::with_capacity(json.len() + 2);
    listed.push(b'[');
    listed.extend_from_slice(&json);
    listed.push(b']');
    for body in [&json, &listed] {
        let mut parser = ReleaseJson::default();
        for chunk in body.chunks(4096) {
            assert!(parser.feed(chunk), "invalid release JSON");
        }
        assert!(parser.complete(), "incomplete release JSON");
        let assets = parser.assets();
        assert!(!assets.repeated, "repeated legacy asset");
        if args.is_empty() {
            assert!(c_string(&assets.image).is_empty() && c_string(&assets.manifest).is_empty());
            assert_eq!(assets.image_size, -1);
            continue;
        }
        assert_eq!(c_string(&assets.image), args[0].as_bytes());
        assert_eq!(c_string(&assets.manifest), args[1].as_bytes());
        let manifest = fs::read("newt.manifest").unwrap();
        let mut parsed = UpdateManifest::default();
        assert!(parse_update_manifest(Some(&manifest), manifest.len(), &mut parsed));
        assert_eq!(parsed.kind, UpdateKind::Newt);
        assert_eq!(i64::from(parsed.size), assets.image_size);
        assert_eq!(parsed.size, args[2].parse::<u32>().unwrap());
        assert_eq!(c_string(&parsed.version), args[3].as_bytes());
        assert_eq!(c_string(&parsed.build), args[4].as_bytes());
        let digest: String = parsed.sha256.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(digest, args[5]);
    }
}
'''


def verify(root, draft_json, legacy, download):
    # Test builds read the same object inside a one-element array.
    require(len(draft_json) + 2 <= RELEASE_LIMIT, 'Legacy X3 release JSON exceeds 512 KiB')
    arguments = []
    with tempfile.TemporaryDirectory(prefix='newt-legacy-release-') as directory:
        scratch = Path(directory)
        (scratch / 'draft.json').write_bytes(draft_json)
        if legacy is not None:
            assets = {asset['name']: asset for asset in json_bytes(draft_json)['assets']}
            urls = [assets[name].get('browser_download_url', '') for name in LEGACY_ASSETS]
            require(all(isinstance(url, str) and url.endswith('/' + name) for url, name in zip(urls, LEGACY_ASSETS)),
                    'Legacy X3 draft has invalid asset URLs')
            # GitHub may advertise digests in its metadata. Parse the downloaded format-1 bytes as the reader does.
            downloaded = download(assets['newt.manifest']['id'])
            require(downloaded == legacy.qualified_manifest, 'Legacy X3 draft manifest differs from the format-1 manifest')
            (scratch / 'newt.manifest').write_bytes(downloaded)
            identity = legacy.identity
            arguments = [*urls, str(identity.size), identity.version, identity.build, identity.sha256]
        (scratch / 'main.rs').write_text(HARNESS, encoding='utf-8')
        rustc = verify_toolchain(root) / 'rustc'
        checked = set()
        for tag in LEGACY_TAGS:
            sources = tuple(subprocess.check_output(['git', 'show', f'{tag}:rust/core/src/{path}'], cwd=root)
                            for path in PARSERS)
            if sources in checked:
                continue
            for path, data in zip(PARSERS, sources):
                file = scratch / path
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_bytes(data)
            subprocess.run([str(rustc), '--edition=2024', 'main.rs', '-o', 'legacy-check'], cwd=scratch, check=True)
            result = subprocess.run([str(scratch / 'legacy-check'), *arguments], cwd=scratch, capture_output=True)
            require(result.returncode == 0, f'Legacy X3 parser compatibility failed at {tag}: '
                    + result.stderr.decode(errors='replace').strip())
            checked.add(sources)
