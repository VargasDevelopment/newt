// SPDX-License-Identifier: MIT
//! X3 SHA-256 provider over Salamander's pinned ESP-IDF 5.5.2 mbedTLS leaves.
//! Its native layout assertions must compile before this module is linked.
use core::marker::PhantomData;
use newt_c3_board::sha256::{self, Context};
use newt_phased_reader::imported_revision::{Digest, RevisionHasher};
#[path = "reader_hash/package.rs"]
mod package;
pub use package::PackageHasher;
#[path = "reader_source_hash.rs"]
mod source;
pub use source::{SourceHashObserver, hash_source};
#[path = "reader_hash/loan.rs"]
mod loan;
pub use loan::MbedLoan;

/// One exclusive context; one-shot hashes never disturb its incremental state.
pub struct MbedHasher {
    context: Context,
    yield_hook: Option<fn()>,
    since_yield: u32,
    task: PhantomData<*mut ()>,
}

impl MbedHasher {
    /// # Safety
    /// Use only with the pinned X3 SDK and a compiled reader_hash_layout.cpp.
    /// The SDK must be initialized and available for the program's lifetime,
    /// and this `!Send`/`!Sync` owner must be constructed and used on a
    /// running FreeRTOS task context (never an ISR).
    /// The yield hook must not reenter this context or unwind through SDK code.
    pub unsafe fn new(yield_hook: Option<fn()>) -> Self {
        let mut owner = Self {
            context: Context::zeroed(),
            yield_hook,
            since_yield: 0,
            task: PhantomData,
        };
        // SAFETY: caller upholds the pinned X3 SDK and layout contract;
        // Salamander initializes this exclusive inline context with no self-pointers.
        unsafe { sha256::init(&mut owner.context) };
        owner
    }

    /// Like Board's scalar clock, this borrows no incremental state. The same
    /// constructor established the program-lifetime SDK contract, so receipt
    /// hashing can keep its exclusive context while cache identities use SHA.
    pub fn package_provider(&self) -> PackageHasher {
        PackageHasher(PhantomData)
    }

    /// The operation's actual UI cadence/cancellation hook never enters the
    /// persistent owner. This view retains the same SDK context and credit.
    pub fn borrow_with_yield<'op>(&'op mut self, hook: &'op dyn Fn()) -> MbedLoan<'op> {
        MbedLoan { owner: self, hook }
    }

    /// SDK result and actual shared-credit transition, without choosing a hook.
    fn update_credit(&mut self, input: &[u8]) -> (bool, bool) {
        let Ok(count) = u32::try_from(input.len()) else {
            return (false, false);
        };
        // SAFETY: `MbedHasher::new` initialized this exclusive `!Send` context
        // on a FreeRTOS task under the live pinned SDK; `update` borrows only
        // the current input slice synchronously.
        if unsafe { sha256::update(&mut self.context, input) } != 0 {
            return (false, false);
        }
        self.since_yield = self.since_yield.wrapping_add(count);
        if self.since_yield >= 65536 {
            self.since_yield = 0;
            return (true, true);
        }
        (true, false)
    }
}

impl RevisionHasher for MbedHasher {
    fn begin(&mut self) -> bool {
        // Preserve the accumulated yield credit across begin().
        // SAFETY: `MbedHasher::new` initialized this exclusive context under
        // the live pinned SDK; `starts` resets it for SHA-256 synchronously.
        unsafe { sha256::starts(&mut self.context) == 0 }
    }

    fn update(&mut self, input: &[u8]) -> bool {
        let (success, yield_due) = self.update_credit(input);
        if yield_due {
            if let Some(yield_hook) = self.yield_hook { yield_hook(); }
        }
        success
    }

    fn finish(&mut self, output: &mut Digest) -> bool {
        // SAFETY: `MbedHasher::new` initialized this exclusive `!Send` context
        // on a FreeRTOS task under the live pinned SDK; `output` is a complete
        // 32-byte digest buffer.
        unsafe { sha256::finish(&mut self.context, output) == 0 }
    }

    fn hash(&mut self, input: &[u8], output: &mut Digest) -> bool {
        package_hash(input, output)
    }
}

impl Drop for MbedHasher {
    fn drop(&mut self) {
        // SAFETY: `MbedHasher::new` initialized this exclusive context under
        // the live pinned SDK; Drop releases it exactly once.
        unsafe { sha256::free(&mut self.context) };
    }
}

pub(crate) fn package_hash(input: &[u8], output: &mut Digest) -> bool {
    // packageSha256 bounds input and publishes only a successful digest.
    if input.len() > 8192 { return false; }
    let mut digest = [0; 32];
    // SAFETY: called only from the image's live FreeRTOS UI task under the
    // pinned SDK; `one_shot` borrows these exact extents synchronously and
    // retains no context or pointer.
    if unsafe { sha256::one_shot(input, &mut digest) } != 0 {
        return false;
    }
    *output = digest;
    true
}
