// SPDX-License-Identifier: MIT
//! Boot-only UC8279C calibration. The NVS A/B record is the authority.
use core::ffi::c_void;
use newt_core::{
    durable::{Backend, Codec, Commit, Load, RecordStore},
    wire::{fnv1a, get32, put32},
};

const STOCK: u8 = 0x32;
const MIN: u8 = 0x28;
const MAX: u8 = 0x46;
const MAGIC: u32 = u32::from_le_bytes(*b"VCMA");

fn valid_sample(value: u8) -> bool {
    (MIN..=MAX).contains(&value)
}

struct Calibration;

impl Codec<20> for Calibration {
    type Value = [u8; 3];
    const NAMESPACE: &'static str = "newt_vcom";
    const REPLACE_DAMAGED: bool = true;

    fn known(bytes: &[u8]) -> bool {
        bytes.len() == 20 && get32(bytes, 0) == MAGIC && get32(bytes, 4) == 1
    }

    fn decode(bytes: &[u8]) -> Option<Self::Value> {
        if !Self::known(bytes) || bytes[15] != 0 || get32(bytes, 16) != fnv1a(&bytes[..16]) {
            return None;
        }
        let samples = [bytes[12], bytes[13], bytes[14]];
        let mut tail = samples.iter().skip_while(|&&sample| valid_sample(sample));
        tail.all(|&sample| sample == 0).then_some(samples)
    }

    fn encode(samples: Self::Value, sequence: u32, bytes: &mut [u8; 20]) -> bool {
        put32(bytes, 0, MAGIC);
        put32(bytes, 4, 1);
        put32(bytes, 8, sequence);
        bytes[12..16].copy_from_slice(&[samples[0], samples[1], samples[2], 0]);
        let checksum = fnv1a(&bytes[..16]);
        put32(bytes, 16, checksum);
        Self::decode(bytes).is_some()
    }
}

fn calibrate<B: Backend>(backend: &mut B, measure: impl FnOnce() -> u8) -> u8 {
    let mut record = RecordStore::<_, Calibration, 20>::new(backend);
    let mut samples = match record.load() {
        Load::Loaded(samples) => samples,
        Load::Empty | Load::Corrupt => [0; 3],
        Load::Ambiguous | Load::Failed => return STOCK,
    };
    if let Some(next) = samples.iter_mut().find(|sample| **sample == 0) {
        let value = measure();
        if !valid_sample(value) {
            return STOCK;
        }
        *next = value;
        if record.save(samples) != Commit::Saved || samples[2] == 0 {
            return STOCK;
        }
    }
    samples.sort_unstable();
    samples[1]
}

unsafe extern "C" {
    fn nb_a4_sample_vcom(display: *mut c_void) -> u8;
    fn nb_a4_set_vcom(display: *mut c_void, value: u8);
    fn nb_a4_controller_idle();
}

impl crate::Board<'_> {
    pub fn calibrate_vcom(&mut self, backend: &mut impl Backend) {
        if !self.display_ready {
            return;
        }
        let display = self.display.as_ptr();
        // The native boundary serializes controller access. Boot calls this
        // before the first paint, since auto-measure alters the panel image.
        let value = calibrate(backend, || unsafe { nb_a4_sample_vcom(display) });
        unsafe { nb_a4_set_vcom(display, value) };
    }

    pub fn service_display_idle(&mut self) {
        // Idle can park the controller but never changes the framebuffer.
        unsafe { nb_a4_controller_idle() };
    }
}
