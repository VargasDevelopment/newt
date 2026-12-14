// SPDX-License-Identifier: MIT
//! Read-only display names for an explicit Reading history request.
use super::{BOOK_PATH_BYTES, book_path, selected::SelectedSource, standalone_open, verified_name_digest};
use newt_core::{reading_history::{BookLabel, TITLE_SEARCH_BYTES, TitleSearch}, reading_stats::StatsDigest, xml_session::SourcePolicy};
use newt_input_policy::native::UiQueue;
use newt_library_current::{Name, library_base_name, scan::{Visitor, visit_books}};
use newt_native_io::UiIo;
use newt_native_storage::Authority;

struct Cancel<'a, 'q>(&'a UiQueue<'q>);

impl Authority for Cancel<'_, '_> {
    fn cancelled(&self) -> bool { self.0.pending() }
}

impl SourcePolicy for Cancel<'_, '_> {
    fn cancelled(&self) -> bool { self.0.pending() }
    fn result(&self, ok: bool) -> bool { ok && !self.0.pending() }
}

struct Titles<'a, 'q> {
    io: &'a UiIo,
    cancel: Cancel<'a, 'q>,
    scratch: &'a mut [u8],
    wanted: [StatsDigest; 3],
    labels: &'a mut [BookLabel; 3],
    search: TitleSearch<'a>,
    fallback: bool,
}

pub(crate) fn resolve_titles(io: &UiIo, queue: &UiQueue<'_>, scratch: &mut [u8],
    wanted: [StatsDigest; 3], labels: &mut [BookLabel; 3],
) {
    let Some((scratch, sizes)) = scratch.split_last_chunk_mut::<TITLE_SEARCH_BYTES>() else { return };
    let mut titles = Titles {
        io, cancel: Cancel(queue), scratch, wanted, labels,
        search: TitleSearch::new(sizes), fallback: false,
    };
    if titles.done() { return; }
    let _ = io.with_library_folders(|folders| {
        // Ordinary lookups never hash unrelated unread books.
        visit_books(b"/newt-sd\0", folders, &mut titles);
        if !titles.done() && !titles.search.is_empty() {
            titles.fallback = true;
            visit_books(b"/newt-sd\0", folders, &mut titles);
        }
    });
}

impl Visitor for Titles<'_, '_> {
    fn done(&self) -> bool {
        self.cancel.0.pending() || self.fallback && self.search.is_empty() || self.wanted == [[0; 32]; 3]
    }

    fn book(&mut self, name: &Name, bytes: u32) {
        let mut buf = [0; BOOK_PATH_BYTES];
        let Some(path) = book_path(name, &mut buf) else { return };
        let mut digest = [0; 32];
        let hinted = verified_name_digest(self.io, name, path, &self.cancel, &mut digest);
        if self.cancel.0.pending() { return; }
        if hinted {
            if self.fallback || !self.wanted.contains(&digest) { return; }
        } else if !self.fallback {
            self.search.offer(bytes);
            return;
        } else if !self.search.claim(bytes) {
            return;
        }
        let mut native = self.io.port();
        let mut file = SelectedSource::new();
        if !file.open(&mut native, path, Some(&self.cancel)) { return; }
        let _ = file.with_source(&mut native, Some(&self.cancel), |source| {
            if self.fallback && source.size() != u64::from(bytes) { return None; }
            // A size and timestamp match alone cannot rule out a replaced book.
            let actual = standalone_open::verify(source, None, &|| crate::app_power::delay_ms(1),
                &|| !self.cancel.0.pending(), None).ok()?;
            let i = self.wanted.iter().position(|d| d == &actual)?;
            let label = &mut self.labels[i];
            let base = library_base_name(Some(name))?;
            label.set(&base[..base.len() - 5], b"");
            self.wanted[i] = [0; 32];
            newt_phased_reader::phase_storage::book_metadata(source, &mut newt_target_expat::Expat::default(),
                &self.cancel, self.scratch, |title, author| label.set(title, author))
        });
        file.close(&mut native);
    }
}
