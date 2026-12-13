//! A full page's last line keeps its whole descenders: the page paints them
//! below `content_bottom` and the reader chrome neither erases nor crowds them.
use newt_core::{
    chapter_layout::{engine::{Engine, TABLE_SCRATCH_BYTES}, types::*},
    css::{CssRule, CssStylesheetBuilder, TextAlign},
    frame::{FRAME_BYTES, Frame},
    page_renderer::Font,
    preferences::{Orientation, PageLayout, ReadingFont, TextSize, ViewSettings, geometry},
};
use newt_phased_sink::{Output, Plan, PlanState, RUNS, Run as PlanRun, SelectingSink, TEXT, Target};
use newt_reader_atlas::{Geometry, ReaderAtlas};
use newt_reader_ui::{DeviceInfo, ReaderFooter, render_reader_chrome};

struct SpaceBreak;
impl LineBreak for SpaceBreak {
    fn breaks(&mut self, text: &[u8], _: Option<&core::ffi::CStr>, out: &mut [u8]) {
        out.fill(2);
        for (at, &byte) in text.iter().enumerate() {
            if byte == b' ' {
                out[at] = 1;
            }
        }
        if let Some(last) = out.last_mut() {
            *last = 0;
        }
    }
}
struct NoImages;
impl Images for NoImages {
    fn resolve(&mut self, _: &[u8], _: &mut [u8], _: &mut [u8]) -> Option<(usize, usize)> {
        None
    }
    fn probe(&mut self, _: &[u8]) -> Option<(u32, u32)> {
        None
    }
}

/// Deep descenders, parentheses, an underscore and the deepest Latin marks.
/// Every word carries ç, ţ or ḁ, which hang below the line box at every
/// reading size, so whichever words end the page, its last line does too.
const WORDS: &str = "jumpy-ç pygmy-ţ gypsy-ḁ quarry-ç (jog-ţ) going-ḁ _quickly-ç_ by-ţ gappy-ḁ, foggy-ç hedges-ţ; ȩ-ḁ Ǭ-ç ą-ţ ģ-ḁ judging-ç [the-ţ] lazy-ḁ sly-ç kayaks-ţ. ";

/// Lays out one long paragraph with the reader's parameters and captures its
/// first page. `top` shifts the first line so the last one can end exactly
/// on `content_bottom`, the tightest fit layout allows.
fn first_page(layout: PageLayout, settings: ViewSettings, top: i32, runs: &mut [PlanRun; RUNS], text: &mut [u8; TEXT]) -> PlanState {
    let g = geometry(settings);
    let mut plan = Plan::new(runs, text);
    let mut sink = SelectingSink::new(0, Target::Page, layout, Output::Plan(&mut plan), None).unwrap();
    let (mut chars, mut breaks, mut levels) = (vec![0; 8192], vec![0; 8192], vec![0; 8192]);
    let (mut spans, mut lines, mut elements) = ([Span::default(); 64], [Line::default(); 256], [Element::default(); 16]);
    let (mut layout_runs, mut images, mut links) = (vec![Run::default(); 1024], [Image::default(); 2], [Link::default(); 4]);
    let (mut page, mut style, mut paragraph_links) = (vec![0; 16384], vec![0; TABLE_SCRATCH_BYTES], [ParLink::default(); 4]);
    let mut rules = vec![CssRule::default(); 64];
    let mut css = CssStylesheetBuilder::default();
    css.begin(&mut rules);
    let storage = Storage {
        text: &mut chars, breaks: &mut breaks, levels: &mut levels, spans: &mut spans, lines: &mut lines,
        elements: &mut elements, runs: &mut layout_runs, images: &mut images, links: &mut links, page: &mut page,
        style_text: &mut style, paragraph_links: &mut paragraph_links,
    };
    // The geometry and typesetting of phased-reader's `reader_parameters`.
    let params = Params {
        width: g.width as i16,
        height: g.height as i16,
        left: g.margin as i16,
        right: g.margin as i16,
        top: top as i16,
        bottom: (g.height - g.content_bottom) as i16,
        base_size: layout.text_size.px(),
        align: TextAlign::Justify,
        embedded_styles: false,
        inline_ascent: true,
        ..Params::default()
    };
    let (mut breaker, mut no_images) = (SpaceBreak, NoImages);
    let mut engine = Engine::new(params, storage, &mut sink, &mut breaker, &mut no_images, None, css).unwrap();
    engine.start(b"body", None, None, None, None, None);
    engine.start(b"p", None, None, None, None, None);
    engine.text(WORDS.repeat(40).as_bytes());
    engine.end(b"p");
    engine.end(b"body");
    assert!(engine.finish());
    assert!(sink.state.found);
    drop(sink);
    plan.into_state()
}

fn last_baseline(plan: &Plan<'_>) -> i32 {
    plan.runs().iter().map(|run| i32::from(run.baseline)).max().unwrap()
}

/// The plan's text as `draw` inks it with no vertical clip at all.
fn unclipped_text(plan: &Plan<'_>, atlas: &mut ReaderAtlas, landscape: bool) -> Frame {
    let page = Geometry::reader(landscape);
    let geometry = Geometry { content_bottom: page.height, ink_top: 0, ink_bottom: page.height, ..page };
    let mut frame = [0; FRAME_BYTES];
    for (i, run) in plan.runs().iter().enumerate() {
        let start = usize::from(run.offset);
        let text = core::str::from_utf8(&plan.text()[start..][..usize::from(plan.run_length(i as u16))]).unwrap();
        let (mut x, mut previous, px) = (i32::from(run.x), 0, u16::from(run.size));
        for cp in text.chars().map(u32::from) {
            if previous != 0 {
                x += i32::from(atlas.kerning(previous, cp, px, run.flags));
            }
            atlas.draw(&mut frame, geometry, x, i32::from(run.baseline), cp, px, run.flags).unwrap();
            x += i32::from(atlas.advance(cp, px, run.flags));
            previous = cp;
        }
    }
    frame
}

fn inked_rows(frame: &Frame, width: u16) -> impl Iterator<Item = usize> + '_ {
    frame.chunks_exact(usize::from(width) / 8).enumerate().filter(|(_, row)| row.iter().any(|&b| b != 0)).map(|(y, _)| y)
}

#[test]
fn last_line_descenders_stay_whole_above_the_slim_bar_and_footer() {
    let mut info = DeviceInfo::default();
    info.battery_known = true;
    info.battery_percent = 100;
    let footer = ReaderFooter { spine: 0, page: 0, pages: 7, overall_known: true, overall_percent: 47, section_label: Some(b"Chapter") };
    for orientation in [Orientation::Portrait, Orientation::LandscapeCcw] {
        let landscape = orientation.is_landscape();
        for font in ReadingFont::ALL {
            for text_size in TextSize::ALL {
                let layout = PageLayout { landscape, text_size, font };
                let settings = ViewSettings { orientation, font, text_size, ..ViewSettings::default() };
                let g = geometry(settings);
                let mut atlas = ReaderAtlas::new(font);
                let px = text_size.px();
                let descent = i32::from(atlas.line_height(px)) - i32::from(atlas.ascent(px));
                let (mut runs, mut text) = ([PlanRun::default(); RUNS], [0; TEXT]);
                let state = first_page(layout, settings, g.margin.into(), &mut runs, &mut text);
                let slack = i32::from(g.content_bottom) - descent - last_baseline(&Plan::from_state(&mut runs, &mut text, state));
                let state = first_page(layout, settings, i32::from(g.margin) + slack, &mut runs, &mut text);
                let plan = Plan::from_state(&mut runs, &mut text, state);
                let case = format!("{orientation:?} {font:?} {px} px");
                assert_eq!(last_baseline(&plan) + descent, i32::from(g.content_bottom), "{case}: last line is tight");

                let ink = unclipped_text(&plan, &mut atlas, landscape);
                let lowest = inked_rows(&ink, g.width).last().unwrap();
                // Every size's last line hangs below the layout box, so each case tests the fix.
                assert!(lowest >= usize::from(g.content_bottom), "{case}: no descender reaches below content_bottom");
                for slim_progress_bar in [true, false] {
                    let mut frame = [0; FRAME_BYTES];
                    plan.paint(&mut frame, layout);
                    render_reader_chrome(&footer, &info, ViewSettings { slim_progress_bar, ..settings }, true, Some(&mut frame));
                    let lost: u32 = ink.iter().zip(&frame).map(|(ink, shown)| (ink & !shown).count_ones()).sum();
                    assert_eq!(lost, 0, "{case} bar {slim_progress_bar}: text pixels clipped or erased");
                    let chrome: Frame = core::array::from_fn(|i| frame[i] & !ink[i]);
                    let chrome_top = inked_rows(&chrome, g.width).find(|&y| y >= usize::from(g.content_bottom)).unwrap();
                    if slim_progress_bar {
                        assert_eq!(chrome_top, usize::from(g.bar_y), "{case}: the slim bar is the first chrome under the page");
                    }
                    assert!(chrome_top >= lowest + 4, "{case} bar {slim_progress_bar}: chrome at row {chrome_top} crowds ink at {lowest}");
                }
            }
        }
    }
}
