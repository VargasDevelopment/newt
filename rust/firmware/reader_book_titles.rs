// SPDX-License-Identifier: MIT
//! Read-only display names for an explicit Reading history request.
use super::{BOOK_PATH_BYTES, book_path, selected::SelectedSource, standalone_open, verified_name_digest};
use newt_core::{reading_history::BookLabel, reading_stats::StatsDigest, xml_session::SourcePolicy};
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

const UNHINTED_BYTES: u32 = 8 * 1024 * 1024;

struct Titles<'a, 'q> {
    io: &'a UiIo,
    cancel: Cancel<'a, 'q>,
    scratch: &'a mut [u8],
    wanted: [StatsDigest; 3],
    labels: &'a mut [BookLabel; 3],
    fallback: Fallback,
}

#[derive(Default)]
struct Fallback {
    files: u32,
    bytes: u32,
    budget: Option<u32>,
}

impl Fallback {
    fn consider(&mut self, bytes: u32) -> bool {
        if bytes > UNHINTED_BYTES { return false; }
        let Some(budget) = self.budget else {
            self.files += 1;
            self.bytes = self.bytes.saturating_add(bytes);
            return false;
        };
        // When the whole set won't fit, leave a share for later files so a
        // large unrelated book can't crowd out a small renamed one.
        let fits = self.bytes <= budget || bytes <= budget / self.files.max(1);
        self.files = self.files.saturating_sub(1);
        self.bytes = self.bytes.saturating_sub(bytes);
        fits && bytes <= budget
    }
}

pub(crate) fn resolve_titles(io: &UiIo, queue: &UiQueue<'_>, scratch: &mut [u8],
    wanted: [StatsDigest; 3], labels: &mut [BookLabel; 3],
) {
    let mut titles = Titles {
        io, cancel: Cancel(queue), scratch, wanted, labels,
        fallback: Fallback::default(),
    };
    if titles.done() { return; }
    let _ = io.with_library_folders(|folders| {
        // Ordinary lookups never hash unrelated unread books.
        visit_books(b"/newt-sd\0", folders, &mut titles);
        if !titles.done() && titles.fallback.files > 0 {
            titles.fallback.budget = Some(UNHINTED_BYTES);
            visit_books(b"/newt-sd\0", folders, &mut titles);
        }
    });
}

impl Visitor for Titles<'_, '_> {
    fn done(&self) -> bool {
        self.cancel.0.pending() || self.fallback.budget == Some(0) || self.wanted == [[0; 32]; 3]
    }

    fn book(&mut self, name: &Name, bytes: u32) {
        let mut buf = [0; BOOK_PATH_BYTES];
        let Some(path) = book_path(name, &mut buf) else { return };
        let mut digest = [0; 32];
        let hinted = verified_name_digest(self.io, name, path, &self.cancel, &mut digest);
        if self.cancel.0.pending() { return; }
        if hinted {
            if self.fallback.budget.is_some() || !self.wanted.contains(&digest) { return; }
        } else if !self.fallback.consider(bytes) {
            return;
        }
        let mut native = self.io.port();
        let mut file = SelectedSource::new();
        if !file.open(&mut native, path, Some(&self.cancel)) { return; }
        let _ = file.with_source(&mut native, Some(&self.cancel), |source| {
            if let Some(budget) = &mut self.fallback.budget {
                *budget = budget.checked_sub(u32::try_from(source.size()).ok()?)?;
            }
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
