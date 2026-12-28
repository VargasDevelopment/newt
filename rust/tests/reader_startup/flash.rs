// SPDX-License-Identifier: MIT
//! Synthetic NVS for reader settings and cold startup.
use crate::nvs;
use core::ffi::CStr;
use std::collections::BTreeMap;

#[derive(Clone, Default)]
pub struct Flash {
    pub spaces: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    pub handles: BTreeMap<u32, String>,
    pub free_entries: usize,
    pub fail_commit: bool,
    pub unavailable: bool,
    pub opened: Vec<String>,
}
impl nvs::Native for Flash {
    fn storage_ready(&mut self) -> bool { !self.unavailable }
    fn open(&mut self, name: &CStr, readonly: bool, handle: &mut u32) -> core::result::Result<(), nvs::NativeError> {
        let name = name.to_str().unwrap();
        self.opened.push(name.into());
        if readonly && !self.spaces.contains_key(name) { return Err(nvs::NativeError::NOT_FOUND); }
        self.spaces.entry(name.into()).or_default();
        *handle = self.handles.len() as u32 + 1;
        self.handles.insert(*handle, name.into());
        Ok(())
    }
    fn close(&mut self, handle: u32) { assert!(self.handles.remove(&handle).is_some()); }
    fn get_blob(&mut self, handle: u32, key: &CStr, out: Option<&mut [u8]>, size: &mut usize)
        -> core::result::Result<(), nvs::NativeError> {
        let Some(bytes) = self.spaces[&self.handles[&handle]].get(key.to_str().unwrap())
            else { return Err(nvs::NativeError::NOT_FOUND) };
        if let Some(out) = out {
            assert!(*size >= bytes.len() && out.len() >= bytes.len());
            out[..bytes.len()].copy_from_slice(bytes);
        }
        *size = bytes.len();
        Ok(())
    }
    fn set_blob(&mut self, handle: u32, key: &CStr, bytes: &[u8]) -> core::result::Result<(), nvs::NativeError> {
        let entries = 2 + bytes.len().div_ceil(32);
        if self.free_entries < entries { return nvs::NativeError::from_code(0x1105); }
        let name = &self.handles[&handle];
        assert_eq!(name, "newt_prefs", "only reader preferences may write to NVS");
        self.free_entries -= entries;
        if let Some(old) = self.spaces.get_mut(name).unwrap().insert(key.to_str().unwrap().into(), bytes.to_vec()) {
            self.free_entries += 2 + old.len().div_ceil(32);
        }
        Ok(())
    }
    fn commit(&mut self, _: u32) -> core::result::Result<(), nvs::NativeError> {
        if self.fail_commit { nvs::NativeError::from_code(-1) }
        else { Ok(()) }
    }
    fn erase_key(&mut self, _: u32, _: &CStr) -> core::result::Result<(), nvs::NativeError> {
        panic!("reader startup must not erase NVS keys")
    }
    fn readback_durable(&self) -> bool { true }
}
