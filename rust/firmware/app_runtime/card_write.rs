// SPDX-License-Identifier: MIT
//! The bridge's card-write lease (newt_core::dev_put) over the mounted card,
//! the bridge's serial loan and the input gate. Its working memory is one heap
//! block that exists only while the lease runs.
#![forbid(unsafe_code)]
use crate::{app_image::{Events, Home}, board_clock::BoardBus, dev_usb::Bridge, serial_console::PutChannel};
use core::ffi::CStr;
use newt_core::dev_put::{self, Card, Entry, Session, Wire, MEMORY_BYTES};
use newt_native_io::OsNative;
use newt_native_storage::{Error, Kind, Native, Open};

#[path = "card_write_observation.rs"]
mod observation;

const MOUNT: &CStr = c"/newt-sd";

/// Runs one granted lease to its end and hands the outcome to the bridge.
pub fn lease(bridge: &mut Bridge, link: &mut newt_core::dev_link::LinkWatch, home: &mut Home<'_>,
    events: &mut Events<'_, '_>, session: Session) {
    let mut block = newt_sdk_heap::Bytes::try_new(MEMORY_BYTES);
    let Some(memory) = block.as_mut().and_then(|block| <&mut [u8; MEMORY_BYTES]>::try_from(block.as_mut()).ok()) else {
        bridge.put_refused(session.request, b"ERROR no-memory");
        return;
    };
    let mut ended = None;
    let mounted = home.with_storage_io(|home, io| {
        let BoardBus { board, log } = &mut home.bus;
        let clock = board.monotonic_clock();
        let mut card = DevCard(io.port());
        // A failed hash scope leaves `ended` empty: the lease never began.
        let _ = board.with_sha256(|hash| {
            // Acquire only after admission, memory, mount and hash succeeded,
            // before the offer lets the host send any FILE or DATA bytes.
            let Some(channel) = log.dev_channel(clock, link).receive_put() else { return; };
            let mut wire = LeaseWire { channel, events, tx_flush_pending: false, counters: observation::Counters::default() };
            let end = dev_put::run(session, memory, &mut wire, &mut card, hash);
            ended = Some((end, wire.counters.reason()));
            wire.report();
        });
    });
    let now = home.bus.board.monotonic_clock().millis();
    match (mounted, ended) {
        (_, Some((end, exit))) => bridge.put_ended(end, exit, crate::app_dev::build_id(), now),
        (Ok(()), None) => bridge.put_refused(session.request, b"ERROR hash"),
        (Err(_), None) => bridge.put_refused(session.request, b"ERROR no-card"),
    }
}

struct LeaseWire<'a, 'events, 'task> {
    channel: PutChannel<'a>,
    events: &'a mut Events<'events, 'task>,
    tx_flush_pending: bool,
    counters: observation::Counters,
}
impl Wire for LeaseWire<'_, '_, '_> {
    fn connected(&mut self) -> bool { self.channel.connected() }
    fn read_byte(&mut self) -> i32 {
        let mut byte = [0u8; 1];
        if self.read(&mut byte) == 1 { i32::from(byte[0]) } else { -1 }
    }
    fn read(&mut self, out: &mut [u8]) -> usize {
        let got = self.channel.read(out);
        self.counters.read_chunk(got);
        if got == 0 && self.tx_flush_pending && self.channel.flush_tx_tail() {
            self.tx_flush_pending = false;
        }
        got
    }
    fn write(&mut self, bytes: &[u8]) -> usize {
        let sent = self.channel.write(bytes);
        if sent != 0 { self.tx_flush_pending = true; }
        sent
    }
    fn now(&mut self) -> u32 { self.channel.now() }
    /// Takes the gate's pending press, as Bridge::drain_pending does.
    fn physical_input(&mut self) -> bool { self.events.task.gate().with_pending(core::mem::take) }
    fn pause(&mut self) {
        let start = self.channel.now();
        crate::app_power::delay_ms(1);
        self.counters.paused(self.channel.now().wrapping_sub(start));
    }
    fn observe(&mut self, event: dev_put::Observation) {
        self.counters.observe(self.channel.now(), event);
    }
}

impl LeaseWire<'_, '_, '_> {
    fn report(&mut self) {
        let mut bytes = [0; 384];
        let mut row = crate::serial_console::Row::new(&mut bytes);
        if self.counters.row(self.channel.now(), &mut row).is_err() { return; }
        let count = row.length;
        observation::report(self, &bytes[..count]);
    }
}

/// The card as the lease sees it: errno for the raw download leaves, and the
/// nearest errno for a classified native error (-1 when unclassified).
struct DevCard<'ui>(OsNative<'ui>);

fn code(error: Error) -> i32 {
    match error {
        Error::Interrupted => 4,
        Error::Missing => 2,
        Error::Exists => 17,
        Error::Unavailable => 5,
        Error::Cancelled => 125,
        Error::Other => -1,
    }
}

fn text(path: &CStr) -> Result<&str, i32> { path.to_str().map_err(|_| -1) }

impl Card for DevCard<'_> {
    fn entry(&mut self, path: &CStr) -> Result<Entry, i32> {
        match self.0.stat(text(path)?, true) {
            Ok(stat) => Ok(match stat.kind {
                Kind::Regular => Entry::File,
                Kind::Directory => Entry::Folder,
                Kind::Other => Entry::Other,
            }),
            Err(Error::Missing) => Ok(Entry::Missing),
            Err(error) => Err(code(error)),
        }
    }
    fn make_folder(&mut self, path: &CStr) -> Result<(), i32> { self.0.mkdir_mode_raw(path, 0o755) }
    fn create(&mut self, path: &CStr) -> Result<i32, i32> { self.0.open_truncate_raw(path, 0o644) }
    fn open_read(&mut self, path: &CStr) -> Result<i32, i32> {
        self.0.open(text(path)?, Open::SourceReadOnly).map_err(code)
    }
    fn write(&mut self, fd: i32, bytes: &[u8]) -> Result<usize, i32> { self.0.write_raw(fd, bytes) }
    fn read(&mut self, fd: i32, out: &mut [u8]) -> Result<usize, i32> { Native::read(&mut self.0, fd, out).map_err(code) }
    fn sync(&mut self, fd: i32) -> Result<(), i32> { self.0.sync_raw(fd) }
    fn close(&mut self, fd: i32) -> Result<(), i32> { self.0.close_raw(fd) }
    fn remove(&mut self, path: &CStr) -> Result<(), i32> { self.0.unlink_raw(path) }
    fn rename(&mut self, from: &CStr, to: &CStr) -> Result<(), i32> { self.0.rename_cstr(from, to).map_err(code) }
    fn free_bytes(&mut self) -> Result<u64, i32> { self.0.free_bytes_raw(MOUNT) }
}

/// Runs one granted bench-only SD maintenance lease (`SDMAINT`) reusing the
/// same temporary heap block, mounted card, hardware SHA-256 and wire owner.
#[cfg(feature = "dev-usb-sd-maint")]
pub fn sd_maint_lease(
    bridge: &mut Bridge,
    link: &mut newt_core::dev_link::LinkWatch,
    home: &mut Home<'_>,
    events: &mut Events<'_, '_>,
    session: Session,
) {
    let mut block = newt_sdk_heap::Bytes::try_new(MEMORY_BYTES);
    let Some(memory) = block
        .as_mut()
        .and_then(|block| <&mut [u8; MEMORY_BYTES]>::try_from(block.as_mut()).ok())
    else {
        bridge.put_refused(session.request, b"ERROR no-memory");
        return;
    };
    let mut ended = None;
    let mounted = home.with_storage_io(|home, io| {
        let BoardBus { board, log } = &mut home.bus;
        let clock = board.monotonic_clock();
        let mut card = DevMaintCard { native: io.port(), dir: None };
        let _ = board.with_sha256(|hash| {
            let Some(channel) = log.dev_channel(clock, link).receive_put() else { return; };
            let mut wire = MaintWire(LeaseWire {
                channel,
                events,
                tx_flush_pending: false,
                counters: observation::Counters::default(),
            });
            let end = newt_core::dev_sd_maint::run(session, memory, &mut wire, &mut card, hash);
            ended = Some((end, wire.0.counters.reason()));
        });
    });
    let now = home.bus.board.monotonic_clock().millis();
    match (mounted, ended) {
        (_, Some((end, exit))) => bridge.put_ended(end, exit, crate::app_dev::build_id(), now),
        (Ok(()), None) => bridge.put_refused(session.request, b"ERROR hash"),
        (Err(_), None) => bridge.put_refused(session.request, b"ERROR no-card"),
    }
}

/// Wraps `LeaseWire` so touch-panel activity on touch devices also cancels `SDMAINT`.
#[cfg(feature = "dev-usb-sd-maint")]
struct MaintWire<'a, 'events, 'task>(LeaseWire<'a, 'events, 'task>);

#[cfg(feature = "dev-usb-sd-maint")]
impl Wire for MaintWire<'_, '_, '_> {
    fn connected(&mut self) -> bool { self.0.connected() }
    fn read_byte(&mut self) -> i32 { self.0.read_byte() }
    fn read(&mut self, out: &mut [u8]) -> usize { self.0.read(out) }
    fn write(&mut self, bytes: &[u8]) -> usize { self.0.write(bytes) }
    fn now(&mut self) -> u32 { self.0.now() }
    fn physical_input(&mut self) -> bool {
        #[cfg(feature = "touch-ui")]
        if self.0.events.queue.manual_panel_input()
            || self.0.events.queue.panel_pending()
            || self.0.events.queue.physical_at_head()
        {
            return true;
        }
        self.0.physical_input()
    }
    fn pause(&mut self) { self.0.pause(); }
    fn observe(&mut self, event: dev_put::Observation) { self.0.observe(event); }
}

#[cfg(feature = "dev-usb-sd-maint")]
struct DevMaintCard<'ui> {
    native: OsNative<'ui>,
    dir: Option<newt_native_io::OsListing<'ui>>,
}

#[cfg(feature = "dev-usb-sd-maint")]
impl Drop for DevMaintCard<'_> {
    fn drop(&mut self) {
        if let Some(listing) = self.dir.take() {
            let _ = newt_native_storage::Directory::close_dir(&mut self.native, listing);
        }
    }
}

#[cfg(feature = "dev-usb-sd-maint")]
impl newt_core::dev_sd_maint::MaintCard for DevMaintCard<'_> {
    fn stat(&mut self, path: &CStr) -> Result<newt_core::dev_sd_maint::Stat, i32> {
        use newt_core::dev_sd_maint::Stat;
        match self.native.stat(text(path)?, true) {
            Ok(stat) => Ok(match stat.kind {
                Kind::Regular => Stat::File(u64::try_from(stat.size).map_err(|_| -1)?),
                Kind::Directory => Stat::Folder,
                Kind::Other => Stat::Other,
            }),
            Err(Error::Missing) => Ok(Stat::Missing),
            Err(error) => Err(code(error)),
        }
    }
    fn open_read(&mut self, path: &CStr) -> Result<i32, i32> {
        self.native.open(text(path)?, Open::SourceReadOnly).map_err(code)
    }
    fn read(&mut self, fd: i32, out: &mut [u8]) -> Result<usize, i32> {
        Native::read(&mut self.native, fd, out).map_err(code)
    }
    fn close(&mut self, fd: i32) -> Result<(), i32> {
        self.native.close_raw(fd)
    }
    fn remove(&mut self, path: &CStr) -> Result<(), i32> {
        self.native.unlink_raw(path)
    }
    fn open_dir(&mut self, path: &CStr) -> Result<(), i32> {
        if let Some(prev) = self.dir.take() {
            let _ = newt_native_storage::Directory::close_dir(&mut self.native, prev);
        }
        let listing = newt_native_storage::Directory::open_dir(&mut self.native, text(path)?)
            .map_err(code)?;
        self.dir = Some(listing);
        Ok(())
    }
    fn read_dir(&mut self, out: &mut [u8]) -> Result<Option<usize>, i32> {
        let Some(listing) = self.dir.as_mut() else { return Err(-1); };
        newt_native_storage::Directory::read_dir(&mut self.native, listing, out).map_err(code)
    }
    fn close_dir(&mut self) -> Result<(), i32> {
        let Some(listing) = self.dir.take() else { return Ok(()); };
        newt_native_storage::Directory::close_dir(&mut self.native, listing).map_err(code)
    }
}
