// SPDX-License-Identifier: MIT
//! Short DEV views over the application's completed publication and real queue.
#![forbid(unsafe_code)]
use newt_c3_board::image::running_image_version;
#[cfg(feature = "dev-usb")]
use crate::dev_usb::{self, Bridge, ButtonEvent, Channel, Device, Diagnostics, PanelRing, Status};
#[cfg(feature = "dev-usb")]
use newt_core::dev_put::{self, Busy, Session};
#[cfg(feature = "dev-usb")]
use newt_input_policy::native::UiQueue;

/// Whether this view may grant a card-write lease, and the one it granted.
#[derive(Clone, Copy)]
#[cfg(feature = "dev-usb")]
pub enum Put {
    Unavailable,
    Admits(dev_put::Facts),
    Granted(Session),
    #[cfg(feature = "dev-usb-sd-maint")]
    GrantedSdMaint(Session),
}

/// All facts belong to the caller's current completed publication. The view
/// ends before dispatch, paint, parser work or a physical-input takeover.
#[cfg(feature = "dev-usb")]
pub struct Publication<'a, 'queue> {
    pub status: Status,
    pub frame: Option<&'a [u8; dev_usb::FRAME_BYTES]>,
    #[cfg(all(feature = "dev-usb", feature = "touch-ui"))]
    pub touch_generation: Option<u32>,
    pub queue: &'a mut UiQueue<'queue>,
    pub panels: &'a PanelRing,
    pub diagnostics: Diagnostics,
    pub put: Put,
    /// None while a book is open or a restart drains; on Hub pages the closure returns false.
    #[cfg(feature = "hub")]
    pub hub: Option<&'a mut dyn FnMut(HubRead<'_>) -> bool>,
}
/// The Hub reads a bench may ask for. One closure serves both, as both borrow
/// the board.
#[cfg(all(feature = "dev-usb", feature = "hub"))]
pub enum HubRead<'a> {
    State(dev_usb::HubPart, &'a mut dyn core::fmt::Write),
    #[cfg(feature = "hub-adoption-bench")]
    Roster(u32, &'a mut [u8]),
}
#[cfg(feature = "dev-usb")]
impl Device for Publication<'_, '_> {
    fn status(&mut self) -> Status { self.status }
    fn frame(&mut self) -> Option<&[u8; dev_usb::FRAME_BYTES]> { self.frame }
    fn enqueue(&mut self, event: ButtonEvent) -> bool {
        self.queue.enqueue_ticket(event.ticket, event.button)
    }
    #[cfg(all(feature = "dev-usb", feature = "touch-ui"))]
    fn enqueue_touch(&mut self, ticket: u32, gesture: newt_input_policy::touch::Gesture) -> bool {
        let Some(generation) = self.touch_generation else { return false; };
        if self.queue.manual_panel_input() || self.queue.physical_at_head() { return false; }
        self.queue.enqueue_touch(newt_input_policy::touch::InjectedContact { ticket, generation, gesture })
    }
    fn panel_ring(&mut self) -> Option<&PanelRing> { Some(self.panels) }
    fn diagnostics(&mut self) -> Diagnostics { self.diagnostics }
    #[cfg(feature = "hub-adoption-bench")]
    fn roster(&mut self, offset: u32, output: &mut [u8]) -> bool {
        self.hub.as_mut().is_some_and(|read| read(HubRead::Roster(offset, output)))
    }
    #[cfg(feature = "hub")]
    fn hub_state(&mut self, part: dev_usb::HubPart, output: &mut dyn core::fmt::Write) -> bool {
        self.hub.as_mut().is_some_and(|read| read(HubRead::State(part, output)))
    }
    fn put(&mut self, session: Session) -> Result<(), Busy> {
        let Put::Admits(facts) = self.put else { return Err(Busy::NotHome) };
        dev_put::admit(facts)?;
        self.put = Put::Granted(session);
        Ok(())
    }
    #[cfg(feature = "dev-usb-sd-maint")]
    fn sd_maint(&mut self, session: Session) -> Result<(), Busy> {
        let (writes_allowed, put) = match self.put {
            Put::Admits(facts) => (true, facts),
            _ => (false, dev_put::Facts { home: false, reader_open: false, opening: false }),
        };
        #[cfg(feature = "touch-ui")]
        let physical_takeover = self.queue.manual_panel_input()
            || self.queue.panel_pending()
            || self.queue.physical_at_head();
        #[cfg(not(feature = "touch-ui"))]
        let physical_takeover = false;
        newt_core::dev_sd_maint::admit(newt_core::dev_sd_maint::AdmitFacts {
            writes_allowed,
            display_ready: self.status.ready,
            physical_takeover,
            put,
        })?;
        self.put = Put::GrantedSdMaint(session);
        Ok(())
    }
}
#[cfg(feature = "dev-usb")]
pub fn poll(bridge: &mut Bridge, channel: &mut dyn Channel,
            publication: &mut Publication<'_, '_>, build: &str, answer: bool) {
    #[cfg(all(feature = "dev-usb", feature = "touch-ui"))]
    if publication.queue.panel_pending() { bridge.physical_input(); }
    bridge.poll(channel, publication, build, answer);
}

#[cfg(all(feature = "dev-usb", feature = "touch-ui"))]
const _: () = assert!(newt_core::frame::INPUT_CAPS.has_touch());

/// A physical event can arrive during the serial acknowledgement. Check
/// both producers again before handing a whole contact to the UI task.
#[cfg(all(feature = "dev-usb", feature = "touch-ui"))]
pub(crate) fn take_touch(bridge: &mut Bridge, events: &mut crate::app_image::Events<'_, '_>)
    -> Option<newt_input_policy::touch::InjectedContact>
{
    if !bridge.request_pending() { return None; }
    if events.queue.manual_panel_input() || events.queue.physical_at_head() {
        bridge.physical_input();
        return None;
    }
    events.task.gate().with_pending(|pending| bridge.drain_pending(pending));
    events.queue.take_touch(|ticket| bridge.consumption_acknowledged(ticket))
}

/// Same private install-receipt identity as frozen device_fingerprint.h. Only
/// the eight-byte digest prefix enters DEV; the MAC text stays on this stack.
pub fn fingerprint(hardware: &mut newt_c3_board::hardware::HardwareReader<'_>) -> u64 {
    let Ok(mac) = hardware.factory_mac() else { return 0; };
    const HEX: &[u8;16] = b"0123456789ABCDEF";
    let mut identity = [0;17];
    for (index, byte) in mac.iter().copied().enumerate() {
        identity[index*3] = HEX[usize::from(byte >> 4)];
        identity[index*3+1] = HEX[usize::from(byte & 15)];
        if index < 5 { identity[index*3+2] = b':'; }
    }
    let mut digest = [0;32];
    if !crate::reader_hash::package_hash(&identity, &mut digest) { return 0; }
    digest[..8].iter().fold(0, |value, byte| (value << 8) | u64::from(*byte))
}

// Only bench images append a suffix ("-adoption-cut" / "-sd-maint") to a possibly dirty ID.
const BUILD_ID_BYTES: usize = if cfg!(any(feature = "hub-adoption-bench", feature = "dev-usb-sd-maint")) { 32 } else { 24 };
const BUILD_DATE_BYTES: usize = 16;

#[repr(C, align(4))]
struct BuildText {
    id: [u8; BUILD_ID_BYTES],
    date: [u8; BUILD_DATE_BYTES],
}

const fn fixed_cstr<const N: usize>(text: &str) -> [u8; N] {
    let bytes = text.as_bytes();
    assert!(bytes.len() < N, "build metadata exceeds fixed capacity");
    let mut out = [0; N];
    let mut index = 0;
    while index < bytes.len() {
        assert!(bytes[index] != 0, "build metadata contains interior NUL");
        out[index] = bytes[index];
        index += 1;
    }
    out
}

const fn build_text(bytes: &[u8]) -> &str {
    let text = core::str::from_utf8(bytes);
    assert!(text.is_ok(), "invalid UTF-8 build metadata");
    match text { Ok(text) => text, Err(_) => "" }
}

static BUILD_TEXT: BuildText = BuildText {
    id: fixed_cstr(env!("NEWT_DEV_BUILD_ID")),
    date: fixed_cstr(env!("NEWT_DEV_BUILD_DATE")),
};

/// Fixed-size build metadata kept behind an opaque read so changing the build
/// ID or date alters only these static bytes, never instruction selection or
/// mergeable `.rodata` strings.
#[repr(C, align(4))]
struct BuildMetadata {
    id: &'static str,
    id_cstr: &'static core::ffi::CStr,
    date: &'static str,
    clock_floor: u32,
}

static BUILD_METADATA: BuildMetadata = {
    let id_len = env!("NEWT_DEV_BUILD_ID").len();
    let date_len = env!("NEWT_DEV_BUILD_DATE").len();
    let id_cstr = core::ffi::CStr::from_bytes_with_nul(BUILD_TEXT.id.split_at(id_len + 1).0);
    assert!(id_cstr.is_ok(), "invalid fixed build ID");
    let id_cstr = match id_cstr { Ok(text) => text, Err(_) => c"" };
    BuildMetadata {
        id: build_text(id_cstr.to_bytes()),
        id_cstr,
        date: build_text(BUILD_TEXT.date.split_at(date_len).0),
        clock_floor: newt_core::network_clock::network_clock_floor_bytes(
            env!("NEWT_DEV_BUILD_DATE").as_bytes(),
        ),
    }
};

#[inline(never)]
fn metadata() -> &'static BuildMetadata {
    core::hint::black_box(&BUILD_METADATA)
}

pub fn build_id() -> &'static str {
    metadata().id
}

#[cfg(feature = "hub")]
pub(crate) fn build_date() -> &'static str {
    metadata().date
}

pub fn network_clock_floor() -> u32 {
    metadata().clock_floor
}

pub(crate) fn build_identity() -> newt_device_ui::BuildIdentity<'static> {
    let meta = metadata();
    newt_device_ui::BuildIdentity {
        version: running_image_version().to_bytes(),
        id: Some(meta.id.as_bytes()),
        date: Some(meta.date.as_bytes()),
    }
}

/// The version comes from the mapped image descriptor. Dirty IDs
/// are rejected by the existing exact-twelve rule, leaving its build empty.
pub fn image_identity() -> newt_core::update_card::slot_installer::identity::NewtAppIdentity {
    newt_core::update_card::slot_installer::identity::newt_app_identity(
        running_image_version(),
        Some(metadata().id_cstr),
    )
}
