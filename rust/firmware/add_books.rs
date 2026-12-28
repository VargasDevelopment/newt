// SPDX-License-Identifier: MIT
//! Card, display and page requests stay on the update UI task.
use core::{cell::RefCell, ffi::CStr, fmt::Write};
#[cfg(not(feature = "a4"))]
use newt_c3_board::{Board, hardware::HardwareReader};
#[cfg(feature = "a4")]
use newt_c3_board::Board;
use newt_core::{
    add_books::{self, Admission, CardError, CommitStep, Outcome, Sha256, Visit},
    frame::{Frame, INPUT_CAPS}, library_name::FILENAME_BYTES, update_mode_request::UpdateModeRequest,
    wifi_network_store::workflow::NativeWipe, zip_container::Status,
};
use newt_native_io::{add_books::FatCard, add_books_network as http};
#[cfg(feature = "dev-usb")]
use newt_native_io::add_books::disk_retries;
use newt_phased_reader::{imported_revision::RevisionHasher, phase_storage::{BANK_BYTES, Storage}};
use newt_device_ui::device_copy;
use crate::{app_image::Events, reader_hash::MbedHasher, update_ui::{ModeUi, TouchContinuity}, wifi_secrets::Wipe};
mod screens;
use http::{Network, Received, Request};
use screens::Screen;

const HOST: &[u8] = b"192.168.4.1";
const ORIGIN: &[u8] = b"http://192.168.4.1";
const TOKEN_BYTES: usize = 32;
const GONE: &str = newt_device_ui::named_copy!(device_copy::VISIT_ENDED, device_copy::DEVICE_SHORT_NAME);
const PAGE: &[u8] = include_bytes!("add_books/page.html");
const TOKEN_OFFSET: usize = {
    let marker = b"00000000000000000000000000000000";
    let mut offset = 0;
    let mut matched = 0;
    while matched < TOKEN_BYTES {
        assert!(offset < PAGE.len());
        if PAGE[offset] == marker[matched] { matched += 1; } else { matched = 0; }
        offset += 1;
    }
    offset - TOKEN_BYTES
};

#[cfg(target_os = "none")]
const CSS: &[u8] = include_bytes!("add_books/page.css.gz");
#[cfg(target_os = "none")]
const JS: &[u8] = include_bytes!("add_books/page.js.gz");
#[cfg(not(target_os = "none"))]
const CSS: &[u8] = include_bytes!("add_books/page.css");
#[cfg(not(target_os = "none"))]
const JS: &[u8] = include_bytes!("add_books/page.js");

const IDLE_MS: u32 = 600_000;
const CHECK_BOOK_MS: u32 = 30_000;
const CHECK_VISIT_MS: u32 = 120_000;
const READING_RESERVE: u32 = 16 * 1024 * 1024;
const MAX_UPLOAD_BYTES: u32 = 128 * 1024 * 1024;
const MAX_REQUESTS: u16 = 256;
const MAX_BOOKS: usize = add_books::MAX_ATTEMPTS;
const VISIT_LIMIT: &[u8] = br#"{"why":"This visit reached its limit. Start Add books again for more.","stop":true}"#;

// A 15-minute visit at an estimated 120 mA uses 30 mAh (under 5% of
// the X3's 650 mAh). The lower cut also covers visits that run longer.
pub(crate) const START_CHARGE: u16 = 15;
const STOP_CHARGE: u16 = 10;
const BATTERY_POLL_MS: u32 = 5_000;
const RECEIVE_GAP_MS: u32 = 12_000;
const LOW_BATTERY: &[u8] = br#"{"why":"Battery is low. Press Done on your Newt, then charge it and try again.","stop":true}"#;
const BATTERY_UNKNOWN: &[u8] = br#"{"why":"Newt couldn't read its battery level. Try sending again.","retry":true}"#;
const NOT_CONFIRMED: &[u8] = br#"{"result":"unsure","retry":true}"#;

#[cfg(not(feature = "a4"))]
fn charge(hardware: &mut HardwareReader<'_>) -> Option<u16> {
    let battery = hardware.battery_status().ok()?;
    (battery.percentage_known && battery.percentage <= 100).then_some(battery.percentage)
}

#[cfg(not(feature = "a4"))]
pub(crate) fn power_ready(hardware: &mut HardwareReader<'_>) -> bool {
    charge(hardware).is_some_and(|percentage| percentage >= START_CHARGE)
}

fn session_token() -> [u8; TOKEN_BYTES] {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut token = [0; TOKEN_BYTES];
    for group in token.chunks_exact_mut(8) {
        let mut draw = http::random();
        for digit in group {
            *digit = HEX[(draw & 15) as usize];
            draw >>= 4;
        }
    }
    token
}

struct Hash(MbedHasher);
impl Sha256 for Hash {
    fn start() -> Result<Self, CardError> {
        // SAFETY: the boot has initialized the pinned SDK (or host fake), and
        // the yield hook only delays the task.
        let mut hash = unsafe { MbedHasher::new(Some(|| crate::app_power::delay_ms(1))) };
        if hash.begin() { Ok(Self(hash)) } else { Err(CardError) }
    }
    fn update(&mut self, bytes: &[u8]) -> Result<(), CardError> {
        RevisionHasher::update(&mut self.0, bytes).then_some(()).ok_or(CardError)
    }
    fn finish(mut self) -> Result<[u8; 32], CardError> {
        let mut digest = [0; 32];
        self.0.finish(&mut digest).then_some(digest).ok_or(CardError)
    }
}

fn read_only(_path: &CStr, _size: u32) -> Result<Admission, CardError> { Ok(Admission::Rejected) }

pub(crate) fn check_card() -> bool {
    // SAFETY: both callers hold the mounted drive on the owning UI task.
    let mut card = unsafe { FatCard::<Hash, _>::new(read_only) };
    add_books::check_card(&mut card).is_ok()
}

fn sweep_incoming() {
    // SAFETY: called once at Add books session start while this boot owns drive zero.
    let mut card = unsafe { FatCard::<Hash, _>::new(read_only) };
    let _ = add_books::sweep_incoming(&mut card);
}

#[derive(Clone, Copy)]
enum ChargeIssue { Low, Unreadable }

#[derive(Clone, Copy)]
enum Receipt {
    Transfer(Outcome),
    Battery(ChargeIssue),
}

impl Receipt {
    fn reply(self, request: &Request) {
        match self {
            Self::Transfer(outcome) => reply_outcome(request, outcome),
            Self::Battery(ChargeIssue::Low) => request.json(LOW_BATTERY),
            Self::Battery(ChargeIssue::Unreadable) => request.json(BATTERY_UNKNOWN),
        }
    }
}

#[derive(Clone, Copy)]
struct Attempt {
    name: [u8; FILENAME_BYTES],
    size: u32,
    result: Option<Receipt>,
}

impl Attempt {
    const EMPTY: Self = Self { name: [0; FILENAME_BYTES], size: 0, result: None };
    fn outcome(&self) -> Option<Outcome> {
        Some(match self.result? {
            Receipt::Transfer(outcome) => outcome,
            Receipt::Battery(_) => Outcome::Interrupted,
        })
    }
    fn name(&self) -> &[u8] {
        CStr::from_bytes_until_nul(&self.name).map_or(b"", CStr::to_bytes)
    }
}

struct Session {
    visit: Visit,
    token: [u8; TOKEN_BYTES],
    #[cfg(feature = "dev-add-books-sta")]
    host: [u8; 24],
    #[cfg(feature = "dev-add-books-sta")]
    host_len: usize,
    #[cfg(feature = "dev-add-books-sta")]
    origin: [u8; 32],
    #[cfg(feature = "dev-add-books-sta")]
    origin_len: usize,
    attempts: [Attempt; MAX_BOOKS],
    count: usize,
    requests: u16,
    attempted_bytes: u32,
    checking_ms: u32,
}

impl Session {
    #[cfg(not(feature = "dev-add-books-sta"))]
    fn new() -> Self {
        Self {
            visit: Visit::default(), token: session_token(), attempts: [Attempt::EMPTY; MAX_BOOKS],
            count: 0, requests: 0, attempted_bytes: 0, checking_ms: 0,
        }
    }
    #[cfg(feature = "dev-add-books-sta")]
    fn new(ip: &[u8]) -> Self {
        let mut host = [0u8; 24];
        let mut origin = [0u8; 32];
        let src = if ip.is_empty() { HOST } else { ip };
        let host_len = src.len().min(host.len());
        host[..host_len].copy_from_slice(&src[..host_len]);
        origin[..7].copy_from_slice(b"http://");
        let origin_len = 7 + host_len.min(origin.len() - 7);
        origin[7..origin_len].copy_from_slice(&host[..origin_len - 7]);
        Self {
            visit: Visit::default(), token: session_token(),
            host, host_len, origin, origin_len,
            attempts: [Attempt::EMPTY; MAX_BOOKS],
            count: 0, requests: 0, attempted_bytes: 0, checking_ms: 0,
        }
    }
    fn expected_host(&self) -> &[u8] {
        #[cfg(feature = "dev-add-books-sta")]
        { &self.host[..self.host_len] }
        #[cfg(not(feature = "dev-add-books-sta"))]
        { HOST }
    }
    fn expected_origin(&self) -> &[u8] {
        #[cfg(feature = "dev-add-books-sta")]
        { &self.origin[..self.origin_len] }
        #[cfg(not(feature = "dev-add-books-sta"))]
        { ORIGIN }
    }
    fn added(&self) -> usize {
        self.attempts[..self.count].iter().filter(|attempt| attempt.outcome() == Some(Outcome::Added)).count()
    }

    fn record(&mut self, request: &Request, index: usize, receipt: Receipt) {
        self.attempts[index].result = Some(receipt);
        receipt.reply(request);
    }

    fn reply_page(&self, request: &Request) {
        let mut bytes = [0; PAGE.len()];
        bytes.copy_from_slice(PAGE);
        bytes[TOKEN_OFFSET..TOKEN_OFFSET + TOKEN_BYTES].copy_from_slice(&self.token);
        request.reply(c"200 OK", c"text/html; charset=utf-8", &bytes);
    }

    fn request(&mut self, request: &Request, panel: &mut Panel<'_, '_, '_, '_>) -> bool {
        #[cfg(feature = "dev-add-books-sta")]
        if request.post() && request.path() == b"/dev/done" {
            request.json(br#"{"ok":true}"#);
            panel.last_activity = panel.now().wrapping_sub(IDLE_MS);
            panel.exit = true;
            return true;
        }
        if !request.matches(c"Host", self.expected_host())
            || request.post() && (!request.matches(c"Origin", self.expected_origin()) || !request.matches(c"X-Newt-Session", &self.token)) {
            request.reply(c"403 Forbidden", c"text/plain", b"This isn't open on your Newt.");
            return false;
        }
        panel.mark_active();
        let path = request.path();
        // A spent visit can still answer whether an earlier upload arrived.
        if let Some(index) = request_index(path, b"/results/", self.count).filter(|_| request.post()) {
            if let Some(receipt) = self.attempts[index].result { receipt.reply(request); }
            else { request.json(br#"{"pending":true}"#); }
            return false;
        }
        if self.requests >= MAX_REQUESTS {
            request.json(VISIT_LIMIT);
            return false;
        }
        self.requests += 1;
        if !request.post() {
            match path {
                b"/" => self.reply_page(request),
                b"/style.css" => request.asset(c"text/css", CSS, cfg!(target_os = "none")),
                b"/books.js" => request.asset(c"text/javascript", JS, cfg!(target_os = "none")),
                _ => request.reply(c"404 Not Found", c"text/plain", b"This isn't open on your Newt."),
            }
            return false;
        }
        if path == b"/books/names" {
            self.preflight(request, panel);
            return false;
        }
        let Some(index) = request_index(path, b"/books/", self.count) else {
            request.reply(c"410 Gone", c"text/plain", GONE.as_bytes());
            return false;
        };
        let attempt = self.attempts[index];
        if let Some(receipt) = attempt.result {
            receipt.reply(request);
            return false;
        }
        if request.size() != attempt.size as usize || attempt.size == 0 {
            self.record(request, index, Receipt::Transfer(Outcome::BadSize));
            return false;
        }
        if self.attempted_bytes.saturating_add(attempt.size) > MAX_UPLOAD_BYTES || self.checking_ms >= CHECK_VISIT_MS {
            request.json(VISIT_LIMIT);
            return false;
        }
        if let Some(issue) = panel.upload_blocked() {
            self.record(request, index, Receipt::Battery(issue));
            #[cfg(feature = "a4")]
            panel.refresh_join_battery(self.added());
            return false;
        }
        let (position, total) = position(request);
        let added = self.added();
        panel.confirming = false;
        panel.show_receiving(&attempt, position, total, added);
        panel.mark_active();
        // These synchronous closures use the same panel only in disjoint calls:
        // receive consumes HTTP bytes, then admission borrows the screen RAM.
        let panel = RefCell::new(panel);
        let result = {
            // SAFETY: this session owns the mounted drive and serves one request at a time.
            let mut card = unsafe { FatCard::<Hash, _>::new(|path: &CStr, _| {
                let mut panel = panel.borrow_mut();
                let started = panel.now();
                let remaining = CHECK_VISIT_MS.saturating_sub(self.checking_ms);
                let result = panel.admit(path, remaining.min(CHECK_BOOK_MS));
                self.checking_ms = self.checking_ms.saturating_add(panel.now().wrapping_sub(started));
                result
            }) };
            self.visit.add(&mut card, attempt.name(), attempt.size, READING_RESERVE,
                &mut [0; 1536], http::random,
                |buffer| {
                    let count = panel.borrow_mut().receive(request, buffer, &attempt, position, total, added)?;
                    self.attempted_bytes += count as u32;
                    Some(count)
                },
                |step| panel.borrow_mut().commit(step, &attempt, position, total, added))
        };
        let panel = panel.into_inner();
        let receipt = if result == Outcome::Interrupted && panel.low_battery {
            Receipt::Battery(ChargeIssue::Low)
        } else {
            Receipt::Transfer(result)
        };
        self.record(request, index, receipt);
        // The book's checks, read-back and reply block the loop, and Join's
        // repaint voids taps aimed at the page before it, so input that came
        // meanwhile is answered now, as for a book that can no longer stop.
        // A visit already ending or expired takes none.
        let stopped = panel.exit || panel.idle() || panel.reader_leaves(false);
        if !stopped {
            panel.mark_active();
            panel.show_join(self.added());
        }
        stopped
    }

    fn preflight(&mut self, request: &Request, panel: &mut Panel<'_, '_, '_, '_>) {
        if let Some(issue) = panel.upload_blocked() {
            Receipt::Battery(issue).reply(request);
            #[cfg(feature = "a4")]
            panel.refresh_join_battery(self.added());
            return;
        }
        if self.count >= MAX_BOOKS || self.checking_ms >= CHECK_VISIT_MS || self.attempted_bytes >= MAX_UPLOAD_BYTES {
            return request.json(VISIT_LIMIT);
        }
        let mut header = [0; 16];
        let size = request.header(c"X-Newt-Size", &mut header)
            .then(|| CStr::from_bytes_until_nul(&header).ok())
            .flatten()
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u32>().ok());
        let Some(size) = size else { return reply_outcome(request, Outcome::BadSize); };
        let mut attempt = Attempt { size, ..Attempt::EMPTY };
        let length = request.size();
        if length == 0 || length >= FILENAME_BYTES { return reply_outcome(request, Outcome::BadName); }
        let mut received = 0;
        while received < length {
            match request.receive(&mut attempt.name[received..length]) {
                Received::Bytes(n) => { received += n; panel.mark_active(); }
                _ => return reply_outcome(request, Outcome::Interrupted),
            }
        }
        // SAFETY: preflight runs on the UI task that owns the mounted card.
        let mut card = unsafe { FatCard::<Hash, _>::new(read_only) };
        attempt.result = self.visit.preflight(&mut card, &attempt.name[..length], size, READING_RESERVE)
            .map(Receipt::Transfer);
        self.attempts[self.count] = attempt;
        self.count += 1;
        if let Some(receipt) = attempt.result { return receipt.reply(request); }
        let mut bytes = [0; 24];
        let mut row = crate::serial_console::Row::new(&mut bytes);
        let _ = write!(row, "{{\"id\":{}}}", self.count);
        request.json(&row.bytes[..row.length]);
    }
}
impl Drop for Session {
    fn drop(&mut self) { Wipe.wipe(&mut self.token); }
}

fn request_index(path: &[u8], prefix: &[u8], count: usize) -> Option<usize> {
    let id: usize = core::str::from_utf8(path.strip_prefix(prefix)?).ok()?.parse().ok()?;
    id.checked_sub(1).filter(|&index| index < count)
}

fn position(request: &Request) -> (usize, usize) {
    let mut buffer = [0; 16];
    if request.header(c"X-Newt-Position", &mut buffer) {
        let parsed = (|| {
            let position = CStr::from_bytes_until_nul(&buffer).ok()?.to_str().ok()?;
            let (index, total) = position.split_once('/')?;
            let index = index.parse::<usize>().ok()?;
            let total = total.parse::<usize>().ok()?;
            (index > 0 && index <= total && total <= MAX_BOOKS).then_some((index, total))
        })();
        if let Some(parsed) = parsed { return parsed; }
    }
    (1, 1)
}

fn reply_outcome(request: &Request, outcome: Outcome) {
    let result = match outcome {
        Outcome::Added => Some(br#"{"result":"added"}"#.as_slice()),
        Outcome::AlreadyOnNewt => Some(br#"{"result":"same"}"#.as_slice()),
        Outcome::NotConfirmed => Some(NOT_CONFIRMED),
        Outcome::Interrupted => Some(br#"{"result":"interrupted","retry":true}"#.as_slice()),
        _ => None,
    };
    if let Some(result) = result { return request.json(result); }
    let mut bytes = [0; 144];
    let mut row = crate::serial_console::Row::new(&mut bytes);
    let _ = write!(row, "{{\"why\":\"{}\"}}", core::str::from_utf8(screens::reason(outcome)).unwrap_or(""));
    request.json(&row.bytes[..row.length]);
}

struct Panel<'a, 'sdk, 'events, 'task> {
    ui: &'a mut ModeUi<'sdk>,
    frame: &'a mut Frame,
    events: &'a mut Events<'events, 'task>,
    join: http::Join,
    last_activity: u32,
    exit: bool,
    home_requested: [bool; INPUT_CAPS.touch.is_some() as usize],
    confirming: bool,
    last_battery_poll: u32,
    low_battery: bool,
    #[cfg(feature = "a4")]
    shown_join_battery: (bool, u16),
}

impl Panel<'_, '_, '_, '_> {
    fn home_requested(&self) -> bool { self.home_requested.first() == Some(&true) }

    fn now(&mut self) -> u32 { self.ui.bus.board.millis() }
    fn mark_active(&mut self) { self.last_activity = self.now(); }
    fn idle(&mut self) -> bool { self.now().wrapping_sub(self.last_activity) >= IDLE_MS }

    fn upload_blocked(&mut self) -> Option<ChargeIssue> {
        if self.low_battery { return Some(ChargeIssue::Low); }
        self.last_battery_poll = self.now();
        #[cfg(feature = "a4")]
        let level = self.ui.read_battery_percent();
        #[cfg(not(feature = "a4"))]
        let level = charge(&mut self.ui.bus.board.hardware_reader());
        match level {
            None => Some(ChargeIssue::Unreadable),
            Some(level) if level <= STOP_CHARGE => {
                self.low_battery = true;
                Some(ChargeIssue::Low)
            }
            Some(_) => None,
        }
    }

    fn battery_cut_due(&mut self) -> bool {
        if self.now().wrapping_sub(self.last_battery_poll) >= BATTERY_POLL_MS {
            let _ = self.upload_blocked();
        }
        self.low_battery
    }

    /// The next press or tap. On touch devices every action this boot takes
    /// repaints or restarts, so touch waits for that page instead of resuming.
    fn next_action(&mut self) -> Option<newt_core::app::Action> {
        if self.home_requested() { return None; }
        let action = self.press().or_else(|| {
            use newt_input_policy::touch_dispatch::{PanelAction, action_with_selection};
            match self.ui.take_panel(self.events)? {
                PanelAction::Tap(tap) => action_with_selection(tap, |_| false),
                PanelAction::Home => {
                    self.home_requested.fill(true);
                    None
                }
            }
        })?;
        self.ui.suspend_touch(self.events.control);
        self.mark_active();
        Some(action)
    }

    fn press(&mut self) -> Option<newt_core::app::Action> {
        use newt_core::app::Action;
        while let Some(item) = self.events.queue.try_receive() {
            let newt_input_policy::native::QueueItem::Physical(event) = item else { continue; };
            let action = self.events.control.consume_physical(event, newt_input_policy::Screen::Other);
            self.mark_active();
            use newt_input_policy::{Action as Key, Consumption::Action as Press};
            match action {
                Press(Key::Back) => return Some(Action::Back),
                Press(Key::Activate) => return Some(Action::Activate),
                Press(Key::Sleep) => return Some(Action::Sleep),
                _ => {}
            }
        }
        None
    }

    fn show(&mut self, screen: &Screen<'_>, radio_on: bool, continuity: TouchContinuity) {
        let _ = self.ui.paint_page(self.frame, radio_on, self.events.control, continuity, false, screen);
    }

    fn show_join(&mut self, added: usize) {
        // Join has no Stop prompt, so none is left open behind it.
        self.confirming = false;
        // Not `show`: `Screen::Join` borrows `self.join`, and a copy would leave
        // the password on the stack.
        let _ = self.ui.paint_page(self.frame, true, self.events.control, TouchContinuity::Retire, false,
            &Screen::Join { join: &self.join, added });
        #[cfg(feature = "a4")]
        {
            self.shown_join_battery = self.ui.battery_display();
        }
    }

    #[cfg(feature = "a4")]
    fn refresh_join_battery(&mut self, added: usize) {
        let current = self.ui.battery_display();
        if current != self.shown_join_battery {
            // Same Join page with updated status bar; preserve touch continuity.
            let _ = self.ui.paint_page(self.frame, true, self.events.control, TouchContinuity::Preserve, false,
                &Screen::Join { join: &self.join, added });
            self.shown_join_battery = current;
        }
    }

    fn show_receiving(&mut self, attempt: &Attempt, position: usize, total: usize, added: usize) {
        let state = if self.confirming { screens::Receiving::ConfirmStop } else { screens::Receiving::Book };
        // Every call transitions between Join, Receiving::Book, and Receiving::ConfirmStop,
        // where Back changes meaning; retire stale contacts across each transition.
        self.show(&Screen::Receiving { attempt, position, total, added, state }, true, TouchContinuity::Retire);
    }

    /// Answer input while the book can still stop, repainting Receiving when
    /// its Stop prompt opens or closes. Returns `true` when the visit ends.
    fn drain_confirm_buttons(
        &mut self, attempt: &Attempt, position: usize, total: usize, added: usize,
    ) -> bool {
        let was_confirming = self.confirming;
        if self.reader_leaves(true) { return true; }
        if self.confirming != was_confirming {
            self.show_receiving(attempt, position, total, added);
        }
        false
    }

    /// Answer queued presses and taps without painting. Stop on the prompt
    /// ends the visit and Back closes it; elsewhere Back opens the prompt while
    /// the book is `stoppable`, and ends the visit once there is none to stop.
    /// Returns `true` when the visit ends, leaving later input for Results.
    fn reader_leaves(&mut self, stoppable: bool) -> bool {
        use newt_core::app::Action;
        while let Some(action) = self.next_action() {
            match (self.confirming, action) {
                (true, Action::Activate | Action::Sleep) => { self.exit = true; return true; }
                (false, Action::Back | Action::Sleep) if !stoppable => { self.exit = true; return true; }
                (_, Action::Back | Action::Sleep) => self.confirming = !self.confirming,
                _ => {}
            }
        }
        // Home never confirms Stop. Finish the book before leaving the visit.
        if self.home_requested() {
            self.confirming = false;
            return !stoppable;
        }
        false
    }

    fn receive(&mut self, request: &Request, buffer: &mut [u8], attempt: &Attempt,
        position: usize, total: usize, added: usize,
    ) -> Option<usize> {
        // A duplicate can spend time reading the existing copy before the
        // first socket read. Only time spent waiting for bytes counts here.
        let waiting_since = self.now();
        loop {
            if self.battery_cut_due() { return None; }
            if self.drain_confirm_buttons(attempt, position, total, added) { return None; }
            if self.now().wrapping_sub(waiting_since) >= RECEIVE_GAP_MS { return None; }
            match request.receive(buffer) {
                Received::Bytes(count) => { self.mark_active(); return Some(count); }
                Received::Timeout => {}
                Received::Disconnected => return None,
            }
        }
    }

    fn commit(&mut self, step: CommitStep, attempt: &Attempt, position: usize, total: usize, added: usize) -> bool {
        match step {
            CommitStep::BeforeRename => {
                if self.battery_cut_due() { return false; }
                if self.idle() { self.exit = true; return false; }
                if self.drain_confirm_buttons(attempt, position, total, added) { return false; }
                while self.confirming {
                    if self.battery_cut_due() { return false; }
                    if self.drain_confirm_buttons(attempt, position, total, added) { return false; }
                    if !self.confirming { break; }
                    if self.idle() { self.exit = true; return false; }
                    crate::app_power::delay_ms(25);
                }
            }
            CommitStep::ReadBack => {
                self.exit = self.idle() || self.reader_leaves(false);
                if self.exit { self.show(&Screen::Finishing(attempt), true, TouchContinuity::Retire); }
            }
        }
        true
    }

    fn admit(&mut self, path: &CStr, limit_ms: u32) -> Result<Admission, CardError> {
        let clock = self.ui.bus.board.monotonic_clock();
        let start = clock.millis();
        let deadline = || clock.millis().wrapping_sub(start) >= limit_ms;
        let Some(bank) = self.frame.get_mut(..BANK_BYTES).and_then(|bytes| bytes.try_into().ok()) else {
            return Err(CardError);
        };
        let mut storage = Storage::new(bank);
        // SAFETY: admission only borrows the mounted drive for the current request.
        let mut card = unsafe { FatCard::<Hash, _>::new(read_only) };
        let cadence = newt_core::reader_scheduler::YieldCadence::new();
        let yield_now = || { cadence.service(clock.millis(), || crate::app_power::delay_ms(1), || clock.millis()); };
        card.check_epub(path, &deadline, |source| {
            let mut expat = newt_target_expat::Expat::default();
            storage.with_loan(&mut self.ui.bus.board, |phase| {
                phase.admit(source, &mut expat, Some(&yield_now), None)
            }) == Ok(Status::Ok)
        })
    }
}

#[inline(never)]
pub(crate) fn run(ui: &mut ModeUi<'_>, frame: &mut Frame, events: &mut Events<'_, '_>,
    state: &mut crate::update_state::State,
    #[cfg(feature = "dev-add-books-sta")] sdk: &mut crate::update_native::Sdk,
) -> ! {
    ui.begin_modality();
    let mut idle = false;
    let mounted = ui.bus.board.mount_add_books_card().is_ok();
    #[cfg(feature = "dev-add-books-sta")]
    let mut choice = newt_core::wifi_network_store::workflow::WifiChoice::default();
    #[cfg(feature = "dev-add-books-sta")]
    let mut password = crate::wifi_secrets::SecretBytes::<64>::empty();
    if mounted {
        // This borrows the existing mount so restoring the clock never
        // prepares folders before a transfer.
        state.restore_clock(&mut ui.bus.board, &mut ui.clock);
        #[cfg(feature = "dev-add-books-sta")]
        state.restore(&mut ui.bus.board, &mut choice, Some(&mut password), sdk);
    }
    ui.begin_clock();
    let healthy = mounted && check_card();
    #[cfg(feature = "a4")]
    let powered = healthy && ui.read_battery_percent().is_some_and(|percentage| percentage >= START_CHARGE);
    #[cfg(not(feature = "a4"))]
    let powered = healthy && power_ready(&mut ui.bus.board.hardware_reader());
    #[cfg(feature = "dev-add-books-sta")]
    let mut ip_buf = [0u8; 24];
    let mut join = http::Join::EMPTY;
    // SAFETY: this is the dedicated Wi-Fi boot after the SDK constructors ran.
    #[cfg(not(feature = "dev-add-books-sta"))]
    let session = if powered { unsafe { Network::open(&mut join) } } else { Ok(None) };
    #[cfg(feature = "dev-add-books-sta")]
    let session = if powered {
        let opened = if choice.saved {
            let ssid = CStr::from_bytes_until_nul(&choice.name).map_or(b"".as_slice(), CStr::to_bytes);
            let pass_len = newt_core::wifi_network_store::workflow::Secret::size(&password);
            let pass = &newt_core::wifi_network_store::workflow::Secret::bytes(&password)[..pass_len];
            // SAFETY: dedicated Wi-Fi boot after SDK constructors; ssid, pass, and ip_buf
            // are valid local slices for the duration of the synchronous STA connect call.
            unsafe { Network::open_sta(ssid, pass, &mut join, &mut ip_buf) }
        } else {
            // SAFETY: this is the dedicated Wi-Fi boot after the SDK constructors ran.
            unsafe { Network::open(&mut join) }
        };
        newt_core::wifi_network_store::workflow::Secret::clear(&mut password, &Wipe);
        opened
    } else {
        newt_core::wifi_network_store::workflow::Secret::clear(&mut password, &Wipe);
        Ok(None)
    };
    let Ok(session) = session else { restart(false, &mut ui.bus.board) };
    let home_requested = if let Some(mut network) = session {
        sweep_incoming();
        #[cfg(not(feature = "dev-add-books-sta"))]
        let mut session = Session::new();
        #[cfg(feature = "dev-add-books-sta")]
        let mut session = {
            let ip = CStr::from_bytes_until_nul(&ip_buf).map_or(b"".as_slice(), CStr::to_bytes);
            let _ = writeln!(ui.bus.log, "ADD_BOOKS_STA ip={}", core::str::from_utf8(ip).unwrap_or(""));
            Session::new(ip)
        };
        let last_activity = ui.bus.board.millis();
        let mut panel = Panel { ui, frame, events, join, last_activity, exit: false, confirming: false,
            home_requested: Default::default(),
            last_battery_poll: last_activity, low_battery: false,
            #[cfg(feature = "a4")]
            shown_join_battery: (false, 0) };
        panel.show_join(0);
        loop {
            if panel.reader_leaves(false) { break; }
            if panel.idle() { idle = true; break; }
            if let Some(request) = network.next() {
                if panel.idle() { idle = true; break; }
                if session.request(&request, &mut panel) { idle = panel.idle(); break; }
            }
        }
        if network.close().is_err() { restart(panel.home_requested(), &mut panel.ui.bus.board) }
        panel.ui.bus.board.unmount_add_books_card();
        #[cfg(feature = "dev-usb")]
        {
            let (read_retries, write_retries) = disk_retries();
            let _ = writeln!(panel.ui.bus.log, "Newt add books: added {}, sd-retries {}/{}",
                session.added(), read_retries, write_retries);
        }
        Wipe.wipe(&mut panel.join.password);
        Wipe.wipe(&mut panel.join.qr);
        panel.frame.fill(0);
        if !panel.home_requested() {
            panel.show(&Screen::Results { attempts: &session.attempts[..session.count], idle }, false, TouchContinuity::Retire);
            wait_for_books(&mut panel, idle);
        }
        panel.home_requested()
    } else {
        if mounted {
            ui.bus.board.unmount_add_books_card();
        }
        use newt_library_current_ui::AddBooksPage;
        let screen = match (powered, healthy) {
            (true, _) => Screen::NoNetwork,
            (false, true) => Screen::Unstarted(AddBooksPage::Charge),
            (false, false) => Screen::Unstarted(AddBooksPage::Paused),
        };
        let _ = ui.paint_page(frame, false, events.control, TouchContinuity::Retire, false, &screen);
        crate::app_power::delay_ms(if powered { 5000 } else { 3500 });
        false
    };
    restart(home_requested, &mut ui.bus.board)
}

fn wait_for_books(panel: &mut Panel<'_, '_, '_, '_>, idle: bool) {
    let started = panel.now();
    let wait = if idle { 5000 } else { IDLE_MS };
    while panel.now().wrapping_sub(started) < wait {
        if panel.next_action().is_some() || panel.home_requested() { break; }
        crate::app_power::delay_ms(25);
    }
}

/// B/W pages leave the panel booster on. Power it off and deep-sleep it before
/// the chip resets, even by abort; a failing panel never blocks the restart.
fn restart(home_requested: bool, board: &mut Board<'_>) -> ! {
    let _ = board.panel_sleep();
    if !home_requested && crate::update_boot::request(board, UpdateModeRequest::BooksAfterAddBooks).is_err() {
        crate::app_power::stop();
    }
    board.restart();
    crate::app_power::stop()
}
