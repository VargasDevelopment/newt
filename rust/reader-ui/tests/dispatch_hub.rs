//! The Hub demo's Sync row and its offer: Go, Stay and Back.
#![cfg(feature = "hub-demo")]
use newt_core::{hub_desk::Answered, hub_slots::Saved};
use newt_reader_ui::{Action, ReaderPanel as P, ReaderUiIntent as I, ReaderUiNotice as N, ReaderUiState,
    ViewSettings, dispatch_reader_ui, settle_stay};

fn press(panel: P, selected: u32, action: Action) -> (I, P, u32) {
    let mut ui = ReaderUiState { panel, selected, ..ReaderUiState::default() };
    let intent = dispatch_reader_ui(&mut ui, ViewSettings::default(), action, 2);
    (intent, ui.panel, ui.selected)
}

#[test]
fn the_menu_sync_row_starts_a_sync() {
    assert_eq!(press(P::Menu, 6, Action::Activate).0, I::HubSync);
}

#[test]
fn go_and_stay_answer_and_back_leaves_the_offer_unanswered() {
    assert_eq!(press(P::Offer, 0, Action::Activate), (I::HubGo, P::Page, 0));
    assert_eq!(press(P::Offer, 0, Action::Next), (I::Repaint, P::Offer, 1));
    assert_eq!(press(P::Offer, 1, Action::Next), (I::None, P::Offer, 1));
    // Stay's offer closes only once its save is on the card.
    assert_eq!(press(P::Offer, 1, Action::Activate), (I::HubStay, P::Offer, 1));
    assert_eq!(press(P::Offer, 1, Action::Previous), (I::Repaint, P::Offer, 0));
    // Back and Sleep close it without an answer, so the next open asks again.
    assert_eq!(press(P::Offer, 0, Action::Back), (I::Repaint, P::Page, 0));
    assert_eq!(press(P::Offer, 0, Action::Sleep), (I::Sleep, P::Page, 0));
    assert_eq!(press(P::Offer, 0, Action::Read), (I::None, P::Offer, 0));
}

#[test]
fn a_new_offer_focuses_stay_so_a_lone_select_keeps_this_place() {
    use newt_core::progress::Locator;
    use newt_reader_ui::open_offer;
    let place = Locator { spine: 2, character: 40 };
    let mut ui = ReaderUiState { selected: 6, notice: N::SaveFailed, ..ReaderUiState::default() };
    open_offer(&mut ui, Some(place));
    assert_eq!((ui.panel, ui.selected, ui.offered, ui.notice), (P::Offer, 1, place, N::None));
    assert_eq!(dispatch_reader_ui(&mut ui, ViewSettings::default(), Action::Activate, 2), I::HubStay,
        "Select on a new offer must keep this reader's place");
    open_offer(&mut ui, Some(place));
    assert_eq!(dispatch_reader_ui(&mut ui, ViewSettings::default(), Action::Previous, 2), I::Repaint);
    assert_eq!(dispatch_reader_ui(&mut ui, ViewSettings::default(), Action::Activate, 2), I::HubGo,
        "Go needs a deliberate move first");
    open_offer(&mut ui, None);
    assert_eq!((ui.panel, ui.selected), (P::OfferMissing, 0));
}

#[test]
fn a_place_not_on_this_reader_offers_only_stay() {
    assert_eq!(press(P::OfferMissing, 0, Action::Next), (I::None, P::OfferMissing, 0));
    assert_eq!(press(P::OfferMissing, 0, Action::Activate), (I::HubStay, P::OfferMissing, 0));
}

#[test]
fn stay_closes_the_offer_only_once_its_save_is_on_the_card() {
    let stayed = |answered: Option<Answered>| {
        let mut ui = ReaderUiState { panel: P::Offer, selected: 1, ..ReaderUiState::default() };
        let closed = settle_stay(&mut ui, answered.as_ref());
        (closed, ui.panel, ui.notice)
    };
    assert_eq!(stayed(Some(Answered::Saved(Saved::Saved(())))), (true, P::Page, N::None));
    assert_eq!(stayed(Some(Answered::Saved(Saved::Unconfirmed))), (false, P::StayUnconfirmed, N::None),
        "an unconfirmed Stay is never shown as saved, nor as unsaved");
    for failed in [Some(Answered::Saved(Saved::NotSaved)), Some(Answered::Saved(Saved::Changed)),
        Some(Answered::Refused), None]
    {
        assert_eq!(stayed(failed), (false, P::Offer, N::SaveFailed), "a Stay that did not save keeps the offer");
    }
}

#[test]
fn after_an_unconfirmed_stay_nothing_is_answered_until_the_card_is_read_again() {
    for action in [Action::Activate, Action::Back] {
        assert_eq!(press(P::StayUnconfirmed, 0, action), (I::Repaint, P::Page, 0), "{action:?} closes it");
    }
    assert_eq!(press(P::StayUnconfirmed, 0, Action::Sleep), (I::Sleep, P::Page, 0));
    for action in [Action::Previous, Action::Next, Action::Read] {
        assert_eq!(press(P::StayUnconfirmed, 0, action), (I::None, P::StayUnconfirmed, 0),
            "{action:?} answers an offer the card may have closed");
    }
}

#[test]
fn syncing_panel_ignores_all_input() {
    for action in [Action::Previous, Action::Next, Action::Activate, Action::Back, Action::Sleep, Action::Read] {
        assert_eq!(press(P::Syncing, 0, action), (I::None, P::Syncing, 0),
            "{action:?} should be ignored while Syncing");
    }
}

#[test]
fn hub_sync_result_notices_map_render_and_clear_on_input() {
    use newt_core::update_mode_request::HubSyncResult as R;
    use newt_reader_ui::{
        Orientation, TextSize, hub_sync_notice_text, is_hub_sync_notice, notice_for_hub_result, notice_for_quiet_offer,
        render_hub_sync_card, render_page_notice,
    };
    let cases = [
        (R::None, N::None, None),
        (R::Synced, N::HubSyncComplete, Some(b"Your reading is synced.".as_slice())),
        (R::HistoryUnconfirmed, N::HubSyncHistoryUnconfirmed,
            Some(b"Your place is synced. Reading history couldn't be confirmed. Try again.".as_slice())),
        // The offer check answers these: Go/Stay, or `notice_for_quiet_offer`.
        (R::OfferWaiting, N::None, None),
        (R::OfferHistoryUnconfirmed, N::None, None),
        (R::OldOfferWaiting, N::None, None),
        (R::OldOfferHistoryUnconfirmed, N::None, None),
        (R::PlaceUnconfirmed, N::HubSyncPlaceUnconfirmed,
            Some(b"Reading history is synced. Your place couldn't be confirmed. Try again.".as_slice())),
        (R::Unreachable, N::HubSyncUnreachable, Some(b"Sync didn't finish. Couldn't reach Newt Hub.".as_slice())),
        (R::Absent, N::HubSyncAbsent, Some(b"Sync stopped. Newt Hub doesn't have this book's place.".as_slice())),
        (R::Stopped, N::HubSyncStopped, Some(b"Sync stopped.".as_slice())),
        (R::UnknownNewt, N::HubSyncUnknownNewt,
            Some(b"Newt Hub refused Sync. Your place is still here. If this Newt was removed, choose Forget Sync on this Newt in Settings, Sync, then Add this Newt.".as_slice())),
        (
            R::SaveUnconfirmed,
            N::HubSyncResultUnconfirmed,
            Some(b"Sync couldn't be confirmed. Try again.".as_slice()),
        ),
        (R::CouldNotStart, N::HubSyncCouldNotStart, Some(b"Sync couldn't start. Try again.".as_slice())),
        (R::WifiNeeded, N::HubSyncWifiNeeded, Some(b"Add Wi-Fi in Settings to sync.".as_slice())),
        (R::SetupNeeded, N::HubSyncSetupNeeded, Some(b"Set up Sync in Settings.".as_slice())),
        (R::BookNotReady, N::HubSyncBookNotReady, Some(b"Book not ready to sync. Try again.".as_slice())),
        (R::LocalSaveUnconfirmed, N::HubSyncLocalSaveUnconfirmed, Some(b"Save unconfirmed. Try Sync again.".as_slice())),
        (R::SyncUnconfirmed, N::HubSyncResultUnconfirmed, Some(b"Sync couldn't be confirmed. Try again.".as_slice())),
    ];
    assert!(!is_hub_sync_notice(N::BookChanged));
    assert!(!is_hub_sync_notice(N::SaveFailed));
    let returned = cases.map(|(result, notice, text)| (notice_for_hub_result(result), notice, text));
    let quiet = [
        (true, true, N::HubSyncComplete, b"Your reading is synced.".as_slice()),
        (true, false, N::HubSyncHistoryUnconfirmed,
            b"Your place is synced. Reading history couldn't be confirmed. Try again."),
        (false, true, N::HubSyncPlaceUnconfirmed,
            b"Reading history is synced. Your place couldn't be confirmed. Try again."),
        (false, false, N::HubSyncResultUnconfirmed, b"Sync couldn't be confirmed. Try again."),
    ].map(|(place, history, notice, text)| (notice_for_quiet_offer(place, history), notice, Some(text)));
    for (notice, expected_notice, expected_text) in returned.into_iter().chain(quiet) {
        assert_eq!(notice, expected_notice);
        assert_eq!(is_hub_sync_notice(notice), expected_text.is_some());
        assert_eq!(hub_sync_notice_text(notice), expected_text);
        // Any button press clears the notice and keeps its normal intent.
        for (action, expected_intent, expected_panel) in [
            (Action::Previous, I::PreviousPage, P::Page),
            (Action::Next, I::NextPage, P::Page),
            (Action::Activate, I::Repaint, P::Menu),
            (Action::Back, I::Home, P::Page),
            (Action::Sleep, I::Sleep, P::Page),
        ] {
            let mut ui = ReaderUiState { notice, ..ReaderUiState::default() };
            let intent = dispatch_reader_ui(&mut ui, ViewSettings::default(), action, 2);
            assert_eq!(intent, expected_intent, "{notice:?} changed intent of {action:?}");
            assert_eq!(ui.panel, expected_panel, "{notice:?} changed panel of {action:?}");
            assert_eq!(ui.notice, N::None, "{notice:?} did not clear on {action:?}");
        }
        if let Some(text) = expected_text {
            for orientation in [Orientation::Portrait, Orientation::LandscapeCcw, Orientation::LandscapeCw] {
                for text_size in TextSize::ALL {
                    let settings = ViewSettings { orientation, text_size, ..ViewSettings::default() };
                    let g = newt_core::preferences::geometry(settings);
                    let card_x = (i32::from(g.margin) - 4).max(12);
                    let text_w = i32::from(g.width) - 2 * card_x - 28;
                    // A Hub notice card grows to four rows, as render_page_notice draws it.
                    let lines = newt_ui_canvas::paragraph_rows(Some(text), 21, text_w).clamp(1, 4);
                    let card_h = 16 + lines * 30;
                    let card_y = i32::from(g.content_bottom) - card_h - 4;
                    let mut canvas = newt_ui_canvas::UiCanvas::new(None, i32::from(g.width), i32::from(g.height));
                    let after = canvas.fixed_complete_paragraph(
                        card_x + 14,
                        card_y + 10,
                        Some(text),
                        21,
                        text_w,
                        card_y + card_h - 4,
                    );
                    assert!(after >= 0, "{notice:?} overflowed in {orientation:?} {text_size:?}");
                    let mut frame = [0u8; newt_core::frame::FRAME_BYTES];
                    let ui = ReaderUiState { notice, ..ReaderUiState::default() };
                    render_page_notice(&ui, settings, true, &mut frame);
                    assert!(frame.iter().any(|&b| b != 0), "{notice:?} drew nothing");
                    // Unavailable reader never shows a Hub sync notice over its failure page.
                    let mut unready = [0u8; newt_core::frame::FRAME_BYTES];
                    render_page_notice(&ui, settings, false, &mut unready);
                    assert!(unready.iter().all(|&b| b == 0), "{notice:?} drew while not ready");
                }
            }
        }
    }
    // Sync card renders visible pixels cleanly.
    let mut card = [0u8; newt_core::frame::FRAME_BYTES];
    render_hub_sync_card(528, 792, None, Some(&mut card));
    assert!(card.iter().any(|&b| b != 0));
}
