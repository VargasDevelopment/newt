// SPDX-License-Identifier: MIT
//! Drive one synthetic activation operation per update boot, in Virtual X3
//! and the private Hub bench image.
#![forbid(unsafe_code)]

use super::{State, with_card_port};
use crate::{hub_keys::NvsHubKeyBackend, update_native::Sdk, update_runtime::FlashFence};
use newt_c3_board::Board;
use newt_hub_protocol::{
    crypto::{NetworkEntropy, TryCryptoRng, TryRng},
    device::{
        activation::{ACTIVATION_BYTES, Activation, ForgetReport, ForgetRole, Outcome, Radio, Refusal, Restored},
        credentials::{CollectionKeys, DeviceCredentials, DeviceSecrets, Trust},
    },
    roster::Checkpoint,
};
use newt_native_storage::{
    Native, Open,
    hub_journal::HubJournalFile,
    hub_store::{CardJournal, NvsSealingKey},
    reading_state::FIRMWARE_STATE,
};
use zeroize::Zeroizing;

#[derive(Debug)]
pub(crate) enum Operation {
    Setup,
    Activate,
    Off,
    Forget,
    Clean,
}

#[derive(Debug)]
pub(crate) enum ResultOfWrite {
    Outcome(Outcome),
    Forget(Result<ForgetReport, Refusal>),
    Clean(ForgetReport, bool),
    Unavailable,
}
impl core::fmt::Display for ResultOfWrite {
    fn fmt(&self, out: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Outcome(result) => write!(out, "{result:?}"),
            Self::Forget(result) => write!(out, "{result:?}"),
            Self::Clean(report, removed) => write!(out, "{report:?}, removed {}", u8::from(*removed)),
            Self::Unavailable => out.write_str("unavailable"),
        }
    }
}

impl State {
    #[inline(never)]
    pub(crate) fn hub_sim_write(
        &mut self,
        board: &mut Board<'_>,
        sdk: &Sdk,
        scratch: &mut [u8; ACTIVATION_BYTES],
    ) -> Option<(Operation, ResultOfWrite)> {
        let Self { nvs, card, facts } = self;
        with_card_port(board, card, |native| {
            let path = c"/newt-sd/newt-hub-sim.write";
            let fd = native.open_cstr(path, Open::ReadNonblock).ok()?;
            let mut marker = [0; 2];
            let read = native.read(fd, &mut marker);
            let _ = native.close(fd);
            native.unlink(path.to_str().ok()?).ok()?;
            if read != Ok(1) {
                return None;
            }
            let operation = match marker[0] {
                b's' => Operation::Setup,
                b'a' => Operation::Activate,
                b'o' => Operation::Off,
                b'f' => Operation::Forget,
                b'c' => Operation::Clean,
                _ => return None,
            };
            let result = HubJournalFile::new(native, facts, FIRMWARE_STATE)
                .map_or(ResultOfWrite::Unavailable, |file| nvs.with_ports(|_, mut port| {
                    run_write(&operation, CardJournal(file), NvsSealingKey(NvsHubKeyBackend::new(&mut port)), sdk, scratch)
                }));
            // Clean leaves no journal file either, once its Off and the
            // erased key are durable.
            let result = match (&operation, result) {
                (Operation::Clean, ResultOfWrite::Forget(Ok(report))) => {
                    let removed = report.verified()
                        && native.unlink("/newt-sd/Newt/State/newt-hub.nhj").is_ok();
                    ResultOfWrite::Clean(report, removed)
                }
                (_, result) => result,
            };
            Some((operation, result))
        })
    }
}

#[inline(never)]
fn run_write(
    operation: &Operation,
    journal: impl newt_hub_protocol::device::activation::Journal,
    key: impl newt_hub_protocol::device::activation::SealingKey,
    sdk: &Sdk,
    scratch: &mut [u8; ACTIVATION_BYTES],
) -> ResultOfWrite {
    let (mut activation, restored) = Activation::restore_in(journal, key, scratch);
    if restored == Restored::Unreadable {
        return ResultOfWrite::Outcome(Outcome::Refused(Refusal::Uncertain));
    }
    // This trigger runs before any join on a fresh update boot.
    let radio = &mut PreJoin(sdk);
    let mut entropy = NetworkEntropy::from_ready_source(SyntheticEntropy(match operation {
        Operation::Setup => 0x20,
        _ => 0x80,
    }));
    let outcome = match operation {
        Operation::Setup => setup(&mut activation, radio, &mut entropy),
        Operation::Activate => activate(&mut activation, radio, &mut entropy),
        Operation::Off => activation.set_enabled(radio, false),
        Operation::Forget => return ResultOfWrite::Forget(activation.forget(radio, ForgetRole::Member)),
        // Synthetic state only: nothing a warning could protect.
        Operation::Clean => return ResultOfWrite::Forget(activation.forget(radio,
            ForgetRole::SoleAuthority { warned_and_offered_transfer: true })),
    };
    ResultOfWrite::Outcome(outcome)
}

// Keep activation's checkpoint and collection keys off the other paths.
#[inline(never)]
fn activate(
    activation: &mut Activation<impl newt_hub_protocol::device::activation::Journal,
        impl newt_hub_protocol::device::activation::SealingKey, &mut [u8; ACTIVATION_BYTES]>,
    radio: &mut PreJoin<'_>,
    entropy: &mut NetworkEntropy<SyntheticEntropy>,
) -> Outcome {
    let keys = CollectionKeys { id: Zeroizing::new([3; 32]), content: Zeroizing::new([4; 32]) };
    activation.activate(radio, entropy, [1; 32], [2; 32], checkpoint(2), keys)
}

#[inline(never)]
fn setup(
    activation: &mut Activation<impl newt_hub_protocol::device::activation::Journal,
        impl newt_hub_protocol::device::activation::SealingKey, &mut [u8; ACTIVATION_BYTES]>,
    radio: &mut PreJoin<'_>,
    entropy: &mut NetworkEntropy<SyntheticEntropy>,
) -> Outcome {
    let credentials = synthetic_credentials();
    let Some(credentials) = credentials.as_ref() else {
        return Outcome::Refused(Refusal::Sealed);
    };
    activation.begin_pending(radio, entropy, credentials, [1; 32], ForgetRole::Member)
}

#[inline(never)]
fn synthetic_credentials() -> Option<DeviceCredentials> {
    let secrets = DeviceSecrets {
        signing: Zeroizing::new([5; 32]),
        service: Zeroizing::new([6; 32]),
        wrap: Zeroizing::new([7; 32]),
    };
    DeviceCredentials::new(
        "https://hub.example.com", Trust::Pin([8; 32]), [9; 16], [10; 16], secrets, checkpoint(1),
    ).ok()
}

fn checkpoint(version: u64) -> Checkpoint {
    Checkpoint { collection: [11; 32], head: [version as u8; 32], version, epoch: 0 }
}

struct PreJoin<'a>(&'a Sdk);
impl Radio for PreJoin<'_> {
    fn fenced(&mut self) -> bool { !self.0.flash_fenced_for_wifi() }
}

// Known test bytes only. The simulator hook never provisions real credentials.
struct SyntheticEntropy(u8);
impl TryRng for SyntheticEntropy {
    type Error = core::convert::Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        let mut bytes = [0; 4];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }
    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        let mut bytes = [0; 8];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u64::from_le_bytes(bytes))
    }
    fn try_fill_bytes(&mut self, bytes: &mut [u8]) -> Result<(), Self::Error> {
        for byte in bytes {
            self.0 = self.0.wrapping_add(1);
            *byte = self.0;
        }
        Ok(())
    }
}
impl TryCryptoRng for SyntheticEntropy {}
