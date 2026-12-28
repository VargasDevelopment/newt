// SPDX-License-Identifier: MIT
//! The official origin's boot-independent trust floor. The NVS transaction
//! runs after the radio stops, using the existing durable read-back contract.
use crate::nvs::{Native, NvsBlobBackend};
use newt_core::hub_time::{Floor, build_date};
use newt_native_storage::hub_store::KEY_NAMESPACE;

pub fn load(native: &mut impl Native) -> Option<Floor> {
    let build = build_date(crate::app_dev::build_date())?;
    Floor::load(&mut NvsBlobBackend::new(native), KEY_NAMESPACE, build)
}

pub fn save(native: &mut impl Native, floor: Option<&Floor>) -> bool {
    floor.is_none_or(|floor| floor.persist(&mut NvsBlobBackend::new(native), KEY_NAMESPACE))
}
