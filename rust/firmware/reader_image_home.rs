// SPDX-License-Identifier: MIT
//! The derived title and position used by Home and the sleep screen.
use super::{Runtime, session::Session};
use crate::app_image::Home;
use newt_core::{home_projection_cache::{self as cache, Key, Value}, progress::Locator,
    save_notice::ReadingSaveNotice, selection_authority::{SelectionAuthority, flag}};
use newt_device_ui::HomeData;
use newt_native_storage::{Error, Kind, Native, Open};
use crate::home_startup::CardPort;
use crate::reader_exit_metadata::ExitMetadata;
use crate::reader_metadata::HOME_CACHE_PATH as CACHE_PATH;

pub(super) struct Projection {
    title: &'static mut [u8; 256],
    data: &'static mut HomeData<'static>,
    // Keep the book and the locator from the progress load, before resume
    // arbitration can give the reader a different locator. A book change that
    // rolls back finds its own lookup still owed. Home's display is advisory.
    pending: Option<(u64, Locator, bool)>,
    // Exact (book_id, locator, present) whose complete non-degraded
    // projection can be written to `home.nhp` on Home sleep. Cleared by every
    // method that mutates `title` or `data`, as well as on hit, save, or purge.
    save_key: Option<(u64, Locator, bool)>,
}

impl Projection {
    pub(super) fn new(title: &'static mut [u8; 256], data: &'static mut HomeData<'static>) -> Self {
        Self { title, data, pending: None, save_key: None }
    }

    pub(super) fn defer(&mut self, book: u64, at: Locator, present: bool) {
        self.pending = Some((book, at, present));
        self.save_key = None;
    }

    pub(super) fn clear_save_key(&mut self) {
        self.save_key = None;
    }

    #[inline(never)]
    pub(super) fn resolve(&mut self, home: &mut Home<'_>, selection: &SelectionAuthority,
        session: Option<&mut Session>,
    ) {
        let Some((book, at, present)) = self.pending else { return; };
        if !selection.active() || selection.book_id() != book
            || selection.flags() & flag::TITLE_DEFERRED != 0 { return; }
        let Some(filename) = newt_core::library_name::name_bytes(&selection.identity().filename)
            .and_then(|name| core::str::from_utf8(name).ok()) else { return; };
        let Self { title, data, pending, save_key } = self;
        let _ = home.with_storage_io(|home, io| {
            // A card that is out answers nothing: the lookup stays owed.
            if io.port().stat("/newt-sd/Newt", false).is_err() { return; }
            // A failed open can leave the card's three open files taken.
            if let Some(session) = session
                && session.release_pages(&mut home.card.port(io), &super::boot::NoCancel, super::millis) != Ok(true) { return; }
            let key = Key::new(*selection.digest(), filename.as_bytes(), at.spine, at.character, present);
            let hit = load_cache(&mut io.port(), &key, title, data);
            let cacheable = if hit {
                false
            } else {
                load_metadata(io, filename, selection.digest(), at, present, title, data)
            };
            // A card pulled meanwhile may have cut the lookup short.
            if io.port().stat("/newt-sd/Newt", false).is_ok() { *pending = None; }
            if pending.is_none() {
                *save_key = cacheable.then_some((book, at, present));
            }
        });
    }

    #[inline(never)]
    pub(super) fn save_cache(&mut self, home: &mut Home<'_>, selection: &SelectionAuthority,
        at: Locator, present: bool, wake_requested: &dyn Fn() -> bool,
    ) {
        if wake_requested() || self.save_key != Some((selection.book_id(), at, present)) { return; }
        let Some(filename) = newt_core::library_name::name_bytes(&selection.identity().filename) else { return; };
        let key = Key::new(*selection.digest(), filename, at.spine, at.character, present);
        let value = Value {
            title: self.title.as_slice(),
            chapter: &self.data.chapter_title,
            percent: if self.data.progress_unavailable { -1 } else { self.data.percent },
        };
        if home.with_storage_io(|_, io| write_cache(&mut io.port(), &key, &value, wake_requested)).unwrap_or(false) {
            self.save_key = None;
        }
    }

    // Replace before changing Meta: even a cut between the two publications
    // must not leave a stale same-place projection ahead of the new records.
    pub(super) fn prepare_exit_cache(&mut self, ready: bool, native: &mut impl Native, filename: &str,
        capture: &ExitMetadata, stop: &dyn Fn() -> bool, invalidate_on_refusal: bool,
    ) -> bool {
        self.clear_save_key();
        let at = capture.locator;
        let chapter = capture.section_at(at).label;
        if ready && capture.percent <= 100
            && !chapter.is_empty() && chapter.len() < newt_reader_navigation::TITLE_BYTES
            && let Some(title) = self.title_to_publish()
        {
            let key = Key::new(capture.digest, filename.as_bytes(), at.spine, at.character, true);
            let value = Value { title, chapter, percent: i32::from(capture.percent) };
            if write_cache(native, &key, &value, stop) { return true; }
        }
        // A refused projection must still allow a fresh Meta fallback when Meta will change.
        if invalidate_on_refusal {
            !stop() && crate::reader_metadata::invalidate_home_cache(native)
        } else {
            !stop()
        }
    }

    pub(super) fn keep_place(&mut self) {
        if let Some((_, _, present)) = self.pending.as_mut() { *present = false; }
        self.save_key = None;
    }

    pub(super) fn status(&mut self, selection: &SelectionAuthority, saves: &ReadingSaveNotice, ready: bool) {
        let flags = selection.flags();
        self.data.set_card(newt_stage_home::card_flags(flags & flag::CARD_MISSING != 0,
            flags & flag::SAMPLE_CHOSEN != 0, selection.active()));
        self.data.flags = saves.project(self.data.flags).flags;
        self.set_reading_available(ready);
    }

    #[inline(never)]
    pub(super) fn view(&mut self, selection: &SelectionAuthority, sleep: bool) -> HomeData<'_> {
        let book_title = if sleep { self.title.as_slice() }
            else if !selection.active() { newt_stage_home::SAMPLE_TITLE }
            else if self.title[0] == 0 { b"Your SD book" }
            else { self.title.as_slice() };
        HomeData {
            clock: None, book_title: Some(book_title), chapter_title: self.data.chapter_title,
            percent: self.data.percent, reading_available: self.data.reading_available,
            progress_unavailable: self.data.progress_unavailable, fixture_cover: self.data.fixture_cover,
            flags: self.data.flags, device_description: self.data.device_description,
        }
    }

    pub(super) fn clear_title(&mut self) {
        self.pending = None;
        self.save_key = None;
        self.title.fill(0);
    }

    pub(super) fn clear_position(&mut self) {
        self.save_key = None;
        self.data.progress_unavailable = true;
        self.data.percent = -1;
        self.data.clear_chapter();
    }

    pub(super) fn set_reading_available(&mut self, value: bool) { self.data.reading_available = value; }
    pub(super) fn set_finished(&mut self, value: bool) { self.data.set_finished(value); }

    pub(super) fn take(&mut self) -> HomeData<'static> {
        self.save_key = None;
        core::mem::take(self.data)
    }

    pub(super) fn restore(&mut self, data: HomeData<'static>) {
        self.save_key = None;
        *self.data = data;
    }

    pub(super) fn replace(&mut self) -> (&mut [u8; 256], &mut HomeData<'static>) {
        self.save_key = None;
        self.pending = None;
        (self.title, self.data)
    }

    pub(super) fn live_page(&mut self, home: &mut Home<'_>, selection: &SelectionAuthority,
        session: Option<&mut Session>, label: &[u8],
    ) -> (&mut [u8; 256], &mut HomeData<'static>) {
        // A page with no usable label keeps the saved Home chapter as before.
        if !self.data.set_chapter(Some(label)) { self.resolve(home, selection, session); }
        self.replace()
    }

    pub(super) fn set_title(&mut self, title: &[u8]) {
        self.save_key = None;
        self.title.fill(0);
        let n = title.len().min(self.title.len() - 1);
        self.title[..n].copy_from_slice(&title[..n]);
    }

    pub(super) fn title_to_publish(&self) -> Option<&[u8; 256]> {
        (self.title[0] != 0).then_some(self.title)
    }
}

#[inline(never)]
fn load_metadata(io: &newt_native_io::UiIo, filename: &str, digest: &[u8; 32], at: Locator,
    present: bool, title: &mut [u8; 256], data: &mut HomeData<'_>,
) -> bool {
    const _: () = assert!(crate::reader_book::CACHE_ROOT.len() <= newt_native_storage::HomeMetadata::MAX_ROOT_BYTES);
    let lookup = newt_native_storage::HomeMetadata::new(
        digest, &newt_phased_reader::semantic_metadata::SDK);
    super::checkpoint::with_ownerless_pages(io, filename, &lookup,
        |pages| super::boot::load_sd_home(pages, &lookup, at, present, title, data))
        .unwrap_or(false)
}

fn read_exact(native: &mut impl Native, fd: i32, mut out: &mut [u8]) -> bool {
    while !out.is_empty() {
        match native.read(fd, out) {
            Ok(got) if got != 0 && got <= out.len() => out = &mut out[got..],
            _ => return false,
        }
    }
    true
}

fn write_all(native: &mut impl Native, fd: i32, mut bytes: &[u8]) -> bool {
    while !bytes.is_empty() {
        match native.write(fd, bytes) {
            Ok(wrote) if wrote != 0 => match bytes.get(wrote..) {
                Some(tail) => bytes = tail,
                None => return false,
            },
            _ => return false,
        }
    }
    true
}

pub(super) fn read_pair(native: &mut impl Native, pair: &mut [u8; cache::FILE_BYTES]) -> bool {
    let Ok(fd) = native.open(CACHE_PATH, Open::SourceReadOnly) else { return false; };
    let ok = matches!(native.fstat(fd), Ok(info) if info.kind == Kind::Regular && info.size == cache::FILE_BYTES as i64)
        && read_exact(native, fd, pair);
    native.close(fd).is_ok() && ok
}

// Keep the 1,024-byte pair buffer off resolve()'s stack while load_sd_home runs.
#[inline(never)]
fn load_cache(native: &mut impl Native, key: &Key, title: &mut [u8; 256], data: &mut HomeData<'_>) -> bool {
    let mut pair = [0u8; cache::FILE_BYTES];
    if !read_pair(native, &mut pair) { return false; }
    let Some(percent) = cache::decode_pair(
        &pair, key, &newt_phased_reader::semantic_metadata::SDK, title, &mut data.chapter_title,
    ) else { return false; };
    if percent >= 0 { data.set_percent(percent, false); }
    true
}

#[inline(never)]
fn write_cache(native: &mut impl Native, key: &Key, value: &Value<'_>, wake_requested: &dyn Fn() -> bool) -> bool {
    enum Mode { Update(i32), Repair(i32), Create }
    let sdk = &newt_phased_reader::semantic_metadata::SDK;
    if wake_requested() { return false; }
    let mut pair = [0u8; cache::FILE_BYTES];
    let mode = match native.open(CACHE_PATH, Open::ReadWrite) {
        Ok(fd) if wake_requested() => {
            let _ = native.close(fd);
            return false;
        }
        Ok(fd) => match native.fstat(fd) {
            Ok(info) if info.kind == Kind::Regular && info.size == cache::FILE_BYTES as i64 => {
                // Never truncate an intact 1,024-byte pair on a transient read failure.
                if wake_requested() || !read_exact(native, fd, &mut pair) {
                    let _ = native.close(fd);
                    return false;
                }
                Mode::Update(fd)
            }
            Ok(info) if info.kind == Kind::Regular => Mode::Repair(fd),
            _ => {
                let _ = native.close(fd);
                return false;
            }
        },
        Err(Error::Missing) => Mode::Create,
        Err(_) => return false,
    };
    let active = if matches!(mode, Mode::Update(_)) { cache::active_slot_index(&pair) } else { None };
    let (target, next_gen) = cache::next_slot(&pair);
    let (s0, s1) = pair.split_at_mut(cache::SLOT_BYTES);
    let (slot, other) = if target == 0 { (s0, s1) } else { (s1, s0) };
    if wake_requested() || !cache::encode_slot(key, value, sdk, next_gen, slot) {
        if let Mode::Update(fd) | Mode::Repair(fd) = mode { let _ = native.close(fd); }
        return false;
    }
    if let Mode::Update(fd) = mode
        && active == Some(1 - target)
        && cache::same_projection(other, slot)
    {
        return native.close(fd).is_ok();
    }
    // Finish write, sync and close together once a mutation starts.
    match mode {
        Mode::Update(fd) => {
            let at = (target * cache::SLOT_BYTES) as u32;
            let ok = native.seek(fd, at) == Ok(u64::from(at))
                && !wake_requested()
                && write_all(native, fd, slot)
                && native.sync(fd).is_ok();
            native.close(fd).is_ok() && ok
        }
        Mode::Repair(fd) => {
            let ok = native.seek(fd, 0) == Ok(0)
                && !wake_requested()
                && native.truncate(fd, 0).is_ok()
                && write_all(native, fd, &pair)
                && native.sync(fd).is_ok();
            native.close(fd).is_ok() && ok
        }
        Mode::Create => {
            if wake_requested() { return false; }
            let _ = native.mkdir("/newt-sd/Newt/Cache");
            if wake_requested() { return false; }
            let Ok(fd) = native.open(CACHE_PATH, Open::CreateExclusiveWriteOnly) else { return false; };
            let ok = write_all(native, fd, &pair) && native.sync(fd).is_ok();
            native.close(fd).is_ok() && ok
        }
    }
}

impl Runtime {
    pub(super) fn resolve_home(&mut self, home: &mut Home<'_>) {
        self.projection.resolve(home, &self.selection, self.session.as_deref_mut());
    }

    pub(super) fn cache_ready(&self) -> bool {
        self.progress_ready && self.recovery.is_none() && !self.saves.unconfirmed()
            && self.selection.active()
            && self.selection.flags() & (flag::TITLE_DEFERRED | flag::CARD_MISSING | flag::SAMPLE_CHOSEN
                | flag::COMMIT_OWED) == 0
            && self.selection.selection_verified(&mut || self.session.as_ref().is_none_or(|session|
                session.verification.state() == crate::reader_verification::Verification::Verified))
    }

    pub(super) fn save_home_cache(&mut self, home: &mut Home<'_>, wake_requested: &dyn Fn() -> bool) {
        if !self.cache_ready() || home.facts.barrier_owed() { return; }
        self.projection.save_cache(home, &self.selection, self.saved.locator,
            self.selection.saved_progress_present(), wake_requested);
    }
}
