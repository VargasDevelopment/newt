//! Application screen dispatch policy. MIT.
//! Drawing, firmware-owned settings commits and physical power are separate.
#![forbid(unsafe_code)]

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HomeSection { #[default] Books, Stats, Settings }
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action { Previous, Next, Activate, Back, Sleep, Read, BookDetails }
/// Whether `screen` currently shows a clockwise book frame on the panel.
pub fn clockwise_book(screen: Screen, shown: crate::preferences::Orientation) -> bool {
    matches!(screen, Screen::EpubReading | Screen::Reading)
        && shown == crate::preferences::Orientation::LandscapeCw
}
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// New screens go last: wake records, DEV STATUS lines and the app policy oracle carry these numbers.
pub enum Screen { #[default] Home, Reading, Device, Sleeping, EpubReading, TinyApp, Library, QuickStart, Stats }
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// 4 was Reading statistics, now Screen::Stats; the app policy oracle pins these numbers.
pub enum DevicePage { Settings, Diagnostics, About, FirstNewt, FirmwareSwitch = 5, WhatsNew, SleepScreen, Developer, HolidayOutfits, #[cfg(feature = "hub")] Sync }
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AboutView { #[default] Closed, Version, WhatsNewRow, WhatsNew, Updated }
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsRow { #[default] TimeZone, TimeFormat, SleepScreen, Diagnostics, Apps, FirmwareSwitch, Update, Wifi, About, QuickStart,
    #[cfg(feature = "hub")]
    Sync,
    #[cfg(feature = "a4")]
    Frontlight,
}
// The Frontlight row exists only where the shared settings rule offers it.
// Harnesses may select the A4 profile without this crate's rows.
const _: () = assert!(!cfg!(feature = "a4") || crate::settings_contract::supported_here(&crate::settings_contract::FRONTLIGHT));
impl SettingsRow {
    pub const ALL: [Self; 10 + cfg!(feature = "hub") as usize] = [
        Self::TimeZone, Self::TimeFormat, Self::SleepScreen, Self::Diagnostics, Self::Apps,
        #[cfg(not(feature = "a4"))]
        Self::FirmwareSwitch,
        Self::Update, Self::Wifi, Self::About, Self::QuickStart,
        #[cfg(feature = "hub")]
        Self::Sync,
        #[cfg(feature = "a4")]
        Self::Frontlight,
    ];
}
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsNotice { #[default] None, Saved, SaveFailed, FormatSaved, FormatSaveFailed, UpdateNotStarted, WifiNotStarted, SleepProgressSaveFailed, SleepWeekSaveFailed, SleepHabitSaveFailed, QuickStartSaveFailed, TestBuildsSaveFailed, HolidayHalloweenSaveFailed, HolidayThanksgivingSaveFailed, HolidayChristmasSaveFailed, QuickStartNoCard, #[cfg(feature = "hub")] SyncNotStarted }

#[cfg(feature = "hub")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SyncSetup {
    #[default]
    Available,
    Main,
    /// Legacy Suite 1 main Newt eligible for atomic `kind = 8` upgrade to Suite 2.
    MainUpgrade,
    On,
    Off,
    Unavailable,
    Details,
}

#[cfg(feature = "hub")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncRow { SetUp, Join, Add, Forget, Remove, Upgrade, Restore, On, Off, Unavailable }

#[cfg(feature = "hub")]
impl SyncRow {
    pub const fn selectable(self) -> bool {
        !matches!(self, Self::On | Self::Off | Self::Unavailable)
    }
}

#[cfg(feature = "hub")]
impl SyncSetup {
    // Only the first row can be a status. Keep its index for touch targets.
    pub const fn first_action(self) -> u8 {
        (!self.rows()[0].selectable()) as u8
    }

    // Button focus, painted targets and restart requests share these indices.
    pub const fn rows(self) -> &'static [SyncRow] {
        use SyncRow::*;
        match self {
            Self::Available => &[SetUp, Join, Forget],
            Self::Main => &[Add, Forget, Remove],
            Self::MainUpgrade => &[Add, Forget, Remove, Upgrade],
            Self::Details => &[Restore, Forget],
            Self::On => &[On, Forget],
            Self::Off => &[Off, Forget],
            Self::Unavailable => &[Unavailable, Forget],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppState {
    pub screen: Screen,
    pub resume_screen: Screen,
    pub selected: u32,
    pub page: u32,
    pub about_presses: u8,
    pub about: AboutView,
    pub first_newt: bool,
    /// Presses of DEVELOPER_UNLOCK matched so far on the first newt. Never
    /// saved: the hidden Developer page needs the sequence on every visit.
    pub unlock_presses: u8,
    pub developer: bool,
    pub holiday_outfits: bool,
    pub row_open: bool,
    pub settings_row: SettingsRow,
    #[cfg(feature = "a4")]
    pub frontlight: bool,
    pub zone_list_open: bool,
    pub list_focus: u8,
    pub settings_notice: SettingsNotice,
    #[cfg(feature = "hub")]
    pub sync_setup: SyncSetup,
    #[cfg(feature = "hub")]
    pub sync_forget: bool,
    #[cfg(feature = "hub")]
    pub sync_tag: Option<u16>,
}

impl AppState {
    pub fn settings_rows(&self) -> &'static [SettingsRow] {
        #[cfg(feature = "a4")]
        if !self.frontlight { return &SettingsRow::ALL[..SettingsRow::ALL.len() - 1]; }
        &SettingsRow::ALL
    }

    pub fn settings_position(&self) -> Option<usize> {
        self.settings_rows().iter().position(|row| *row == self.settings_row)
    }
}

pub fn home_section(selected: u32) -> HomeSection {
    match selected { 0 => HomeSection::Books, 1 => HomeSection::Stats, _ => HomeSection::Settings }
}
pub fn home_section_title(section: HomeSection) -> &'static str {
    match section { HomeSection::Books => "Books", HomeSection::Stats => "Stats", HomeSection::Settings => "Settings" }
}
pub fn home_section_route(section: HomeSection) -> Screen {
    match section { HomeSection::Books => Screen::Library, HomeSection::Stats => Screen::Stats, HomeSection::Settings => Screen::Device }
}
/// Whether `action` opens Apps (from its row in Settings), asked of dispatch
/// itself so the answer can't drift from the route.
pub fn opens_apps(state: &AppState, action: Action) -> bool {
    let mut next = *state;
    dispatch(&mut next, action);
    state.screen != Screen::TinyApp && next.screen == Screen::TinyApp
}
/// On the first newt, these presses in order open the hidden Developer page.
pub const DEVELOPER_UNLOCK: [Action; 4] = [Action::Previous, Action::Next, Action::Previous, Action::Next];
pub fn sleep_destination(screen: Screen) -> Screen {
    if screen == Screen::EpubReading { screen } else { Screen::Home }
}
fn close_device(state: &mut AppState) {
    #[cfg(feature = "hub")]
    { state.sync_forget = false; }
    state.first_newt = false;
    state.unlock_presses = 0;
    state.developer = false;
    state.holiday_outfits = false;
    state.row_open = false;
    state.zone_list_open = false;
    state.about = AboutView::Closed;
    state.about_presses = 0;
    state.list_focus = 0;
    state.settings_row = SettingsRow::TimeZone;
    state.settings_notice = SettingsNotice::None;
}
pub fn device_page(state: &AppState) -> DevicePage {
    if state.first_newt && state.developer { DevicePage::Developer }
    else if state.first_newt { DevicePage::FirstNewt }
    else if matches!(state.about, AboutView::WhatsNew | AboutView::Updated) { DevicePage::WhatsNew }
    else if state.about != AboutView::Closed { DevicePage::About }
    else if !state.row_open { DevicePage::Settings }
    else { match state.settings_row {
        #[cfg(feature = "hub")]
        SettingsRow::Sync => DevicePage::Sync,
        SettingsRow::FirmwareSwitch => DevicePage::FirmwareSwitch,
        SettingsRow::SleepScreen => if state.holiday_outfits { DevicePage::HolidayOutfits } else { DevicePage::SleepScreen },
        _ => DevicePage::Diagnostics,
    }}
}
fn settings(state: &mut AppState, action: Action) -> bool {
    let Some(position) = state.settings_position() else { return false; };
    let rows = state.settings_rows();
    match action {
        Action::Previous if position > 0 => state.settings_row = rows[position - 1],
        Action::Next if position + 1 < rows.len() => state.settings_row = rows[position + 1],
        Action::Activate if matches!(state.settings_row, SettingsRow::SleepScreen | SettingsRow::Diagnostics) => {
            state.row_open = true;
            state.list_focus = 0;
        }
        #[cfg(feature = "hub")]
        Action::Activate if state.settings_row == SettingsRow::Sync => {
            state.row_open = true;
            state.list_focus = state.sync_setup.first_action();
        }
        Action::Activate if state.settings_row == SettingsRow::About => {
            state.about = AboutView::Version;
            state.about_presses = 0;
        }
        // Settings stays as it was, so leaving Apps comes back to this row.
        Action::Activate if state.settings_row == SettingsRow::Apps => state.screen = Screen::TinyApp,
        _ => return false,
    }
    if matches!(state.settings_notice, SettingsNotice::Saved | SettingsNotice::FormatSaved) {
        state.settings_notice = SettingsNotice::None;
    }
    true
}
fn about(state: &mut AppState, action: Action) -> bool {
    let version = state.about == AboutView::Version;
    if action == Action::Activate && version {
        state.about_presses = state.about_presses.wrapping_add(1);
        if state.about_presses < 5 { return false; }
        state.first_newt = true;
        return true;
    }
    state.about_presses = 0;
    match action {
        Action::Activate => state.about = AboutView::WhatsNew,
        Action::Next if version => state.about = AboutView::WhatsNewRow,
        Action::Previous if !version => state.about = AboutView::Version,
        _ => return false,
    }
    true
}
/// A wrong press restarts the sequence, counting itself if it is the first
/// step. Only the last press changes the screen.
fn first_newt(state: &mut AppState, action: Action) -> bool {
    if DEVELOPER_UNLOCK.get(usize::from(state.unlock_presses)) != Some(&action) {
        state.unlock_presses = u8::from(action == DEVELOPER_UNLOCK[0]);
        return false;
    }
    state.unlock_presses += 1;
    if usize::from(state.unlock_presses) < DEVELOPER_UNLOCK.len() { return false; }
    state.unlock_presses = 0;
    state.developer = true;
    // A new visit never shows an earlier visit's unconfirmed save.
    state.settings_notice = SettingsNotice::None;
    true
}
fn sleep_screen(state: &mut AppState, action: Action) -> bool {
    match action {
        Action::Previous if state.list_focus > 0 => state.list_focus -= 1,
        Action::Next if u32::from(state.list_focus) + 1 < 4 => state.list_focus += 1,
        Action::Activate if state.list_focus == 3 => {
            state.holiday_outfits = true;
            state.list_focus = 0;
            state.settings_notice = SettingsNotice::None;
        }
        _ => return false,
    }
    true
}
fn holiday_outfits(state: &mut AppState, action: Action) -> bool {
    match action {
        Action::Previous if state.list_focus > 0 => state.list_focus -= 1,
        Action::Next if u32::from(state.list_focus) + 1 < 3 => state.list_focus += 1,
        _ => return false,
    }
    true
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatsGraphView { Summary, Days, Periods }
#[derive(Clone, Copy)]
pub struct StatsGraphPosition { pub view: StatsGraphView, pub back: u16 }
pub fn stats_graph_position(packed: u8) -> StatsGraphPosition {
    let view = match packed & 3 {
        1 => StatsGraphView::Days,
        2 => StatsGraphView::Periods,
        _ => StatsGraphView::Summary,
    };
    StatsGraphPosition { view, back: u16::from(packed >> 2) }
}
/// Touch can go back more than 63 windows. Keep the X3 button encoding
/// separate so its cyclic Select action and packed focus remain unchanged.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StatsTouch {
    back: [u16; crate::frame::INPUT_CAPS.touch_first() as usize],
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum StatsTap { View(StatsGraphView), Earlier, Later }

impl StatsTap {
    pub fn index(self) -> u8 {
        match self {
            Self::View(view) => view as u8,
            Self::Earlier => 3,
            Self::Later => 4,
        }
    }

    fn from_index(index: u8) -> Option<Self> {
        match index {
            0 => Some(Self::View(StatsGraphView::Summary)),
            1 => Some(Self::View(StatsGraphView::Days)),
            2 => Some(Self::View(StatsGraphView::Periods)),
            3 => Some(Self::Earlier),
            4 => Some(Self::Later),
            _ => None,
        }
    }
}

impl StatsTouch {
    pub fn position(self, focus: u8) -> StatsGraphPosition {
        let mut shown = stats_graph_position(focus);
        if let Some(&back) = self.back.first() { shown.back = back; }
        shown
    }

    pub fn select(&mut self, focus: &mut u8, index: u8) -> bool {
        use StatsTap::*;
        let Some(tap) = StatsTap::from_index(index) else { return false };
        let view = self.position(*focus).view;
        let Some(back) = self.back.first_mut() else { return false };
        match tap {
            Earlier if view == StatsGraphView::Days && *back < u16::MAX => *back += 1,
            Later if view == StatsGraphView::Days && *back > 0 => *back -= 1,
            View(next) if next != view => {
                *focus = next as u8;
                *back = 0;
            }
            _ => return false,
        }
        true
    }

    pub fn step(&mut self, focus: &mut u8, action: Action) -> bool {
        // An indexed tap already selected its destination. Activate paints it once.
        #[cfg(feature = "a4")]
        if action == Action::Activate { return true; }
        if !step_stats_graph(focus, action) { return false; }
        *self = Self::default();
        true
    }
}

pub fn step_stats_graph(packed: &mut u8, action: Action) -> bool {
    let position = stats_graph_position(*packed);
    let (mut view, mut back) = (position.view as u8, *packed >> 2);
    match action {
        Action::Previous if view > 0 => { view -= 1; back = 0; }
        Action::Next if view < 2 => { view += 1; back = 0; }
        Action::Activate if position.view == StatsGraphView::Days => back = (back + 1) % 64,
        _ => return false,
    }
    *packed = view | (back << 2);
    true
}

pub fn dispatch(state: &mut AppState, action: Action) -> bool {
    if state.screen == Screen::Sleeping { return false; }
    if action == Action::Sleep {
        state.resume_screen = sleep_destination(state.screen);
        if state.resume_screen == Screen::Home { state.selected = 0; }
        close_device(state);
        state.screen = Screen::Sleeping;
        return true;
    }
    // Explicit #272 main 9c627fe5 overlay: its owner handles every press but Sleep.
    if state.screen == Screen::QuickStart { return false; }
    if state.screen == Screen::Device {
        let page = device_page(state);
        #[cfg(feature = "hub")]
        if page == DevicePage::Sync && state.sync_forget && action == Action::Back {
            state.sync_forget = false;
            state.settings_notice = SettingsNotice::None;
            return true;
        }
        if action == Action::Back && state.about == AboutView::Updated {
            state.screen = Screen::Home;
            close_device(state);
            return true;
        }
        if action == Action::Back && page != DevicePage::Settings {
            match page {
                DevicePage::FirstNewt => state.first_newt = false,
                DevicePage::Developer => state.developer = false,
                DevicePage::HolidayOutfits => {
                    state.holiday_outfits = false;
                    state.list_focus = 3;
                    state.settings_notice = SettingsNotice::None;
                }
                DevicePage::WhatsNew => state.about = AboutView::WhatsNewRow,
                DevicePage::About => state.about = AboutView::Closed,
                _ => state.row_open = false,
            }
            state.about_presses = 0;
            state.unlock_presses = 0;
            return true;
        }
        if page == DevicePage::Settings && state.zone_list_open { return false; }
        if page == DevicePage::Settings && action != Action::Back { return settings(state, action); }
        if page == DevicePage::About { return about(state, action); }
        if page == DevicePage::FirstNewt { return first_newt(state, action); }
        if page == DevicePage::SleepScreen { return sleep_screen(state, action); }
        if page == DevicePage::HolidayOutfits { return holiday_outfits(state, action); }
        #[cfg(feature = "hub")]
        if page == DevicePage::Sync && !state.sync_forget {
            let last = state.sync_setup.rows().len() as u8 - 1;
            // The list's ends stop, as the rail hides Up and Down there.
            match action {
                Action::Previous if state.list_focus > state.sync_setup.first_action() => state.list_focus -= 1,
                Action::Next if state.list_focus < last => state.list_focus += 1,
                _ => return false,
            }
            return true;
        }
        if action == Action::Activate && page == DevicePage::Diagnostics {
            state.about = AboutView::Version;
            state.about_presses = 0;
            return true;
        }
        if action == Action::Activate { return false; }
    }
    // Stats keeps its graph position in list_focus for the app policy oracle.
    if state.screen == Screen::Stats && action != Action::Back {
        return step_stats_graph(&mut state.list_focus, action);
    }
    // Apps opens from Settings, so Back returns to its row there.
    if action == Action::Back && state.screen == Screen::TinyApp {
        state.screen = Screen::Device;
        return true;
    }
    if action == Action::Back && state.screen != Screen::Home {
        state.screen = Screen::Home;
        close_device(state);
        return true;
    }
    if state.screen == Screen::Home {
        match action {
            Action::Previous if state.selected > 0 => state.selected -= 1,
            Action::Next if state.selected < 2 => state.selected += 1,
            Action::Activate => {
                state.screen = home_section_route(home_section(state.selected));
                // Stats opens at its Summary, whatever Settings or Apps left in list_focus.
                if state.screen == Screen::Stats {
                    state.list_focus = 0;
                }
            }
            Action::Read => state.screen = Screen::EpubReading,
            _ => return false,
        }
        return true;
    }
    if state.screen == Screen::Reading {
        match action {
            Action::Previous if state.page > 0 => state.page -= 1,
            Action::Next if state.page < 2 => state.page += 1,
            _ => return false,
        }
        return true;
    }
    false
}
pub fn wake(state: &mut AppState) {
    if state.screen == Screen::Sleeping { state.screen = sleep_destination(state.resume_screen); }
}

/// Sealed #272 src/app.cpp::leaveQuickStart. The Quick Start owner clears its
/// separately borrowed State before returning this route; Settings keeps its
/// place, whereas Home closes Device and focuses Books.
pub fn leave_quick_start(state: &mut AppState, to_settings: bool) {
    if to_settings {
        state.screen = Screen::Device;
        state.settings_row = SettingsRow::QuickStart;
        return;
    }
    state.screen = Screen::Home;
    state.selected = 0;
    close_device(state);
}

/// Settings at its Sync row, for a boot that starts there. Back then finds
/// Settings focused on Home, as it does when Settings was opened from Home.
#[cfg(feature = "hub")]
pub fn open_sync_settings(state: &mut AppState) {
    state.screen = Screen::Device;
    state.selected = HomeSection::Settings as u32;
    state.settings_row = SettingsRow::Sync;
}

#[cfg(test)]
mod tests {
    use super::{Action, Screen};

    #[cfg(feature = "hub")]
    #[test]
    fn sync_focus_stops_on_the_last_available_action() {
        use super::{AppState, SettingsRow, SyncRow::*, SyncSetup, dispatch};
        for (setup, rows) in [
            (SyncSetup::Available, &[SetUp, Join, Forget][..]),
            (SyncSetup::Main, &[Add, Forget, Remove]),
            (SyncSetup::MainUpgrade, &[Add, Forget, Remove, Upgrade]),
            (SyncSetup::Details, &[Restore, Forget]),
            (SyncSetup::On, &[On, Forget]),
            (SyncSetup::Off, &[Off, Forget]),
            (SyncSetup::Unavailable, &[Unavailable, Forget]),
        ] {
            let mut state = AppState { screen: Screen::Device, settings_row: SettingsRow::Sync,
                sync_setup: setup, ..AppState::default() };
            assert_eq!(setup.rows(), rows);
            assert!(dispatch(&mut state, Action::Activate));
            let first = rows.iter().position(|row| row.selectable()).unwrap();
            assert_eq!(usize::from(state.list_focus), first);
            assert!(!dispatch(&mut state, Action::Previous));
            for index in first + 1..rows.len() {
                assert!(dispatch(&mut state, Action::Next));
                assert_eq!(usize::from(state.list_focus), index);
            }
            assert!(!dispatch(&mut state, Action::Next));
        }
    }

    #[test]
    fn settings_navigation_uses_the_visible_rows() {
        use super::{AppState, SettingsRow, dispatch};
        let mut state = AppState {
            screen: Screen::Device,
            settings_row: SettingsRow::QuickStart,
            ..AppState::default()
        };
        assert_eq!(state.settings_rows().contains(&SettingsRow::FirmwareSwitch), !cfg!(feature = "a4"));
        #[cfg(feature = "hub")]
        let last = {
            assert!(dispatch(&mut state, Action::Next));
            SettingsRow::Sync
        };
        #[cfg(not(feature = "hub"))]
        let last = SettingsRow::QuickStart;
        assert_eq!(state.settings_row, last);
        assert!(!dispatch(&mut state, Action::Next));
        assert_eq!(state.settings_rows().last(), Some(&last));
        #[cfg(feature = "a4")]
        {
            state.frontlight = true;
            assert!(dispatch(&mut state, Action::Next));
            assert_eq!(state.settings_row, SettingsRow::Frontlight);
            assert!(!dispatch(&mut state, Action::Next));
            assert!(dispatch(&mut state, Action::Previous));
            assert_eq!(state.settings_row, last);
        }
    }

    #[test]
    fn home_opens_stats_and_its_back_returns_home_at_the_summary() {
        use super::{AppState, dispatch, home_section, home_section_route, home_section_title};
        assert_eq!((home_section_title(home_section(1)), home_section_route(home_section(1))), ("Stats", Screen::Stats));
        // Settings' Sleep screen focus survives Apps and the reader; Stats ignores it.
        let mut state = AppState { selected: 1, list_focus: 1, ..AppState::default() };
        assert!(dispatch(&mut state, Action::Activate));
        assert_eq!((state.screen, state.list_focus), (Screen::Stats, 0));
        assert!(dispatch(&mut state, Action::Next));
        assert!(dispatch(&mut state, Action::Activate));
        assert_eq!(state.list_focus, 1 | 1 << 2);
        assert!(dispatch(&mut state, Action::Back));
        assert_eq!((state.screen, state.selected, state.list_focus), (Screen::Home, 1, 0));
    }

    #[test]
    fn apps_opens_from_its_settings_row_and_back_returns_to_that_row() {
        use super::{AppState, SettingsRow, dispatch, opens_apps};
        let mut state = AppState { screen: Screen::Device, settings_row: SettingsRow::Apps, ..AppState::default() };
        assert!(opens_apps(&state, Action::Activate));
        assert!(!opens_apps(&AppState { zone_list_open: true, ..state }, Action::Activate));
        assert!(dispatch(&mut state, Action::Activate));
        assert_eq!(state.screen, Screen::TinyApp);
        assert!(dispatch(&mut state, Action::Back));
        assert_eq!((state.screen, state.settings_row, state.row_open), (Screen::Device, SettingsRow::Apps, false));
        assert!(!SettingsRow::ALL.iter().any(|row| *row as u8 == 4 && *row != SettingsRow::Apps));
    }

    #[test]
    fn holiday_outfits_submenu_follows_sleep_screen_row_and_keeps_state_size() {
        use super::{AppState, DevicePage, SettingsNotice, SettingsRow, device_page, dispatch};
        assert_eq!(size_of::<AppState>(), if cfg!(feature = "hub") { 28 } else { 24 });
        let mut state = AppState {
            screen: Screen::Device,
            row_open: true,
            settings_row: SettingsRow::SleepScreen,
            list_focus: 2,
            ..AppState::default()
        };
        assert!(dispatch(&mut state, Action::Next));
        assert_eq!((device_page(&state), state.list_focus), (DevicePage::SleepScreen, 3));
        assert!(!dispatch(&mut state, Action::Next));
        assert!(dispatch(&mut state, Action::Activate));
        assert_eq!((device_page(&state), state.list_focus), (DevicePage::HolidayOutfits, 0));
        assert!(dispatch(&mut state, Action::Next));
        assert!(dispatch(&mut state, Action::Next));
        assert_eq!(state.list_focus, 2);
        assert!(!dispatch(&mut state, Action::Next));
        state.settings_notice = SettingsNotice::HolidayChristmasSaveFailed;
        assert!(dispatch(&mut state, Action::Back));
        assert_eq!(
            (device_page(&state), state.list_focus, state.settings_notice),
            (DevicePage::SleepScreen, 3, SettingsNotice::None)
        );
        assert!(dispatch(&mut state, Action::Activate));
        assert!(dispatch(&mut state, Action::Sleep));
        assert!(!state.holiday_outfits);
    }
}
