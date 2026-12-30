// SPDX-License-Identifier: MIT
//! The Hub journal and sealing key on the network session's card and NVS lease.
//! Only Hub network sessions (separate boot or A4 in-process visit) call these;
//! reading-loop code never constructs them.
#![forbid(unsafe_code)]
use super::State;
use crate::{home_startup::{with_card_port, with_state_parts}, hub_keys::NvsHubKeyBackend};
use newt_c3_board::Board;
use newt_core::{durable::Load, external_progress_store::ExternalProgressStore, hub_rules::Newest,
    hub_slots::Hash, progress::Progress, selected_book::SelectedBookStore, sleep_intent::SleepResumeStore};
use newt_native_io::OsNative;
use newt_native_storage::reading_state::StateFacts;
use newt_hub_protocol::device::{activation::{self, Status, Unopened}, credentials::DeviceCredentials};
use newt_native_storage::{hub_journal::HubJournalFile, hub_store::{JournalSuite, NvsSealingKey, SuiteCardJournal},
    reading_state::FIRMWARE_STATE};
#[cfg(feature = "dev-usb")]
use newt_native_storage::hub_state_probe::{SavedHub, Scratch};

/// Run a Hub card operation directly over `OsNative` so `RecordFile`,
/// `HubJournalFile`, `hub_slots`, `hub_roster_state`, and `hub_cutover`
/// share a single monomorphization across the Hub firmware image.
pub(crate) fn with_hub_native<R>(
    board: &mut Board<'_>,
    operation: impl FnOnce(&mut OsNative<'_>) -> R,
) -> Option<R> {
    let mut operation = Some(operation);
    let mut out = None;
    with_hub_native_dyn(board, &mut |native| {
        if let Some(op) = operation.take() {
            out = Some(op(native));
        }
    });
    out
}

#[inline(never)]
fn with_hub_native_dyn(board: &mut Board<'_>, operation: &mut dyn FnMut(&mut OsNative<'_>)) {
    let _ = board.ensure_sd_mounted();
    let _ = board.with_reader_io(|_, io| operation(&mut io.port()));
}

impl State {
    pub(crate) fn hub_floor(&mut self) -> Option<newt_core::hub_time::Floor> {
        crate::hub_time_store::load(&mut self.nvs)
    }

    pub(crate) fn save_hub_floor(&mut self, floor: Option<&newt_core::hub_time::Floor>) -> bool {
        crate::hub_time_store::save(&mut self.nvs, floor)
    }

    /// The durable status alone, for the boot gate. No key is read, and any
    /// failure reads as Off. Out of line, so its journal buffers leave the
    /// stack before the deeper Wi-Fi restore runs.
    #[inline(never)]
    pub fn hub_status(&mut self, board: &mut Board<'_>) -> Status {
        let Self { facts, .. } = self;
        with_hub_native(board, |native| {
            HubJournalFile::new(native, facts, FIRMWARE_STATE)
                .map_or(Status::Off, |file| activation::boot_status(&mut SuiteCardJournal::preserve(file)))
        }).unwrap_or(Status::Off)
    }

    /// The selected book's raw digest, and the newest record of it on the
    /// card with the resume intent that names it: the pass's `Newest`. Read
    /// before the radio, as the flash fence refuses NVS meanwhile. None: no
    /// book is selected, so there is nothing to sync.
    #[inline(never)]
    pub fn hub_book(&mut self, board: &mut Board<'_>) -> Option<(Hash, Option<Newest>)> {
        let Self { nvs, card, facts } = self;
        with_state_parts(board, nvs, card, facts, |store| {
            let Load::Loaded(selected) = SelectedBookStore::new(store).load() else { return None };
            let mut record = Progress::default();
            let loaded = ExternalProgressStore::new(store, Some(&selected.digest)).load(&mut record);
            let resume = match SleepResumeStore::new(store).load() { Load::Loaded(intent) => Some(intent), _ => None };
            Some((selected.digest, (loaded == Load::Loaded(())).then(|| Newest::new(record, resume))))
        })
    }

    /// The selected state's own facts, for the pass's record files.
    pub fn hub_facts(&mut self) -> &mut StateFacts {
        &mut self.facts
    }

    /// Open the journal's credentials with the sealing key, decrypting in
    /// place (`activation::open_journal`), and capture the exact `(suite,
    /// min_suite)` from the same `NHJ1` slot read (zero TOCTOU, fails closed
    /// on missing/unreadable metadata). Call before the radio starts: the
    /// flash fence refuses NVS meanwhile.
    #[inline(never)]
    pub fn hub_credentials_with_suite(
        &mut self, board: &mut Board<'_>, suite: &mut Option<JournalSuite>,
    ) -> Result<DeviceCredentials, Unopened> {
        *suite = None;
        let Self { nvs, facts, .. } = self;
        nvs.with_ports(|_, mut key_port| with_hub_native(board, |native| {
            let file = HubJournalFile::new(native, facts, FIRMWARE_STATE)
                .ok_or(Unopened::Restored(activation::Restored::Unreadable))?;
            let mut journal = SuiteCardJournal::preserve(file);
            let creds = activation::open_journal(
                &mut journal,
                &mut NvsSealingKey(NvsHubKeyBackend::new(&mut key_port)),
            )?;
            let loaded = journal.loaded_suite
                .ok_or(Unopened::Restored(activation::Restored::Unreadable))?;
            *suite = Some(loaded);
            Ok(creds)
        }).unwrap_or(Err(Unopened::Restored(activation::Restored::Unreadable))))
    }

    /// Open the journal's credentials with the sealing key, decrypting in
    /// place (`activation::open_journal`). Call before the radio starts: the
    /// flash fence refuses NVS meanwhile. Out of line for the same stack
    /// reason as `hub_status`.
    #[inline(never)]
    pub fn hub_credentials(&mut self, board: &mut Board<'_>) -> Result<DeviceCredentials, Unopened> {
        let mut ignored = None;
        self.hub_credentials_with_suite(board, &mut ignored)
    }

    /// The saved setup with its origin, for `HUBSTATE` on the Update page. Call
    /// before the radio starts, as `hub_credentials`.
    #[cfg(feature = "dev-usb")]
    #[inline(never)]
    pub fn saved_hub(&mut self, board: &mut Board<'_>) -> Option<newt_sdk_heap::Fixed<SavedHub>> {
        let mut scratch = newt_sdk_heap::Fixed::try_new_with(Scratch::new)?;
        let Self { nvs, facts, .. } = self;
        let saved = nvs.with_ports(|_, mut key| with_hub_native(board, |native| {
            let file = HubJournalFile::new(native, facts, FIRMWARE_STATE)?;
            Some(SavedHub::open(SuiteCardJournal::preserve(file), NvsSealingKey(NvsHubKeyBackend::new(&mut key)), &mut scratch))
        })).flatten();
        newt_sdk_heap::Fixed::try_new(saved.unwrap_or(SavedHub::UNREADABLE))
    }

    /// Virtual X3 only: when the card holds the provisioning trigger, write
    /// the 32-byte synthetic sealing key it carries to NVS and delete it.
    /// The host writes the matching Active journal for the HTTPS trial.
    /// Borrowed C path open, so a boot
    /// without the trigger adds no path copy to the measured stack.
    #[cfg(feature = "sim-hub-provision")]
    #[inline(never)]
    pub fn hub_sim_key(&mut self, board: &mut Board<'_>, log: &mut impl core::fmt::Write) -> Option<activation::Saved> {
        use activation::{KeyChange, KeyRead, SealingKey};
        use newt_native_storage::{Native, Open};
        let mut key = zeroize::Zeroizing::new([0; 32]);
        with_card_port(board, &mut self.card, |native| {
            let fd = native.open_cstr(c"/newt-sd/Newt/State/newt-hub-sim.provision", Open::ReadNonblock).ok()?;
            let read = native.read(fd, &mut key[..]);
            let _ = native.close(fd);
            native.unlink("/newt-sd/Newt/State/newt-hub-sim.provision").ok()?;
            (read == Ok(32)).then_some(())
        })?;
        let Self { nvs, .. } = self;
        nvs.with_ports(|_, mut key_port| {
            let mut port = NvsSealingKey(NvsHubKeyBackend::new(&mut key_port));
            let Ok(permit) = KeyChange::for_empty_key(&mut port) else {
                if port.read(&mut key) == KeyRead::Present {
                    let _ = writeln!(log, "Newt Hub sim: sealing key already present");
                }
                return None;
            };
            Some(port.create(permit, &key))
        })
    }
}

#[cfg(feature = "sim-hub-provision")]
#[path = "hub_sim_write.rs"]
mod sim_write;

#[path = "hub_bootstrap_card.rs"]
mod bootstrap_card;
pub(crate) use bootstrap_card::{PendingAdd, Write as BootstrapWrite, adopt_enrollment_on_file, local_roster};
