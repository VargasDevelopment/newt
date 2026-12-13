// SPDX-License-Identifier: MIT
//! Frozen reader_exit_metadata.h capture; no storage, allocation or reader loan.
use newt_core::{progress::Locator, progress_store::PeerLocators};
use newt_reader_navigation::{Estimate, Section, TITLE_BYTES};

#[repr(C)]
pub(crate) struct ExitMetadata {
    pub(crate) digest: [u8; 32],
    pub(crate) locator: Locator,
    pub(crate) peers: PeerLocators,
    pub(crate) sequence: u32,
    pub(crate) estimate: Estimate,
    pub(crate) identified: bool,
    pub(crate) estimated: bool,
    pub(crate) mount: u16,
    pub(crate) percent: u8,
    pub(crate) projected: bool,
    labels: [[u8; TITLE_BYTES]; 3],
}
const _: () = assert!(TITLE_BYTES == 96);
const _: () = {
    assert!(core::mem::size_of::<ExitMetadata>() == 392);
    assert!(core::mem::align_of::<ExitMetadata>() == 8);
};
impl ExitMetadata {
    /// An exit allocates this only once its place and destination are saved,
    /// just before capture.
    pub(crate) fn new() -> Self {
        Self { digest: [0; 32], locator: Locator::default(), peers: PeerLocators::default(),
            sequence: 0, estimate: Estimate::default(), identified: false, estimated: false,
            mount: 0, percent: u8::MAX, projected: false, labels: [[0; TITLE_BYTES]; 3] }
    }

    #[inline(never)]
    pub(crate) fn keep_identity<'label>(
        &mut self, digest: &[u8; 32], locator: Locator, sequence: u32, label: Option<&[u8]>,
        peers: &PeerLocators, mut section_at: impl FnMut(Locator) -> Section<'label>,
    ) {
        self.digest = *digest;
        self.locator = locator;
        self.peers = *peers;
        self.sequence = sequence;
        self.estimate = Estimate::default();
        self.estimated = false;
        self.projected = false;
        copy(&mut self.labels[0], label);
        for slot in 0..self.peers.slots.len() {
            if self.peers.present & (1 << slot) != 0 {
                copy(&mut self.labels[slot + 1], Some(section_at(self.peers.slots[slot]).label));
            } else {
                copy(&mut self.labels[slot + 1], None);
            }
        }
        self.identified = true;
    }

    pub(crate) fn keep_estimate(&mut self, estimate: Estimate) {
        self.estimate = estimate;
        self.estimated = true;
    }

    #[inline(never)]
    pub(crate) fn keep_projection(
        &mut self, digest: &[u8; 32], locator: Locator, sequence: u32, label: Option<&[u8]>,
    ) {
        self.digest = *digest;
        self.locator = locator;
        self.peers = PeerLocators::default();
        self.sequence = sequence;
        self.estimate = Estimate::default();
        self.estimated = false;
        self.identified = false;
        self.projected = false;
        copy(&mut self.labels[0], label);
        copy(&mut self.labels[1], None);
        copy(&mut self.labels[2], None);
    }

    /// A stored capture always has a step left: capture sets `identified`, and
    /// publication keeps it only while a step remains.
    pub(crate) fn matches_saved(&self, active: bool, digest: &[u8; 32], locator: Locator, sequence: u32) -> bool {
        active
            && self.digest == *digest
            && self.locator == locator
            && self.sequence == sequence
    }

    /// Run remaining optional exit metadata writes (progress estimate first,
    /// then chapter identity). Retires each flag on success or non-cancelled
    /// refusal so storage errors do not spin; returns true iff unwritten work
    /// remains due to cancellation.
    pub(crate) fn publish_steps<C>(
        &mut self,
        ctx: &mut C,
        stop: &dyn Fn() -> bool,
        mut save_estimate: impl FnMut(&mut C, &[u8; 32], Estimate, &dyn Fn() -> bool) -> bool,
        mut save_identity: impl FnMut(&mut C, &Self, &dyn Fn() -> bool) -> bool,
    ) -> bool {
        if self.estimated && !stop() {
            let saved = save_estimate(ctx, &self.digest, self.estimate, stop);
            if saved || !stop() {
                self.estimated = false;
            }
        }
        if self.identified && !stop() {
            let saved = save_identity(ctx, self, stop);
            if saved || !stop() {
                self.identified = false;
            }
        }
        self.estimated || self.identified
    }

    /// Only the captured locator/peers can answer; all other labels are misses.
    pub(crate) fn section_at(&self, locator: Locator) -> Section<'_> {
        let label = if locator == self.locator {
            Some(&self.labels[0])
        } else {
            self.peers.slots.iter().enumerate().find_map(|(slot, peer)| {
                (self.peers.present & (1 << slot) != 0 && *peer == locator)
                    .then_some(&self.labels[slot + 1])
            })
        };
        Section { label: label.map_or(b"".as_slice(), |label| {
            &label[..label.iter().position(|&byte| byte == 0).unwrap_or(label.len())]
        }), ..Section::default() }
    }
}

fn copy(to: &mut [u8; TITLE_BYTES], label: Option<&[u8]>) {
    to.fill(0);
    if let Some(label) = label {
        let bytes = label.iter().position(|&byte| byte == 0).unwrap_or(label.len()).min(TITLE_BYTES);
        // A full buffer stays oversized for the strict <96-byte record check.
        to[..bytes].copy_from_slice(&label[..bytes]);
    }
}
