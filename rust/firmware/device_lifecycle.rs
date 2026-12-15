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
    if zone(home,app,action,modality) {return true;}
    if format(home,app,action) {return true;}
    if share_activity(home,app,action) {return true;}
    if sleep(home,app,action) {return true;}
    if holiday_outfits(home,app,action) {return true;}
    if test_builds(home,app,action) {return true;}
    if platform.firmware_switch(home,app,action) {return true;}
    platform.update_entry(home,app,action)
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
/// Yes to No writes No to both peers, zeroing the secret and pending days,
/// before the notice clears. Retries preserve the failed direction (On or Off)
/// so a landed write or half-scrubbed decline never reverses intent; an
/// unreadable setting refreshes on the first press without toggling consent.
fn share_activity<L:Write,N:nvs::Native,P:CardPort>(home:&mut HomeRuntime<'_,L,N,P>,app:&mut AppState,action:Action)->bool {
    if app.screen!=Screen::Device || app::device_page(app)!=DevicePage::Settings || app.zone_list_open || action!=Action::Activate || app.settings_row!=SettingsRow::ShareActivity {return false;}
    let yes = match app.settings_notice {
        SettingsNotice::ShareActivityOnFailed => true,
        SettingsNotice::ShareActivityOffFailed => false,
        SettingsNotice::ShareActivityReadFailed => {
            if crate::activity::read_consent(&mut home.nvs).is_some() {
                app.settings_notice = SettingsNotice::None;
            }
            return true;
        }
        _ => match crate::activity::read_consent(&mut home.nvs) {
            Some(current) => current != newt_core::activity_reporting::Consent::Yes,
            None => { app.settings_notice = SettingsNotice::ShareActivityReadFailed; return true; }
        },
    };
    app.settings_notice = match (home.choose_activity(yes)==Commit::Saved, yes) {
        (true,_) => SettingsNotice::None,
        (false,true) => SettingsNotice::ShareActivityOnFailed,
        (false,false) => SettingsNotice::ShareActivityOffFailed,
    };
    true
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
