// SPDX-License-Identifier: MIT
//! Sealed #272 main.cpp:437-442 / device_settings.h. Borrow existing Home
//! owners for one Settings press; no platform authority, state or frame held.
#![forbid(unsafe_code)]
use crate::{home_startup::{CardPort, HomeChoice, HomeRuntime}, nvs};
use core::fmt::Write;
use newt_core::{app::{self, Action, AppState, DevicePage, Screen, SettingsNotice, SettingsRow}, clock_format::ClockFormat, durable::Commit, frame::RuntimeModality, settings_contract::TIME_ZONE, time_zone::{TimeZone,TIME_ZONE_LABELS}, update_online::TestBuilds};
use newt_system_ui::{ListOverlay,ListOverlayResult,dispatch_list_overlay};

/// Required real Root operations; no success defaults. One borrowed capability
/// lets its own reader/platform aliases be lent sequentially, never duplicated.
pub trait Platform<'sdk,L,N,P> {
    fn firmware_switch(&mut self,home:&mut HomeRuntime<'sdk,L,N,P>,app:&mut AppState,action:Action)->bool;
    fn update_entry(&mut self,home:&mut HomeRuntime<'sdk,L,N,P>,app:&mut AppState,action:Action)->bool;
}

/// Run before RestApp::dispatch; its `settings_changed` receives this result.
/// Library/reader bypass the entire Settings chain. QuickStart's own branch
/// runs before this one; Sleep still falls through to the existing sleep owner.
pub fn dispatch<'sdk,L:Write,N:nvs::Native,P:CardPort>(
    home:&mut HomeRuntime<'sdk,L,N,P>,app:&mut AppState,action:Action,modality:RuntimeModality,
    platform:&mut dyn Platform<'sdk,L,N,P>,
)->bool {
    if matches!(app.screen,Screen::Library|Screen::EpubReading|Screen::QuickStart) {return false;}
    #[cfg(feature = "hub")]
    if action == Action::Activate && app.screen == Screen::Device
        && app::device_page(app) == DevicePage::Settings && !app.zone_list_open
        && app.settings_row == SettingsRow::Sync
    {
        (app.sync_setup, app.sync_tag) = sync_setup(home);
    }
    if zone(home,app,action,modality) {return true;}
    if format(home,app,action) {return true;}
    if sleep(home,app,action) {return true;}
    if holiday_outfits(home,app,action) {return true;}
    if test_builds(home,app,action) {return true;}
    if platform.firmware_switch(home,app,action) {return true;}
    platform.update_entry(home,app,action)
}
#[cfg(feature = "hub")]
#[inline(never)]
fn sync_setup<L: Write, N: nvs::Native, P: CardPort>(
    home: &mut HomeRuntime<'_, L, N, P>,
) -> (app::SyncSetup, Option<u16>) {
    use app::SyncSetup;
    use newt_hub_protocol::device::activation::{self, Status};
    use newt_native_storage::{hub_journal::HubJournalFile, hub_store::SuiteCardJournal,
        reading_state::FIRMWARE_STATE};
    let _ = home.bus.board.ensure_sd_mounted();
    home.bus.board.with_reader_io(|_, io| {
        let mut native = home.card.port(io);
        let Some(file) = HubJournalFile::new(&mut native, &mut home.facts, FIRMWARE_STATE) else {
            return (SyncSetup::Unavailable, None);
        };
        let mut journal = SuiteCardJournal::preserve(file);
        match activation::boot_status(&mut journal) {
            Status::Active { enabled: true } => {
                let Some(nhj_suite) = journal.loaded_suite else {
                    return (SyncSetup::Unavailable, None);
                };
                drop(journal);
                crate::hub_keys::public_identity(&mut home.nvs)
                    .and_then(|identity| local_newt(&mut native, &mut home.facts, &identity, nhj_suite.min_suite))
                    .unwrap_or((SyncSetup::Details, None))
            }
            Status::Active { enabled: false } => (SyncSetup::Off, None),
            Status::Off | Status::Bootstrap | Status::Joining | Status::Pending { .. } =>
                (SyncSetup::Available, None),
            _ => (SyncSetup::Unavailable, None),
        }
    }).unwrap_or((SyncSetup::Unavailable, None))
}

#[cfg(feature = "hub")]
#[inline(never)]
fn local_newt(
    native: &mut impl newt_native_storage::Native, facts: &mut newt_native_storage::reading_state::StateFacts,
    identity: &crate::hub_keys::PublicIdentity, min_suite: u8,
) -> Option<(app::SyncSetup, Option<u16>)> {
    use newt_core::hub_roster_state::{Role, Work, PART};
    use newt_native_storage::hub_wire::HubWire;
    use zeroize::Zeroize;
    struct ZeroedBytes(newt_sdk_heap::Bytes);
    impl Drop for ZeroedBytes {
        fn drop(&mut self) { self.0.as_mut().zeroize(); }
    }
    let mut part_buf = ZeroedBytes(newt_sdk_heap::Bytes::try_new(PART)?);
    let part = part_buf.0.as_mut().first_chunk_mut::<PART>()?;
    let mut sector = [0; newt_core::hub_slots::SECTOR];
    let mut work = Work { part, sector: &mut sector };
    let (chain, newest) = crate::update_state::local_roster(native, facts, &identity.collection, &mut work)?;
    let (suite, roster_min) = HubWire.suites(newest)?;
    if (suite as u8) < min_suite || (roster_min as u8) < min_suite {
        return Some((app::SyncSetup::Unavailable, None));
    }
    let (tag, authority) = HubWire.device_tag(newest, &identity.device)?;
    let status = match (authority, chain.role()) {
        (_, Role::Frozen) => app::SyncSetup::Unavailable,
        (_, Role::Joining) => app::SyncSetup::Details,
        (true, _) if (suite as u8) < 2 || (roster_min as u8) < 2 || min_suite < 2 => app::SyncSetup::MainUpgrade,
        (true, _) => app::SyncSetup::Main,
        (false, _) => app::SyncSetup::On,
    };
    Some((status, Some(tag)))
}
fn zone<L:Write,N:nvs::Native,P:CardPort>(home:&mut HomeRuntime<'_,L,N,P>,app:&mut AppState,action:Action,modality:RuntimeModality)->bool {
    if app.screen!=Screen::Device || app::device_page(app)!=DevicePage::Settings {return false;}
    if !app.zone_list_open {
        if action!=Action::Activate || app.settings_row!=SettingsRow::TimeZone {return false;}
        app.zone_list_open=true;app.list_focus=home.clock.zone() as u8;return true;
    }
    let labels=TIME_ZONE_LABELS.map(|label|Some(label.as_bytes()));
    let Some(list)=ListOverlay::new(Some(TIME_ZONE.name.as_bytes()),&labels) else {return false;};
    match dispatch_list_overlay(&list,&mut app.list_focus,action,modality) {
        ListOverlayResult::Unhandled|ListOverlayResult::Clamped=>return false,
        ListOverlayResult::Moved=>return true,
        ListOverlayResult::Cancelled=>{app.zone_list_open=false;return true;}
        ListOverlayResult::Picked=>{}
    }
    app.zone_list_open=false;
    app.settings_notice=if home.commit(HomeChoice::Zone(TimeZone::from_raw_or_utc(app.list_focus)))==Commit::Saved {SettingsNotice::Saved}else{SettingsNotice::SaveFailed};true
}
fn format<L:Write,N:nvs::Native,P:CardPort>(home:&mut HomeRuntime<'_,L,N,P>,app:&mut AppState,action:Action)->bool {
    if app.screen!=Screen::Device || app::device_page(app)!=DevicePage::Settings || app.zone_list_open || action!=Action::Activate || app.settings_row!=SettingsRow::TimeFormat {return false;}
    let next=if home.clock.format()==ClockFormat::TwelveHour {ClockFormat::TwentyFourHour}else{ClockFormat::TwelveHour};
    app.settings_notice=if home.commit(HomeChoice::Format(next))==Commit::Saved {SettingsNotice::FormatSaved}else{SettingsNotice::FormatSaveFailed};true
}
fn sleep<L:Write,N:nvs::Native,P:CardPort>(home:&mut HomeRuntime<'_,L,N,P>,app:&mut AppState,action:Action)->bool {
    if app.screen!=Screen::Device || app::device_page(app)!=DevicePage::SleepScreen || action!=Action::Activate || app.list_focus>=3 {return false;}
    let mut next=home.clock.sleep_screen();
    match app.list_focus {0=>next.progress=!next.progress,1=>next.week=!next.week,_=>next.habit=!next.habit}
    app.settings_notice=if home.commit(HomeChoice::SleepScreen(next))==Commit::Saved {SettingsNotice::None}else{match app.list_focus {0=>SettingsNotice::SleepProgressSaveFailed,1=>SettingsNotice::SleepWeekSaveFailed,_=>SettingsNotice::SleepHabitSaveFailed}};true
}
fn holiday_outfits<L:Write,N:nvs::Native,P:CardPort>(home:&mut HomeRuntime<'_,L,N,P>,app:&mut AppState,action:Action)->bool {
    if app.screen!=Screen::Device || app::device_page(app)!=DevicePage::HolidayOutfits || action!=Action::Activate {return false;}
    let mut next=home.clock.holiday_outfits();
    match app.list_focus {0=>next.halloween=!next.halloween,1=>next.thanksgiving=!next.thanksgiving,_=>next.christmas=!next.christmas}
    app.settings_notice=if home.commit(HomeChoice::HolidayOutfits(next))==Commit::Saved {SettingsNotice::None}else{match app.list_focus {0=>SettingsNotice::HolidayHalloweenSaveFailed,1=>SettingsNotice::HolidayThanksgivingSaveFailed,_=>SettingsNotice::HolidayChristmasSaveFailed}};true
}
fn test_builds<L:Write,N:nvs::Native,P:CardPort>(home:&mut HomeRuntime<'_,L,N,P>,app:&mut AppState,action:Action)->bool {
    if app.screen!=Screen::Device || app::device_page(app)!=DevicePage::Developer || action!=Action::Activate {return false;}
    let next=if home.clock.test_builds()==TestBuilds::On {TestBuilds::Off}else{TestBuilds::On};
    app.settings_notice=if home.commit(HomeChoice::TestBuilds(next))==Commit::Saved {SettingsNotice::None}else{SettingsNotice::TestBuildsSaveFailed};true
}
