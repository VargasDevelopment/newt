// SPDX-License-Identifier: MIT
//! Receipt selection and its required optional deferred-verification admission.
use super::{BookSource, Digest, ImportedRevision, MissingOrInvalid, Unreadable};

/// Asked once, only when the stored receipt is unreadable: true lets this
/// selection rebuild it from the book. Only a reader's own open may pass one.
pub type RebuildUnreadable<'c> = &'c mut dyn FnMut() -> bool;

impl<'a> ImportedRevision<'a> {
    /// Frozen selectRevision: only a full source hash can accept a loaded
    /// receipt. Read/cancel failure never becomes permission to reimport, and
    /// an unreadable receipt fails the selection.
    pub fn select_source(
        &mut self,
        source: &'a mut dyn BookSource,
        scratch: &mut [u8],
        allowed: &dyn Fn() -> bool,
    ) -> Option<(bool, Digest)> {
        self.select_source_inner(source, scratch, allowed, None, None, None)
    }

    /// The actual caller may admit a loaded receipt for deferred verification.
    /// A refusal continues the same full-hash/reimport body without reloading.
    pub fn select_source_admitted(
        &mut self,
        source: &'a mut dyn BookSource,
        scratch: &mut [u8],
        allowed: &dyn Fn() -> bool,
        admit: &mut dyn FnMut(&mut dyn BookSource, &Digest) -> bool,
    ) -> Option<(bool, Digest)> {
        self.select_source_inner(source, scratch, allowed, Some(admit), None, None)
    }

    /// The slow path can use the action's scratch before hashing or importing.
    /// Successful deferred admission leaves that scratch role untouched.
    pub fn select_source_admitted_before_work(
        &mut self,
        source: &'a mut dyn BookSource,
        scratch: &mut [u8],
        allowed: &dyn Fn() -> bool,
        admit: &mut dyn FnMut(&mut dyn BookSource, &Digest) -> bool,
        before: &mut dyn FnMut(&mut [u8]),
        rebuild: Option<RebuildUnreadable<'_>>,
    ) -> Option<(bool, Digest)> {
        self.select_source_inner(source, scratch, allowed, Some(admit), Some(before), rebuild)
    }

    fn select_source_inner(
        &mut self,
        source: &'a mut dyn BookSource,
        scratch: &mut [u8],
        allowed: &dyn Fn() -> bool,
        mut admit: Option<&mut dyn FnMut(&mut dyn BookSource, &Digest) -> bool>,
        mut before: Option<&mut dyn FnMut(&mut [u8])>,
        mut rebuild: Option<RebuildUnreadable<'_>>,
    ) -> Option<(bool, Digest)> {
        self.begin_deferred_path_checks();
        let selected = self.lend_action_storage(scratch).and_then(|mut action| {
            let (loaded, unreadable) = match action.core.load(source, action.scratch) {
                Ok(()) => (true, false),
                Err(MissingOrInvalid) => (false, false),
                Err(Unreadable) if rebuild.as_deref_mut().is_some_and(|rebuild| rebuild()) => (false, true),
                Err(Unreadable) => return None,
            };
            let mut current = [0; 32];
            if loaded && let Some(admit) = admit.as_deref_mut() {
                current = *action.digest();
                let admitted = action.core.source.as_deref_mut()
                    .is_some_and(|source| admit(source, &current));
                current.fill(0);
                if admitted {
                    return (allowed() && action.good()).then(|| (false, *action.digest()));
                }
            }
            if let Some(before) = before.as_deref_mut() {
                before(&mut *action.scratch);
            }
            // The import writes as it hashes, so an unreadable receipt is
            // rebuilt only after this complete hash of the book succeeds: a
            // failing source or a cancel writes nothing. The save then keeps
            // the unreadable receipt as its backup.
            if (loaded || unreadable)
                && (!action.hash_complete_source(allowed, &mut current) || !allowed() || (loaded && !action.good()))
            {
                return None;
            }
            if loaded && current == *action.digest() {
                return Some((false, *action.digest()));
            }
            action.reimport().then(|| (true, *action.digest()))
        });
        let live = self.finish_deferred_path_checks();
        selected.filter(|_| live)
    }

    /// Re-enter the same selection policy using the retained genuine source;
    /// a reset receipt is never presented as an imported revision.
    pub fn select_held_source(
        &mut self,
        scratch: &mut [u8],
        allowed: &dyn Fn() -> bool,
    ) -> Option<(bool, Digest)> {
        let source = self.core.source.take()?;
        self.select_source(source, scratch, allowed)
    }
}
