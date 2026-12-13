//! Persistent state for the private port module and its operation children.
use super::{FilePort, Native, Route, Path};
use alloc::vec::Vec;

/// Persistent native ownership; no backend, route, authority or policy borrow.
/// The enclosing source owner MUST explicitly close before dropping this state.
/// Dropping an operation view never closes the descriptor or frees its names.
#[must_use = "explicitly close native state at the enclosing source boundary"]
pub struct FilePortState {
    pub(super) path: Path,
    pub(super) final_bytes: u8,
    pub(super) names: Option<Vec<Path>>,
    pub(super) fd: Option<i32>,
    pub(super) bytes: u32,
    pub(super) stamp: (i64, u32),
    pub(super) generation: u64,
    pub(super) serial: u64,
    pub(super) token: u64,
    pub(super) writing: bool,
    pub(super) owns: bool,
    pub(super) failed: bool,
    pub(super) synced: bool,
    pub(super) absent: bool,
    pub(super) invalid: bool,
    pub(super) deferred_fresh: bool,
    pub(super) deferred_failed: bool,
    pub(super) promoted: bool,
    pub(super) defer_depth: u8,
    pub(super) immutable_depth: u8,
    pub(super) index_read: IndexRead,
}
/// Evidence for the current index query and its immediate invalidation decision.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum IndexRead {
    #[default]
    Idle,
    Reading,
    Spare,
    Unavailable,
    Damaged,
    Removed,
}
impl IndexRead {
    /// A failed read cannot certify the bytes returned by this query.
    pub(super) fn fault(&mut self) {
        if *self == Self::Reading { *self = Self::Idle; }
    }
}
impl FilePortState {
    pub fn new() -> Self {
        Self {
            path: Path::empty(),
            final_bytes: 0,
            names: None,
            fd: None,
            bytes: 0,
            stamp: (0, 0),
            generation: 0,
            serial: 0,
            token: 0,
            writing: false,
            owns: false,
            failed: false,
            synced: false,
            absent: false,
            invalid: false,
            deferred_fresh: false,
            deferred_failed: false,
            promoted: false,
            defer_depth: 0,
            immutable_depth: 0,
            index_read: IndexRead::Idle,
        }
    }
    /// Name a freshly created state with a typed canonical 8.3 short name.
    pub fn new_short<S: Native>(
        native: &mut S, route: &Route<'_>, short: newt_core::cache_names::short_name::ShortName,
    ) -> (Self, bool) {
        let mut state = Self::new();
        let named = {
            let mut view = FilePort { native, route, state: &mut state };
            view.operation().name(short)
        };
        (state, named)
    }
    /// Name a freshly created `Imported/` state bound to `route`'s 32-byte key.
    pub fn new_imported<S: Native>(
        native: &mut S, route: &Route<'_>, kind: newt_core::cache_names::short_name::ShortKind,
    ) -> (Self, bool) {
        match route.imported_short(kind) {
            Some(short) => Self::new_short(native, route, short),
            None => (Self::new(), false),
        }
    }
    /// Shared active pinned leaf name for an open `Pages/` descriptor (canonical or backup).
    pub(super) fn pinned_page(&self) -> Option<&str> {
        let end = usize::from(self.final_bytes);
        if self.fd.is_none() || self.writing || end < 12 {
            return None;
        }
        let suffix = &self.path[end - 12..end];
        let is_page = newt_core::cache_names::short_name::ShortName::parse(suffix.as_bytes())
            .is_some_and(|s| s.kind() == newt_core::cache_names::short_name::ShortKind::Page);
        if !is_page {
            return None;
        }
        let active = self
            .names
            .as_ref()
            .and_then(|names| names.first())
            .map(|path| &**path)
            .unwrap_or(&self.path[..end]);
        active.rsplit('/').next()
    }
    pub fn generation(&self) -> u64 { self.generation }
    /// One final release through the same operation body, retaining actual
    /// cleanup failure flags. No snapshot is restored on any failure.
    pub fn close<S: Native>(
        &mut self, native: &mut S, route: &Route<'_>,
    ) -> core::result::Result<CloseOutcome, LoanError> {
        let mut view = FilePort::lend(self, native, route)?;
        let mut operation = view.operation();
        let generation = operation.release();
        Ok(CloseOutcome { generation, clean: operation.released_cleanly(generation) })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoanError { SourceDomain }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloseOutcome { pub generation: u64, pub clean: bool }
