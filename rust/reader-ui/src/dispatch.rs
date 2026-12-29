use crate::*;
use newt_core::app::StatsTouch;
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum ReaderPanel {
    #[default]
    Page,
    Menu,
    Chapters,
    Settings,
    Statistics,
    /// Another Newt's place waits, and a page here holds it: Go or Stay.
    #[cfg(feature = "hub-demo")]
    Offer,
    /// Another Newt's place waits, in a form or text this reader cannot
    /// find yet: Stay only.
    #[cfg(feature = "hub-demo")]
    OfferMissing,
    /// Stay's save may or may not be on the card. Nothing is answered here:
    /// only reading the card again, at the next open, asks again.
    #[cfg(feature = "hub-demo")]
    StayUnconfirmed,
    /// Immediate Sync acknowledgment shown while saving before restart.
    #[cfg(feature = "hub-demo")]
    Syncing,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ReaderUiIntent {
    None,
    Repaint,
    PreviousPage,
    NextPage,
    Home,
    Sleep,
    SaveSettings,
    MarkFinished,
    /// Save the place and start a Sync.
    #[cfg(feature = "hub-demo")]
    HubSync,
    /// Move to the offered place.
    #[cfg(feature = "hub-demo")]
    HubGo,
    /// Keep this place; the next Sync sends it.
    #[cfg(feature = "hub-demo")]
    HubStay,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum ReaderUiNotice {
    #[default]
    None,
    SaveFailed,
    ChapterLocationUnresolved,
    ChapterJumpFailed,
    BookChanged,
    VerificationFailed,
    VerificationTimedOut,
    FinishSaveFailed,
    FinishUnconfirmed,
    FinishOpening,
    SavedPlaceChapter,
    SavedPlaceBook,
    SavedPlaceApproximate,
    PartialSave,
    #[cfg(feature = "hub-demo")]
    HubSyncComplete,
    #[cfg(feature = "hub-demo")]
    HubSyncHistoryUnconfirmed,
    #[cfg(feature = "hub-demo")]
    HubSyncPlaceUnconfirmed,
    #[cfg(feature = "hub-demo")]
    HubSyncEpochUpdated,
    #[cfg(feature = "hub-demo")]
    HubSyncUnreachable,
    #[cfg(feature = "hub-demo")]
    HubSyncAbsent,
    #[cfg(feature = "hub-demo")]
    HubSyncStopped,
    #[cfg(feature = "hub-demo")]
    HubSyncUnknownNewt,
    #[cfg(feature = "hub-demo")]
    HubSyncCouldNotStart,
    #[cfg(feature = "hub-demo")]
    HubSyncWifiNeeded,
    #[cfg(feature = "hub-demo")]
    HubSyncSetupNeeded,
    #[cfg(feature = "hub-demo")]
    HubSyncBookNotReady,
    #[cfg(feature = "hub-demo")]
    HubSyncLocalSaveUnconfirmed,
    #[cfg(feature = "hub-demo")]
    HubSyncOfficialTrust,
    #[cfg(feature = "hub-demo")]
    HubSyncResultUnconfirmed,
}

#[cfg(feature = "hub-demo")]
pub fn notice_for_hub_result(result: newt_core::update_mode_request::HubSyncResult) -> ReaderUiNotice {
    use newt_core::update_mode_request::HubSyncResult as R;
    match result {
        // The offer check ends with the offer, or with `notice_for_quiet_offer`.
        R::None | R::OfferWaiting | R::OfferHistoryUnconfirmed
        | R::OldOfferWaiting | R::OldOfferHistoryUnconfirmed => ReaderUiNotice::None,
        R::Synced => ReaderUiNotice::HubSyncComplete,
        R::HistoryUnconfirmed => ReaderUiNotice::HubSyncHistoryUnconfirmed,
        R::PlaceUnconfirmed => ReaderUiNotice::HubSyncPlaceUnconfirmed,
        R::EpochUpdated => ReaderUiNotice::HubSyncEpochUpdated,
        R::Unreachable => ReaderUiNotice::HubSyncUnreachable,
        R::Absent => ReaderUiNotice::HubSyncAbsent,
        R::Stopped => ReaderUiNotice::HubSyncStopped,
        R::UnknownNewt => ReaderUiNotice::HubSyncUnknownNewt,
        R::SaveUnconfirmed | R::SyncUnconfirmed => ReaderUiNotice::HubSyncResultUnconfirmed,
        R::OfficialTrust => ReaderUiNotice::HubSyncOfficialTrust,
        R::CouldNotStart => ReaderUiNotice::HubSyncCouldNotStart,
        R::WifiNeeded => ReaderUiNotice::HubSyncWifiNeeded,
        R::SetupNeeded => ReaderUiNotice::HubSyncSetupNeeded,
        R::BookNotReady => ReaderUiNotice::HubSyncBookNotReady,
        R::LocalSaveUnconfirmed => ReaderUiNotice::HubSyncLocalSaveUnconfirmed,
    }
}

/// A Sync that left an offer the reader is not asked about. `place`: the
/// shown page holds it, its end is on the card, and the Hub has it as well.
#[cfg(feature = "hub-demo")]
pub fn notice_for_quiet_offer(place: bool, history: bool) -> ReaderUiNotice {
    match (place, history) {
        (true, true) => ReaderUiNotice::HubSyncComplete,
        (true, false) => ReaderUiNotice::HubSyncHistoryUnconfirmed,
        (false, true) => ReaderUiNotice::HubSyncPlaceUnconfirmed,
        (false, false) => ReaderUiNotice::HubSyncResultUnconfirmed,
    }
}

pub fn is_hub_sync_notice(notice: ReaderUiNotice) -> bool {
    #[cfg(feature = "hub-demo")]
    {
        matches!(
            notice,
            ReaderUiNotice::HubSyncComplete
                | ReaderUiNotice::HubSyncHistoryUnconfirmed
                | ReaderUiNotice::HubSyncPlaceUnconfirmed
                | ReaderUiNotice::HubSyncEpochUpdated
                | ReaderUiNotice::HubSyncUnreachable
                | ReaderUiNotice::HubSyncAbsent
                | ReaderUiNotice::HubSyncStopped
                | ReaderUiNotice::HubSyncUnknownNewt
                | ReaderUiNotice::HubSyncCouldNotStart
                | ReaderUiNotice::HubSyncWifiNeeded
                | ReaderUiNotice::HubSyncSetupNeeded
                | ReaderUiNotice::HubSyncBookNotReady
                | ReaderUiNotice::HubSyncLocalSaveUnconfirmed
                | ReaderUiNotice::HubSyncOfficialTrust
                | ReaderUiNotice::HubSyncResultUnconfirmed
        )
    }
    #[cfg(not(feature = "hub-demo"))]
    {
        let _ = notice;
        false
    }
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum ReaderFinishRow {
    #[default]
    Hidden,
    Mark,
    Undo,
}
/// Reading settings rows, top to bottom; `ReaderUiState::selected` indexes them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettingsRow {
    Orientation,
    TextSize,
    Font,
    SlimProgressBar,
    Refresh,
    Save,
    Cancel,
}
impl SettingsRow {
    pub const ALL: [Self; 7] =
        [Self::Orientation, Self::TextSize, Self::Font, Self::SlimProgressBar, Self::Refresh, Self::Save, Self::Cancel];
    /// Out-of-range selections land on Cancel, the safe row.
    pub fn at(selected: u32) -> Self {
        Self::ALL.get(selected as usize).copied().unwrap_or(Self::Cancel)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReaderUiState {
    pub panel: ReaderPanel,
    pub modality: newt_core::frame::RuntimeModality,
    pub selected: u32,
    pub stats: StatsTouch,
    pub stats_earlier: bool,
    pub draft: ViewSettings,
    pub preferences_writable: bool,
    pub notice: ReaderUiNotice,
    pub notice_paint: PageNoticePaint,
    pub restoration_ack: Option<[u8; 32]>,
    pub finish: ReaderFinishRow,
    /// The place Go moves to while an offer is shown.
    #[cfg(feature = "hub-demo")]
    pub offered: newt_core::progress::Locator,
    /// The page a finished Go shows, end and all, for the firmware's answer.
    #[cfg(feature = "hub-demo")]
    pub landed: Option<newt_core::hub_rules::Page>,
}
impl Default for ReaderUiState {
    fn default() -> Self {
        Self {
            panel: ReaderPanel::Page,
            modality: newt_core::frame::RuntimeModality::default(),
            selected: 0,
            stats: StatsTouch::default(),
            stats_earlier: false,
            draft: ViewSettings::default(),
            preferences_writable: true,
            notice: ReaderUiNotice::None,
            notice_paint: PageNoticePaint::default(),
            restoration_ack: None,
            finish: ReaderFinishRow::Hidden,
            #[cfg(feature = "hub-demo")]
            offered: newt_core::progress::Locator::default(),
            #[cfg(feature = "hub-demo")]
            landed: None,
        }
    }
}
/// Rows of the reading menu; the Hub demo adds Sync after Home.
pub const MENU_ROWS: u32 = if cfg!(feature = "hub-demo") { 7 } else { 6 };

/// The offer: Go (exact place only) and Stay. Back and Sleep leave it
/// unanswered, so the next open asks again. Stay leaves it shown: only a
/// save on the card closes it. After an unconfirmed Stay, Back, Select and
/// Sleep only close it.
#[cfg(feature = "hub-demo")]
fn dispatch_offer(ui: &mut ReaderUiState, action: Action) -> ReaderUiIntent {
    use ReaderUiIntent as I;
    let rows = if ui.panel == ReaderPanel::Offer { 2 } else { 1 };
    let close = |ui: &mut ReaderUiState| {
        ui.panel = ReaderPanel::Page;
        ui.selected = 0;
        ui.notice = ReaderUiNotice::None;
    };
    match action {
        Action::Sleep => {
            close(ui);
            I::Sleep
        }
        Action::Back => {
            close(ui);
            I::Repaint
        }
        // Nothing is answered after an unconfirmed Stay: Select only closes it.
        Action::Activate if ui.panel == ReaderPanel::StayUnconfirmed => {
            close(ui);
            I::Repaint
        }
        Action::Previous | Action::Next => {
            let old = ui.selected;
            ui.selected = if action == Action::Next { (old + 1).min(rows - 1) } else { old.saturating_sub(1) };
            if old == ui.selected { I::None } else { I::Repaint }
        }
        Action::Activate if ui.panel == ReaderPanel::Offer && ui.selected == OFFER_GO => {
            close(ui);
            I::HubGo
        }
        Action::Activate => I::HubStay,
        _ => I::None,
    }
}

/// Shows the offer for `place`, or Stay alone when the place is not on this
/// reader. Focus starts on Stay so a stray Select keeps the reader's place:
/// Go needs a deliberate move first.
#[cfg(feature = "hub-demo")]
pub fn open_offer(ui: &mut ReaderUiState, place: Option<newt_core::progress::Locator>) {
    (ui.panel, ui.selected) = match place {
        Some(_) => (ReaderPanel::Offer, OFFER_STAY),
        None => (ReaderPanel::OfferMissing, 0),
    };
    ui.offered = place.unwrap_or_default();
    ui.notice = ReaderUiNotice::None;
}

/// Row of Go and Stay on the exact offer, in the order overlay draws them.
#[cfg(feature = "hub-demo")]
const OFFER_GO: u32 = 0;
#[cfg(feature = "hub-demo")]
const OFFER_STAY: u32 = 1;

/// Stay's end: the offer closes only once the answer is on the card (None:
/// the reader could not ask). An unconfirmed save says so and answers
/// nothing more; any other end asks to try again. True when the offer closed.
#[cfg(feature = "hub-demo")]
pub fn settle_stay(ui: &mut ReaderUiState, answered: Option<&newt_core::hub_desk::Answered>) -> bool {
    use newt_core::{hub_desk::Answered, hub_slots::Saved};
    ui.notice = match answered {
        Some(Answered::Saved(Saved::Saved(())) | Answered::Ready) => {
            ui.panel = ReaderPanel::Page;
            ui.selected = 0;
            ReaderUiNotice::None
        }
        Some(Answered::Saved(Saved::Unconfirmed)) => {
            ui.panel = ReaderPanel::StayUnconfirmed;
            ui.selected = 0;
            ReaderUiNotice::None
        }
        _ => ReaderUiNotice::SaveFailed,
    };
    ui.panel == ReaderPanel::Page
}

/// Failed-open routing without reader storage, chapter recovery or tracker work.
pub fn dispatch_unavailable_reader_ui(
    ui: &mut ReaderUiState,
    settings: ViewSettings,
    action: Action,
) -> ReaderUiIntent {
    if ui.panel != ReaderPanel::Settings {
        if let Some(intent) = route_unavailable_reader_ui(ui, action) {
            return intent;
        }
    }
    dispatch_reader_ui_with_availability(ui, settings, action, 0, false)
}
/// A completed route returns before ordinary dispatch; Menu Activate/Back
/// continue with the restricted selection already applied.
pub(crate) fn route_unavailable_reader_ui(
    ui: &mut ReaderUiState,
    action: Action,
) -> Option<ReaderUiIntent> {
    use ReaderPanel as P;
    use ReaderUiIntent as I;
    if action == Action::Sleep {
        return Some(I::Sleep);
    }
    if ui.panel != P::Menu {
        if action == Action::Back {
            return Some(I::Home);
        }
        if ui.panel == P::Page && action == Action::Activate {
            ui.panel = P::Menu;
            ui.selected = 2;
            return Some(I::Repaint);
        }
        return Some(I::None);
    }
    if matches!(action, Action::Previous | Action::Next) {
        let old = ui.selected;
        ui.selected = if action == Action::Previous { 2 } else { 5 };
        return Some(if old == ui.selected { I::None } else { I::Repaint });
    }
    if action == Action::Activate {
        ui.selected = if ui.selected == 5 { 5 } else { 2 };
    } else if action != Action::Back {
        return Some(I::None);
    }
    None
}
pub(crate) fn dispatch_reader_ui_with_availability(
    ui: &mut ReaderUiState,
    settings: ViewSettings,
    action: Action,
    chapter_count: u32,
    opened: bool,
) -> ReaderUiIntent {
    let previous = ui.panel;
    let intent = dispatch_reader_ui(ui, settings, action, chapter_count);
    if !opened && previous == ReaderPanel::Settings && ui.panel == ReaderPanel::Menu {
        ui.panel = ReaderPanel::Page;
    }
    intent
}
/// Storage intents retain the draft. Only the owner may acknowledge a verified commit.
pub fn dispatch_reader_ui(
    ui: &mut ReaderUiState,
    settings: ViewSettings,
    action: Action,
    chapter_count: u32,
) -> ReaderUiIntent {
    use ReaderPanel as P;
    use ReaderUiIntent as I;
    use ReaderUiNotice as N;
    let show_notice = ui.notice.page_text().is_some();
    #[cfg(feature = "hub-demo")]
    let show_notice = show_notice || is_hub_sync_notice(ui.notice);
    if show_notice {
        ui.notice = N::None;
    }
    #[cfg(feature = "hub-demo")]
    if ui.panel == P::Syncing {
        return I::None;
    }
    #[cfg(feature = "hub-demo")]
    if matches!(ui.panel, P::Offer | P::OfferMissing | P::StayUnconfirmed) {
        return dispatch_offer(ui, action);
    }
    if action == Action::Sleep {
        return I::Sleep;
    }
    if ui.panel == P::Page {
        return match action {
            Action::Previous => I::PreviousPage,
            Action::Next => I::NextPage,
            Action::Back => I::Home,
            Action::Activate => {
                ui.panel = P::Menu;
                ui.selected = 0;
                I::Repaint
            }
            _ => I::None,
        };
    }
    if action == Action::Back {
        ui.panel = if ui.panel == P::Menu {
            P::Page
        } else {
            P::Menu
        };
        ui.selected = 0;
        ui.notice = N::None;
        return I::Repaint;
    }
    if ui.panel == P::Statistics {
        let mut packed = ui.selected as u8;
        if !ui.stats.step(&mut packed, action) {
            return I::None;
        }
        ui.selected = u32::from(packed);
        return I::Repaint;
    }
    if ui.panel == P::Chapters && chapter_count == 0 {
        return I::Repaint;
    }
    let count = match ui.panel {
        P::Menu => MENU_ROWS,
        P::Chapters => chapter_count,
        P::Settings => SettingsRow::ALL.len() as u32,
        _ => 0,
    };
    let old = ui.selected;
    ui.selected = if count == 0 {
        0
    } else {
        ui.selected.min(count - 1)
    };
    let skip = ui.panel == P::Menu && ui.finish == ReaderFinishRow::Hidden;
    if skip && ui.selected == 4 {
        ui.selected = 5;
    }
    if matches!(action, Action::Previous | Action::Next) {
        if ui.panel == P::Chapters {
            let window = newt_reader_navigation::chapter_window(count);
            ui.selected = window.step(ui.selected, action == Action::Next, ui.modality).unwrap_or(ui.selected);
        } else {
            if action == Action::Previous && ui.selected > 0 {
                ui.selected -= 1;
            }
            if action == Action::Next && count > 0 && ui.selected < count - 1 {
                ui.selected += 1;
            }
        }
        if skip && ui.selected == 4 {
            ui.selected = if action == Action::Previous { 3 } else { 5 };
        }
        if old != ui.selected {
            ui.notice = N::None;
        }
        return if old == ui.selected {
            I::None
        } else {
            I::Repaint
        };
    }
    if action != Action::Activate {
        return I::None;
    }
    if ui.panel == P::Menu {
        match ui.selected {
            0 => ui.panel = P::Page,
            1 => {
                ui.panel = P::Chapters;
                ui.selected = newt_reader_navigation::FOCUS_CURRENT;
            }
            2 => {
                ui.panel = P::Settings;
                ui.draft = settings;
                ui.notice = N::None;
            }
            3 => {
                ui.panel = P::Statistics;
                ui.stats = StatsTouch::default();
                ui.stats_earlier = false;
            }
            4 => {
                ui.notice = N::None;
                return I::MarkFinished;
            }
            5 => return I::Home,
            #[cfg(feature = "hub-demo")]
            6 => return I::HubSync,
            _ => {}
        }
        if ui.panel != P::Chapters {
            ui.selected = 0;
        }
        ui.notice = N::None;
        return I::Repaint;
    }
    if ui.panel == P::Chapters && chapter_count > 0 {
        ui.panel = P::Page;
        return I::Repaint;
    }
    if ui.panel == P::Settings {
        match SettingsRow::at(ui.selected) {
            SettingsRow::Orientation => {
                ui.draft.orientation = match ui.draft.orientation {
                    Orientation::Portrait => Orientation::LandscapeCcw,
                    Orientation::LandscapeCcw => Orientation::LandscapeCw,
                    Orientation::LandscapeCw => Orientation::Portrait,
                }
            }
            SettingsRow::TextSize => {
                ui.draft.text_size = match ui.draft.text_size {
                    TextSize::Px22 => TextSize::Px24,
                    TextSize::Px24 => TextSize::Px27,
                    TextSize::Px27 => TextSize::Px30,
                    TextSize::Px30 => TextSize::Px34,
                    TextSize::Px34 => TextSize::Px22,
                }
            }
            SettingsRow::Font => {
                use newt_core::preferences::ReadingFont;
                ui.draft.font = match ui.draft.font {
                    ReadingFont::Lexend => ReadingFont::Serif,
                    ReadingFont::Serif => ReadingFont::Lexend,
                };
            }
            SettingsRow::SlimProgressBar => ui.draft.slim_progress_bar = !ui.draft.slim_progress_bar,
            SettingsRow::Refresh => {
                ui.draft.refresh_pages = match ui.draft.refresh_pages {
                    1 => 5,
                    5 => 10,
                    _ => 1,
                }
            }
            SettingsRow::Save => {
                if ui.preferences_writable {
                    return I::SaveSettings;
                }
                ui.notice = N::SaveFailed;
            }
            SettingsRow::Cancel => {
                ui.panel = P::Menu;
                ui.selected = 0;
                ui.notice = N::None;
            }
        }
        return I::Repaint;
    }
    I::None
}

#[cfg(test)]
mod unavailable_cases {
    use super::*;

    #[test]
    fn unavailable_page_opens_settings_recovery_without_navigation() {
        let settings = ViewSettings::default();
        let mut ui = ReaderUiState::default();
        for action in [Action::Previous, Action::Next] {
            assert_eq!(dispatch_unavailable_reader_ui(&mut ui, settings, action), ReaderUiIntent::None);
            assert_eq!(ui.panel, ReaderPanel::Page);
        }
        assert_eq!(dispatch_unavailable_reader_ui(&mut ui, settings, Action::Activate), ReaderUiIntent::Repaint);
        assert_eq!((ui.panel, ui.selected), (ReaderPanel::Menu, 2));
        assert_eq!(dispatch_unavailable_reader_ui(&mut ui, settings, Action::Activate), ReaderUiIntent::Repaint);
        assert_eq!((ui.panel, ui.selected, ui.draft), (ReaderPanel::Settings, 0, settings));
        assert_eq!(dispatch_unavailable_reader_ui(&mut ui, settings, Action::Back), ReaderUiIntent::Repaint);
        assert_eq!(ui.panel, ReaderPanel::Page);
    }

    #[test]
    fn unavailable_menu_limits_focus_and_rejects_stale_book_actions() {
        let settings = ViewSettings::default();
        let mut ui = ReaderUiState { panel: ReaderPanel::Menu, selected: 3, ..ReaderUiState::default() };
        assert_eq!(dispatch_unavailable_reader_ui(&mut ui, settings, Action::Previous), ReaderUiIntent::Repaint);
        assert_eq!(ui.selected, 2);
        assert_eq!(dispatch_unavailable_reader_ui(&mut ui, settings, Action::Previous), ReaderUiIntent::None);
        assert_eq!(dispatch_unavailable_reader_ui(&mut ui, settings, Action::Next), ReaderUiIntent::Repaint);
        assert_eq!(ui.selected, 5);
        assert_eq!(dispatch_unavailable_reader_ui(&mut ui, settings, Action::Activate), ReaderUiIntent::Home);
        ui.selected = 3;
        assert_eq!(dispatch_unavailable_reader_ui(&mut ui, settings, Action::Activate), ReaderUiIntent::Repaint);
        assert_eq!(ui.panel, ReaderPanel::Settings);
    }

    #[test]
    fn unavailable_settings_preserves_save_contract_and_cancels_to_page() {
        let settings = ViewSettings::default();
        let mut ui = ReaderUiState { panel: ReaderPanel::Settings, selected: SettingsRow::Save as u32, ..ReaderUiState::default() };
        ui.draft.slim_progress_bar = !settings.slim_progress_bar;
        let draft = ui.draft;
        assert_eq!(dispatch_unavailable_reader_ui(&mut ui, settings, Action::Activate), ReaderUiIntent::SaveSettings);
        assert_eq!((ui.panel, ui.draft), (ReaderPanel::Settings, draft));
        ui.preferences_writable = false;
        assert_eq!(dispatch_unavailable_reader_ui(&mut ui, settings, Action::Activate), ReaderUiIntent::Repaint);
        assert_eq!((ui.panel, ui.draft, ui.notice), (ReaderPanel::Settings, draft, ReaderUiNotice::SaveFailed));
        ui.selected = SettingsRow::Cancel as u32;
        assert_eq!(dispatch_unavailable_reader_ui(&mut ui, settings, Action::Activate), ReaderUiIntent::Repaint);
        assert_eq!(ui.panel, ReaderPanel::Page);
    }

    #[test]
    fn unavailable_early_routes_keep_notices_and_allow_exits() {
        let settings = ViewSettings::default();
        for panel in [ReaderPanel::Page, ReaderPanel::Menu, ReaderPanel::Chapters, ReaderPanel::Statistics] {
            let mut ui = ReaderUiState { panel, notice: ReaderUiNotice::BookChanged, ..ReaderUiState::default() };
            assert_eq!(dispatch_unavailable_reader_ui(&mut ui, settings, Action::Sleep), ReaderUiIntent::Sleep);
            assert_eq!(ui.notice, ReaderUiNotice::BookChanged);
            if panel != ReaderPanel::Menu {
                assert_eq!(dispatch_unavailable_reader_ui(&mut ui, settings, Action::Back), ReaderUiIntent::Home);
            }
        }
    }
}
