// SPDX-License-Identifier: MIT
use super::*;
use crate::phase_storage::{BuildLoan, Storage};
use newt_core::{chapter_layout::style, xml_input::local_name, xml_session::{Attributes, Handler}};

const CHAPTER_BYTES: u64 = 32 * 1024;

#[derive(Default)]
struct Bounds {
    pictures: u32,
    text_bytes: usize,
    events: u8,
    depth: u32,
    suppressed_at: u32,
    body: bool,
    seen_body: bool,
    refused: bool,
}

impl Bounds {
    fn event(&mut self, boundary: bool) {
        if boundary && self.suppressed_at == 0 {
            self.text_bytes = 0;
            self.events = 0;
        } else {
            self.events += 1;
            self.refused |= self.events > 24;
        }
    }
}

impl Handler for Bounds {
    fn start_element(&mut self, name: &[u8], _: &mut dyn Attributes) {
        if self.refused { return; }
        let name = local_name(name);
        self.depth += 1;
        if self.depth == 1 && name != b"html" {
            self.refused = true;
        }
        if name == b"body" {
            self.refused |= self.depth != 2 || self.seen_body;
            self.seen_body = true;
            self.body = true;
        } else if self.body {
            self.refused |= self.depth > 16;
            if self.suppressed_at == 0 && style::suppressed(name) {
                self.suppressed_at = self.depth;
            }
            self.event(style::block(name) || name == b"hr");
            if name == b"br" { self.text(b"\n"); }
            if matches!(name, b"img" | b"image") { self.pictures += 1; }
        }
    }

    fn end_element(&mut self, name: &[u8]) {
        if self.refused { return; }
        let name = local_name(name);
        if name == b"body" {
            self.body = false;
        } else if self.body {
            self.event(style::block(name));
            if self.suppressed_at == self.depth { self.suppressed_at = 0; }
        }
        self.depth -= 1;
    }

    fn text(&mut self, text: &[u8]) {
        if self.body && !self.refused {
            self.text_bytes += text.len();
            self.refused |= self.text_bytes > 2048;
        }
    }

    fn stop_parse(&self) -> bool { self.refused }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum LegacyPlace {
    Exact,
    Approximate,
}

impl PhasedReader<'_, '_> {
    /// An unbound position can be shown only when both legacy models put
    /// every possible position on the captured page.
    #[inline(never)]
    pub(super) fn legacy_place<B: ParserBackend + ?Sized>(
        &self, source: &mut dyn BookSource, position: u32,
        storage: &mut Storage<'_>, lender: &mut impl BuildLoan, backend: &mut B,
    ) -> Option<LegacyPlace> {
        let (_, pages, chars, page) = self.pending?;
        let end = if page.page_index + 1 == pages { chars } else { page.char_end };
        if position < page.char_start || position >= end { return None; }
        let entry = &self.staged_selection().entry;
        if u64::from(entry.compressed_size) > CHAPTER_BYTES
            || u64::from(entry.uncompressed_size) > CHAPTER_BYTES {
            return None;
        }
        let mut bounds = Bounds::default();
        let status = storage.with_loan(lender, |phase| phase.stream(backend, |io| {
            inspect_chapter(source, entry, io, self.on_yield, &mut bounds)
        }));
        let uncertainty = bounds.pictures;
        (status == Ok(Status::Ok) && bounds.seen_body && !bounds.refused
            && position.checked_add(uncertainty).is_some_and(|last| last < end))
            .then(|| if uncertainty == 0 { LegacyPlace::Exact } else { LegacyPlace::Approximate })
    }
}
