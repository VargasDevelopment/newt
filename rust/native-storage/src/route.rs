use crate::{
    Authority,
    text::{PATH_BYTES, Path, Text},
};
use newt_sdk_heap::Fixed;
use core::cell::Cell;
use newt_core::cache_names::{
    namespace::Form,
    short_name::{ShortKind, ShortName, parse_hex_digest},
};
#[derive(Clone, Copy)]
struct Budget {
    started: u32,
    limit: u32,
    attempts: u32,
    depth: u8,
}
/// Shared optional allowance. No backing allocation exists outside a lookup.
/// Budget access is synchronous and cannot call back into the route.
pub struct RouteState {
    root: Text<161>,
    key: [u8; 32],
    valid: bool,
    budget: Cell<Option<Fixed<Budget>>>,
}
impl RouteState {
    pub fn new(root: &str, key: &str) -> Self {
        let mut key_bytes = [0u8; 32];
        let parsed = parse_hex_digest(key.as_bytes(), &mut key_bytes);
        let mut route = Self::for_digest(root, key_bytes);
        route.valid &= parsed;
        route
    }
    /// For digest-keyed cache reads independent of a catalog filename.
    pub fn for_digest(root: &str, key_bytes: [u8; 32]) -> Self {
        let valid = !root.is_empty() && root.len() <= 160 && !root.contains("..") && !root.contains('\0');
        Self {
            root: Text::from_str(root).unwrap_or(Text::empty()),
            key: key_bytes,
            valid,
            budget: Cell::new(None),
        }
    }
    pub fn lend<'op>(&'op self, cancel: &'op dyn Authority, now: fn() -> u32) -> Route<'op> {
        Route { state: self, cancel, now }
    }
}
/// Authority/clock are operation loans, never retained by RouteState.
/// Synchronous callbacks must not reenter this route while a budget is taken.
pub struct Route<'a> {
    state: &'a RouteState,
    cancel: &'a dyn Authority,
    now: fn() -> u32,
}
impl Route<'_> {
    pub fn allowed(&self) -> bool {
        self.state.valid && !self.cancel.cancelled()
    }
    /// Full 32-byte catalog-filename route key bound inside `Imported/` records.
    pub fn key_bytes(&self) -> &[u8; 32] {
        &self.state.key
    }
    /// Build a canonical 8.3 short name for an `Imported/` record bound to this route.
    pub fn imported_short(&self, kind: ShortKind) -> Option<ShortName> {
        ShortName::for_imported(&self.state.key, kind, Form::Canonical)
    }
    /// A reopen hint. Only the index reader validates the file under its read budget.
    pub fn index_present(&self, native: &mut impl crate::Native, digest: &[u8; 32]) -> bool {
        if !self.allowed() { return false; }
        let index = ShortName::for_index(digest, Form::Canonical);
        let mut path = Path::empty();
        if !self.write_short(index, &mut path) { return false; }
        matches!(native.stat(&path, true), Ok(crate::Stat { kind: crate::Kind::Regular, size, .. }) if size > 0)
    }
    /// Remove both canonical and backup 8.3 names for an `Imported/` kind.
    pub fn remove_imported(&self, native: &mut impl crate::Native, kind: ShortKind) -> bool {
        self.imported_short(kind).is_some_and(|short| self.remove_short(native, short))
    }
    /// Remove both canonical and backup 8.3 names through the same bounded route
    /// codec. A failed canonical removal must not prevent the backup cleanup
    /// attempt. The route is checked only before the first unlink, so the
    /// backup's can start after it stops: a skipped one would let reads fall
    /// back to it.
    pub fn remove_short(&self, native: &mut impl crate::Native, short: ShortName) -> bool {
        if !self.allowed() || !short.is_canonical() { return false; }
        let mut path = Path::empty();
        if !self.write_short(short, &mut path) { return false; }
        let len = path.len();
        let canonical = matches!(native.unlink(&path), Ok(()) | Err(crate::Error::Missing));
        if !set_short_form(&mut path, len, Form::Backup) { return false; }
        let backup = matches!(native.unlink(&path), Ok(()) | Err(crate::Error::Missing));
        canonical && backup && self.allowed()
    }
    pub fn begin_cache_read(&self, limit: u32, attempts: u32) -> bool {
        let mut budget = self.state.budget.take();
        if budget.is_none() {
            // Frozen nothrow order: no clock sample until allocation succeeds;
            // nested scopes neither allocate nor resample/replenish allowance.
            budget = Fixed::try_new_with(|| Budget {
                started: (self.now)(), limit, attempts, depth: 0,
            });
        }
        let ok = budget.as_mut().is_some_and(|b| {
            if b.depth == u8::MAX { return false; }
            b.depth += 1;
            true
        });
        self.state.budget.set(budget);
        ok
    }
    pub fn finish_cache_read(&self) -> bool {
        let Some(mut budget) = self.state.budget.take() else { return false; };
        if budget.depth == 0 {
            self.state.budget.set(Some(budget));
            return false;
        }
        let live = (self.now)().wrapping_sub(budget.started) < 3000;
        budget.depth -= 1;
        if budget.depth != 0 { self.state.budget.set(Some(budget)); }
        live
    }
    pub fn cache_read_live(&self) -> bool {
        let budget = self.state.budget.take();
        let live = budget.as_ref()
            .is_none_or(|b| (self.now)().wrapping_sub(b.started) < 3000);
        self.state.budget.set(budget);
        live
    }
    pub fn cache_read_size(&self, bytes: u32) -> bool {
        let budget = self.state.budget.take();
        let ok = budget.as_ref().is_none_or(|b| bytes <= b.limit);
        self.state.budget.set(budget);
        ok
    }
    pub(crate) fn step(&self) -> bool {
        if !self.cache_read_live() { return false; }
        let mut budget = self.state.budget.take();
        let ok = budget.as_mut().is_none_or(|b| {
            if b.attempts == 0 { return false; }
            b.attempts -= 1;
            true
        });
        self.state.budget.set(budget);
        ok
    }
    /// Verify that a retained canonical path belongs to this cache root and
    /// (for `Imported/`) to this route key. Every cache folder uses 12-byte
    /// uppercase 8.3 short names; content-addressed folders (`Index`, `Pages`,
    /// `Meta`) bind their full cryptographic identity inside each file.
    #[inline(never)]
    pub(crate) fn owns_name(&self, path: &str) -> bool {
        if !self.state.valid { return false; }
        let Some(tail) = path.strip_prefix(&*self.state.root).and_then(|p| p.strip_prefix('/'))
            else { return false; };
        let Some((directory, leaf)) = tail.split_once('/') else { return false; };
        let Some(short) = ShortName::parse(leaf.as_bytes()) else { return false; };
        if short.folder() != directory { return false; }
        if directory == "Imported" {
            let Some(expected) = ShortName::for_imported(&self.state.key, short.kind(), Form::Canonical)
                else { return false; };
            return short.as_bytes()[..8] == expected.as_bytes()[..8];
        }
        true
    }
    pub(crate) fn short_path(&self, short: ShortName) -> Option<Path> {
        let mut path = Path::empty();
        self.write_short(short, &mut path).then_some(path)
    }
    #[inline(never)]
    pub(crate) fn write_short(&self, short: ShortName, out: &mut Path) -> bool {
        if !self.state.valid { return false; }
        let root = self.state.root.as_bytes();
        let dir = short.folder().as_bytes();
        let total = root.len() + 1 + dir.len() + 1 + 12;
        if total >= PATH_BYTES {
            return false;
        }
        let dst = out.bytes_mut();
        let mut pos = 0usize;
        dst[pos..pos + root.len()].copy_from_slice(root);
        pos += root.len();
        dst[pos] = b'/';
        pos += 1;
        dst[pos..pos + dir.len()].copy_from_slice(dir);
        pos += dir.len();
        dst[pos] = b'/';
        pos += 1;
        dst[pos..pos + 12].copy_from_slice(short.as_bytes());
        dst[pos + 12] = 0;
        true
    }
}

/// Rewrite the 3-byte uppercase 8.3 extension ending at `len` to `form`.
#[inline(never)]
pub(crate) fn set_short_form(path: &mut Path, len: usize, form: Form) -> bool {
    if len < 12 || len >= PATH_BYTES {
        return false;
    }
    let dst = path.bytes_mut();
    let Some(short) = ShortName::parse(&dst[len - 12..len]) else {
        return false;
    };
    let ext = short.kind().extension(form);
    dst[len - 3..len].copy_from_slice(ext);
    dst[len] = 0;
    true
}

impl<'a> Route<'a> {
    /// The cache root every census on this route walks under.
    pub(crate) fn root(&self) -> &str {
        &self.state.root
    }
    pub(crate) fn cancel(&self) -> &'a dyn Authority {
        self.cancel
    }
}
