// SPDX-License-Identifier: MIT
//! Short operations on the existing synchronized UI queue.
use super::{Button, Event, PhysicalEvent, QueueItem, UiQueue, np_pending, np_receive, np_peek};
#[cfg(feature = "dev-usb")]
use super::np_send_ticket;

impl UiQueue<'_> {
    /// Panel transport hook. The input source must stamp at capture time and
    /// preserve the stamp when dequeuing, even if the UI is now on a new frame.
    pub fn try_receive_panel(&mut self) -> Option<crate::touch::PanelEvent> {
        #[cfg(feature = "a4")]
        {
            let event = crate::a4_panel::receive()?;
            #[cfg(all(feature = "dev-usb", feature = "touch-ui"))]
            {
                use crate::touch::PanelEvent;
                match event {
                    PanelEvent::Touch(sample) => self.panel_down = sample.point.is_some(),
                    PanelEvent::Cancel => self.panel_down = false,
                    PanelEvent::HomeKey { .. } => {}
                }
            }
            Some(event)
        }
        #[cfg(not(feature = "a4"))]
        None
    }

    /// Observe pending touch-panel input without taking an event.
    pub fn panel_pending(&self) -> bool {
        #[cfg(feature = "a4")]
        { crate::a4_panel::pending() }
        #[cfg(not(feature = "a4"))]
        { false }
    }

    /// Observe pending input without taking an event.
    pub fn pending(&self) -> bool {
        if self.panel_pending() { return true; }
        // SAFETY: the live endpoint holds the same synchronized FreeRTOS queue;
        // this scalar query neither removes an event nor retains a loan.
        unsafe { np_pending(self.queue.as_ptr()) != 0 }
    }

    /// Observe the existing head item without consuming a physical or DEV press.
    pub fn peek_button(&self) -> Option<u8> {
        self.peek().map(|event| event.button)
    }

    pub fn physical_at_head(&self) -> bool {
        self.peek().is_some_and(|event| event.ticket == 0)
    }

    fn peek(&self) -> Option<Event> {
        let mut event = Event::default();
        // SAFETY: the synchronized queue remains live; native copies named
        // fields into this private output and never removes the queued item.
        (unsafe { np_peek(self.queue.as_ptr(), &mut event) } != 0).then_some(event)
    }

    /// Retire only leading physical navigation. Back, Power and DEV tickets
    /// still belong to the dispatch loop.
    #[inline(never)]
    pub fn discard_navigation(&mut self, back: Button) {
        let mut event = Event::default();
        // SAFETY: the sole queue consumer may remove the same head it peeked.
        unsafe {
            while np_peek(self.queue.as_ptr(), &mut event) != 0 && event.ticket == 0
                && event.button != back as u8 && event.button != super::super::CANCEL_BACK
                && event.button != Button::Power as u8 {
                np_receive(self.queue.as_ptr(), &mut event);
            }
        }
    }

    /// One unchanged DEV ticket sent to the existing 32-entry input queue.
    #[cfg(feature = "dev-usb")]
    pub fn enqueue_ticket(&mut self, ticket: u32, button: u8) -> bool {
        // Ticket zero belongs exclusively to the physical input producer.
        if ticket == 0 { return false; }
        // SAFETY: this sole UI endpoint owns a live queue and the native call
        // copies the same fixed ticket/button event without retaining a loan.
        unsafe { np_send_ticket(self.queue.as_ptr(), ticket, button) != 0 }
    }

    pub fn try_receive(&mut self) -> Option<QueueItem> {
        let mut event = Event::default();
        // SAFETY: private initialized output; bridge writes named fields only.
        if unsafe { np_receive(self.queue.as_ptr(), &mut event) } == 0 {
            return None;
        }
        Some(if event.ticket == 0 {
            // SAFETY: only the bound physical producer can enqueue ticket zero,
            // and this received item has not previously been reconstructed.
            QueueItem::Physical(unsafe { PhysicalEvent::from_physical_queue(event.button) })
        } else {
            QueueItem::Synthetic {
                ticket: event.ticket,
                button: event.button,
            }
        })
    }
}

#[cfg(all(feature = "dev-usb", feature = "touch-ui"))]
impl UiQueue<'_> {
    pub fn manual_panel_input(&self) -> bool {
        self.panel_down || self.panel_pending()
    }

    // The UI task owns both ends of a DEV ticket. Keep its larger payload
    // beside the queue, without widening any of the 32 native entries.
    pub fn enqueue_touch(&mut self, contact: crate::touch::InjectedContact) -> bool {
        if !self.enqueue_ticket(contact.ticket, super::TOUCH_TICKET) { return false; }
        self.contact = Some(contact);
        true
    }

    pub fn take_touch(&mut self, acknowledged: impl FnOnce(u32) -> bool) -> Option<crate::touch::InjectedContact> {
        self.contact.take_if(|contact| acknowledged(contact.ticket))
    }
}
