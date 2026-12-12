use newt_device_ui::*;
#[inline(never)]
#[unsafe(no_mangle)]
pub fn paint_device(
    state: &AppState,
    info: &DeviceInfo<'_>,
    bar: &SystemBar,
    frame: &mut Frame,
    scratch: Option<&mut Frame>,
    zone: newt_core::time_zone::TimeZone,
    build: BuildIdentity<'_>,
    choices: SleepScreenChoices,
    visit: &mut newt_core::reading_history::HistoryVisit,
    source: &mut dyn FnMut(&mut newt_core::reading_history::HistoryVisit, u8) -> reading_history::ReadingHistoryView,
) {
    render_device_ui(
        state,
        info,
        bar,
        Some(frame),
        zone,
        scratch,
        build,
        choices,
        Default::default(),
        Default::default(),
    );
    render_stats_to(visit, bar, Some(frame), source, &mut ());
}
#[inline(never)]
#[unsafe(no_mangle)]
pub fn paint_sleep(
    info: &DeviceInfo<'_>,
    home: &HomeData<'_>,
    extras: &SleepExtras,
    frame: &mut Frame,
    geometry: Geometry,
    selector: bool,
) {
    render_sleep_ui(info, Some(frame), geometry, selector);
    render_sleep_extras(info, extras, home, Some(frame), geometry, selector);
}
// Night inversion belongs to renderSleepScene's caller, after the complete paint.
#[inline(never)]
#[unsafe(no_mangle)]
pub fn paint_off(info: &DeviceInfo<'_>, home: &HomeData<'_>, frame: &mut Frame, geometry: Geometry, selector: bool) {
    render_sleep_extras(
        info,
        &SleepExtras::default(),
        home,
        Some(frame),
        geometry,
        selector,
    );
}
