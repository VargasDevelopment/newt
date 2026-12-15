// SPDX-License-Identifier: MIT
//! Short acquisition of native RTC storage. Record policy stays in Rust.
use super::{Board, Error, retained_words::RetainedWords, status};

#[repr(C)]
#[derive(Default)]
struct Regions {
    sleep: *mut u32,
    sleep_words: usize,
    sd_resume: *mut u32,
    sd_resume_words: usize,
}
const _: () = {
    assert!(core::mem::size_of::<Regions>() == 4 * core::mem::size_of::<usize>());
    assert!(core::mem::offset_of!(Regions, sd_resume) == 2 * core::mem::size_of::<usize>());
};

// SAFETY: the native port synchronously lends the two RTC record regions.
// A4 also exchanges a separate scalar under the same UI-only ownership.
unsafe extern "C" {
    fn nb_retained_words(out: *mut Regions) -> i32;
    #[cfg(feature = "a4")]
    fn nb_a4_exchange_sleep_frame(value: u64) -> u64;
}

#[derive(Debug, PartialEq, Eq)]
pub enum RetainedError {
    Native(Error),
    Region(super::retained_words::Error),
}

impl Board<'_> {
    /// Optical evidence only. Bind a completed gray sleep to its record and
    /// the previous page, including the footer. Zero always disqualifies it.
    #[cfg(feature = "a4")]
    pub fn record_sleep_frame(&mut self, checksum: u32, page: u32) {
        let seal = if page != 0 && checksum != 0 { checksum ^ page } else { 0 };
        // SAFETY: exclusive Board owns this separate pair of RTC words.
        unsafe { nb_a4_exchange_sleep_frame((u64::from(seal) << 32) | u64::from(page)) };
    }

    #[cfg(feature = "a4")]
    pub fn take_sleep_frame(&mut self, checksum: u32) -> Option<u32> {
        // SAFETY: consume under the same exclusive lease, even on a mismatch.
        let value = unsafe { nb_a4_exchange_sleep_frame(0) };
        let page = value as u32;
        let seal = (value >> 32) as u32;
        (self.vcom_restored && checksum != 0 && page != 0 && seal != 0
            && seal == checksum ^ page).then_some(page)
    }

    /// Nothing in the returned value can retain this epoch's RTC capability.
    /// The sole Board acquisition excludes native/task/interrupt RTC aliases.
    pub fn with_retained<R>(
        &mut self,
        operation: impl for<'rtc> FnOnce(RetainedWords<'rtc>) -> R,
    ) -> Result<R, RetainedError> {
        // SAFETY: Board's Y acquisition includes the exclusive retained owners.
        unsafe { with_retained(operation) }
    }
}

/// Also used before panel/input startup, at frozen's boot-snapshot point.
///
/// # Safety
/// Link the native retained port, with its sole initialized, immovable
/// 68/140-byte RTC owners. No other task, interrupt or native access or loan may
/// coexist. Ownership may pass to Board only after this callback returns.
/// All cold words are initialized arbitrary values, never enum/bool objects.
pub unsafe fn with_retained<R>(
    operation: impl for<'rtc> FnOnce(RetainedWords<'rtc>) -> R,
) -> Result<R, RetainedError> {
    let mut regions = Regions::default();
    // SAFETY: exclusive initialized output; native retains no output pointer.
    status(unsafe { nb_retained_words(&mut regions) }).map_err(RetainedError::Native)?;
    // SAFETY: the caller grants both entire native RTC owners exclusively for
    // this short epoch. The callback result cannot retain either region.
    let words = unsafe {
        RetainedWords::from_raw_regions(regions.sleep, regions.sleep_words,
                                       regions.sd_resume, regions.sd_resume_words)
    }.map_err(RetainedError::Region)?;
    Ok(operation(words))
}
