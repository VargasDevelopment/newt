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
const MAX_FAILURES: u8 = 3;
const MAGIC: u32 = u32::from_le_bytes(*b"VCMA");

fn valid_sample(value: u8) -> bool {
    (MIN..=MAX).contains(&value)
}

struct Calibration;

impl Codec<20> for Calibration {
    type Value = ([u8; 3], u8);
    const NAMESPACE: &'static str = "newt_vcom";
    const REPLACE_DAMAGED: bool = true;

    fn known(bytes: &[u8]) -> bool {
        bytes.len() == 20 && get32(bytes, 0) == MAGIC && get32(bytes, 4) == 1
    }

    fn decode(bytes: &[u8]) -> Option<Self::Value> {
        if !Self::known(bytes) || bytes[15] > MAX_FAILURES || get32(bytes, 16) != fnv1a(&bytes[..16]) {
            return None;
        }
        let samples = [bytes[12], bytes[13], bytes[14]];
        let mut tail = samples.iter().skip_while(|&&sample| valid_sample(sample));
        tail.all(|&sample| sample == 0).then_some((samples, bytes[15]))
    }

    fn encode((samples, failures): Self::Value, sequence: u32, bytes: &mut [u8; 20]) -> bool {
        put32(bytes, 0, MAGIC);
        put32(bytes, 4, 1);
        put32(bytes, 8, sequence);
        bytes[12..16].copy_from_slice(&[samples[0], samples[1], samples[2], failures]);
        let checksum = fnv1a(&bytes[..16]);
        put32(bytes, 16, checksum);
        Self::decode(bytes).is_some()
    }
}

fn calibrate<B: Backend>(backend: &mut B, measure: impl FnOnce() -> u8) -> (u8, bool) {
    let mut record = RecordStore::<_, Calibration, 20>::new(backend);
    let (mut samples, mut failures) = match record.load() {
        Load::Loaded(state) => state,
        Load::Empty | Load::Corrupt => ([0; 3], 0),
        Load::Ambiguous | Load::Failed => return (STOCK, false),
    };
    // A measurement disturbs the panel, even when it completes the median.
    let restored = samples[2] != 0;
    if let Some(next) = samples.iter_mut().find(|sample| **sample == 0) {
        if failures >= MAX_FAILURES {
            return (STOCK, false);
        }
        let value = measure();
        if !valid_sample(value) {
            failures += 1;
            let _ = record.save((samples, failures));
            return (STOCK, false);
        }
        *next = value;
        if record.save((samples, failures)) != Commit::Saved || samples[2] == 0 {
            return (STOCK, false);
        }
    }
    samples.sort_unstable();
    (samples[1], restored)
}

// SAFETY: These C symbols are provided by the linked A4 board native shim (or
// host preview fake) with matching ABI and serialize controller access internally.
unsafe extern "C" {
    fn nb_a4_sample_vcom(display: *mut c_void) -> u8;
    fn nb_a4_set_vcom(display: *mut c_void, value: u8);
    fn nb_a4_controller_idle();
}

impl crate::Board<'_> {
    pub fn calibrate_vcom(&mut self, backend: &mut impl Backend) -> Result<(), crate::Error> {
        // Join before touching NVS. A failed panel must never consume a calibration attempt.
        self.frame()?;
        let display = self.display.as_ptr();
        // The native boundary serializes controller access. Boot calls this
        // before the first paint, since auto-measure alters the panel image.
        let (value, restored) = calibrate(backend, || {
            // SAFETY: frame() joined the worker and validated the live display.
            unsafe { nb_a4_sample_vcom(display) }
        });
        self.vcom_restored = restored;
        // SAFETY: the same exclusive display lease is still live.
        unsafe { nb_a4_set_vcom(display, value) };
        Ok(())
    }

    pub fn service_display_idle(&mut self) {
        // Idle can park the controller but never changes the framebuffer.
        // SAFETY: `nb_a4_controller_idle` acquires the native display lock and
        // is a safe no-op when the panel is uninitialized or asleep.
        unsafe { nb_a4_controller_idle() };
    }
}
