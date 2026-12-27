// SPDX-License-Identifier: MIT
//! Card and NVS transactions for first-Newt setup. All writes happen while
//! the Wi-Fi flash fence is clear.
use super::*;
use crate::{hub_keys::{self, PublicIdentity}, update_runtime::FlashFence};
use activation::{Activation, KeyRead, Outcome, Radio, Refusal, SealingKey, ACTIVATION_BYTES};
use newt_core::hub_roster_state::{self as roster, Change, Read, Role, Roster};
use newt_core::{hub_slots::{Saved, SECTOR}, hub_wire::Wire};
use newt_hub_protocol::crypto::{NetworkEntropy, TryCryptoRng};
use newt_native_storage::{
    hub_forget::{self, Off, Warned},
    hub_records::RecordFile,
    hub_setup,
    hub_store::{JournalSuite, SuiteCardJournal},
    hub_wire::HubWire,
};
use zeroize::Zeroizing;

pub(crate) enum Write<'a> {
    Stage(&'a DeviceCredentials, JournalSuite),
    StageJoin(&'a DeviceCredentials),
    RefreshJoin { previous: &'a [u8; 16], replacement: [u8; 16] },
    RestartPending { attempt: &'a Hash, previous: &'a [u8; 16], replacement: [u8; 16] },
    PinJoin { grant: &'a [u8; 16], checkpoint: newt_hub_protocol::roster::Checkpoint, attempt: Hash },
    Enroll { checkpoint: newt_hub_protocol::roster::Checkpoint, attempt: Hash, core: Hash,
        keys: newt_hub_protocol::device::credentials::CollectionKeys, suite: JournalSuite },
    Activate { grant: &'a [u8; 16], confirmed: &'a Hash },
    Epoch(newt_hub_protocol::device::pairing::EpochKeys, JournalSuite),
}

struct Stopped<'a>(&'a dyn FlashFence);
impl Radio for Stopped<'_> {
    fn fenced(&mut self) -> bool { !self.0.flash_fenced_for_wifi() }
}

pub(crate) enum PendingAdd {
    None,
    Staged(usize),
    Kept,
}

impl State {
    #[inline(never)]
    pub(crate) fn forget_sync(
        &mut self, board: &mut Board<'_>, sdk: &dyn FlashFence, scratch: &mut [u8],
    ) -> bool {
        if sdk.flash_fenced_for_wifi() { return false; }
        let warned = Warned;
        if let Ok(off) = self.forgotten(board) {
            return self.finish_forget(board, scratch, off, &warned);
        }
        if !crate::hub_bootstrap::cutover::finish_before_forget(self, board, scratch) {
            return false;
        }
        let Some(work) = scratch.first_chunk_mut::<ACTIVATION_BYTES>() else { return false; };
        let Self { nvs, facts, .. } = self;
        let off = with_hub_native(board, |native| nvs.with_ports(|_, mut key| {
            let journal = HubJournalFile::new(native, facts, FIRMWARE_STATE)?;
            let (mut activation, _) = Activation::restore_in(
                SuiteCardJournal::preserve(journal), NvsSealingKey(NvsHubKeyBackend::new(&mut key)), work,
            );
            let (report, off) = hub_forget::journal(&mut activation, &mut Stopped(sdk), &warned).ok()?;
            if report.verified() { off } else { None }
        })).flatten();
        off.is_some_and(|off| self.finish_forget(board, scratch, off, &warned))
    }

    fn finish_forget(&mut self, board: &mut Board<'_>, scratch: &mut [u8], off: Off, warned: &Warned) -> bool {
        self.nvs.with_ports(|_, mut public| hub_keys::clear_public_identity(&mut public))
            && self.clear_forgotten(board, scratch, off, Some(warned))
    }

    pub(crate) fn save_public_identity(
        &mut self, sdk: &dyn FlashFence, credentials: &DeviceCredentials, collection: Hash,
    ) -> bool {
        !sdk.flash_fenced_for_wifi() && self.nvs.with_ports(|_, mut public| {
            hub_keys::save_public_identity(&mut public, &PublicIdentity { collection, device: credentials.device })
        })
    }

    #[inline(never)]
    pub(crate) fn restore_public_identity(
        &mut self, board: &mut Board<'_>, sdk: &dyn FlashFence, scratch: &mut [u8],
    ) -> bool {
        if sdk.flash_fenced_for_wifi() || self.hub_status(board) != (Status::Active { enabled: true }) {
            return false;
        }
        let Ok(credentials) = self.hub_credentials(board) else { return false; };
        let collection = credentials.checkpoint.collection;
        let role = self.with_roster(board, &collection, scratch, |file, stored, work| {
            let Roster::Known(chain) = stored.roster() else { return None; };
            let newest = roster::piece::<_, HubWire>(file, &stored, roster::Piece::Newest, work)?;
            HubWire.device_tag(newest, &credentials.device)?;
            Some(chain.role())
        });
        match role {
            Some(Role::Joining) if !self.finish_enrollment(board, &collection, scratch) => return false,
            Some(Role::None | Role::Staged | Role::Joining | Role::Kept) => {}
            _ => return false,
        }
        self.save_public_identity(sdk, &credentials, collection)
    }

    /// The earlier Forget may have turned everything off before its SD
    /// cleanup finished. A replacement card or an unreadable key never
    /// gives authority to erase another setup's records.
    pub(crate) fn clean_before_setup(&mut self, board: &mut Board<'_>, scratch: &mut [u8]) -> Result<(), Refusal> {
        let off = self.forgotten(board)?;
        // Off has no collection to resume. Clear its cutover before staging
        // replacement credentials, along with the old roster and places.
        if self.clear_forgotten(board, scratch, off, None) { Ok(()) } else { Err(Refusal::Uncertain) }
    }

    #[inline(never)]
    fn forgotten(&mut self, board: &mut Board<'_>) -> Result<Off, Refusal> {
        let Self { nvs, facts, .. } = self;
        with_hub_native(board, |native| nvs.with_ports(|_, mut key| {
            let journal = HubJournalFile::new(native, facts, FIRMWARE_STATE).ok_or(Refusal::Uncertain)?;
            let mut key = NvsSealingKey(NvsHubKeyBackend::new(&mut key));
            if key.read(&mut Zeroizing::new([0; 32])) != KeyRead::Missing {
                return Err(Refusal::WarnSoleAuthority);
            }
            Off::read(&mut SuiteCardJournal::preserve(journal)).ok_or(Refusal::Uncertain)
        })).unwrap_or(Err(Refusal::Uncertain))
    }

    fn clear_forgotten(
        &mut self, board: &mut Board<'_>, scratch: &mut [u8], off: Off, warned: Option<&Warned>,
    ) -> bool {
        let Some((part, rest)) = scratch.split_first_chunk_mut::<{ roster::PART }>() else { return false; };
        let Some(sector) = rest.first_chunk_mut::<SECTOR>() else { return false; };
        let mut work = roster::Work { part, sector };
        let cleared = board.with_reader_io(|_, io| hub_forget::books(&off, &mut io.port(), FIRMWARE_STATE));
        if !matches!(cleared, Ok(Ok(()))) || newt_native_io::close_lost() { return false; }
        with_hub_native(board, |native| {
            if !clear_cutover(native) { return false; }
            let Some(mut file) = RecordFile::roster(native, &mut self.facts, FIRMWARE_STATE) else { return false; };
            let read = roster::read(&mut file, &HubWire, &[0; 32], &mut work);
            if matches!(&read, Read::Roster(stored) if *stored.roster() == Roster::Empty) { return true; }
            let Some(forget) = hub_forget::roster(off, read, warned) else { return false; };
            roster::forget::<_, HubWire>(&mut file, &forget, work.sector) == Saved::Saved(())
        }).unwrap_or(false)
    }

    pub(crate) fn cutover<R>(&mut self, board: &mut Board<'_>,
        f: impl FnOnce(&mut RecordFile<'_, OsNative<'_>>) -> Option<R>,
    ) -> Option<R> {
        let mut f = Some(f);
        let mut out = None;
        self.cutover_dyn(board, &mut |file| {
            if let Some(f) = f.take() {
                out = f(file);
            }
        });
        out
    }

    #[inline(never)]
    fn cutover_dyn(&mut self, board: &mut Board<'_>, f: &mut dyn FnMut(&mut RecordFile<'_, OsNative<'_>>)) {
        with_hub_native(board, |native| {
            if let Some(mut file) = RecordFile::cutover(native, &mut self.facts, FIRMWARE_STATE) {
                f(&mut file);
            }
        });
    }

    pub(crate) fn cutover_finished(&mut self, board: &mut Board<'_>) -> bool {
        with_hub_native(board, |native| clear_cutover(native)).unwrap_or(false)
    }

    pub(crate) fn cutover_key(&mut self, sdk: &dyn FlashFence) -> Option<Zeroizing<Hash>> {
        if sdk.flash_fenced_for_wifi() { return None; }
        self.nvs.with_ports(|_, mut port| {
            let mut bytes = Zeroizing::new([0; 32]);
            (NvsSealingKey(NvsHubKeyBackend::new(&mut port)).read(&mut bytes) == KeyRead::Present).then_some(bytes)
        })
    }

    #[inline(never)]
    pub(crate) fn main_checkpoint(
        &mut self, board: &mut Board<'_>, credentials: &DeviceCredentials, scratch: &mut [u8],
    ) -> Option<newt_hub_protocol::roster::Checkpoint> {
        let (part, rest) = scratch.split_first_chunk_mut::<{ roster::PART }>()?;
        let sector = rest.first_chunk_mut::<SECTOR>()?;
        let mut work = roster::Work { part, sector };
        with_hub_native(board, |native| {
            main_checkpoint(native, &mut self.facts, credentials, &mut work)
        }).flatten()
    }

    pub(crate) fn setup_card<'a>(&mut self, board: &mut Board<'_>, scratch: &'a mut Zeroizing<[u8; hub_setup::MAX_BYTES + 1]>)
        -> Result<hub_setup::Setup<'a>, hub_setup::ReadError>
    {
        with_card_port(board, &mut self.card, |native| hub_setup::read_card(native, scratch))
    }

    pub(crate) fn load_enrollment_request(
        &mut self, board: &mut Board<'_>, request: &mut [u8], scratch: &mut [u8],
    ) -> Option<usize> {
        let sector = scratch.first_chunk_mut::<SECTOR>()?;
        with_hub_native(board, |native| {
            newt_native_storage::hub_enrollment::load(native, &mut self.facts, FIRMWARE_STATE, request, sector)
        }).flatten().filter(|_| !newt_native_io::close_lost())
    }

    pub(crate) fn save_enrollment_request(
        &mut self, board: &mut Board<'_>, sdk: &dyn FlashFence, request: &[u8], scratch: &mut [u8],
    ) -> bool {
        if sdk.flash_fenced_for_wifi() { return false; }
        let Some(sector) = scratch.first_chunk_mut::<SECTOR>() else { return false; };
        with_hub_native(board, |native| {
            newt_native_storage::hub_enrollment::save(native, &mut self.facts, FIRMWARE_STATE, request, sector)
        }).unwrap_or(false) && !newt_native_io::close_lost()
    }

    pub(crate) fn remove_setup_card(&mut self, board: &mut Board<'_>, used: &Hash) -> bool {
        with_card_port(board, &mut self.card, |native| hub_setup::remove_card(native, used))
    }

    pub(crate) fn load_bootstrap_with_suite(
        &mut self, board: &mut Board<'_>, scratch: &mut [u8; ACTIVATION_BYTES],
        suite: &mut Option<JournalSuite>,
    ) -> Option<DeviceCredentials> {
        self.load_setup_identity_with_suite(board, scratch, Status::Bootstrap, Some(suite))
    }

    pub(crate) fn load_setup_identity(
        &mut self, board: &mut Board<'_>, scratch: &mut [u8; ACTIVATION_BYTES], status: Status,
    ) -> Option<DeviceCredentials> {
        self.load_setup_identity_with_suite(board, scratch, status, None)
    }

    #[inline(never)]
    fn load_setup_identity_with_suite(
        &mut self, board: &mut Board<'_>, scratch: &mut [u8; ACTIVATION_BYTES], status: Status,
        mut suite: Option<&mut Option<JournalSuite>>,
    ) -> Option<DeviceCredentials> {
        if let Some(slot) = suite.as_deref_mut() { *slot = None; }
        let Self { nvs, facts, .. } = self;
        with_hub_native(board, |native| nvs.with_ports(|_, mut port| {
            let file = HubJournalFile::new(native, facts, FIRMWARE_STATE)?;
            let (mut activation, _) = Activation::restore_in(
                SuiteCardJournal::preserve(file),
                NvsSealingKey(NvsHubKeyBackend::new(&mut port)),
                scratch,
            );
            let creds = match status {
                Status::Bootstrap => activation.open_bootstrap().ok()?,
                Status::Joining => activation.open_joining().ok()?,
                _ => return None,
            };
            if let Some(slot) = suite {
                let (journal, _) = activation.into_parts();
                *slot = Some(journal.loaded_suite?);
            }
            Some(creds)
        })).flatten()
    }

    #[inline(never)]
    pub(crate) fn write_bootstrap(
        &mut self, board: &mut Board<'_>, sdk: &dyn FlashFence, scratch: &mut [u8; ACTIVATION_BYTES],
        entropy: &mut NetworkEntropy<impl TryCryptoRng>, write: Write<'_>,
    ) -> Outcome {
        let Self { nvs, facts, .. } = self;
        with_hub_native(board, |native| nvs.with_ports(|_, mut port| {
            let Some(file) = HubJournalFile::new(native, facts, FIRMWARE_STATE) else { return Refusal::Uncertain.into() };
            let mut radio = Stopped(sdk);
            let journal = match &write {
                Write::Stage(_, suite) | Write::Enroll { suite, .. } | Write::Epoch(_, suite) => {
                    SuiteCardJournal::new(file, *suite)
                }
                _ => SuiteCardJournal::preserve(file),
            };
            let (mut activation, _) =
                Activation::restore_in(journal, NvsSealingKey(NvsHubKeyBackend::new(&mut port)), scratch);
            match write {
                Write::Stage(credentials, _) => activation.begin_bootstrap(&mut radio, entropy, credentials),
                Write::Enroll { checkpoint, attempt, core, keys, .. } =>
                    activation.activate(&mut radio, entropy, attempt, core, checkpoint, keys),
                Write::Epoch(keys, _) => activation.adopt_epoch(&mut radio, entropy, keys),
                Write::StageJoin(credentials) => activation.begin_joining(&mut radio, entropy, credentials),
                Write::RefreshJoin { previous, replacement } =>
                    activation.refresh_joining(&mut radio, entropy, previous, replacement),
                Write::RestartPending { attempt, previous, replacement } =>
                    activation.restart_pending(&mut radio, entropy, attempt, previous, replacement),
                Write::PinJoin { grant, checkpoint, attempt } =>
                    activation.pin_joining(&mut radio, entropy, grant, checkpoint, attempt),
                Write::Activate { grant, confirmed } =>
                    activation.activate_bootstrap(&mut radio, entropy, grant, confirmed),
            }
        })).unwrap_or_else(|| Refusal::Uncertain.into())
    }

    #[inline(never)]
    pub(crate) fn roster_at_checkpoint(
        &mut self, board: &mut Board<'_>, at: &newt_hub_protocol::roster::Checkpoint, scratch: &mut [u8],
    ) -> bool {
        self.with_roster(board, &at.collection, scratch, |_, stored, _| {
            let Roster::Known(chain) = stored.roster() else { return None };
            (chain.role() == Role::None && chain.epoch() == at.epoch
                && u64::from(chain.version()) == at.version && chain.head() == &at.head).then_some(())
        }).is_some()
    }

    #[inline(never)]
    pub(crate) fn save_epoch(
        &mut self, board: &mut Board<'_>, sdk: &dyn FlashFence, scratch: &mut [u8],
        entropy: &mut NetworkEntropy<impl TryCryptoRng>,
        keys: newt_hub_protocol::device::pairing::EpochKeys,
        suite: JournalSuite,
    ) -> Outcome {
        let at = keys.checkpoint();
        let holds = self.roster_at_checkpoint(board, &at, scratch);
        let Some(scratch) = scratch.first_chunk_mut::<ACTIVATION_BYTES>() else { return Refusal::Uncertain.into() };
        if !holds || newt_native_io::close_lost() {
            return Refusal::Uncertain.into();
        }
        self.write_bootstrap(board, sdk, scratch, entropy, Write::Epoch(keys, suite))
    }

    pub(crate) fn main_head(
        &mut self, board: &mut Board<'_>, checkpoint: &newt_hub_protocol::roster::Checkpoint,
        output: &mut [u8], scratch: &mut [u8],
    ) -> Option<usize> {
        self.with_roster(board, &checkpoint.collection, scratch, |file, stored, work| {
            let Roster::Known(chain) = stored.roster() else { return None; };
            if chain.head() != &checkpoint.head || u64::from(chain.version()) != checkpoint.version {
                return None;
            }
            let head = roster::piece::<_, HubWire>(file, &stored, roster::Piece::Newest, work)?;
            output.get_mut(..head.len())?.copy_from_slice(head);
            Some(head.len())
        })
    }

    pub(crate) fn stage_join(
        &mut self, board: &mut Board<'_>, collection: &Hash, transcript: &[u8], scratch: &mut [u8],
    ) -> bool {
        self.with_roster(board, collection, scratch, |file, mut stored, work| {
            use newt_core::hub_scope::{self, Pairing};

            if roster::piece::<_, HubWire>(file, &stored, roster::Piece::Staged, work) == Some(transcript) {
                return Some(());
            }
            // The journal is still Joining. A cut before PinJoin can leave
            // the old transcript on the roster, but no proof authorised it.
            if let Pairing::Clear(change) = hub_scope::pairing(None, stored.roster(), None) {
                stored = save(file, &stored, &change, collection, work)?;
            }
            let change = Change::join(&HubWire, stored.roster(), transcript)?;
            save(file, &stored, &change, collection, work).map(|_| ())
        }).is_some()
    }

    pub(crate) fn resume_join(
        &mut self, board: &mut Board<'_>, collection: &Hash, attempt: &Hash, output: &mut [u8], scratch: &mut [u8],
    ) -> Option<usize> {
        self.with_roster(board, collection, scratch, |file, stored, work| {
            use newt_core::hub_scope::{self, Pairing};

            let transcript = roster::piece::<_, HubWire>(file, &stored, roster::Piece::Staged, work)?;
            let held = newt_hub_protocol::crypto::sha256(transcript);
            if !matches!(hub_scope::pairing(Some(attempt), stored.roster(), Some(&held)), Pairing::Continue) {
                return None;
            }
            output.get_mut(..transcript.len())?.copy_from_slice(transcript);
            Some(transcript.len())
        })
    }

    /// The roster's add role, without copying out the add's successor or wrap.
    pub(crate) fn add_role(&mut self, board: &mut Board<'_>, collection: &Hash, scratch: &mut [u8]) -> Option<Role> {
        self.with_roster(board, collection, scratch, |_, stored, _| match stored.roster() {
            Roster::Known(chain) => Some(chain.role()),
            _ => None,
        })
    }

    pub(crate) fn staged_add(
        &mut self, board: &mut Board<'_>, collection: &Hash, signed: &mut [u8], wrap: &mut [u8],
        scratch: &mut [u8],
    ) -> Option<PendingAdd> {
        self.with_roster(board, collection, scratch, |file, stored, work| {
            let Roster::Known(chain) = stored.roster() else { return None; };
            let kept = match chain.role() {
                Role::None => return Some(PendingAdd::None),
                Role::Staged => false,
                Role::Kept => true,
                Role::Frozen | Role::Joining => return None,
            };
            let successor = roster::piece::<_, HubWire>(file, &stored, roster::Piece::Staged, work)?;
            let size = successor.len();
            signed.get_mut(..size)?.copy_from_slice(successor);
            let saved_wrap = roster::piece::<_, HubWire>(file, &stored, roster::Piece::Wrap(0), work)?;
            wrap.get_mut(..saved_wrap.len())?.copy_from_slice(saved_wrap);
            Some(if kept { PendingAdd::Kept } else { PendingAdd::Staged(size) })
        })
    }

    pub(crate) fn adopt_enrollment(
        &mut self, board: &mut Board<'_>, collection: &Hash, genesis: Option<&[u8]>,
        first: u8, heads: &[Hash], body: &[u8], epoch_start: u8, scratch: &mut [u8],
    ) -> bool {
        self.with_roster(board, collection, scratch, |file, stored, work| {
            adopt_enrollment_on_file(file, stored, work, collection, genesis, first, heads, body, epoch_start)
                .then_some(())
        }).is_some()
    }

    pub(crate) fn finish_enrollment(&mut self, board: &mut Board<'_>, collection: &Hash, scratch: &mut [u8]) -> bool {
        self.with_roster(board, collection, scratch, |file, stored, work| {
            let Roster::Known(_) = stored.roster() else { return None; };
            if let Some(change) = Change::settle(stored.roster()) {
                save(file, &stored, &change, collection, work)?;
            }
            Some(())
        }).is_some()
    }

    fn with_roster<T>(
        &mut self, board: &mut Board<'_>, collection: &Hash, scratch: &mut [u8],
        work: impl FnOnce(&mut RecordFile<'_, OsNative<'_>>, roster::Stored, &mut roster::Work<'_>) -> Option<T>,
    ) -> Option<T> {
        let mut work = Some(work);
        let mut out = None;
        self.with_roster_dyn(board, collection, scratch, &mut |file, stored, buffers| {
            if let Some(work) = work.take() {
                out = work(file, stored, buffers);
            }
        });
        out
    }

    #[inline(never)]
    fn with_roster_dyn(
        &mut self, board: &mut Board<'_>, collection: &Hash, scratch: &mut [u8],
        work: &mut dyn FnMut(&mut RecordFile<'_, OsNative<'_>>, roster::Stored, &mut roster::Work<'_>),
    ) {
        let Some((part, rest)) = scratch.split_first_chunk_mut::<{ roster::PART }>() else { return };
        let Some(sector) = rest.first_chunk_mut::<SECTOR>() else { return };
        let mut buffers = roster::Work { part, sector };
        let _ = with_hub_native(board, |native| {
            let Some(mut file) = RecordFile::roster(native, &mut self.facts, FIRMWARE_STATE) else { return };
            let Read::Roster(stored) = roster::read(&mut file, &HubWire, collection, &mut buffers) else {
                return;
            };
            work(&mut file, stored, &mut buffers);
        });
    }

    #[inline(never)]
    pub(crate) fn read_bootstrap_roster(
        &mut self, board: &mut Board<'_>, output: &mut [u8], collection: &Hash,
        scratch: &mut [u8],
    ) -> Option<usize> {
        self.with_roster(board, collection, scratch, |file, stored, work| {
            let Roster::Known(chain) = stored.roster() else { return None };
            if chain.head() != collection || chain.version() != 0 || chain.role() != Role::None { return None; }
            let bytes = roster::piece::<_, HubWire>(file, &stored, roster::Piece::Newest, work)?;
            let len = bytes.len();
            output.get_mut(..len)?.copy_from_slice(bytes);
            Some(len)
        })
    }

    #[inline(never)]
    pub(crate) fn save_bootstrap_roster(
        &mut self, board: &mut Board<'_>, genesis: &[u8], collection: &Hash,
        scratch: &mut [u8],
    ) -> bool {
        self.with_roster(board, collection, scratch, |file, stored, work| {
            if let Roster::Known(chain) = stored.roster() {
                return (chain.head() == collection && chain.version() == 0 && chain.role() == Role::None)
                    .then_some(());
            }
            let change = Change::begin(&HubWire, stored.roster(), genesis)?;
            save(file, &stored, &change, collection, work).map(|_| ())
        }).is_some()
    }
}

#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "shared roster enrollment adoption")]
pub(crate) fn adopt_enrollment_on_file(
    file: &mut RecordFile<'_, OsNative<'_>>, mut stored: roster::Stored, work: &mut roster::Work<'_>,
    collection: &Hash, genesis: Option<&[u8]>, first: u8, heads: &[Hash], body: &[u8],
    epoch_start: u8,
) -> bool {
    if !matches!(stored.roster(), Roster::Known(_)) {
        let Some(genesis) = genesis else { return false; };
        let Some(change) = Change::begin(&HubWire, stored.roster(), genesis) else { return false; };
        let Some(next) = save(file, &stored, &change, collection, work) else { return false; };
        stored = next;
    }
    let Roster::Known(chain) = stored.roster() else { return false; };
    let Some(after) = usize::from(chain.version()).checked_sub(usize::from(first)) else { return false; };
    if after > heads.len() || (after != 0 && chain.head() != &heads[after - 1]) {
        return false;
    }
    if let Some(remaining) = heads.get(after..) && !remaining.is_empty() {
        let change = if epoch_start != 0 {
            Change::enroll_rotated(&HubWire, stored.roster(), remaining, body, epoch_start)
        } else {
            Change::adopt(&HubWire, stored.roster(), remaining, body)
        };
        let Some(change) = change else { return false; };
        if save(file, &stored, &change, collection, work).is_none() { return false; }
    } else if epoch_start != 0 && epoch_start != chain.epoch_start() {
        return false;
    }
    true
}

fn save(
    file: &mut RecordFile<'_, OsNative<'_>>, stored: &roster::Stored, change: &Change<'_>,
    collection: &Hash, work: &mut roster::Work<'_>,
) -> Option<roster::Stored> {
    let Saved::Saved(wrote) = roster::save::<_, HubWire>(file, stored, change, work.sector) else { return None; };
    let Read::Roster(new) = roster::read(file, &HubWire, collection, work) else { return None; };
    new.holds(wrote).then_some(new)
}

pub(crate) fn main_checkpoint(
    native: &mut impl newt_native_storage::Native, facts: &mut StateFacts,
    credentials: &DeviceCredentials, work: &mut roster::Work<'_>,
) -> Option<newt_hub_protocol::roster::Checkpoint> {
    credentials.keys.as_ref()?;
    let (chain, newest) = local_roster(native, facts, &credentials.checkpoint.collection, work)?;
    if !matches!(chain.role(), Role::None | Role::Staged | Role::Kept)
        || chain.epoch() != credentials.checkpoint.epoch
        || HubWire.authority(newest)? != credentials.device
    {
        return None;
    }
    Some(newt_hub_protocol::roster::Checkpoint {
        collection: *chain.collection(), head: *chain.head(), version: u64::from(chain.version()), epoch: chain.epoch(),
    })
}

pub(crate) fn local_roster<'a>(
    native: &mut impl newt_native_storage::Native, facts: &mut StateFacts,
    collection: &Hash, work: &'a mut roster::Work<'_>,
) -> Option<(roster::Chain, &'a [u8])> {
    let mut file = RecordFile::roster(native, facts, FIRMWARE_STATE)?;
    let Read::Roster(stored) = roster::read(&mut file, &HubWire, collection, work)
        else { return None; };
    let Roster::Known(chain) = *stored.roster() else { return None; };
    let newest = roster::piece::<_, HubWire>(&mut file, &stored, roster::Piece::Newest, work)?;
    Some((chain, newest))
}

fn clear_cutover(native: &mut impl newt_native_storage::Native) -> bool {
    const PATH: &str = "/newt-sd/Newt/State/newt-hub.nhc";
    use newt_native_storage::Error::Missing;
    newt_native_storage::hub_cutover::cleanup_observations(native, FIRMWARE_STATE).is_ok()
        && matches!(native.unlink(PATH), Ok(()) | Err(Missing))
        && matches!(native.stat(PATH, true), Err(Missing))
}
