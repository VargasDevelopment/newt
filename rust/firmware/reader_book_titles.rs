// SPDX-License-Identifier: MIT
//! Read-only display names for an explicit Reading history request.
use super::{BOOK_PATH_BYTES, book_path, checkpoint::with_cache_route, selected::SelectedSource,
    standalone_open, verified_name_digest};
use crate::reader_metadata::IdentityStorage;
use newt_core::{
    admission, book_index, book_semantic_index::{POLICY_VERSION, PRE_PICTURE_POLICY_VERSION},
    cache_names::{namespace::{Form, Kind, PageName}, short_name::parse_hex_digest},
    home_projection_cache, reading_history::{BookLabel, TITLE_SEARCH_BYTES, TitlePriority, TitleSearch},
    reading_stats::StatsDigest, reading_stats_store::{StatsBackend, StatsLoad, StatsStore}, xml_session::SourcePolicy,
};
use newt_input_policy::native::UiQueue;
use newt_library_current::{Name, library_base_name, scan::{Visitor, visit_books}};
use newt_native_io::UiIo;
use newt_native_storage::{Authority, Directory, HomeMetadata};
use newt_phased_reader::{phase_storage::ReadScope, semantic_metadata::{
    PositionProjection, READ_ATTEMPTS, ReaderSemanticMetadata, SDK,
}};

struct Cancel<'a, 'q>(&'a UiQueue<'q>);

impl Authority for Cancel<'_, '_> {
    fn cancelled(&self) -> bool { self.0.pending() }
}

impl SourcePolicy for Cancel<'_, '_> {
    fn cancelled(&self) -> bool { self.0.pending() }
    fn result(&self, ok: bool) -> bool { ok && !self.0.pending() }
}

enum Pass<'a> {
    Hints(TitleSearch<'a>),
    Small(TitlePriority),
    Remaining(TitlePriority),
    StaleHints,
}

struct Titles<'a, 'q> {
    io: &'a UiIo,
    cancel: Cancel<'a, 'q>,
    scratch: &'a mut [u8],
    wanted: &'a [StatsDigest; 3],
    labels: &'a mut [BookLabel; 3],
    metadata: [bool; 3],
    pass: Pass<'a>,
    other_hints: bool,
}

#[inline(never)]
pub(crate) fn resolve_titles(io: &UiIo, queue: &UiQueue<'_>, scratch: &mut [u8],
    stats: &mut StatsStore<'_, impl StatsBackend>, wanted: [StatsDigest; 3], labels: &mut [BookLabel; 3],
) {
    let Some((scratch, sizes)) = scratch.split_last_chunk_mut::<TITLE_SEARCH_BYTES>() else { return };
    let mut titles = Titles {
        io, cancel: Cancel(queue), scratch, wanted: &wanted, labels, metadata: [false; 3],
        pass: Pass::Hints(TitleSearch::new(sizes)), other_hints: false,
    };
    if titles.done() { return; }
    titles.visit();
    let Pass::Hints(search) = &titles.pass else { return };
    let priority = search.priority();
    if !titles.complete() && !priority.is_empty() {
        titles.pass = Pass::Small(priority);
        titles.visit();
    }
    // A removed book may have a checked title. Check before paying for
    // large transfers or rehashing books with unrelated source hints.
    for i in 0..3 {
        if titles.missing(i) {
            titles.metadata[i] = stats.load_title(&wanted[i], &mut |title, author| {
                titles.labels[i].set(title, author);
            }) == StatsLoad::Loaded;
        }
    }
    titles.cached_titles();
    if !titles.complete() {
        titles.pass = Pass::Remaining(priority);
        titles.visit();
    }
    if !titles.complete() && titles.other_hints {
        titles.pass = Pass::StaleHints;
        titles.visit();
    }
}

impl Visitor for Titles<'_, '_> {
    fn done(&self) -> bool {
        self.complete() || matches!(&self.pass, Pass::Small(p) if p.is_empty())
    }

    fn book(&mut self, name: &Name, bytes: u32) {
        if bytes == 0 || u64::from(bytes) > admission::EXTERNAL_MAX_BYTES { return; }
        let Some(buf) = self.scratch.first_chunk_mut::<BOOK_PATH_BYTES>() else { return };
        let Some(path) = book_path(name, buf) else { return };
        let mut digest = [0; 32];
        let hinted = verified_name_digest(self.io, name, path, &self.cancel, &mut digest);
        if self.cancel.0.pending() { return; }
        // A size/mtime hint can order the search but cannot exclude a
        // same-size replacement. Transferred books may have no hints at all.
        let target = hinted && self.wanted.contains(&digest);
        let inspect = match &mut self.pass {
            Pass::Hints(search) => {
                if !hinted { search.offer(bytes); }
                self.other_hints |= hinted && !target;
                target
            }
            Pass::Small(priority) => !hinted && priority.claim(bytes),
            Pass::Remaining(priority) => !hinted && !priority.claim(bytes),
            Pass::StaleHints => hinted && !target,
        };
        if !inspect { return; }
        let mut native = self.io.port();
        let mut file = SelectedSource::new();
        if !file.open(&mut native, path, Some(&self.cancel)) { return; }
        let _ = file.with_source(&mut native, Some(&self.cancel), |source| {
            if source.size() != u64::from(bytes) { return None; }
            let actual = standalone_open::verify(source, None, &|| crate::app_power::delay_ms(1),
                &|| !self.cancel.0.pending(), None).ok()?;
            let i = self.wanted.iter().position(|d| d == &actual)?;
            if self.labels[i].text().is_some() { return None; }
            let label = &mut self.labels[i];
            let base = library_base_name(Some(name))?;
            label.set(&base[..base.len() - 5], b"");
            newt_phased_reader::phase_storage::book_metadata(source, &mut newt_target_expat::Expat::default(),
                &self.cancel, self.scratch, |title, author| {
                    if !title.is_empty() {
                        label.set(title, author);
                        self.metadata[i] = true;
                    }
                })
        });
        file.close(&mut native);
    }
}

impl Titles<'_, '_> {
    fn visit(&mut self) {
        let _ = self.io.with_library_folders(|folders| visit_books(b"/newt-sd\0", folders, self));
    }

    fn complete(&self) -> bool {
        self.cancel.0.pending() || (0..3).all(|i| self.wanted[i] == [0; 32] || self.labels[i].text().is_some())
    }

    fn missing(&self, i: usize) -> bool {
        !self.cancel.0.pending() && !self.metadata[i] && self.wanted[i] != [0; 32]
    }

    #[inline(never)]
    fn cached_titles(&mut self) {
        for i in 0..3 {
            if !self.missing(i) { continue; }
            // Current semantic and index keys depend only on the EPUB digest.
            let digest = &self.wanted[i];
            let scratch = &mut *self.scratch;
            let label = &mut self.labels[i];
            let cancel = &self.cancel;
            let route = newt_native_storage::RouteState::for_digest(crate::reader_book::CACHE_ROOT, *digest);
            with_cache_route(self.io, &route, cancel, &mut |pages| {
                self.metadata[i] = cached_title(pages, digest, scratch, label, cancel);
            });
        }

        if !(0..3).any(|i| self.missing(i)) { return; }
        if let Some(pair) = self.scratch.first_chunk_mut::<{home_projection_cache::FILE_BYTES}>()
            && super::projection::read_pair(&mut self.io.port(), pair)
            && let Some((digest, title)) = home_projection_cache::history_title(pair, &SDK)
            && let Some(i) = self.wanted.iter().position(|d| d == digest)
            && !self.metadata[i]
        {
            self.metadata[i] = publish(&mut self.labels[i], title);
        }
        if (0..3).any(|i| self.missing(i)) { self.legacy_titles(); }
    }

    // v0.14.1 included the old filename's hash. Discover it once, then use
    // the normal checked reader even when the original path no longer exists.
    #[inline(never)]
    fn legacy_titles(&mut self) {
        let mut port = self.io.port();
        let Ok(mut dir) = port.open_dir("/newt-sd/Newt/Cache/Meta") else { return };
        for index in 0..newt_library_current::ENTRIES {
            if index % 32 == 0 { crate::app_power::delay_ms(1); }
            if !(0..3).any(|i| self.missing(i)) { break; }
            let Some((name, scratch)) = self.scratch.split_first_chunk_mut::<191>() else { break };
            let Ok(Some(n)) = port.read_dir(&mut dir, name) else { break };
            if !matches!(n, 187 | 191) { continue; }
            name[..n].make_ascii_lowercase();
            let parsed = PageName::parse(Some(&name[..n]));
            let mut digest = [0; 32];
            if parsed.kind != Kind::Semantic || parsed.form == Form::Temporary
                || !parse_hex_digest(&name[68..132], &mut digest) { continue; }
            let Some(i) = self.wanted.iter().position(|d| *d == digest) else { continue };
            if self.metadata[i] || digest == [0; 32] { continue; }
            let Ok(route) = core::str::from_utf8(&name[..64]) else { continue };
            let authority = Legacy { queue: self.cancel.0, lookup: HomeMetadata::new(&digest, &SDK) };
            let route = newt_native_storage::RouteState::new(crate::reader_book::CACHE_ROOT, route);
            with_cache_route(self.io, &route, &authority, &mut |pages| {
                self.metadata[i] = semantic_title(pages, &digest, scratch, &mut self.labels[i]);
            });
        }
        let _ = port.close_dir(dir);
    }
}

struct Legacy<'a, 'q> {
    queue: &'a UiQueue<'q>,
    lookup: HomeMetadata<'a>,
}

impl Authority for Legacy<'_, '_> {
    fn cancelled(&self) -> bool { self.queue.pending() }
    fn legacy_metadata(&self) -> Option<&HomeMetadata<'_>> { Some(&self.lookup) }
}

#[inline(never)]
fn cached_title(pages: &mut (impl IdentityStorage + ReadScope), digest: &StatsDigest, scratch: &mut [u8],
    label: &mut BookLabel, cancel: &Cancel<'_, '_>,
) -> bool {
    if semantic_title(pages, digest, scratch, label) { return true; }
    let name = book_index::FileName::new(digest, book_index::FileKind::Index);
    let identity = book_index::Identity { digest: *digest, policy: admission::POLICY_VERSION };
    let Some((title, query)) = scratch.split_first_chunk_mut::<256>() else { return false };
    let found = pages.query_index(name.as_bytes(), digest, false, query, &mut || !cancel.0.pending(),
        |store| {
            let index = book_index::Reader::open(store, &identity)?;
            *title = index.header().title;
            Some(())
        });
    matches!(found, Ok((Some(()), true))) && publish(label, title)
}

#[inline(never)]
fn semantic_title(pages: &mut impl IdentityStorage, digest: &StatsDigest, scratch: &mut [u8], label: &mut BookLabel) -> bool {
    let Some(title) = scratch.first_chunk_mut::<256>() else { return false };
    for policy in [POLICY_VERSION, PRE_PICTURE_POLICY_VERSION] {
        if !pages.begin_metadata_read(READ_ATTEMPTS) { return false; }
        title.fill(0);
        let read = ReaderSemanticMetadata::load_display_position(pages, digest, 0, 0, title,
            &mut PositionProjection::default(), policy);
        let fresh = pages.finish_metadata_read();
        pages.close_checkpoint_storage();
        if !fresh { return false; }
        if read.is_ok() && publish(label, title) { return true; }
    }
    false
}

fn publish(label: &mut BookLabel, title: &[u8]) -> bool {
    let Some(end) = title.iter().position(|&b| b == 0) else { return false };
    if end == 0 || &title[..end] == b"Your SD book" { return false; }
    label.set(&title[..end], b"");
    true
}
