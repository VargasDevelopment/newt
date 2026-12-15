// SPDX-License-Identifier: MIT
//! One installer request on the UI task, with a physical consent boundary.
use core::fmt::Write;
use newt_c3_board::dev_usb as usb;
use newt_core::{app::Action, durable::Commit, quick_start::{self, Record, Step}};
use newt_core::setup_refusal::{Framing, Route, line_expired};
use newt_device_ui::{HolidayOutfits, SleepScreenChoices};
use crate::{app_image::{Application, Home, Reader}, home_startup::HomeChoice,
    home_startup::preferences::SaveResult as ResultWord, serial_console::Row};

#[path = "computer_setup/wire.rs"]
mod wire;
#[path = "computer_setup/screen.rs"]
mod screen;
pub use screen::render;
pub use wire::COUNT as SETTING_COUNT;
use wire::{SETTINGS, Target};

const CONSENT_MS: u32 = 120_000;
const ITEM_INTERVAL_MS: u32 = 150;
const REPLY_TX_MS: u32 = 1_000;
const NOT_NOW: &[u8] = b"{\"kind\":\"not-now\"}\n";
const ASKING: &[u8] = b"{\"kind\":\"asking\"}\n";

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub enum Phase {
    #[default]
    Idle,
    Consent,
    Saving,
    Summary,
}

impl ResultWord {
    fn wire(self) -> &'static str {
        match self {
            Self::Saved => "saved",
            Self::NotSaved => "not-saved",
            Self::NotConfirmed => "not-confirmed",
        }
    }
}

#[derive(Default)]
pub struct Setup {
    pub phase: Phase,
    not_now: bool,
    when: u32,
    prompt_tx: ReplyTx,
    // HWCDC can't see a port close. Hold only the decoded request through
    // Allow and saving, and don't read USB while it owns consent.
    choices: [u8; wire::COUNT],
    results: [Option<ResultWord>; wire::COUNT],
    next: u8,
}

impl Setup {
    pub(crate) fn select_consent_row(&mut self, index: u8) -> bool {
        if index >= 2 { return false; }
        self.not_now = index == 1;
        true
    }

    pub fn holds_usb(&self) -> bool {
        matches!(self.phase, Phase::Consent | Phase::Saving)
    }

    pub fn start(&mut self, request: [u8; wire::COUNT], now: u32) {
        *self = Self { phase: Phase::Consent, choices: request, when: now,
            prompt_tx: ReplyTx::Reply(now), ..Self::default() };
    }
}

/// Framing shares the current serial reader with DEV. A JSON line starts
/// with '{'; ordinary DEV lines go through as before.
pub trait Receive {
    fn read(&mut self, ready: bool, now: u32) -> i32;
    fn take(&mut self) -> Option<[u8; wire::COUNT]> { None }
    fn discard(&mut self) {}
}

#[derive(Default)]
pub struct Refuse { framing: Framing, tx: ReplyTx }

#[derive(Clone, Copy, Default)]
enum ReplyTx {
    #[default]
    Idle,
    Reply(u32),
    Tail(u32),
}

impl ReplyTx {
    fn poll(self, now: u32, row: &[u8], timeout: u32) -> Self {
        match self {
            Self::Reply(since) if now.wrapping_sub(since) < timeout => {
                if send_row(row) { return Self::Tail(now); }
                // A stale HWCDC flag can re-arm, and a full ring can drain.
                let _ = usb::flush_tx_tail();
                self
            }
            // The reply can complete a full USB packet with already queued bytes.
            Self::Tail(since) if now.wrapping_sub(since) < timeout && !usb::flush_tx_tail() => self,
            _ => Self::Idle,
        }
    }
}

impl Receive for Refuse {
    fn read(&mut self, _: bool, now: u32) -> i32 {
        if self.framing.expire(now) { self.tx = ReplyTx::Reply(now); }
        let mut console_byte = -1;
        for _ in 0..64 {
            let byte = usb::read_byte();
            if byte < 0 { break; }
            match self.framing.push(byte as u8, now) {
                Route::Console => { console_byte = byte; break; }
                Route::Refuse => { self.tx = ReplyTx::Reply(now); break; }
                Route::Discard => {}
            }
        }
        self.tx = self.tx.poll(now, NOT_NOW, REPLY_TX_MS);
        console_byte
    }
}

pub struct Listener<'a> {
    port: usb::PutReceive<'a>,
    bytes: [u8; wire::LIMIT],
    len: usize,
    last_byte: u32,
    in_dev_line: bool,
    request: Option<[u8; wire::COUNT]>,
}
impl<'a> Listener<'a> {
    pub fn new(port: usb::PutReceive<'a>) -> Self {
        Self { port, bytes: [0; wire::LIMIT], len: 0, last_byte: 0, in_dev_line: false, request: None }
    }

    fn route(&mut self, byte: u8, ready: bool, now: u32) -> i32 {
        if self.len == 0 && (self.in_dev_line || byte != b'{') {
            self.in_dev_line = byte != b'\n';
            return i32::from(byte);
        }
        if byte == b'\n' {
            let len = core::mem::take(&mut self.len);
            if ready {
                self.request = self.bytes.get(..len).and_then(wire::decode);
            }
            if self.request.is_none() { let _ = send_row(NOT_NOW); }
            return -1;
        }
        self.last_byte = now;
        if let Some(slot) = self.bytes.get_mut(self.len) {
            *slot = byte;
            self.len += 1;
        } else {
            self.len = self.bytes.len() + 1;
        }
        -1
    }
}

fn send(args: core::fmt::Arguments<'_>) {
    let mut bytes = [0; 96];
    let mut row = Row::new(&mut bytes);
    if row.write_fmt(args).is_ok() {
        let _ = send_row(&row.bytes[..row.length]);
    }
}

fn send_row(bytes: &[u8]) -> bool {
    // The SDK ring has one writer on this task, and the ISR only frees room.
    usb::available_for_write() >= bytes.len() as i32 && usb::write(bytes) == bytes.len()
}

fn end_word(kind: &str) {
    send(format_args!("{{\"kind\":\"{}\"}}\n", kind));
}

fn finish(home: &mut Home<'_>, ui: &mut Application<'_>, reader: &impl Reader, cancelled: bool) {
    let Some(setup) = ui.visit.setup_active_mut() else { return; };
    if cancelled {
        for index in usize::from(setup.next)..wire::COUNT {
            if setup.choices[index] != wire::ABSENT {
                setup.results[index] = Some(ResultWord::NotConfirmed);
            }
        }
    }
    let (books, place) = facts(home, reader);
    send(format_args!("{{\"kind\":\"done\",\"books\":{},\"place\":{}}}\n", books, place));
    setup.phase = Phase::Summary;
}

pub(crate) const fn accepts_sleep(phase: Phase) -> bool {
    !matches!(phase, Phase::Saving)
}

pub(super) const fn accepts_press(phase: Phase, not_now: bool, action: Action) -> bool {
    match (phase, action) {
        (Phase::Consent, Action::Previous) => not_now,
        (Phase::Consent, Action::Next) => !not_now,
        (Phase::Consent, Action::Back | Action::Activate) => true,
        (Phase::Saving, Action::Back) => true,
        (Phase::Summary, Action::Activate) => true,
        _ => false,
    }
}

pub fn press(home: &mut Home<'_>, ui: &mut Application<'_>, reader: &impl Reader,
    action: Action, physical: bool) -> bool {
    let Some(setup) = ui.visit.setup_active_mut() else { return false; };
    if !physical || !accepts_press(setup.phase, setup.not_now, action) { return false; }
    match (setup.phase, action) {
        (Phase::Consent, Action::Previous | Action::Next) => {
            let not_now = action == Action::Next;
            let changed = core::mem::replace(&mut setup.not_now, not_now) != not_now;
            changed
        }
        (Phase::Consent, Action::Back | Action::Activate) => {
            let now = home.bus.board.millis();
            if now.wrapping_sub(setup.when) >= CONSENT_MS {
                *setup = Setup::default();
            } else if action == Action::Back || setup.not_now {
                let _ = send_row(NOT_NOW);
                *setup = Setup::default();
            } else {
                setup.prompt_tx = ReplyTx::Idle;
                end_word("allowed");
                setup.phase = Phase::Saving;
                setup.when = now;
            }
            true
        }
        (Phase::Saving, Action::Back) => {
            finish(home, ui, reader, true);
            true
        }
        // From Books on, Quick Start runs as if resumed there, so the reader
        // still answers the steps a computer cannot, such as Report reading days.
        (Phase::Summary, Action::Activate) => {
            let record = Record { finished: false, step: Step::Books, from_settings: ui.quick_start.from_settings };
            let facts = quick_start::Facts::default();
            if home.commit_quick_start(record) == Commit::Saved {
                quick_start::enter_step(&mut ui.quick_start, &facts, Step::Books);
                *setup = Setup::default();
                return true;
            }
            if crate::quick_start_owner::show_first_save_failure(&mut ui.quick_start, &facts) {
                return true;
            }
            let to_settings = ui.quick_start.from_settings;
            *setup = Setup::default();
            ui.quick_start = quick_start::State::default();
            newt_core::app::leave_quick_start(&mut ui.app, to_settings);
            true
        }
        _ => false,
    }
}

pub fn tick(home: &mut Home<'_>, ui: &mut Application<'_>, reader: &mut impl Reader) -> bool {
    let now = home.bus.board.millis();
    let Some(setup) = ui.visit.setup_active_mut() else { return false; };
    let elapsed = now.wrapping_sub(setup.when);
    match setup.phase {
        Phase::Consent if elapsed >= CONSENT_MS => {
            *setup = Setup::default();
            true
        }
        Phase::Consent => {
            // The consent paint can outlast the background refusal window.
            setup.prompt_tx = setup.prompt_tx.poll(now, ASKING, CONSENT_MS);
            false
        }
        Phase::Saving if elapsed >= ITEM_INTERVAL_MS => {
            while usize::from(setup.next) < wire::COUNT {
                let index = usize::from(setup.next);
                setup.next += 1;
                let value = setup.choices[index];
                if value == wire::ABSENT { continue; }
                let result = save(home, reader, SETTINGS[index].target, value);
                setup.results[index] = Some(result);
                setup.when = now;
                send(format_args!("{{\"kind\":\"result\",\"setting\":\"{}\",\"result\":\"{}\"}}\n",
                    SETTINGS[index].id, result.wire()));
                return false;
            }
            finish(home, ui, reader, false);
            true
        }
        _ => false,
    }
}

fn save(home: &mut Home<'_>, reader: &mut impl Reader, target: Target, value: u8) -> ResultWord {
    use newt_core::{clock_format::ClockFormat, preferences::{Orientation, ReadingFont, TextSize},
        time_zone::TimeZone};
    let mut settings = home.preferences.settings();
    let card = match target {
        Target::Orientation => {
            settings.orientation = Orientation::from_byte(value).unwrap_or(Orientation::Portrait);
            None
        }
        Target::TextSize => {
            settings.text_size = TextSize::from_byte(value).unwrap_or(TextSize::Px30);
            None
        }
        Target::Font => {
            settings.font = ReadingFont::from_byte(value).unwrap_or_default();
            None
        }
        Target::SlimBar => {
            settings.slim_progress_bar = value != 0;
            None
        }
        Target::Refresh => {
            settings.refresh_pages = value;
            None
        }
        Target::Zone => Some(HomeChoice::Zone(TimeZone::from_raw_or_utc(value))),
        Target::Format => Some(HomeChoice::Format(ClockFormat::from_raw_or_default(value))),
        Target::Sleep => Some(HomeChoice::SleepScreen(SleepScreenChoices {
            progress: value & 1 != 0, week: value & 2 != 0, habit: value & 4 != 0,
        })),
        Target::Holiday => Some(HomeChoice::HolidayOutfits(HolidayOutfits {
            halloween: value & 1 != 0, thanksgiving: value & 2 != 0, christmas: value & 4 != 0,
        })),
    };
    if let Some(choice) = card {
        return if home.commit(choice) == Commit::Saved { ResultWord::Saved } else { ResultWord::NotConfirmed };
    }
    let result = home.preferences.save_choice(&mut home.nvs, settings,
        matches!(target, Target::Orientation), matches!(target, Target::Font));
    reader.preferences_result(result == ResultWord::Saved, home.preferences.settings());
    result
}

fn facts(home: &mut Home<'_>, reader: &impl Reader) -> (bool, bool) {
    let books = home.with_storage_io(|_, io| {
        io.with_library_folders(|folders| newt_library_current::scan::has_books(b"/newt-sd\0", folders))
    }).is_ok_and(|found| found.unwrap_or(false));
    (books, reader.has_saved_place())
}

impl Receive for Listener<'_> {
    fn read(&mut self, ready: bool, now: u32) -> i32 {
        if self.len != 0 && line_expired(now, self.last_byte) { self.len = 0; }
        for _ in 0..64 {
            let mut byte = [0];
            if self.request.is_some() || self.port.read_now(&mut byte) == 0 { break; }
            let next = self.route(byte[0], ready, now);
            if next >= 0 { return next; }
        }
        -1
    }

    fn take(&mut self) -> Option<[u8; wire::COUNT]> { self.request.take() }

    fn discard(&mut self) {
        // Drop bytes queued behind the approved line before listening again.
        let mut bytes = [0; 64];
        for _ in 0..9 {
            if self.port.read_now(&mut bytes) == 0 { break; }
        }
    }
}
