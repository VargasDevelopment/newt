#!/usr/bin/env python3
"""Private Hub entropy test: the real hub_entropy.rs and the Hub crate's real
crypto over a fake join, then each control with one condition removed, which
must fail the named test. The refusals themselves are the crate's own tests."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import tempfile

import hub_inputs
import hub_workspace

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "rust/firmware/hub_entropy.rs"
TOOLCHAIN = ROOT / ".toolchain/rust/toolchain/bin"


def manifest():
    return f"""
[package]
name = "hub-entropy-test"
version = "0.0.0"
edition = "2024"
[lib]
path = "test.rs"
[dependencies]
newt-core = {{ path = "{ROOT}/rust/core" }}
newt-hub-protocol = {{ path = "{hub_inputs.pin_checkout(ROOT)}/crates/hub-protocol", features = ["client-crypto"] }}
[workspace]
"""


def patches():
    """The workspace's vendored copies of the crate's registry dependencies."""
    return hub_workspace.patches(ROOT)

TEST = """
#[path = "hub_entropy.rs"] mod hub_entropy;
mod wifi_secrets {
    pub struct SecretBytes<const N: usize>;
}
mod update_radio {
    use crate::wifi_secrets::SecretBytes;
    use newt_core::wifi_network_store::workflow::WifiChoice;

    pub enum JoinDuty { Started, Online }
    pub struct WifiJoinReport;
    pub fn join_wifi_network_with<P: JoinPorts>(
        _: &WifiChoice, _: &mut SecretBytes<64>, ports: &mut P, work: &mut dyn FnMut(&mut P, JoinDuty),
    ) -> WifiJoinReport {
        work(ports, JoinDuty::Started);
        work(ports, JoinDuty::Online);
        WifiJoinReport
    }
    pub trait Ports { fn radio_draw(&mut self, fresh: &mut [u8; 32]); }
    pub trait JoinPorts: Ports {
        fn addressed(&self) -> bool;
        fn disconnect_reason(&self) -> u16;
    }
}
use newt_hub_protocol::crypto::Error;
use hub_entropy::PowerSave;

struct Join { addressed: bool, reason: u16, dead: bool, draws: u8, saving: i32, awake: bool, drowsy: u8 }
impl update_radio::Ports for Join {
    fn radio_draw(&mut self, fresh: &mut [u8; 32]) {
        self.draws += 1;
        self.drowsy += u8::from(!self.awake);
        if !self.dead { fresh.fill(self.draws); }
    }
}
impl hub_entropy::PowerSave for Join {
    fn disable_power_save(&mut self) { self.awake = self.saving == 0; }
    fn power_save_off(&mut self) -> i32 { if self.awake { 0 } else { 1 } }
}
impl update_radio::JoinPorts for Join {
    fn addressed(&self) -> bool { self.addressed }
    fn disconnect_reason(&self) -> u16 { self.reason }
}
const JOINED: Join = Join { addressed: true, reason: 0, dead: false, draws: 0, saving: 0, awake: false, drowsy: 0 };

#[test]
fn a_joined_radio_gives_its_own_draws() {
    let mut join = JOINED;
    use update_radio::JoinDuty;
    hub_entropy::join(&Default::default(), &mut wifi_secrets::SecretBytes, &mut join, &mut |ports, duty| {
        assert!(ports.awake, "Hub did not disable power saving at station start");
        if matches!(duty, JoinDuty::Online) {
            assert_eq!(*hub_entropy::open(ports).ok().unwrap().key().unwrap(), [2; 32]);
        }
    });
    assert_eq!(join.draws, 2);
    assert_eq!(join.drowsy, 0, "a draw ran with power saving on");
}
#[test]
fn a_radio_that_keeps_power_saving_is_never_drawn_from() {
    let mut join = Join { saving: 0x3001, ..JOINED };
    assert_eq!(hub_entropy::open(&mut join).err(), Some(Error::Entropy));
    assert_eq!(join.draws, 0);
}
#[test]
fn a_radio_without_a_link_is_never_drawn_from() {
    for mut join in [Join { addressed: false, ..JOINED }, Join { reason: 8, ..JOINED }] {
        join.disable_power_save();
        assert_eq!(hub_entropy::open(&mut join).err(), Some(Error::Entropy));
        assert_eq!(join.draws, 0);
    }
}
#[test]
fn a_draw_that_writes_nothing_opens_nothing() {
    let mut join = Join { dead: true, ..JOINED };
    join.disable_power_save();
    assert_eq!(hub_entropy::open(&mut join).err(), Some(Error::Entropy));
}
"""

DRAWS, LINK = "a_joined_radio_gives_its_own_draws", "a_radio_without_a_link_is_never_drawn_from"
SAVING = "a_radio_that_keeps_power_saving_is_never_drawn_from"
CONTROLS = [
    ("self.0.addressed() && ", "", LINK),
    (" && self.0.disconnect_reason() == 0", "", LINK),
    ("self.0.radio_draw(block);", "block.fill(7);", DRAWS),
    ("    if ports.power_save_off() != 0 {\n        return Err(Error::Entropy);\n    }\n", "", SAVING),
    ("if matches!(duty, JoinDuty::Started) { ports.disable_power_save(); }", "", DRAWS),
]

PRODUCTION_ENTROPY_ROOTS = (
    ROOT / "rust/firmware",
    ROOT / "rust/native-storage/src",
    ROOT / "rust/core/src",
    ROOT / "rust/salamander",
)
ALLOWED_FROM_READY = {
    "rust/firmware/hub_bootstrap.rs",
    "rust/firmware/hub_sim_write.rs",
}


def check_production_radio_only(directory, cargo_home):
    """Verify production firmware draws Hub/PQ/AES/wrap randomness exclusively
    from RadioEntropy (zero deterministic/PRNG fallbacks outside sim features),
    plus a compile-fail negative control on Reserve::sample's RadioEntropy bound."""
    found = set()
    for base in PRODUCTION_ENTROPY_ROOTS:
        for path in sorted(base.rglob("*.rs")):
            rel = path.relative_to(ROOT).as_posix()
            text = path.read_text()
            if "from_ready_source" in text:
                found.add(rel)
            if "SyntheticEntropy" in text and rel != "rust/firmware/hub_sim_write.rs":
                raise AssertionError(f"unexpected SyntheticEntropy in production source: {rel}")
    unexpected = found - ALLOWED_FROM_READY
    assert not unexpected, f"unexpected NetworkEntropy::from_ready_source in production: {sorted(unexpected)}"
    state_hub = (ROOT / "rust/firmware/update_state_hub.rs").read_text()
    assert '#[cfg(feature = "sim-hub-provision")]\n#[path = "hub_sim_write.rs"]\nmod sim_write;' in state_hub, (
        "hub_sim_write must remain strictly gated by sim-hub-provision"
    )
    fw_toml = (ROOT / "rust/firmware/Cargo.toml").read_text()
    for line in fw_toml.splitlines():
        if line.startswith(("default =", "hub =", "hub-founder =")):
            assert "sim-hub-provision" not in line and "sim-hub-crypto" not in line, (
                f"production feature enables sim entropy: {line}"
            )
    bootstrap = (ROOT / "rust/firmware/hub_bootstrap.rs").read_text()
    assert bootstrap.count("from_ready_source") == 1, "hub_bootstrap.rs may construct NetworkEntropy only in Reserve::sample"
    signature = "entropy: &mut NetworkEntropy<RadioEntropy<hub_entropy::JoinedRadio<'a, P>>>,"
    assert signature in bootstrap, "Reserve::sample must require RadioEntropy<JoinedRadio<...>>"
    # Compile-fail negative control: prove passing a non-RadioEntropy source to
    # Reserve::sample's type signature is rejected by rustc.
    probe = directory / "radio_only_guard.rs"
    probe.write_text(
        """
#[path = "hub_entropy.rs"] mod hub_entropy;
mod wifi_secrets { pub struct SecretBytes<const N: usize>; }
mod update_radio {
    use crate::wifi_secrets::SecretBytes;
    use newt_core::wifi_network_store::workflow::WifiChoice;
    pub enum JoinDuty { Started, Online }
    pub struct WifiJoinReport;
    pub fn join_wifi_network_with<P: JoinPorts>(
        _: &WifiChoice, _: &mut SecretBytes<64>, _: &mut P, _: &mut dyn FnMut(&mut P, JoinDuty),
    ) -> WifiJoinReport { WifiJoinReport }
    pub trait Ports { fn radio_draw(&mut self, fresh: &mut [u8; 32]); }
    pub trait JoinPorts: Ports { fn addressed(&self) -> bool; fn disconnect_reason(&self) -> u16; }
}
use newt_hub_protocol::crypto::{NetworkEntropy, RadioEntropy, TryCryptoRng, TryRng};
struct FakeRng;
impl TryRng for FakeRng {
    type Error = core::convert::Infallible;
    fn try_next_u32(&mut self) -> Result<u32, Self::Error> { Ok(1) }
    fn try_next_u64(&mut self) -> Result<u64, Self::Error> { Ok(1) }
    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Self::Error> { dst.fill(1); Ok(()) }
}
impl TryCryptoRng for FakeRng {}
fn sample<'a, P: update_radio::JoinPorts>(
    _entropy: &mut NetworkEntropy<RadioEntropy<hub_entropy::JoinedRadio<'a, P>>>,
) where RadioEntropy<hub_entropy::JoinedRadio<'a, P>>: TryCryptoRng {}
pub fn reject_non_radio() {
    let mut fake = NetworkEntropy::from_ready_source(FakeRng);
    sample(&mut fake);
}
"""
    )
    (directory / "Cargo.toml").write_text(
        manifest().replace('path = "test.rs"', 'path = "radio_only_guard.rs"') + patches()
    )
    env = dict(os.environ, CARGO_NET_OFFLINE="true", RUSTC=str(TOOLCHAIN / "rustc"),
               CARGO_HOME=str(cargo_home))
    res = subprocess.run([TOOLCHAIN / "cargo", "check", "--quiet", "--offline", "--lib"],
                         cwd=directory, env=env, capture_output=True, text=True, timeout=300)
    assert res.returncode != 0 and ("RadioEntropy" in res.stderr or "E0308" in res.stderr), (
        f"compile-fail RadioEntropy guard unexpectedly passed: {res.stdout}\n{res.stderr}"
    )
    (directory / "Cargo.toml").write_text(manifest() + patches())
    print("PASS production RadioEntropy-only audit + compile-fail negative control")


def run(directory, cargo_home, source):
    (directory / SOURCE.name).write_text(source)
    env = dict(os.environ, CARGO_NET_OFFLINE="true", RUSTC=str(TOOLCHAIN / "rustc"),
               CARGO_HOME=str(cargo_home))
    return subprocess.run([TOOLCHAIN / "cargo", "test", "--quiet", "--offline", "--lib", "--",
                           "--format=pretty"], cwd=directory, env=env, capture_output=True, text=True, timeout=600)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scratch_root", type=Path)
    parser.add_argument("cargo_home", type=Path, nargs="?", default=ROOT / ".toolchain/rust/cargo-home",
                        help="the crate's registry dependencies come from the workspace's vendored copies")
    args = parser.parse_args()
    hub_inputs.bound_files(ROOT)
    good = SOURCE.read_text()
    with tempfile.TemporaryDirectory(prefix="hub-entropy-controls-", dir=args.scratch_root) as name:
        directory = Path(name)
        (directory / "Cargo.toml").write_text(manifest() + patches())
        (directory / "test.rs").write_text(TEST)
        (directory / "Cargo.lock").write_text((hub_inputs.pin_checkout(ROOT) / "Cargo.lock").read_text())
        result = run(directory, args.cargo_home, good)
        assert result.returncode == 0, result.stdout + result.stderr
        print("PASS Hub entropy:", re.search(r"(\d+) passed", result.stdout)[0])
        for before, after, case in CONTROLS:
            assert good.count(before) == 1, f"control text moved: {before}"
            result = run(directory, args.cargo_home, good.replace(before, after))
            failed = re.findall(r"^test (\S+) \.\.\. FAILED", result.stdout, re.M)
            assert case in failed, (before, failed, result.stdout, result.stderr)
            print(f"PASS control {(after.strip() or 'without ' + before.strip())[:70]!r}: fails {case}")
        check_production_radio_only(directory, args.cargo_home)


if __name__ == "__main__":
    main()
