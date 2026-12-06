//! Selecting page sink for phased EPUB layout (separate from the reader lifecycle). MIT.
#![no_std]
#![forbid(unsafe_code)]

use newt_core::{
    chapter_layout::types::{Font, Page, RULE_HORIZONTAL, RULE_VERTICAL, Sink},
    utf8,
};
use newt_core::preferences::PageLayout;
use newt_reader_atlas::{Geometry, ReaderAtlas, effective_size};
use newt_reader_navigation::Navigation;

pub const RUNS: usize = 304;
pub const TEXT: usize = 7 * 1024;
pub use newt_core::frame::{FRAME_BYTES, Frame};

/// Same fields/order as PhasedPagePlan::Run; no redundant run length.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Run {
    pub offset: u16,
    pub x: i16,
    pub baseline: i16,
    pub size: u8,
    pub flags: u8,
}
const _: () = assert!(core::mem::size_of::<Run>() == 8);

/// Retained capture counts without a borrow of the caller's backing arrays.
pub struct PlanState {
    count: u16,
    bytes: u16,
}
impl PlanState {
    pub fn new() -> Self {
        Self { count: 0, bytes: 0 }
    }
}
impl Default for PlanState {
    fn default() -> Self {
        Self::new()
    }
}

/// Buffers belong to the caller. No large temporary, heap, or self-reference.
/// Metadata is private so repaint only sees successfully captured runs.
pub struct Plan<'a> {
    runs: &'a mut [Run; RUNS],
    text: &'a mut [u8; TEXT],
    count: u16,
    bytes: u16,
}
impl<'a> Plan<'a> {
    pub fn new(runs: &'a mut [Run; RUNS], text: &'a mut [u8; TEXT]) -> Self {
        Self::from_state(runs, text, PlanState::new())
    }
    /// Resume the retained capture over its unchanged backing arrays.
    pub fn from_state(
        runs: &'a mut [Run; RUNS],
        text: &'a mut [u8; TEXT],
        state: PlanState,
    ) -> Self {
        Self {
            runs,
            text,
            count: state.count,
            bytes: state.bytes,
        }
    }
    pub fn state(&self) -> PlanState {
        PlanState {
            count: self.count,
            bytes: self.bytes,
        }
    }
    pub fn into_state(self) -> PlanState {
        self.state()
    }
    /// Caller must establish that no page/candidate is published before lending.
    /// Both arrays are exclusive; the result cannot borrow them. Run fields have
    /// only integer values, so a temporary byte representation can be restored.
    pub fn with_unpublished_backing<R>(
        &mut self,
        operation: impl FnOnce(&mut [Run; RUNS], &mut [u8; TEXT]) -> R,
    ) -> R {
        self.count = 0;
        self.bytes = 0;
        operation(self.runs, self.text)
    }
    pub fn count(&self) -> u16 {
        self.count
    }
    pub fn bytes(&self) -> u16 {
        self.bytes
    }
    pub fn runs(&self) -> &[Run] {
        &self.runs[..usize::from(self.count)]
    }
    pub fn text(&self) -> &[u8] {
        &self.text[..usize::from(self.bytes)]
    }
    pub fn run_length(&self, i: u16) -> u16 {
        assert!(i < self.count);
        let next = if i + 1 < self.count {
            self.runs[usize::from(i + 1)].offset
        } else {
            self.bytes
        };
        next - self.runs[usize::from(i)].offset
    }
    pub fn paint(
        &self,
        frame: &mut Frame,
        layout: PageLayout,
    ) {
        self.paint_with_atlas(frame, Geometry::reader(layout.landscape), &mut ReaderAtlas::new(layout.font));
    }

    fn paint_with_atlas(&self, frame: &mut Frame, geometry: Geometry, atlas: &mut ReaderAtlas) {
        frame.fill(0);
        for (i, run) in self.runs().iter().enumerate() {
            let start = usize::from(run.offset);
            let text = &self.text[start..start + usize::from(self.run_length(i as u16))];
            let (size, flags) = if text.is_empty() && run.flags & RULE_FLAGS != 0 {
                (u16::from_le_bytes([run.size, run.flags & 0x1f]), run.flags & RULE_FLAGS)
            } else {
                (u16::from(run.size), run.flags)
            };
            draw_run(
                atlas,
                frame,
                geometry,
                text,
                run.x,
                run.baseline,
                size,
                flags,
            );
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Page,
    Anchor,
    TocResolve,
    TocPage,
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub found: bool,
    pub reached: bool,
    pub malformed: bool,
    pub overflow: bool,
    pub page_index: u32,
    pub char_start: u32,
    pub char_end: u32,
}
pub enum Output<'a, 'b> {
    Frame(&'a mut Frame),
    Plan(&'a mut Plan<'b>),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MissingNavigation;

/// Pass directly as Engine::new's `&mut dyn Backend`. Metrics use the shared
/// Core Font trait, while pixels go through actual ReaderAtlas::draw.
pub struct SelectingSink<'a, 'b> {
    pub state: State,
    target: u32,
    mode: Target,
    landscape: bool,
    atlas: ReaderAtlas,
    output: Output<'a, 'b>,
    navigation: Option<&'a mut Navigation>,
}
impl<'a, 'b> SelectingSink<'a, 'b> {
    pub fn new(
        target: u32,
        mode: Target,
        layout: PageLayout,
        output: Output<'a, 'b>,
        navigation: Option<&'a mut Navigation>,
    ) -> Result<Self, MissingNavigation> {
        if mode == Target::TocResolve && navigation.is_none() {
            return Err(MissingNavigation);
        }
        Ok(Self {
            state: State::default(),
            target,
            mode,
            landscape: layout.landscape,
            atlas: ReaderAtlas::new(layout.font),
            output,
            navigation,
        })
    }
    pub fn output(&self) -> &Output<'a, 'b> {
        &self.output
    }
    /// Restart changes only sink selection/error state, not buffers/navigation.
    pub fn restart(&mut self) {
        self.state = State::default();
    }
    /// Valid only for capture output, matching the original method precondition.
    pub fn paint_captured(&mut self, frame: &mut Frame) {
        let Output::Plan(plan) = &self.output else {
            panic!("capture output required")
        };
        plan.paint_with_atlas(frame, Geometry::reader(self.landscape), &mut self.atlas);
    }
}
impl Font for SelectingSink<'_, '_> {
    fn drop_cap(&mut self, letter: u8, ink_height: i16) -> Option<newt_core::page_renderer::DropCap> {
        self.atlas.drop_cap(letter, ink_height)
    }
    fn advance(&mut self, cp: u32, px: u16, flags: u8) -> i16 {
        self.atlas.advance(cp, px, flags)
    }
    fn line_height(&mut self, px: u16) -> i16 {
        self.atlas.line_height(px)
    }
    fn ascent(&mut self, px: u16) -> i16 {
        self.atlas.ascent(px)
    }
    fn covers(&mut self, cp: u32) -> bool {
        self.atlas.covers(cp)
    }
    fn ligature(&mut self, a: u32, b: u32, flags: u8) -> u32 {
        self.atlas.ligature(a, b, flags)
    }
    fn kerning(&mut self, a: u32, b: u32, px: u16, flags: u8) -> i16 {
        self.atlas.kerning(a, b, px, flags)
    }
    fn ink_extents(&mut self, cp: u32, px: u16, flags: u8) -> Option<(i16, i16)> {
        self.atlas.ink_extents(cp, px, flags)
    }
}
impl Sink for SelectingSink<'_, '_> {
    fn anchor(&mut self, hash: u32, start: u32) {
        if let Some(nav) = &mut self.navigation {
            nav.observe_anchor(hash, start);
        }
    }
    fn page(&mut self, page: Page<'_>) -> bool {
        let resolving = self.mode == Target::TocResolve;
        let mut anchor = self.target;
        if resolving {
            let section = self
                .navigation
                .as_ref()
                .expect("constructor invariant")
                .target_by_toc(self.target as u16);
            if !section.target_known || !section.anchor_known {
                return true;
            }
            anchor = section.char_start;
        }
        let by_anchor = resolving || self.mode == Target::Anchor;
        if by_anchor && self.state.found && page.char_start > anchor {
            if !self.state.reached { self.state.char_end = page.char_start; }
            self.state.reached = true;
        }
        let selected = if by_anchor {
            !self.state.found || page.char_start <= anchor
        } else {
            page.index == self.target
        };
        if !selected {
            return true;
        }
        self.state.found = true;
        self.state.page_index = page.index;
        self.state.char_start = page.char_start;
        if resolving {
            return true;
        }
        if self.mode == Target::Page {
            self.state.reached = true;
        }
        self.state.malformed = false;
        // Validate every selected run before touching either output, including
        // a malformed suffix after otherwise drawable valid text.
        for run in page.runs {
            let text = run.text.get(page.bytes);
            let (mut at, mut cp) = (0, 0);
            while at < text.len() {
                if !utf8::next(Some(text), &mut at, &mut cp) {
                    self.state.malformed = true;
                    return true;
                }
            }
        }
        match &mut self.output {
            Output::Plan(plan) => {
                plan.count = 0;
                plan.bytes = 0;
                if page.runs.len() > RUNS {
                    self.state.overflow = true;
                    return false;
                }
                for (i, run) in page.runs.iter().enumerate() {
                    let text = run.text.get(page.bytes);
                    if text.len() > TEXT - usize::from(plan.bytes) {
                        self.state.overflow = true;
                        return false;
                    }
                    let (size, flags) = if text.is_empty() && matches!(run.flags, RULE_HORIZONTAL | RULE_VERTICAL) {
                        // X3 rules are shorter than 8192 px. Use the text-style
                        // bits for the high length byte in the retained plan.
                        let [lo, hi] = run.size.min(0x1fff).to_le_bytes();
                        (lo, run.flags | hi)
                    } else if run.flags == newt_core::chapter_layout::types::DROP_CAP {
                        (run.size.min(u16::from(u8::MAX)) as u8, run.flags)
                    } else {
                        (effective_size(run.size) as u8, run.flags)
                    };
                    plan.runs[i] = Run {
                        offset: plan.bytes,
                        x: run.x,
                        baseline: run.baseline,
                        size,
                        flags,
                    };
                    let start = usize::from(plan.bytes);
                    plan.text[start..start + text.len()].copy_from_slice(text);
                    plan.bytes += text.len() as u16;
                }
                plan.count = page.runs.len() as u16;
            }
            Output::Frame(frame) => {
                frame.fill(0);
                for run in page.runs {
                    draw_run(
                        &mut self.atlas,
                        frame,
                        Geometry::reader(self.landscape),
                        run.text.get(page.bytes),
                        run.x,
                        run.baseline,
                        run.size,
                        run.flags,
                    );
                }
            }
        }
        true
    }
}
#[allow(clippy::too_many_arguments)]
fn draw_run(
    atlas: &mut ReaderAtlas,
    frame: &mut Frame,
    geometry: Geometry,
    text: &[u8],
    x: i16,
    baseline: i16,
    px: u16,
    flags: u8,
) {
    if text.is_empty() && paint_rule(frame, geometry, x, baseline, px, flags) {
        return;
    }
    let (mut at, mut cp, mut previous, mut x) = (0, 0, 0, i32::from(x));
    while at < text.len() {
        if !utf8::next(Some(text), &mut at, &mut cp) {
            return;
        }
        if previous != 0 {
            x += i32::from(atlas.kerning(previous, cp, px, flags));
        }
        // Geometry and frame extent are guaranteed by construction.
        atlas
            .draw(frame, geometry, x, i32::from(baseline), cp, px, flags)
            .expect("canonical frame/geometry");
        x += i32::from(atlas.advance(cp, px, flags));
        previous = cp;
    }
}
const RULE_FLAGS: u8 = RULE_HORIZONTAL | RULE_VERTICAL;

pub fn paint_rule(frame: &mut Frame, geometry: Geometry, x: i16, y: i16, length: u16, flags: u8) -> bool {
    let (x, y) = (i32::from(x), i32::from(y));
    let (start, fixed, along, across, vertical) = match flags {
        RULE_HORIZONTAL => (x, y, geometry.width, geometry.content_bottom, false),
        RULE_VERTICAL => (y, x, geometry.content_bottom, geometry.width, true),
        _ => return false,
    };
    if (0..across).contains(&fixed) {
        for at in start.max(0)..(start + i32::from(length)).min(along) {
            let (x, y) = if vertical { (fixed, at) } else { (at, fixed) };
            let bit = (y * geometry.width + x) as usize;
            if let Some(byte) = frame.get_mut(bit / 8) {
                *byte |= 0x80 >> (bit % 8);
            }
        }
    }
    true
}

pub mod probe;

#[cfg(test)]
mod tests {
    use super::*;
    use newt_core::chapter_layout::types::{Bytes, Run as PageRun};

    #[test]
    fn native_initial_keeps_its_size_when_the_plan_is_repainted() {
        let initial = PageRun {
            text: Bytes { start: 0, len: 1 },
            x: 21,
            baseline: 98,
            size: 94,
            flags: newt_core::chapter_layout::types::DROP_CAP,
        };
        let page = || Page {
            bytes: b"W",
            runs: core::slice::from_ref(&initial),
            images: &[],
            links: &[],
            index: 0,
            char_start: 0,
        };
        for font in newt_core::preferences::ReadingFont::ALL {
            let layout = PageLayout { font, ..PageLayout::PORTRAIT };
            let mut direct = [0; FRAME_BYTES];
            let mut captured = [0; FRAME_BYTES];
            let mut runs = [Run::default(); RUNS];
            let mut text = [0; TEXT];
            let mut plan = Plan::new(&mut runs, &mut text);
            assert!(SelectingSink::new(0, Target::Page, layout, Output::Frame(&mut direct), None)
                .unwrap().page(page()));
            assert!(SelectingSink::new(0, Target::Page, layout, Output::Plan(&mut plan), None)
                .unwrap().page(page()));
            plan.paint(&mut captured, layout);
            assert!(captured.iter().any(|&byte| byte != 0));
            assert_eq!(captured[..], direct[..]);
        }
    }

    #[test]
    fn a_rule_longer_than_the_plan_font_field_survives_capture() {
        let rule = PageRun {
            text: Bytes::default(),
            x: 16,
            baseline: 16,
            size: 480,
            flags: RULE_HORIZONTAL,
        };
        let page = || Page {
            bytes: &[],
            runs: core::slice::from_ref(&rule),
            images: &[],
            links: &[],
            index: 0,
            char_start: 0,
        };
        for layout in [PageLayout::PORTRAIT, PageLayout::LANDSCAPE] {
            let mut direct = [0; FRAME_BYTES];
            let mut captured = [0; FRAME_BYTES];
            let mut runs = [Run::default(); RUNS];
            let mut text = [0; TEXT];
            let mut plan = Plan::new(&mut runs, &mut text);

            assert!(SelectingSink::new(0, Target::Page, layout, Output::Frame(&mut direct), None)
                .unwrap().page(page()));
            assert!(SelectingSink::new(0, Target::Page, layout, Output::Plan(&mut plan), None)
                .unwrap().page(page()));
            plan.paint(&mut captured, layout);
            assert_eq!(captured.iter().map(|b| b.count_ones()).sum::<u32>(), 480);
            assert!(captured == direct);
        }
    }
}
