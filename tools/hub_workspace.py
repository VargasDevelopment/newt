"""A separate Cargo workspace for an explicitly requested Hub build.

Cargo resolves optional dependencies even when their features are disabled.
Keep the public manifests and lock untouched, and link sources back to their
owners so the image gate can still verify rustc's dependency closure.
"""
import json
from pathlib import Path
import shutil
import tomllib

import hub_inputs
from native_output import owned_directory


def patches(root):
    lines = ["[patch.crates-io]"]
    for name in sorted(hub_inputs.read_pins(root)["vendor"]):
        crate = name.rsplit("-", 1)[0]
        path = root / hub_inputs.VENDOR / name
        lines.append(f'{crate} = {{ path = {json.dumps(str(path))} }}')
    return "\n".join(lines) + "\n"


def member_manifest(path, checkout):
    firmware = path.parent.name == "firmware"
    features = {"hub": ["dep:zeroize"]}
    deps = ['[dependencies.zeroize]', 'version = "=1.9.1"', 'optional = true']
    if not firmware:
        deps.append("default-features = false")
    if path.parent.name != "core":
        protocol = checkout / hub_inputs.CRATE
        crypto = ["client-crypto"]
        if firmware:
            crypto.append("sdk-crypto")
            features["hub-reviewed-ca-date-exception"] = ["newt-hub-protocol/reviewed-ca-date-exception"]
            features["sim-hub-crypto"] = ["newt-hub-protocol/crypto-vectors"]
        deps.extend(["", "[dependencies.newt-hub-protocol]", f"path = {json.dumps(str(protocol))}",
                     "optional = true", f"features = {json.dumps(crypto)}"])
        features["hub"].append("dep:newt-hub-protocol")
    source = path.read_text()
    declared = tomllib.loads(source)["features"]
    for name, extra in features.items():
        original = f"{name} = {json.dumps(declared[name])}"
        if source.count(original) != 1:
            raise ValueError(f"Expected a single feature declaration for {name} in {path}")
        source = source.replace(original, f"{name} = {json.dumps(declared[name] + extra)}")
    return source + "\n" + "\n".join(deps) + "\n"


def configure(root, rust, env, *, protocol_copy=None):
    """Write only into a private scratch tree. Mutation tests edit a verified copy."""
    if rust.resolve() == (root / "rust").resolve():
        raise ValueError("Cannot install a Hub overlay in the public workspace")
    hub_inputs.bound_files(root)
    checkout = hub_inputs.pin_checkout(root)
    if protocol_copy is not None:
        pins = hub_inputs.read_pins(root)["hub"]
        if (hub_inputs.tree_sha256(protocol_copy / hub_inputs.CRATE) != pins["crate_sha256"]
                or hub_inputs.manifests_sha256(protocol_copy) != pins["manifests_sha256"]):
            raise ValueError("Wrong Hub control copy")
    return _write(root, rust, env, checkout, protocol_copy=protocol_copy)


def _write(root, rust, env, checkout, *, protocol_copy=None):
    env["NEWT_HUB_HEAD"] = str(hub_inputs.worktree_head(checkout))
    checkout = protocol_copy or checkout
    env["NEWT_HUB_CHECKOUT"] = str(checkout)
    manifest = rust / "Cargo.toml"
    profile = '\n[profile.release.package.newt-hub-protocol]\nopt-level = "s"\n\n'
    manifest.write_text((root / "rust/Cargo.toml").read_text() + profile + patches(root))
    shutil.copyfile(root / "rust/Hub.lock", rust / "Cargo.lock")
    for name in hub_inputs.MANIFESTS:
        (rust / Path(name).relative_to("rust")).write_text(member_manifest(root / name, checkout))
    return manifest


def prepare(root, output, env):
    """Each build lane owns its workspace for as long as its depfiles exist."""
    hub_inputs.bound_files(root)
    checkout = hub_inputs.pin_checkout(root)
    rust = owned_directory(root, output / "hub-workspace", create=True)
    shutil.rmtree(rust)
    rust.mkdir()
    members = {Path(name).parent.name for name in hub_inputs.MANIFESTS}
    for entry in (root / "rust").iterdir():
        if entry.name in members:
            directory = rust / entry.name
            directory.mkdir()
            for child in entry.iterdir():
                if child.name != "Cargo.toml":
                    (directory / child.name).symlink_to(child)
        elif entry.name not in ("Cargo.toml", "Cargo.lock", "target"):
            (rust / entry.name).symlink_to(entry)
    manifest = _write(root, rust, env, checkout)
    env["RUSTFLAGS"] = f'{env.get("RUSTFLAGS", "")} --remap-path-prefix={rust}=.'.strip()
    return manifest
