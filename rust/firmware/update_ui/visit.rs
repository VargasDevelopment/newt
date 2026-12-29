// SPDX-License-Identifier: MIT
//! Transfer the live reading owners to the update loop and back. The same
//! display receipt retires touches and advances generations across both pages.
use super::{Events, Frame, ImageError, NetworkUi};
use crate::{app_image::{Application, Home}, update_mode::{self, Destination},
    update_native::Sdk, update_runtime, update_state::State};
use newt_sdk_heap::Fixed;

impl<'io, 'sdk> NetworkUi<'io, 'sdk> {
    #[inline(never)]
    pub(crate) fn visit(reading: &mut Option<Home<'sdk>>, app: &'io mut Application<'sdk>,
        logical: &mut Frame, events: &mut Events<'_, '_>,
    ) -> Result<Destination, ImageError> {
        let mut home = reading.take().ok_or(newt_c3_board::Error::Mode)?;
        let request = core::mem::take(&mut home.network);
        let mut state = State { nvs: home.nvs, card: home.card, facts: home.facts };
        // The card may have arrived since boot. Restore its channel before scanning
        // offers, but keep the reader's live clock choices when no card is present.
        let card_ready = home.bus.board.ensure_sd_mounted().is_ok()
            && state.restore_clock(&mut home.bus.board, &mut home.clock);
        let mut ui = Self {
            lifetime: core::marker::PhantomData, hardware: home.bus.board.hardware_reader(),
            bus: home.bus, clock: home.clock, light: home.light,
            displayed: core::mem::take(&mut app.displayed), info: core::mem::take(&mut app.info),
            budget: core::mem::take(&mut app.ui_refresh),
            #[cfg(feature = "dev-usb")] bridge: app.bridge,
            #[cfg(feature = "dev-usb")] panels: app.panels,
            #[cfg(feature = "dev-usb")] fingerprint: app.device_fingerprint,
            #[cfg(feature = "dev-usb")] link: Default::default(),
            #[cfg(all(feature = "hub", feature = "dev-usb"))] saved_hub: None,
        };
        ui.displayed.valid = false;
        ui.trace_heap("start")?;
        let mut sdk = Sdk::for_visit(&ui.bus.board);
        let destination = if request == newt_core::update_mode_request::UpdateModeRequest::AddBooks {
            crate::add_books::run_visit(
                &mut ui, logical, events,
                #[cfg(feature = "dev-add-books-sta")] &mut state,
                #[cfg(feature = "dev-add-books-sta")] &mut sdk,
            )
        } else {
            // Only empty secret fields move. The filled view stays in one allocation.
            let mut view = Fixed::try_new_with(|| update_runtime::empty_view(newt_c3_board::image::running_image_version()))
                .ok_or(newt_c3_board::Error::Mode)?;
            update_mode::run_started(&mut ui, &mut state, &mut view, logical, &mut sdk,
                events, request, card_ready, &mut crate::update_online_runtime::Online)
        };
        ui.displayed.invalidate_touch(events.control);
        // A private network frame must never become the reader's last good frame.
        ui.displayed.valid = false;
        // Restore a card unmounted by the visit (e.g. Add books -> Home) so Home's
        // cover load sees the mounted volume; a missing card stays unmounted safely.
        let _ = ui.bus.board.ensure_sd_mounted();
        home.nvs = state.nvs;
        home.card = state.card;
        home.facts = state.facts;
        home.bus = ui.bus;
        home.clock = ui.clock;
        home.light = ui.light;
        app.displayed = ui.displayed;
        app.info = ui.info;
        app.ui_refresh = ui.budget;
        app.home_refresh.invalidate();
        app.app.settings_notice = newt_core::app::SettingsNotice::None;
        app.quick_start.notice = newt_core::quick_start::Notice::None;
        *reading = Some(home);
        Ok(destination)
    }
}
