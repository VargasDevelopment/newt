// SPDX-License-Identifier: MIT
//! The Hub sealing key's NVS backend: namespace `newt_hub`, one 32-byte
//! blob. Like NvsWifiKeyBackend it refuses every other namespace, key or
//! size, so the Hub path can never read or erase the Wi-Fi key.
#![forbid(unsafe_code)]
use crate::nvs::{Native, NvsBlobBackend};
use newt_core::{durable::{Backend, BlobRead, DurableWrite, StorageOpen},
    wifi_network_store::workflow::KeyBackend};
use newt_native_storage::hub_store::{KEY_NAME, KEY_NAMESPACE};
const KEY_BYTES: usize = 32;

pub struct NvsHubKeyBackend<'a, N: Native> {
    backend: NvsBlobBackend<'a, N>,
    readonly: bool,
}
impl<'a, N: Native> NvsHubKeyBackend<'a, N> {
    pub fn new(native: &'a mut N) -> Self { Self { backend: NvsBlobBackend::new(native), readonly: true } }
}
impl<N: Native> Backend for NvsHubKeyBackend<'_, N> {
    fn begin(&mut self, namespace: &str, readonly: bool) -> StorageOpen {
        if namespace != KEY_NAMESPACE { return StorageOpen::Failed; }
        self.readonly = readonly;
        self.backend.begin(KEY_NAMESPACE, readonly)
    }
    fn end(&mut self) { self.backend.end(); self.readonly = true; }
    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead {
        if key != KEY_NAME || output.len() != KEY_BYTES { return BlobRead::Failed; }
        self.backend.read_blob(key, output)
    }
    fn put_bytes(&mut self, permit: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        if self.readonly || key != KEY_NAME || bytes.len() != KEY_BYTES { return 0; }
        self.backend.put_bytes(permit, key, bytes)
    }
    fn readback_durable(&self) -> bool { self.backend.readback_durable() }
}
impl<N: Native> KeyBackend for NvsHubKeyBackend<'_, N> {
    fn backend(&mut self) -> &mut dyn Backend { self }
    fn erase_key(&mut self) -> bool { !self.readonly && self.backend.erase_key(KEY_NAME) }
}

/// The Settings boot reads only this public hint. Credential operations
/// independently authenticate the SD journal in the dedicated sync boot.
#[derive(Clone, Copy)]
pub(crate) struct PublicIdentity {
    pub collection: [u8; 32],
    pub device: [u8; 16],
}

const IDENTITY: &str = "public_id";
const IDENTITY_BYTES: usize = 48;

pub(crate) fn public_identity(native: &mut impl Native) -> Option<PublicIdentity> {
    let mut store = NvsBlobBackend::new(native);
    if store.begin(KEY_NAMESPACE, true) != StorageOpen::Opened { return None; }
    let mut bytes = [0; IDENTITY_BYTES];
    let read = store.read_blob(IDENTITY, &mut bytes);
    store.end();
    let (collection, device) = bytes.split_first_chunk::<32>()?;
    let device = *device.first_chunk::<16>()?;
    (read == BlobRead::Present(IDENTITY_BYTES) && *collection != [0; 32] && device != [0; 16])
        .then_some(PublicIdentity { collection: *collection, device })
}

pub(crate) fn save_public_identity(native: &mut impl Native, identity: &PublicIdentity) -> bool {
    use newt_core::durable::{Commit, commit_bytes};
    let mut store = NvsBlobBackend::new(native);
    if store.begin(KEY_NAMESPACE, false) != StorageOpen::Opened { return false; }
    let mut bytes = [0; IDENTITY_BYTES];
    bytes[..32].copy_from_slice(&identity.collection);
    bytes[32..].copy_from_slice(&identity.device);
    let saved = commit_bytes(&mut store, IDENTITY, &bytes, &mut [0; IDENTITY_BYTES]) == Commit::Saved;
    store.end();
    saved
}

pub(crate) fn clear_public_identity(native: &mut impl Native) -> bool {
    let mut store = NvsBlobBackend::new(native);
    match store.begin(KEY_NAMESPACE, false) {
        StorageOpen::Missing => true,
        StorageOpen::Opened => {
            let erased = store.erase_key(IDENTITY)
                && store.read_blob(IDENTITY, &mut [0; IDENTITY_BYTES]) == BlobRead::Missing;
            store.end();
            erased
        }
        StorageOpen::Failed | StorageOpen::Damaged => false,
    }
}
