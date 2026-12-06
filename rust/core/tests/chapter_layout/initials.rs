use super::*;

const STYLE: &[u8] = b"p { text-indent:0; margin-top:0; margin-bottom:0; }
                        p.initial::first-letter { initial-letter:2; }";
const BODY: &[u8] = b"Sunlightsweptacrosstheorchardandsettledonthereeds";

struct Capitals;
impl Font for Capitals {
    fn covers(&mut self, _: u32) -> bool { true }
    fn advance(&mut self, _: u32, _: u16, _: u8) -> i16 { 4 }
    fn line_height(&mut self, _: u16) -> i16 { 8 }
    fn ascent(&mut self, _: u16) -> i16 { 8 }
    fn ink_extents(&mut self, _: u32, _: u16, _: u8) -> Option<(i16, i16)> { Some((6, 0)) }
    fn drop_cap(&mut self, _: u8, height: i16) -> Option<newt_core::page_renderer::DropCap> {
        Some(newt_core::page_renderer::DropCap { size: 21, width: 14, left: -1, above: height, below: 0 })
    }
}

fn paragraph(e: &mut Engine<'_>, class: Option<&[u8]>, text: &[u8]) {
    e.start(b"p", class, None, None, None, None);
    e.text(text);
    e.end(b"p");
}

fn layout(
    cap: usize, width: i16, height: i16, before: usize, css: &[u8], body: &[u8],
) -> Capture {
    let mut sink = Capture::default();
    let mut backend = SplitBackend { font: &mut Capitals, sink: &mut sink };
    with_backend(&mut backend, cap, |e| {
        e.params.width = width;
        e.params.height = height;
        e.start(b"style", None, None, None, None, None);
        e.text(css);
        e.end(b"style");
        e.start(b"body", None, None, None, None, None);
        for _ in 0..before {
            paragraph(e, None, b"Prior");
        }
        paragraph(e, Some(b"initial"), body);
        e.end(b"body");
        assert!(e.finish());
        assert_eq!(e.chars as usize, before * 5 + text::count(body) as usize);
    });
    sink
}

#[test]
fn initial_and_both_rows_move_together_without_changing_the_page_start() {
    let capture = layout(128, 80, 32, 3, STYLE, BODY);
    assert_eq!(capture.pages.len(), 2);
    assert_eq!(capture.pages[1].1, 15);
    let runs = &capture.pages[1].2;
    assert_eq!(runs[0], (b"S".to_vec(), 1, 16, 21, DROP_CAP));
    assert_eq!((runs[1].1, runs[1].2), (16, 8));
    assert_eq!((runs[2].1, runs[2].2), (16, 16));
    assert_eq!((runs[3].1, runs[3].2), (0, 24));
    assert_eq!(runs.iter().flat_map(|run| run.0.iter().copied()).collect::<Vec<_>>(), BODY);
}

#[test]
fn an_initial_moves_with_its_paragraph_when_a_pair_would_leave_a_widow() {
    let capture = layout(128, 80, 32, 2, STYLE, BODY);
    assert_eq!(capture.pages.len(), 2);
    assert_eq!(capture.pages[0].2.len(), 2);
    assert_eq!(capture.pages[1].1, 10);
    assert_eq!(capture.pages[1].2.len(), 4);
    assert_eq!(capture.pages[1].2[0].4, DROP_CAP);
}

#[test]
fn impossible_pair_reverts_to_the_same_in_flow_pages() {
    let ordinary = b"p { text-indent:0; margin-top:0; margin-bottom:0; }";
    for (cap, width, height, body) in [
        (35, 80, 32, BODY), // Enough run bytes for one row but not both.
        (128, 80, 8, BODY),
        (128, 30, 32, BODY),
        (128, 80, 32, b"Short"),
        (128, 80, 32, "S\u{301}unlight crosses the orchard and settles on the reeds".as_bytes()),
        (128, 80, 32, b"\"Sunlight crosses the orchard and settles on the reeds"),
    ] {
        assert_eq!(layout(cap, width, height, 0, STYLE, body).pages,
                   layout(cap, width, height, 0, ordinary, body).pages);
    }
}

#[test]
fn unsupported_first_letter_rules_leave_the_paragraph_in_flow() {
    let ordinary = layout(128, 80, 32, 0, b"", BODY).pages;
    for css in [
        &b"div p.initial::first-letter{initial-letter:2}"[..],
        b"p.initial ::first-letter{initial-letter:2}",
        b"p.initial::first-letter{initial-letter:3}",
        b"p.initial::first-letter{initial-letter:2;font-style:italic}",
        b"p::first-letter{initial-letter:2} p.initial::first-letter{initial-letter:normal}",
    ] {
        assert_eq!(layout(128, 80, 32, 0, css, BODY).pages, ordinary);
    }
}
