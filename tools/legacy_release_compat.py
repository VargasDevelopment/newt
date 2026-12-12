"""Run shipped X3 parsers on the GitHub draft before anything becomes public."""
import os
from pathlib import Path
import subprocess
import tempfile

from bench_candidate import json_bytes, require
from release_assets import LEGACY_ASSETS
from rust_app_archive import verify_toolchain

RELEASE_LIMIT = 512 * 1024
LEGACY_RELEASES = (
    ('v0.12.0', '18d80a6df829ebabf27a6daa1b633588021047be'),
    ('v0.13.0', 'd7f3298cfca1647ce168a2b50b09d73a16d73901'),
    ('v0.13.1', '17b3f096205d4d9b287556efb687c15eca9a4561'),
    ('v0.14.0', '3ad5c2006d2cd25b295d1489610efc952379ad18'),
    ('v0.14.1', 'ee845416f8d5390f9c83bdbfdf1b8d473faac95e'),
)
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


def _ref_absent_on_files_backend(root, ref):
    """For Git < 2.43 (which lacks `show-ref --exists` and uses only the files ref backend):
    return True only when `ref` is absent from both loose refs and packed-refs."""
    common = subprocess.run(['git', '--no-replace-objects', 'rev-parse', '--git-common-dir'],
                            cwd=root, capture_output=True, text=True)
    require(common.returncode == 0, f'Cannot locate git common dir: {common.stderr.strip()}')
    common_dir = (Path(root) / common.stdout.strip()).resolve()
    if os.path.lexists(common_dir / ref):
        return False
    packed = common_dir / 'packed-refs'
    if packed.is_file():
        for line in packed.read_text(encoding='utf-8', errors='replace').splitlines():
            parts = line.split(' ', 1)
            if not line.startswith(('#', '^')) and len(parts) == 2 and parts[1] == ref:
                return False
    return True


def release_commit(root, tag, commit):
    """Return `commit` after verifying `refs/tags/<tag>` either peels to `commit` or is absent.

    Routine checkouts fetched with --no-tags carry the immutable ancestor commits on main without
    local tag refs (show-ref --exists returns 2; older Git < 2.43 returns 129 and falls back to
    the files-backend ref check). Any present, malformed, dangling, or non-commit tag ref must
    peel to `commit` or fail closed.
    """
    ref = f'refs/tags/{tag}'
    exists = subprocess.run(['git', '--no-replace-objects', 'show-ref', '--exists', ref],
                            cwd=root, capture_output=True, text=True)
    if exists.returncode == 2:
        return commit
    if exists.returncode == 129:
        if _ref_absent_on_files_backend(root, ref):
            return commit
    else:
        require(exists.returncode == 0, f'Cannot inspect {ref}: {exists.stderr.strip()}')
    peeled = subprocess.run(['git', '--no-replace-objects', 'rev-parse', '--verify', '--quiet',
                             f'{ref}^{{commit}}'], cwd=root, capture_output=True, text=True)
    require(peeled.returncode == 0 and peeled.stdout.strip() == commit,
            f'Tag {tag} names {peeled.stdout.strip() or "unresolvable object"}, expected {commit}')
    return commit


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
        for tag, commit in LEGACY_RELEASES:
            resolved = release_commit(root, tag, commit)
            sources = tuple(subprocess.check_output(
                ['git', '--no-replace-objects', 'show', f'{resolved}:rust/core/src/{path}'], cwd=root)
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
