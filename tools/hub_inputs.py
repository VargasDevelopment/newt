"""Opt-in Hub builds: the build's compiler inputs outside the ordinary roots.

The vendored crates and the Hub crate are bound by tools/hub-health-pins.json: a
fixed Hub commit and a checksum for every tree, with its provenance. Any other
file stays unbound, so the resource report still stops at it."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tomllib

from code_health import unique_keys
from code_health_flash_policy import HUB_FOUNDER_VARIANT, HUB_VARIANT, hub_limit
from freeink_sdk_routes import FIRMWARE_BUILD

PINS = "tools/hub-health-pins.json"
LIMITS = "tools/hub-resource-limits.json"
VENDOR = ".toolchain/rust/vendor"
PIN_SOURCE = "rust/native-storage/src/hub_pin.rs"
MANIFESTS = ("rust/core/Cargo.toml", "rust/firmware/Cargo.toml", "rust/native-storage/Cargo.toml")
CRATE = "crates/hub-protocol"
MEASURES = ("flash_bytes", "ram_bytes", "rtc_bytes", "wifi_lent_bytes")
HEX64, HEX40 = re.compile("[0-9a-f]{64}"), re.compile("[0-9a-f]{40}")


def matches(pattern, value):
    return isinstance(value, str) and pattern.fullmatch(value) is not None


def text(value):
    return isinstance(value, str) and value.strip() != ""


def digest(data):
    return hashlib.sha256(data).hexdigest()


def tree_files(directory):
    """Every file of one tree; a link, or anything but a file, is refused."""
    if directory.is_symlink() or not directory.is_dir():
        raise ValueError(f"Missing or symlinked Hub input directory: {directory}")
    files = []
    for path in sorted(directory.rglob("*")):
        if path.is_symlink() or not (path.is_file() or path.is_dir()):
            raise ValueError(f"Hub input must be a regular file: {path}")
        if path.is_file():
            files.append(path)
    return files


def tree_sha256(directory):
    total = hashlib.sha256()
    for path in tree_files(directory):
        total.update(path.relative_to(directory).as_posix().encode() + b"\0")
        total.update(bytes.fromhex(digest(path.read_bytes())))
    return total.hexdigest()


def measurements(value):
    return (isinstance(value, dict) and set(value) == {*MEASURES, "stack_bytes"}
            and all(type(value[name]) is int and value[name] >= 0 for name in MEASURES)
            and isinstance(value["stack_bytes"], dict) and value["stack_bytes"]
            and all(type(size) is int and size >= 0 for size in value["stack_bytes"].values()))


def read_pins(root):
    """The reviewed pins; a malformed or incomplete one binds nothing."""
    try:
        pins = json.loads((Path(root) / PINS).read_text(), object_pairs_hook=unique_keys)
    except ValueError as error:
        raise ValueError(f"Invalid Hub pins: {error}") from error
    if not isinstance(pins, dict) or set(pins) != {"hub", "vendor", "bases"}:
        raise ValueError("Invalid Hub pins: unknown or missing fields")
    hub, bases = pins["hub"], pins["bases"]
    if (not isinstance(hub, dict) or set(hub) != {"commit", "crate_sha256", "manifests_sha256", "provenance"}
            or not matches(HEX40, hub["commit"]) or not matches(HEX64, hub["crate_sha256"])
            or not matches(HEX64, hub["manifests_sha256"]) or not text(hub["provenance"])):
        raise ValueError("Invalid Hub crate pin")
    vendor = pins["vendor"]
    if not isinstance(vendor, dict) or not vendor:
        raise ValueError("Invalid vendored crate pins")
    for name, pin in vendor.items():
        if (not isinstance(pin, dict) or set(pin) != {"tree_sha256", "crates_io_sha256", "provenance"}
                or not matches(HEX64, pin["tree_sha256"]) or not matches(HEX64, pin["crates_io_sha256"])
                or not text(pin["provenance"])):
            raise ValueError(f"Invalid vendored crate pin: {name}")
    if (not isinstance(bases, dict) or set(bases) != {"hub_off", "release"}
            or any(not isinstance(base, dict) or set(base) != {"commit", "name", "measured"}
                   or not matches(HEX40, base["commit"]) or not text(base["name"])
                   or not measurements(base["measured"]) for base in bases.values())):
        raise ValueError("Invalid Hub measurement bases")
    return pins


def pin_checkout(root):
    """Only an explicit private path can supply the protocol."""
    value = os.environ.get("NEWT_HUB_CHECKOUT")
    if not value or not Path(value).is_absolute():
        raise ValueError("Set NEWT_HUB_CHECKOUT to the absolute path of the pinned detached worktree")
    checkout = Path(value).resolve(strict=True)
    if checkout.is_relative_to(Path(root).resolve()):
        raise ValueError("The private Hub checkout must be outside the public tree")
    return checkout


def founder_remaps(root):
    """Keep Founder panic locations relative to the workspace and protocol source."""
    pin = pin_checkout(root)
    prefixes = {root / "rust": ".", root / VENDOR: "vendor", pin: "hub-source", pin / CRATE / "src": "hub"}
    return "".join(f" --remap-path-prefix={path}={alias}" for path, alias in prefixes.items())


def worktree_head(checkout):
    """A detached worktree's HEAD file, as hub_pin.rs includes it."""
    link = checkout / ".git"
    match = re.fullmatch(r"gitdir: (.+)\n", link.read_text()) if link.is_file() else None
    if match is None:
        raise ValueError("The Hub checkout must be a git worktree")
    return (checkout / match[1]).resolve(strict=True) / "HEAD"


def require_pin(root, pins):
    """The Hub checkout sits exactly at the commit the pins, hub_pin.rs and HEAD agree on."""
    commit = pins["hub"]["commit"]
    source = re.search(r'COMMIT: &\[u8\] = b"([0-9a-f]{40})"', (Path(root) / PIN_SOURCE).read_text())
    if source is None or source[1] != commit:
        raise ValueError(f"The Hub pin moved: {PIN_SOURCE} names {source[1] if source else 'nothing'}, not {commit}; "
                         "move both in one reviewed commit")
    checkout = pin_checkout(root)
    head = worktree_head(checkout)
    if head.read_bytes() != commit.encode() + b"\n":
        raise ValueError(f"The Hub pin moved: the Hub checkout is at {head.read_text().strip()}, not {commit}")
    return checkout, head


def manifests_sha256(checkout):
    """The workspace manifest and lock the Hub crate's checksums are published in."""
    return digest(b"".join((checkout / name).read_bytes() for name in ("Cargo.toml", "Cargo.lock")))


def require_hub(root, pins):
    checkout, head = require_pin(root, pins)
    crate = checkout / CRATE
    if tree_sha256(crate) != pins["hub"]["crate_sha256"]:
        raise ValueError(f"Wrong Hub crate checksum: {crate} differs from commit {pins['hub']['commit']}")
    if manifests_sha256(checkout) != pins["hub"]["manifests_sha256"]:
        raise ValueError(f"Wrong Hub manifest checksum: {checkout}")
    return checkout, tree_files(crate) + [head]


def require_public_manifests(root):
    """The overlay alone owns the external paths, including registry patches."""
    if "patch" in tomllib.loads((root / "rust/Cargo.toml").read_text()):
        raise ValueError("Unexpected patch in public workspace")
    for name in MANIFESTS:
        dependencies = tomllib.loads((root / name).read_text())["dependencies"]
        if {"zeroize", "newt-hub-protocol"} & dependencies.keys():
            raise ValueError(f"Private dependency in public manifest: {name}")


def require_published_files(directory):
    """Each file is the one .cargo-checksum.json names; returns the published package checksum."""
    checksums = json.loads((directory / ".cargo-checksum.json").read_text(), object_pairs_hook=unique_keys)
    files = checksums.get("files")
    actual = {path.relative_to(directory).as_posix(): digest(path.read_bytes()) for path in tree_files(directory)
              if path != directory / ".cargo-checksum.json"}
    if not isinstance(files, dict) or actual != files:
        differing = sorted(name for name in actual.keys() | (files if isinstance(files, dict) else {}).keys()
                           if not isinstance(files, dict) or actual.get(name) != files.get(name))
        raise ValueError(f"Wrong vendored crate provenance: {directory.name} differs from .cargo-checksum.json: "
                         + ", ".join(differing))
    return checksums.get("package")


def require_vendor(root, pins):
    vendor = Path(root) / VENDOR
    if vendor.is_symlink() or not vendor.is_dir():
        raise ValueError(f"Missing or symlinked vendored crates: {vendor}")
    names = {path.name for path in vendor.iterdir()}
    for name in sorted(names - pins["vendor"].keys()):
        raise ValueError(f"Unbound vendored crate: {vendor / name}")
    if set(pins["vendor"]) != names:
        raise ValueError("Vendored crates and their pins differ")
    files = []
    for name, pin in sorted(pins["vendor"].items()):
        directory = vendor / name
        if tree_sha256(directory) != pin["tree_sha256"]:
            raise ValueError(f"Wrong vendored crate checksum: {name}")
        if require_published_files(directory) != pin["crates_io_sha256"]:
            raise ValueError(f"Wrong vendored crate provenance: {name} is not the published {pin['crates_io_sha256']}")
        files += tree_files(directory)
    return files


def require_lock_checksums(checkout, pins):
    """Every crate's published checksum is the one the Hub's pinned lock names."""
    locked = {f"{package['name']}-{package['version']}": package.get("checksum")
              for package in tomllib.loads((checkout / "Cargo.lock").read_text())["package"]}
    for name, pin in pins["vendor"].items():
        if locked.get(name) != pin["crates_io_sha256"]:
            raise ValueError(f"Wrong vendored crate provenance: {name} differs from the Hub's lock")


def bound_files(root):
    """Every Hub input file, each verified against its pin; used for compiler ownership."""
    require_public_manifests(Path(root))
    pins = read_pins(root)
    checkout, hub_files = require_hub(root, pins)
    vendor = require_vendor(root, pins)
    require_lock_checksums(checkout, pins)
    return hub_files + vendor


def private_limits(root, revision=None):
    if revision is None:
        path = Path(root) / LIMITS
        return path.read_text() if path.exists() else None
    result = subprocess.run(["git", "show", f"{revision}:{LIMITS}"], cwd=root,
                            capture_output=True, text=True)
    return result.stdout if result.returncode == 0 else None


def with_private_limits(root, baseline, revision=None):
    """Read the private overlay at the same revision as the public budget.

    Founder takes every Hub ceiling except flash. A revision from before its own
    flash ceiling declares no Founder budget."""
    source = private_limits(root, revision)
    if source is None:
        return baseline
    private = json.loads(source, object_pairs_hook=unique_keys)
    if set(private) - {"founder_flash_bytes"} != {"resources", "records"} or not all(map(hub_limit, private["records"])):
        raise ValueError("Invalid private Hub limits")
    budgets = {HUB_VARIANT: private["resources"]}
    if "founder_flash_bytes" in private:
        budgets[HUB_FOUNDER_VARIANT] = {**private["resources"], "flash_bytes": private["founder_flash_bytes"]}
    return {
        **baseline,
        "resources": {**baseline["resources"], **budgets},
        "records": {**baseline["records"], **private["records"]},
    }


def identity(root):
    """Binds the pins file, and the trees bound_files verified against it, to a resource receipt."""
    return digest(b"".join((Path(root) / path).read_bytes() for path in (PINS, LIMITS)))


def growth(pins, off):
    """Hub-off limits that rose above the base commit; hub off must cost nothing."""
    base = pins["bases"]["hub_off"]
    failures = [f"hub-off {name}: {off[name]} exceeds {base['measured'][name]} at base {base['name']} (Hub off must cost 0 B)"
                for name in MEASURES if off[name] > base["measured"][name]]
    for key, size in base["measured"]["stack_bytes"].items():
        frame = off["stack_bytes"].get(key)
        if frame is None:
            failures.append(f"hub-off static frame {key}: not measured, but {size} at base {base['name']}")
        elif frame > size:
            failures.append(f"hub-off static frame {key}: {frame} exceeds {size} at base {base['name']}")
    return failures


def cost_lines(pins, on, off, tree):
    """The cumulative cost of this tree's Hub image, against each named base."""
    release = pins["bases"]["release"]
    base = pins["bases"]["hub_off"]
    def line(label, before):
        return f"  {label}: " + ", ".join(f"{name.replace('_bytes', '')} {on[name] - before[name]:+d} B"
                                          for name in MEASURES)
    frames = [f"  static frame {key}: {size} B (hub-off {off['stack_bytes'].get(key, 'none')})"
              for key, size in sorted(on["stack_bytes"].items()) if size != off["stack_bytes"].get(key)]
    return [f"HUB COST {tree}: cumulative over hub-off of this tree, base {base['name']}",
            line("vs hub-off of this tree", off), line(f"vs release {release['name']}", release["measured"]), *frames]


def selected(report, keys):
    """The compared measurements of a verified report: its totals and selected frames."""
    frames = report["stack_bytes"]
    return {**{name: report[name] for name in MEASURES},
            "stack_bytes": {key: frames[key]["bytes"] for key in keys if key in frames}}


def require_variant_configuration(config, variant):
    """The configuration's Hub and DEV USB flags name the one variant it can give evidence for."""
    flags = config.read_text()
    configured = FIRMWARE_BUILD
    if "-DNEWT_HUB=1" in flags:
        configured = HUB_VARIANT if "-DNEWT_DEV_USB=1" in flags else HUB_FOUNDER_VARIANT
    if configured != variant:
        raise ValueError(f"The {configured} build's configuration cannot give {variant} evidence")


def require_same_tree(off, identity):
    """The hub-off evidence is the default build of this exact source, toolchain and procedure."""
    apart = {"variant", "config_sha256", "hub_sha256"}
    evidence = off["identity"]
    if (evidence.get("variant") != FIRMWARE_BUILD or not matches(HEX64, evidence.get("config_sha256"))
            or "hub_sha256" in evidence or evidence["config_sha256"] == identity.get("config_sha256")):
        raise ValueError("The hub-off evidence is not a default build's")
    if ({key: value for key, value in evidence.items() if key not in apart}
            != {key: value for key, value in identity.items() if key not in apart}):
        raise ValueError("The hub-off evidence is not from this tree; rebuild hub off first")


def receipt_failures(root, report):
    """A Hub receipt's hub-off evidence, which the Hub build's outputs can no longer remeasure."""
    off = dict(report["hub_off"])
    if not isinstance(off.pop("identity", None), dict) or not measurements(off):
        raise ValueError("Invalid hub-off evidence")
    require_same_tree(report["hub_off"], report["identity"])
    return growth(read_pins(root), report["hub_off"])


def off_evidence(root, baseline):
    """The hub-off measurements of this tree, remeasured from the build outputs on disk.

    The Hub build overwrites those outputs, so this runs before it. Anything but a
    passing, fresh hub-off report stops."""
    from code_health_resources import check_resources, receipt_path
    failures = check_resources(root, baseline, FIRMWARE_BUILD)
    if failures:
        raise ValueError("The hub-off build fails its ceilings:\n" + "\n".join(failures))
    report = json.loads(receipt_path(root, FIRMWARE_BUILD).read_text())
    pins = read_pins(root)
    off = {**selected(report, {*baseline["resources"][HUB_VARIANT]["stack_bytes"],
                               *pins["bases"]["hub_off"]["measured"]["stack_bytes"]}),
           "identity": report["identity"]}
    grown = growth(pins, off)
    if grown:
        raise ValueError("Hub off must cost 0 B:\n" + "\n".join(grown))
    return off
