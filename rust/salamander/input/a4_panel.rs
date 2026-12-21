// SPDX-License-Identifier: MIT
//! A4's separate, fixed-capacity native panel channel.

use crate::touch::{PanelEvent, TouchFrame, TouchSample, normalize_touch};
use newt_core::{frame::SCREEN, preferences::Orientation};

#[repr(C)]
#[derive(Default)]
struct Event {
    at_ms: u32,
    generation: u32,
    x: u16,
    y: u16,
    orientation: u8,
    kind: u8,
}

const _: () = assert!(core::mem::size_of::<Event>() == 16);

// SAFETY: the A4 native port implements these scalar calls. Receive fills
// the repr(C) output synchronously and retains no pointer.
unsafe extern "C" {
    fn np_a4_panel_begin() -> i32;
    fn np_a4_panel_ready() -> u8;
    fn nb_millis() -> u32;
    fn np_a4_panel_poll(now: u32);
    fn np_a4_panel_pending() -> u8;
    fn np_a4_panel_receive(event: &mut Event) -> u8;
    fn np_a4_panel_publish(
        generation: u32,
        orientation: u8,
        preserved_generation: u32,
        has_preserved: u8,
        armed_generation: u32,
        armed_from_ms: u32,
        armed_orientation: u8,
        has_armed: u8,
    );
}

/// # Safety
/// Call once on the boot task before starting the panel producer or consumer.
pub unsafe fn begin() -> Result<(), i32> {
    // SAFETY: the caller owns startup before either endpoint runs.
    let status = unsafe { np_a4_panel_begin() };
    if status == 0 { Ok(()) } else { Err(status) }
}

/// # Safety
/// The boot call has returned and this is the sole panel polling task.
pub(crate) unsafe fn poll() {
    // SAFETY: the caller owns the producer; the board clock is a scalar read.
    unsafe { np_a4_panel_poll(nb_millis()) };
}

pub(super) fn publish(frame: TouchFrame) {
    let (preserved, has_preserved) = match frame.preserved_generation {
        Some(generation) => (generation, 1),
        None => (0, 0),
    };
    let (armed_generation, armed_from_ms, armed_orientation, has_armed) = match frame.armed {
        Some(armed) => (armed.generation, armed.from_ms, armed.orientation as u8, 1),
        None => (0, 0, 0, 0),
    };
    // SAFETY: publication copies scalar values under the native frame lock.
    unsafe {
        np_a4_panel_publish(
            frame.generation,
            frame.orientation as u8,
            preserved,
            has_preserved,
            armed_generation,
            armed_from_ms,
            armed_orientation,
            has_armed,
        )
    };
}

pub(super) fn ready() -> bool {
    // SAFETY: the native boot task has finished initializing the queue.
    unsafe { np_a4_panel_ready() != 0 }
}

pub(super) fn pending() -> bool {
    // SAFETY: the synchronized native queue returns a scalar count.
    unsafe { np_a4_panel_pending() != 0 }
}

pub(super) fn receive() -> Option<PanelEvent> {
    let mut event = Event::default();
    // SAFETY: the live UI endpoint is the only reader, with private output.
    if unsafe { np_a4_panel_receive(&mut event) } == 0 {
        return None;
    }
    let generation = event.generation;
    Some(match event.kind {
        1 => PanelEvent::Cancel,
        2 => {
            let point = Orientation::from_byte(event.orientation)
                .and_then(|orientation| normalize_touch(event.x.into(), event.y.into(), SCREEN, orientation));
            match point {
                Some(point) => PanelEvent::Touch(TouchSample { at_ms: event.at_ms, generation, point: Some(point) }),
                None => PanelEvent::Cancel,
            }
        }
        3 => PanelEvent::Touch(TouchSample { at_ms: event.at_ms, generation, point: None }),
        4 | 5 => PanelEvent::HomeKey { hold: event.kind == 5, generation },
        _ => PanelEvent::Cancel,
    })
}
