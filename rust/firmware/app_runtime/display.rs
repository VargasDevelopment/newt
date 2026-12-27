// SPDX-License-Identifier: MIT
//! Frozen Home/display publication over the one SDK frame and logical frame.
use super::{AppRuntime, home_refresh::HomeRefresh, home_cover::{HomeCover, Step}};
use crate::app_image::Home;
use crate::dev_usb::{PanelOutcome, PanelRing};
use crate::reader_action::{ActionStage, Trace};
use newt_sdk_heap::Bytes;
use newt_c3_board::{Board, ReaderPanel, Error, Refresh, grayscale::{GrayEncoding, GrayMode, GrayPlane}};
use newt_core::{
    app::home_section,
    frame::{self, Frame},
    preferences::Orientation,
    refresh::UiRefresh,
    sd_resume::SdResumeRecord,
};
use newt_input_policy::UiControl;
use newt_stage_home::{HeaderInfo, HomeData, HomeFocusStyle, HomePlane, HomeStyle, PreparedHomeCover};

/// The previous page can cross only a successful gray Sleep publication.
/// Any intervening display completion clears the evidence.
#[cfg(feature = "a4")]
#[derive(Default)]
pub(crate) enum ReadingFrame {
    #[default]
    None,
    Wake(u32),
    Page(u32),
    Sleep(u32),
}

/// Visibility delay from refresh kickoff until the new screen is readable,
/// including a reaction margin so an accidental double-tap aimed at the
/// previous screen stays before visibility while the refresh dead tail closes.
pub const fn armed_visibility_delay_ms(refresh: Refresh) -> u32 {
    match refresh {
        Refresh::Fast => 160,
        #[cfg(feature = "a4")]
        Refresh::ReadingWake => 160,
        Refresh::Half => 250,
        Refresh::Full => 450,
    }
}

/// Compile-time proof that a blocking panel refresh ran after arming touch
/// capture for `orientation`. Produced only by `run_refresh` / `try_refresh`
/// and consumed by `completed*`.
#[must_use]
pub struct Kickoff {
    orientation: Orientation,
}

/// Frozen display_receipt.h: current only after a blocking display return.
#[derive(Default)]
pub struct DisplayReceipt {
    pub generation: u32,
    #[cfg(feature = "a4")]
    pub(crate) reading_frame: ReadingFrame,
    #[cfg(feature = "a4")]
    pub(crate) frontlight: Option<super::frontlight::Drawer>,
    #[cfg(feature = "a4")]
    pub(crate) visible_at_ms: u32,
    #[cfg(all(feature = "a4", feature = "hub"))]
    pub(crate) hub_prompt: bool,
    pub touch: newt_input_policy::touch_dispatch::DeviceTouch,
    pub modality: newt_input_policy::touch_dispatch::ModalityTracker,
    orientation: Orientation,
    pub valid: bool,
    pub grayscale: bool,
    pub overlay: bool,
    /// The boot's open left its page in the SDK frame for the first paint.
    pub composed: bool,
    #[cfg(feature = "dev-usb")]
    pub refresh_ms: u32,
}

/// Non-Home composition ends after conversion, before the blocking refresh.
/// Early unavailable/error returns restore Idle without retaining the frame.
pub struct Composition<'a> {
    trace: Trace<'a>,
    #[cfg(feature = "dev-usb")]
    restore: bool,
}
impl<'a> Composition<'a> {
    pub fn new(trace: Trace<'a>) -> Self {
        trace.boundary(ActionStage::Composition as u8);
        Self { trace, #[cfg(feature = "dev-usb")] restore: false }
    }
    /// The existing rollback scan can paint Loading inside source selection;
    /// return to that enclosing stage instead of clearing its accounting.
    pub fn scoped(trace: Trace<'a>) -> Self {
        trace.boundary(ActionStage::Composition as u8 | ActionStage::Push as u8);
        Self { trace, #[cfg(feature = "dev-usb")] restore: true }
    }
}
impl Drop for Composition<'_> {
    fn drop(&mut self) {
        #[cfg(feature = "dev-usb")]
        self.trace.boundary(if self.restore { ActionStage::Restore } else { ActionStage::Idle } as u8);
    }
}
impl DisplayReceipt {
    #[cfg(feature = "a4")]
    pub(crate) fn matches_wake(&self, page: Option<u32>) -> bool {
        !self.valid && matches!(self.reading_frame, ReadingFrame::Wake(crc) if Some(crc) == page)
    }

    pub fn orientation(&self) -> Orientation { self.orientation }

    // The resume picture and the fully composed page must include the same
    // screen controls before the display checks whether their pixels differ.
    #[cfg(feature = "a4")]
    pub(crate) fn compose_reading_frontlight(&self, logical: &mut Frame, orientation: Orientation) {
        if let Some(drawer) = &self.frontlight { drawer.compose(logical, orientation); }
    }

    pub fn publish_touch(&mut self, control: &UiControl<'_>) {
        if let Some(touch) = self.touch.get() { control.publish_touch_frame(touch.capture_frame()); }
    }

    pub fn invalidate_touch(&mut self, control: &UiControl<'_>) {
        if let Some(touch) = self.touch.get() { touch.invalidate(); }
        self.publish_touch(control);
    }

    /// Keep the shown targets live through the press's repaint (see `TouchDispatch::hold`).
    pub fn hold_touch(&mut self, control: &UiControl<'_>) {
        if let Some(touch) = self.touch.get() { touch.hold(); }
        self.publish_touch(control);
    }

    /// Between a press and the end of its repaint (see `TouchDispatch::held`).
    pub fn touch_held(&mut self) -> bool { self.touch.get().is_some_and(|touch| touch.held()) }

    pub fn suspend_touch(&mut self, control: &UiControl<'_>) {
        if let Some(touch) = self.touch.get() { touch.suspend(); }
        self.publish_touch(control);
    }

    pub fn resume_touch(&mut self, control: &UiControl<'_>) {
        if let Some(touch) = self.touch.get() { touch.resume(); }
        self.publish_touch(control);
    }

    fn arm_kickoff(
        &mut self,
        control: &UiControl<'_>,
        orientation: Orientation,
        refresh: Refresh,
        now: impl FnOnce() -> u32,
    ) {
        if let Some(touch) = self.touch.get() {
            let from_ms = now().wrapping_add(armed_visibility_delay_ms(refresh));
            #[cfg(feature = "a4")]
            { self.visible_at_ms = from_ms; }
            if touch.arm(orientation, from_ms) {
                control.publish_touch_frame(touch.capture_frame());
            }
        }
    }

    fn disarm_touch(&mut self, control: &UiControl<'_>) {
        if let Some(touch) = self.touch.get() && touch.disarm() {
            control.publish_touch_frame(touch.capture_frame());
        }
    }

    /// Arm touch capture at kickoff, run a blocking refresh, and invalidate
    /// touch if it fails. Returns `Kickoff` only when the refresh succeeded.
    pub fn run_refresh<B, E>(
        &mut self,
        board: &mut B,
        control: &UiControl<'_>,
        orientation: Orientation,
        refresh: Refresh,
        now: impl FnOnce(&mut B) -> u32,
        paint: impl FnOnce(&mut B) -> Result<(), E>,
    ) -> Result<Kickoff, E> {
        self.arm_kickoff(control, orientation, refresh, || now(board));
        match paint(board) {
            Ok(()) => Ok(Kickoff { orientation }),
            Err(err) => {
                self.invalidate_touch(control);
                Err(err)
            }
        }
    }

    /// Arm touch capture at kickoff for a recoverable refresh pass. `Ok(true)`
    /// returns `Some(Kickoff)`; `Ok(false)` disarms while keeping staged
    /// targets for a fallback pass; `Err` invalidates touch.
    pub fn try_refresh<B, E>(
        &mut self,
        board: &mut B,
        control: &UiControl<'_>,
        orientation: Orientation,
        refresh: Refresh,
        now: impl FnOnce(&mut B) -> u32,
        paint: impl FnOnce(&Self, &mut B) -> Result<bool, E>,
    ) -> Result<Option<Kickoff>, E> {
        self.arm_kickoff(control, orientation, refresh, || now(board));
        match paint(self, board) {
            Ok(true) => Ok(Some(Kickoff { orientation })),
            Ok(false) => {
                self.disarm_touch(control);
                Ok(None)
            }
            Err(err) => {
                self.invalidate_touch(control);
                Err(err)
            }
        }
    }

    pub fn completed(&mut self, board: &mut Board<'_>, gray: bool, overlay: bool,
        started: u32, control: &UiControl<'_>, kickoff: Kickoff,
    ) {
        #[cfg(feature = "dev-usb")]
        let refresh_ms = board.millis().wrapping_sub(started);
        #[cfg(not(feature = "dev-usb"))]
        let refresh_ms = { let _ = (board, started); 0 };
        self.completed_at(gray, overlay, refresh_ms, control, kickoff);
    }

    /// Narrow completion path when no panel refresh ran because a previously
    /// painted resume picture already matches the composed pixels on glass.
    pub(crate) fn completed_covered(&mut self, board: &mut Board<'_>, orientation: Orientation,
        started: u32, control: &UiControl<'_>,
    ) {
        #[cfg(feature = "a4")]
        { self.visible_at_ms = board.millis(); }
        self.completed(board, false, false, started, control, Kickoff { orientation });
    }

    /// Single frame-publication boundary for the app: keeps the input producer's
    /// clockwise Back button synchronized with the orientation shown on the panel.
    fn completed_at(&mut self, gray: bool, overlay: bool,
        refresh_ms: u32, control: &UiControl<'_>, kickoff: Kickoff,
    ) {
        let orientation = kickoff.orientation;
        self.finish(orientation, gray, overlay, refresh_ms);
        self.publish_touch(control);
        control.set_clockwise_back(orientation == Orientation::LandscapeCw);
    }

    /// Portrait-only completion for update mode, which has no book orientation.
    #[inline(always)]
    pub fn completed_portrait(&mut self, board: &mut Board<'_>, gray: bool, overlay: bool, started: u32,
        control: &UiControl<'_>, kickoff: Kickoff,
    ) {
        debug_assert_eq!(kickoff.orientation, Orientation::Portrait);
        self.completed_portrait_inner(board, gray, overlay, started);
        self.publish_touch(control);
    }

    #[cfg(feature = "hub")]
    #[inline(always)]
    pub fn completed_portrait_unpublished(&mut self, board: &mut Board<'_>, gray: bool, overlay: bool, started: u32) {
        self.completed_portrait_inner(board, gray, overlay, started);
    }

    #[inline(always)]
    fn completed_portrait_inner(&mut self, board: &mut Board<'_>, gray: bool, overlay: bool, started: u32) {
        #[cfg(feature = "dev-usb")]
        let refresh_ms = board.millis().wrapping_sub(started);
        #[cfg(not(feature = "dev-usb"))]
        let refresh_ms = { let _ = (board, started); 0 };
        self.finish(Orientation::Portrait, gray, overlay, refresh_ms);
    }

    fn finish(&mut self, orientation: Orientation, gray: bool, overlay: bool, refresh_ms: u32) {
        if let Some(touch) = self.touch.get() { touch.completed(orientation); }
        #[cfg(feature = "a4")]
        { self.reading_frame = ReadingFrame::None; }
        self.orientation = orientation;
        self.grayscale = gray;
        self.overlay = gray && overlay;
        self.valid = true;
        self.generation = self.generation.wrapping_add(1);
        #[cfg(feature = "dev-usb")]
        { self.refresh_ms = refresh_ms; }
        #[cfg(not(feature = "dev-usb"))]
        let _ = refresh_ms;
    }

    /// Caller has completed the pure renderer; every SDK scratch loan ended.
    pub fn binary(&mut self, board: &mut Board<'_>, logical: &Frame,
        budget: &mut UiRefresh, panels: Option<&mut PanelRing>, force: bool, started: u32,
        composition: Composition<'_>, control: &UiControl<'_>,
    ) -> Result<(), Error> {
        let full = force || !self.valid || self.grayscale
            || self.orientation != Orientation::Portrait || budget.needs_full();
        native(board, logical, false)?;
        let trace = composition.trace;
        drop(composition);
        let inverse = self.valid && self.overlay;
        let refresh = if full && !inverse { Refresh::Full } else { Refresh::Fast };
        let kickoff = {
            let _action = trace.scope(ActionStage::BlockingDisplay);
            if inverse { drive_from_inverse(board)?; }
            self.run_refresh(board, control, Orientation::Portrait, refresh, |b| b.millis(), |board| {
                binary_panel(board, panels, refresh,
                    if inverse { "leave-overlay-inverse" } else { "ui" })
            })?
        };
        // Leaving an overlay drives every pixel once; only a clearing waveform pays the debt.
        budget.painted(full && !inverse);
        self.completed(board, false, false, started, control, kickoff);
        Ok(())
    }
}

/// The same blocking binary SDK publication when composition already lives
/// in the native buffer (the update download's TLS-lent progress bar).
pub fn blocking_binary(board: &mut Board<'_>, panels: Option<&mut PanelRing>, refresh: Refresh, reason: &str) -> Result<(), Error> {
    binary_panel(board, panels, refresh, reason)
}

/// The same publication while native source descriptors retain the board loan.
pub fn blocking_binary_panel(panel: &mut ReaderPanel<'_, '_>, panels: Option<&mut PanelRing>, refresh: Refresh, reason: &str) -> Result<(), Error> {
    binary_panel(panel, panels, refresh, reason)
}

newt_c3_board::export_stage_focus_regions!(newt_stage_home::STAGE_FOCUS_REGIONS);

/// Frozen book_open_display.h: a working frame owes its refresh credit to the
/// eventual destination. It does not advance either existing paint budget.
pub fn working(board: &mut Board<'_>, shown: &mut DisplayReceipt, work: newt_reader_ui::SlowWork,
    bar: &newt_system_ui::SystemBar, settings: newt_core::preferences::ViewSettings,
    logical: &mut Frame, panels: Option<&mut PanelRing>, started: u32, control: &UiControl<'_>, trace: Trace<'_>,
) -> Result<bool, Error> {
    working_common(board, shown, work, bar, settings, logical, panels, started, control, trace)
}

/// Working publication between synchronous source/frame loans.
pub fn working_panel(panel: &mut ReaderPanel<'_, '_>, shown: &mut DisplayReceipt, work: newt_reader_ui::SlowWork,
    bar: &newt_system_ui::SystemBar, settings: newt_core::preferences::ViewSettings,
    logical: &mut Frame, panels: Option<&mut PanelRing>, started: u32, control: &UiControl<'_>, trace: Trace<'_>,
) -> Result<bool, Error> {
    working_common(panel, shown, work, bar, settings, logical, panels, started, control, trace)
}

fn working_common(board: &mut impl BinaryPanel, shown: &mut DisplayReceipt, work: newt_reader_ui::SlowWork,
    bar: &newt_system_ui::SystemBar, settings: newt_core::preferences::ViewSettings,
    logical: &mut Frame, panels: Option<&mut PanelRing>, started: u32, control: &UiControl<'_>, trace: Trace<'_>,
) -> Result<bool, Error> {
    use newt_reader_ui::SlowWork;
    shown.invalidate_touch(control);
    let orientation = if matches!(work, SlowWork::FirstOpen) { Orientation::Portrait }
        else { settings.orientation };
    {
        let _action = trace.scope(ActionStage::Composition);
        if matches!(work, SlowWork::FirstOpen) {
            newt_reader_ui::render_book_opening_ui(bar, Some(logical));
        } else {
            newt_reader_ui::render_reader_working_ui(work, settings, Some(logical));
        }
        frame::to_native_frame(logical, frame(board)?, orientation);
    }
    let inverse = shown.valid && shown.overlay;
    let fast = !inverse && shown.valid && !shown.grayscale;
    let refresh = if inverse || fast { Refresh::Fast } else { Refresh::Full };
    let kickoff = {
        let _action = trace.scope(ActionStage::BlockingDisplay);
        if inverse { drive_inverse(board)?; }
        shown.run_refresh(board, control, orientation, refresh, |b| b.millis(), |board| {
            binary_panel(board, panels, refresh,
                match (work, inverse) {
                (SlowWork::FirstOpen, false) => "working-first-open",
                (SlowWork::FirstOpen, true) => "working-first-open-inverse",
                (SlowWork::Opening, false) => "working-opening",
                (SlowWork::Opening, true) => "working-opening-inverse",
                (SlowWork::Saving, false) => "working-saving",
                (SlowWork::Saving, true) => "working-saving-inverse",
                (SlowWork::Applying, false) => "working-applying",
                (SlowWork::Applying, true) => "working-applying-inverse",
                (SlowWork::Loading, false) => "working-loading",
                (SlowWork::Loading, true) => "working-loading-inverse",
                })
        })?
    };
    #[cfg(feature = "dev-usb")]
    let refresh_ms = board.millis().wrapping_sub(started);
    #[cfg(not(feature = "dev-usb"))]
    let refresh_ms = { let _ = started; 0 };
    shown.completed_at(false, false, refresh_ms, control, kickoff);
    Ok(!fast)
}

/// The actual completed paint result, borrowed by no later operation.
pub struct HomePaintUpdate { pub grayscale: bool, pub full: bool, pub overlay: bool }

/// The A4 drawer and focus-only paints reuse the displayed clock and cover.
/// A rejected focus falls through to one full composition with shared views.
pub fn home(
    runtime: &AppRuntime<'_, '_>, home: &mut Home<'_>, policy: &mut HomeRefresh,
    budget: &mut UiRefresh, shown: &mut DisplayReceipt, info: &HeaderInfo,
    data: HomeData<'_>, logical: &mut Frame, style: &HomeStyle<'_>,
    cover: &mut HomeCover, identity: Option<&SdResumeRecord>, force: bool, status_only: bool,
    mut panels: Option<&mut PanelRing>, control: &UiControl<'_>,
) -> Result<Option<HomePaintUpdate>, Error> {
    let marker = home.clock.begin_paint();
    if !policy.needs_paint(runtime.rest.app, info, &data, home.clock.shown(marker), force) {
        shown.resume_touch(control);
        return Ok(None);
    }
    if status_only { return Ok(None); }
    let started = refresh_start(&mut home.bus.board);
    if let Some(touch) = shown.touch.get() {
        newt_stage_home::stage_home_hit_targets(&data, touch.stage(frame::SCREEN));
    }
    shown.publish_touch(control);
    // Leave Home cleanup for dismissal. The A4 driver still balances the
    // first monochrome pass after grayscale and limits consecutive fast passes.
    #[cfg(feature = "a4")]
    if shown.frontlight.as_ref().is_some_and(|drawer| drawer.is_open()) {
        let data = HomeData { clock: home.clock.shown(marker), ..data };
        let board = &mut home.bus.board;
        runtime.paint_home(info, &data, HomePlane::Monochrome, Some(logical), style, cover.held().as_ref());
        if let Some(drawer) = shown.frontlight.as_ref() { drawer.compose(logical, Orientation::Portrait); }
        native(board, logical, false)?;
        // The A4 driver promotes the first monochrome pass after grayscale to Full.
        let delay_refresh = if shown.grayscale { Refresh::Full } else { Refresh::Fast };
        let kickoff = shown.run_refresh(board, control, Orientation::Portrait, delay_refresh, |b| b.millis(), |board| {
            binary_panel(board, panels, Refresh::Fast, "home-frontlight")
        })?;
        policy.remember(runtime.rest.app, info, &data);
        budget.painted(false);
        shown.completed(board, false, false, started, control, kickoff);
        return Ok(Some(HomePaintUpdate { grayscale: false, full: true, overlay: false }));
    }
    let cleanup = force || budget.needs_full();
    let focus = !cleanup && policy.focus_only(runtime.rest.app, info, &data, home.clock.shown(marker));
    let quiet = style.focus != HomeFocusStyle::Approved;
    if focus && style.focus == HomeFocusStyle::BinaryCursor && usize::from(policy.selected()) < newt_stage_home::STAGE_FOCUS_REGIONS.len()
        && home.bus.board.gray_encoding(GrayMode::Direct)? == GrayEncoding::AbsolutePlanes {
        let next = home_section(runtime.rest.app.selected) as u32;
        if newt_stage_home::render_stage_home_focus(next, HomePlane::Msb, Some(logical)) {
            let ready = frame::to_native_selector_regions(logical, frame(&mut home.bus.board)?, &newt_stage_home::STAGE_FOCUS_REGIONS);
            if ready {
                let board = &mut home.bus.board;
                if let Some(kickoff) = shown.try_refresh(board, control, Orientation::Portrait, Refresh::Fast, |b| b.millis(), |_, board| {
                    panel(board, panels.as_deref_mut(), PanelCall::Focus((1 << policy.selected()) | (1 << next)), "home-stage-focus")
                })? {
                    let data = HomeData { clock: home.clock.shown(marker), ..data };
                    policy.remember(runtime.rest.app, info, &data);
                    budget.painted(false);
                    shown.completed(board, true, shown.overlay, started, control, kickoff);
                    return Ok(Some(HomePaintUpdate { grayscale: true, full: false, overlay: shown.overlay }));
                }
            }
        }
    }
    home.clock.paint(&mut home.bus, marker);
    let data = HomeData { clock: home.clock.shown(marker), ..data };
    let board = &mut home.bus.board;
    // Cold wakes and scheduled clears already require a full bipolar panel clear;
    // X3 Direct paints 4-level Stage Home in one pass instead of Overlay's three
    // (BwGc + pre-condition + AA nudge). Warm returns try Overlay where supported.
    let overlay_kickoff = if quiet && shown.valid && !cleanup && (!shown.grayscale || shown.overlay) {
        overlay(runtime, board, shown, control, info, &data, logical, style, cover, identity,
            shown.overlay, &mut panels)?
    } else { None };
    let overlay = overlay_kickoff.is_some();
    let (gray, kickoff) = match overlay_kickoff {
        Some(kickoff) => (true, kickoff),
        None => direct(runtime, board, shown, control, info, &data, logical, style, cover, identity, &mut panels)?,
    };
    policy.remember(runtime.rest.app, info, &data);
    // An overlay base clears only after a resync; crediting every Home visit would put off
    // the clear forever when moving between Home and other screens.
    budget.painted(!overlay || cleanup);
    shown.completed(board, gray, overlay, started, control, kickoff);
    // One number-only row per full Home composition: why a cover is absent.
    #[cfg(feature = "dev-usb")]
    {
        let (eligible, attempted, step, ready) = cover.report();
        let _ = super::trace::row(&home.bus.log, 120, format_args!(
            "HOME_COVER eligible={} attempted={} step={} ready={} painted={}\n",
            u8::from(eligible), u8::from(attempted), step as u8, u8::from(ready), u8::from(ready && shown.valid)));
    }
    Ok(Some(HomePaintUpdate { grayscale: gray, full: true, overlay }))
}

fn overlay(runtime: &AppRuntime<'_, '_>, board: &mut Board<'_>, shown: &mut DisplayReceipt,
    control: &UiControl<'_>, info: &HeaderInfo,
    data: &HomeData<'_>, logical: &mut Frame, style: &HomeStyle<'_>, cover: &mut HomeCover, identity: Option<&SdResumeRecord>,
    rebase: bool, panels: &mut Option<&mut PanelRing>,
) -> Result<Option<Kickoff>, Error> {
    if board.gray_encoding(GrayMode::Overlay)? != GrayEncoding::OverlayMasks { return Ok(None); }
    // The frozen optional one-paint mask; failure enters the real Direct path.
    let Some(mut masks) = Bytes::try_new(frame::FRAME_BYTES) else { return Ok(None); };
    let masks: &mut Frame = masks.as_mut().try_into().map_err(|_| Error::Length)?;
    read_cover(board, cover, identity);
    let cover = cover.held();
    runtime.paint_home(info, data, HomePlane::Msb, Some(logical), style, cover.as_ref());
    #[cfg(feature = "a4")]
    if let Some(drawer) = shown.frontlight.as_ref() { drawer.compose_home(logical, HomePlane::Msb); }
    native(board, logical, true)?;
    masks.copy_from_slice(frame(board)?);
    if rebase && !allow_gray_io(drive_from_inverse(board))? { return Ok(None); }
    // The Half base pass already draws the final Home layout; arm at its kickoff.
    shown.try_refresh(board, control, Orientation::Portrait, Refresh::Half, |b| b.millis(), |shown, board| {
        if !panel(board, panels.as_deref_mut(), PanelCall::Base(GrayMode::Overlay, true, Refresh::Half),
            if rebase { "home-inverse-rebase" } else { "home-overlay-base" })?
        {
            return Ok(false);
        }
        runtime.paint_home(info, data, HomePlane::Lsb, Some(logical), style, cover.as_ref());
        #[cfg(feature = "a4")]
        if let Some(drawer) = shown.frontlight.as_ref() { drawer.compose_home(logical, HomePlane::Lsb); }
        #[cfg(not(feature = "a4"))]
        let _ = shown;
        native(board, logical, true)?;
        for (lsb, msb) in frame(board)?.iter_mut().zip(masks.iter_mut()) {
            let original = *lsb;
            *lsb &= !*msb;
            *msb ^= original;
        }
        Ok(allow_gray_io(board.gray_copy_frame(GrayPlane::Lsb))?
            && allow_gray_io(board.gray_copy_selectors(GrayPlane::Msb, masks))?
            && allow_gray_io(panel(board, panels.as_deref_mut(), PanelCall::Display, "home").map(|_| ()))?)
    })
}

fn direct(runtime: &AppRuntime<'_, '_>, board: &mut Board<'_>, shown: &mut DisplayReceipt,
    control: &UiControl<'_>, info: &HeaderInfo,
    data: &HomeData<'_>, logical: &mut Frame, style: &HomeStyle<'_>, cover: &mut HomeCover, identity: Option<&SdResumeRecord>,
    panels: &mut Option<&mut PanelRing>,
) -> Result<(bool, Kickoff), Error> {
    let caps = board.gray_encoding(GrayMode::Direct)?;
    read_cover(board, cover, identity);
    let cover = cover.held();
    if caps == GrayEncoding::AbsolutePlanes {
        let region_attempts: &[bool] = if style.focus == HomeFocusStyle::BinaryCursor {
            &[true, false]
        } else {
            &[false]
        };
        'direct: for &with_regions in region_attempts {
            if !panel(board, panels.as_deref_mut(), PanelCall::Base(GrayMode::Direct, with_regions, Refresh::Half), "home-stage")? {
                continue;
            }
            if !direct_planes(runtime, board, info, data, logical, style, cover.as_ref(),
                #[cfg(feature = "a4")] shown.frontlight.as_ref())? {
                break 'direct;
            }
            // Direct 4-gray on A4 runs two black pre-clears and a controller reset
            // before drawing Home, so arm with the Full visibility delay (450 ms).
            if let Some(kickoff) = shown.try_refresh(board, control, Orientation::Portrait, Refresh::Full, |b| b.millis(), |_, board| {
                allow_gray_io(panel(board, panels.as_deref_mut(), PanelCall::Display, "home-stage").map(|_| ()))
            })? {
                return Ok((true, kickoff));
            }
            break;
        }
    }
    runtime.paint_home(info, data, HomePlane::Monochrome, Some(logical), style, cover.as_ref());
    #[cfg(feature = "a4")]
    if let Some(drawer) = shown.frontlight.as_ref() { drawer.compose_home(logical, HomePlane::Monochrome); }
    native(board, logical, false)?;
    let kickoff = shown.run_refresh(board, control, Orientation::Portrait, Refresh::Full, |b| b.millis(), |board| {
        binary_panel(board, panels.as_deref_mut(), Refresh::Full, "home-fallback")
    })?;
    Ok((false, kickoff))
}

/// Copies Home's Lsb then Msb plane to the panel; false when it refused one.
/// `logical` ends holding the Msb plane, which focus-only paints patch.
fn direct_planes(runtime: &AppRuntime<'_, '_>, board: &mut Board<'_>, info: &HeaderInfo,
    data: &HomeData<'_>, logical: &mut Frame, style: &HomeStyle<'_>, cover: Option<&PreparedHomeCover<'_>>,
    #[cfg(feature = "a4")] frontlight: Option<&super::frontlight::Drawer>,
) -> Result<bool, Error> {
    // The drawer composes over portrait planes, so each plane takes its own paint.
    #[cfg(feature = "a4")]
    if let Some(drawer) = frontlight {
        for (plane, sdk) in [(HomePlane::Lsb, GrayPlane::Lsb), (HomePlane::Msb, GrayPlane::Msb)] {
            runtime.paint_home(info, data, plane, Some(logical), style, cover);
            drawer.compose_home(logical, plane);
            native(board, logical, true)?;
            if !allow_gray_io(board.gray_copy_frame(sdk))? { return Ok(false); }
        }
        return Ok(true);
    }
    // One paint for both planes: the Lsb plane lands in the panel frame already
    // rotated. Off Home nothing paints, and both planes rotate `logical` as before.
    if !runtime.paint_home_direct(info, data, logical, frame(board)?, style, cover) {
        native(board, logical, true)?;
    }
    if !allow_gray_io(board.gray_copy_frame(GrayPlane::Lsb))? { return Ok(false); }
    native(board, logical, true)?;
    allow_gray_io(board.gray_copy_frame(GrayPlane::Msb))
}

/// An unconfirmed grayscale panel transaction falls through to B/W recovery;
/// contract errors still propagate.
pub(crate) fn allow_gray_io(result: Result<(), Error>) -> Result<bool, Error> {
    match result {
        Ok(()) => Ok(true),
        Err(Error::Io) => Ok(false),
        Err(err) => Err(err),
    }
}

fn read_cover(board: &mut Board<'_>, cover: &mut HomeCover, identity: Option<&SdResumeRecord>) {
    if !board.sd_mounted() { cover.failed_attempt(Step::Unmounted); return; }
    if board.with_reader_io(|_, io| cover.read_once(io, &mut |out| {
        let Some(identity) = identity else { return false; };
        *out = *identity;
        identity.valid()
    })).is_err() { cover.failed_attempt(Step::Loan); }
}

// Only operations needed by working/binary publication with live source FDs.
trait BinaryPanel {
    fn frame(&mut self) -> Result<&mut [u8], Error>;
    fn millis(&mut self) -> u32;
    fn update(&mut self, refresh: Refresh) -> Result<(), Error>;
    fn cleanup_frame(&mut self) -> Result<(), Error>;
}
impl BinaryPanel for Board<'_> {
    fn frame(&mut self) -> Result<&mut [u8], Error> { Board::frame(self) }
    fn millis(&mut self) -> u32 { Board::millis(self) }
    fn update(&mut self, refresh: Refresh) -> Result<(), Error> { Board::update(self, refresh, false) }
    fn cleanup_frame(&mut self) -> Result<(), Error> { self.gray_cleanup_frame() }
}
impl BinaryPanel for ReaderPanel<'_, '_> {
    fn frame(&mut self) -> Result<&mut [u8], Error> { ReaderPanel::frame(self) }
    fn millis(&mut self) -> u32 { ReaderPanel::millis(self) }
    fn update(&mut self, refresh: Refresh) -> Result<(), Error> { ReaderPanel::update(self, refresh, false) }
    fn cleanup_frame(&mut self) -> Result<(), Error> { self.gray_cleanup_frame() }
}

fn binary_panel(board: &mut impl BinaryPanel, ring: Option<&mut PanelRing>, refresh: Refresh, reason: &str) -> Result<(), Error> {
    let mode = if refresh.is_full() { "full" } else { "fast" };
    traced_panel(board, ring, mode, reason, |board| board.update(refresh).map(|()| true)).map(|_| ())
}

fn traced_panel<P: BinaryPanel>(board: &mut P, mut ring: Option<&mut PanelRing>, mode: &str, reason: &str,
    call: impl FnOnce(&mut P) -> Result<bool, Error>,
) -> Result<bool, Error> {
    let token = ring.as_deref_mut().map(|ring| ring.begin(board.millis(), mode, reason));
    let result = call(board);
    if let (Some(ring), Some(token)) = (ring, token) {
        ring.finish(token, board.millis(), if matches!(result, Ok(true)) { PanelOutcome::Accepted } else { PanelOutcome::Rejected });
    }
    result
}

fn frame<'a>(board: &'a mut impl BinaryPanel) -> Result<&'a mut Frame, Error> {
    board.frame()?.try_into().map_err(|_| Error::Length)
}
fn native(board: &mut Board<'_>, logical: &Frame, selectors: bool) -> Result<(), Error> {
    if selectors { frame::to_native_selectors(logical, frame(board)?, Orientation::Portrait); }
    else { frame::to_native_frame(logical, frame(board)?, Orientation::Portrait); }
    Ok(())
}
pub fn drive_from_inverse(board: &mut Board<'_>) -> Result<(), Error> {
    drive_inverse(board)
}
fn drive_inverse(board: &mut impl BinaryPanel) -> Result<(), Error> {
    for byte in frame(board)? { *byte = !*byte; }
    board.cleanup_frame()?;
    for byte in frame(board)? { *byte = !*byte; }
    Ok(())
}

enum PanelCall { Base(GrayMode, bool, Refresh), Focus(u32), Display }
pub fn refresh_start(board: &mut Board<'_>) -> u32 {
    #[cfg(feature = "dev-usb")]
    { board.millis() }
    #[cfg(not(feature = "dev-usb"))]
    { let _ = board; 0 }
}
fn panel(board: &mut Board<'_>, ring: Option<&mut PanelRing>, call: PanelCall, reason: &str) -> Result<bool, Error> {
    let mode = match call {
        PanelCall::Base(GrayMode::Overlay, _, _) => "gray-base-half", PanelCall::Base(..) => "gray-base",
        PanelCall::Focus(_) => "binary-regions-fast", PanelCall::Display if reason == "home" => "gray-overlay",
        PanelCall::Display => "gray-direct" };
    traced_panel(board, ring, mode, reason, |board| match call {
        PanelCall::Base(mode, binary, refresh) => board.gray_base(mode, binary, refresh, false),
        PanelCall::Focus(mask) => board.gray_binary_focus(mask, true),
        PanelCall::Display => board.gray_display().map(|()| true),
    })
}
