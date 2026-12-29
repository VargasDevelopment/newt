// SPDX-License-Identifier: MIT
//! Only Start's physical press can cross the ordinary Update save gate.
use crate::{app_image::{Application, Events, Home, Reader}, rest_app::{Dispatch, Work}};
use newt_c3_board::hardware::HardwareError;
use newt_core::{app::Action, frame::Frame, update_mode_request::UpdateModeRequest};
use newt_library_current_ui::{AddBooksPage, invalidate_frame};

impl<'sdk> Application<'sdk> {
    pub fn dispatch_add_books(
        &mut self, home: &mut Home<'sdk>, reader: &mut impl Reader, logical: &Frame,
        action: Action, physical: bool, events: &mut Events<'_, '_>,
    ) -> Result<Option<Dispatch>, HardwareError> {
        let page = self.library.add_books_page;
        match (page, action) {
            (_, Action::Sleep) => {
                self.library.add_books_page = None;
                return Ok(None);
            }
            (Some(_), Action::Back) => {
                self.library.add_books_page = None;
                invalidate_frame(&mut self.library);
            }
            (None | Some(AddBooksPage::Paused | AddBooksPage::Charge), Action::Activate) => {
                let healthy = home.with_storage_io(|_, _| crate::add_books::check_card()).unwrap_or(false);
                #[cfg(feature = "a4")]
                let ready = healthy && self.add_books_power_ready(&home.bus.board.monotonic_clock());
                #[cfg(not(feature = "a4"))]
                let ready = healthy && crate::add_books::power_ready(&mut self.hardware);
                self.library.add_books_page = Some(if !healthy { AddBooksPage::Paused }
                    else if ready { AddBooksPage::Ready }
                    else { AddBooksPage::Charge });
            }
            (Some(AddBooksPage::Ready | AddBooksPage::SaveUnconfirmed), Action::Activate)
                if physical || cfg!(feature = "dev-add-books-sta") => {
                #[cfg(feature = "a4")]
                let ready = self.add_books_power_ready(&home.bus.board.monotonic_clock());
                #[cfg(not(feature = "a4"))]
                let ready = crate::add_books::power_ready(&mut self.hardware);
                if !ready {
                    self.library.add_books_page = Some(AddBooksPage::Charge);
                    return Ok(Some(Dispatch { changed: true, work: Work::None }));
                }
                #[cfg(feature = "dev-usb")]
                let facts = super::publication::Facts::current(self);
                let mut exit = super::restart::Exit {
                    home, reader, logical, events, displayed: &self.displayed,
                    #[cfg(feature = "dev-usb")] hardware: &mut self.hardware,
                    #[cfg(feature = "dev-usb")] bridge: &mut self.bridge,
                    #[cfg(feature = "dev-usb")] panels: self.panels,
                    #[cfg(feature = "dev-usb")] facts,
                };
                match crate::update_entry::enter_update_mode(&mut exit, UpdateModeRequest::AddBooks, "Add books") {
                    Ok(true) => self.library.add_books_page = None,
                    Ok(false) => self.library.add_books_page = Some(AddBooksPage::SaveUnconfirmed),
                    Err(_) => crate::app_power::stop(),
                }
            }
            _ => return Ok(Some(Dispatch { changed: false, work: Work::None })),
        }
        Ok(Some(Dispatch { changed: true, work: Work::None }))
    }
}
