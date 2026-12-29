// SPDX-License-Identifier: MIT
//! One short view of the SAME app publication, also lent during restart drain.
#![forbid(unsafe_code)]
use crate::{app_dev::Put, app_image::{Application, Events, Home, Reader}, dev_usb::{Bridge, Diagnostics, PanelRing, Status}};
use super::display::DisplayReceipt;
use newt_c3_board::hardware::{HardwareError, HardwareReader};
use newt_core::{app::Screen, frame, preferences::Orientation, update_confirm::{self, FirstScreen}};

/// Actual scalar observations captured before the exclusive dispatch loan.
/// There is no app/catalog/controller owner here and no retained view.
#[derive(Clone, Copy)]
pub struct Facts {
    #[cfg(feature = "touch-ui")]
    touch_enabled: bool,
    screen: Screen,
    library_count: u32,
    library_selected: u32,
    first_screen: FirstScreen,
    fingerprint: u64,
}
impl Facts {
    pub fn current(ui: &Application<'_>) -> Self {
        let count = if ui.app.screen == Screen::Library { ui.catalog.as_ref().map_or(0, |catalog| catalog.size() as u32) } else { 0 };
        Self {
            #[cfg(feature = "touch-ui")]
            touch_enabled: !ui.home_unseen && ui.visit.setup_phase() == crate::computer_setup::Phase::Idle,
            screen: ui.app.screen, library_count: count,
            library_selected: if count == 0 { 0 } else { ui.library.selected.min(count as usize - 1) as u32 },
            first_screen: ui.first_screen, fingerprint: ui.device_fingerprint }
    }
}
pub struct Published<'a, 'sdk> {
    pub facts: Facts,
    pub displayed: &'a DisplayReceipt,
    pub hardware: &'a mut HardwareReader<'sdk>,
    pub bridge: &'a mut Bridge,
    pub link: &'a mut newt_core::dev_link::LinkWatch,
    pub panels: &'a PanelRing,
    /// False while draining for a restart, when no card write may begin.
    pub writes: bool,
}
impl Published<'_, '_> {
    pub fn poll(&mut self, home: &mut Home<'_>, reader: &impl Reader, logical: &newt_core::frame::Frame,
        events: &mut Events<'_, '_>, setup_rx: Option<(&mut dyn crate::computer_setup::Receive, bool)>,
    ) -> Result<(), HardwareError> {
        events.task.gate().with_pending(|pending| self.bridge.drain_pending(pending));
        let facts = reader.facts();
        let free_heap = self.hardware.free_heap_bytes()?;
        let largest = self.hardware.largest_heap_block_bytes()?;
        let orientation = if self.displayed.valid { self.displayed.orientation() } else { Orientation::Portrait };
        let landscape = orientation.is_landscape();
        let status = Status { generation: self.displayed.generation, refresh_ms: self.displayed.refresh_ms,
            free_heap, dropped: events.control.dropped(), screen: self.facts.screen as u32,
            width: (if landscape { frame::HEIGHT } else { frame::WIDTH }) as u32,
            height: (if landscape { frame::WIDTH } else { frame::HEIGHT }) as u32,
            ready: self.displayed.valid, orientation, monochrome: !self.displayed.grayscale };
        let mut diagnostics = Diagnostics::default();
        reader.diagnostics(&mut diagnostics);
        diagnostics.reader_status = facts.status;
        diagnostics.reader_open = facts.opened;
        diagnostics.progress_ready = facts.progress_ready;
        diagnostics.actual_spine = facts.spine;
        diagnostics.actual_character = facts.character;
        diagnostics.current_book = facts.book;
        diagnostics.free_heap = free_heap;
        diagnostics.largest_block = largest;
        diagnostics.opening = events.control.active();
        diagnostics.library_count = self.facts.library_count;
        diagnostics.library_selected = self.facts.library_selected;
        diagnostics.device_fingerprint = self.facts.fingerprint;
        // An owed reopen is card work about to start, as an open in progress.
        let put = if self.writes { Put::Admits(newt_core::dev_put::Facts { home: self.facts.screen == Screen::Home,
            reader_open: facts.opened, opening: diagnostics.opening || facts.reopen_owed }) } else { Put::Unavailable };
        let clock = home.bus.board.monotonic_clock();
        let mut channel = home.bus.log.dev_channel(clock, self.link);
        if let Some((rx, ready)) = setup_rx { channel.route_setup(rx, ready); }
        #[cfg(feature = "hub")]
        let mut hub = |read: crate::app_dev::HubRead<'_>| match read {
            crate::app_dev::HubRead::State(part, out) =>
                read_hub_state(&mut home.bus.board, &mut home.facts, part, out),
            #[cfg(feature = "hub-adoption-bench")]
            crate::app_dev::HubRead::Roster(offset, bytes) =>
                matches!(put, Put::Admits(facts) if newt_core::dev_put::admit(facts).is_ok())
                    && read_roster(&mut home.bus.board, offset, bytes),
        };
        let mut publication = crate::app_dev::Publication { status, frame: facts.frame(self.facts.screen, logical), queue: events.queue,
            #[cfg(feature = "touch-ui")]
            touch_generation: if self.writes && self.facts.touch_enabled && !diagnostics.opening && !facts.reopen_owed {
                self.displayed.touch.interactive_generation()
            } else { None },
            panels: self.panels, diagnostics, put,
            #[cfg(feature = "hub")]
            hub: matches!(put, Put::Admits(facts) if !facts.reader_open && !facts.opening).then_some(&mut hub),
        };
        crate::app_dev::poll(self.bridge, &mut channel, &mut publication, crate::app_dev::build_id(),
            update_confirm::image_confirmed(self.facts.first_screen));
        let put = publication.put;
        if let Put::Granted(session) = put {
            super::card_write::lease(self.bridge, self.link, home, events, session);
        }
        #[cfg(feature = "dev-usb-sd-maint")]
        if let Put::GrantedSdMaint(session) = put {
            super::card_write::sd_maint_lease(self.bridge, self.link, home, events, session);
        }
        Ok(())
    }
}

/// The saved Hub status and the setup file, read as setup itself reads them.
#[cfg(feature = "hub")]
#[inline(never)]
fn read_hub_state(
    board: &mut newt_c3_board::Board<'_>,
    facts: &mut newt_native_storage::reading_state::StateFacts,
    part: crate::dev_usb::HubPart, out: &mut dyn core::fmt::Write,
) -> bool {
    use crate::dev_usb::HubPart;
    use newt_native_storage::{hub_journal::HubJournalFile, hub_state_probe::{self as probe, SavedHub, Scratch},
        hub_store::SuiteCardJournal, reading_state::FIRMWARE_STATE};

    let Some(mut scratch) = newt_sdk_heap::Fixed::try_new_with(Scratch::new) else { return false; };
    let _ = board.ensure_sd_mounted();
    let read = board.with_reader_io(|_, io| {
        let mut native = io.port();
        match part {
            HubPart::Card => probe::write_card(&mut native, &mut scratch, out),
            HubPart::Hub => write!(out, "{}", HubJournalFile::new(&mut native, facts, FIRMWARE_STATE)
                .map_or(SavedHub::UNREADABLE, |file|
                    SavedHub::read_status(&mut SuiteCardJournal::preserve(file), &mut scratch))),
        }
    });
    let written = match (read, part) {
        (Ok(written), _) => written,
        (Err(_), HubPart::Hub) => write!(out, "{}", SavedHub::UNREADABLE),
        (Err(_), HubPart::Card) => probe::write_unreadable_card(out),
    };
    written.is_ok()
}

#[cfg(feature = "hub-adoption-bench")]
fn read_roster(board: &mut newt_c3_board::Board<'_>, offset: u32, bytes: &mut [u8]) -> bool {
    use newt_native_storage::{Kind, Native, Open};
    use newt_core::hub_roster_state::FILE_BYTES;

    if newt_native_io::close_lost() { return false; }
    board.with_reader_io(|_, io| {
        let mut native = io.port();
        let Ok(fd) = native.open_cstr(c"/newt-sd/Newt/State/newt-hub.nhr", Open::ReadNonblock)
            else { return false; };
        let read = matches!(native.fstat(fd), Ok(stat) if stat.kind == Kind::Regular && stat.size == FILE_BYTES as i64)
            && native.seek(fd, offset) == Ok(u64::from(offset))
            && native.read(fd, bytes) == Ok(bytes.len());
        native.close(fd).is_ok() && read && !newt_native_io::close_lost()
    }).unwrap_or(false)
}
