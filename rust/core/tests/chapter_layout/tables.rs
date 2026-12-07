use super::*;
use newt_core::chapter_layout::engine::StartAttrs;
use newt_core::preferences::TextSize;

fn start(e: &mut Engine<'_>, tag: &[u8]) {
    e.start_tag(tag, StartAttrs::default());
}

fn cell(e: &mut Engine<'_>, tag: &[u8], attrs: StartAttrs<'_>, text: &[u8]) {
    e.start_tag(tag, attrs);
    e.text(text);
    e.end(tag);
}

#[test]
fn eight_columns_and_spanning_row_keep_their_source_order() {
    let mut capture = Capture::default();
    fixture(&mut capture, 2048, |e| {
        e.params.table_grids = true;
        start(e, b"body");
        e.start_tag(
            b"table",
            StartAttrs {
                inline: Some(b"border: 1px solid"),
                ..StartAttrs::default()
            },
        );
        start(e, b"tr");
        for n in b"ABCDEFGH" {
            cell(e, b"th", StartAttrs::default(), &[*n]);
        }
        e.end(b"tr");
        start(e, b"tr");
        cell(
            e,
            b"td",
            StartAttrs {
                colspan: Some(b"8"),
                ..StartAttrs::default()
            },
            b"Totals",
        );
        e.end(b"tr");
        e.end(b"table");
        assert!(e.finish());
        assert_eq!(e.chars, 14);
    });
    assert_eq!(capture.pages.len(), 1);
    let runs = &capture.pages[0].2;
    let headings: Vec<_> = runs.iter().filter(|r| r.0.len() == 1).collect();
    assert_eq!(headings.len(), 8);
    for pair in headings.windows(2) {
        assert!(pair[0].1 < pair[1].1);
        assert_eq!(pair[0].2, pair[1].2);
    }
    assert!(runs.iter().any(|r| r.0 == b"Totals" && r.2 > headings[0].2));
    assert!(runs.iter().any(|r| r.4 == RULE_HORIZONTAL));
    assert!(runs.iter().any(|r| r.4 == RULE_VERTICAL));
}

#[test]
fn repeating_heading_does_not_advance_positions_or_duplicate_body_rows() {
    let mut capture = Capture::default();
    fixture(&mut capture, 2048, |e| {
        e.params.table_grids = true;
        start(e, b"body");
        start(e, b"table");
        start(e, b"thead");
        start(e, b"tr");
        cell(e, b"th", StartAttrs::default(), b"Name");
        cell(e, b"th", StartAttrs::default(), b"Value");
        e.end(b"tr");
        e.end(b"thead");
        for name in [b"A", b"B", b"C"] {
            start(e, b"tr");
            cell(
                e,
                b"th",
                StartAttrs {
                    scope: Some(b"row"),
                    ..StartAttrs::default()
                },
                name,
            );
            cell(
                e,
                b"td",
                StartAttrs {
                    inline: Some(b"text-align:right"),
                    ..StartAttrs::default()
                },
                b"9",
            );
            e.end(b"tr");
        }
        e.end(b"table");
        assert!(e.finish());
        assert_eq!(e.chars, 15);
    });
    assert_eq!(
        capture.pages.iter().map(|p| p.1).collect::<Vec<_>>(),
        [0, 11, 13]
    );
    for (p, name) in capture.pages.iter().zip([b"A", b"B", b"C"]) {
        let text: Vec<_> = p.2.iter().map(|r| r.0.as_slice()).collect();
        assert_eq!(text, [b"Name".as_slice(), b"Value", name, b"9"]);
    }
}

#[test]
fn grids_try_the_font_size_floor_before_falling_back() {
    struct Scaled;
    impl Font for Scaled {
        fn covers(&mut self, _: u32) -> bool {
            true
        }
        fn advance(&mut self, _: u32, size: u16, _: u8) -> i16 {
            size as i16
        }
        fn line_height(&mut self, size: u16) -> i16 {
            size as i16
        }
        fn ascent(&mut self, size: u16) -> i16 {
            size as i16
        }
    }

    for text_size in TextSize::ALL {
        let size = text_size.px();
        // Four floor-size glyphs plus six pixels of padding per cell.
        for (width, fits) in [(104, true), (103, false)] {
            let mut capture = Capture::default();
            let mut backend = SplitBackend { font: &mut Scaled, sink: &mut capture };
            with_backend(&mut backend, 2048, |e| {
                e.params.table_grids = true;
                e.params.base_size = size;
                e.params.width = width;
                e.params.height = 120;
                start(e, b"body");
                start(e, b"table");
                start(e, b"tr");
                for label in b"ABCD" {
                    cell(e, b"th", StartAttrs::default(), &[*label]);
                }
                e.end(b"tr");
                e.end(b"table");
                assert!(e.finish());
                assert_eq!(e.chars, 4);
            });
            // A saved character still points to the same text when this
            // row changes the page boundaries.
            let mut next_character = 0;
            for (_, start, runs) in &capture.pages {
                assert_eq!(*start, next_character);
                next_character += runs.len() as u32;
            }
            let runs: Vec<_> = capture.pages.iter().flat_map(|p| &p.2).collect();
            assert_eq!(
                runs.iter().map(|r| r.0[0]).collect::<Vec<_>>(),
                b"ABCD"
            );
            if fits {
                assert_eq!(capture.pages.len(), 1, "{size} px should fit as a grid at 20 px");
                assert!(
                    runs.iter().all(|r| r.2 == runs[0].2 && r.3 == 20),
                    "{size} px should fit as a grid at 20 px"
                );
                assert!(runs.windows(2).all(|pair| pair[0].1 < pair[1].1));
            } else {
                assert!(
                    runs.iter().all(|r| r.3 == size),
                    "{size} px should fall back to linear layout below the fit boundary"
                );
                if text_size == TextSize::Px34 {
                    assert_eq!(capture.pages.len(), 2);
                }
                for (_, _, runs) in &capture.pages {
                    assert!(runs.windows(2).all(|pair| pair[0].2 < pair[1].2));
                }
            }
        }
    }
}

#[test]
fn fallback_replays_the_complete_table_when_a_row_is_tall_or_a_span_is_unsupported() {
    for rowspan in [None, Some(b"2".as_slice())] {
        let mut legacy = Capture::default();
        let mut grid = Capture::default();
        for (capture, tables) in [(&mut legacy, false), (&mut grid, true)] {
            fixture(capture, 2048, |e| {
                e.params.table_grids = tables;
                e.params.height = 28;
                e.params.width = 60;
                start(e, b"body");
                start(e, b"table");
                start(e, b"tr");
                cell(e, b"td", StartAttrs::default(), b"Before");
                cell(e, b"td", StartAttrs::default(), b"42");
                e.end(b"tr");
                start(e, b"tr");
                cell(e, b"td", StartAttrs { rowspan, ..StartAttrs::default() },
                    b"One two three four five six seven eight nine ten eleven twelve thirteen fourteen");
                cell(e, b"td", StartAttrs::default(), b"After");
                e.end(b"tr");
                e.end(b"table");
                assert!(e.finish());
            });
        }
        assert_eq!(grid.pages, legacy.pages);
    }
}

#[test]
fn the_first_heading_moves_with_the_first_body_row() {
    let mut capture = Capture::default();
    fixture(&mut capture, 2048, |e| {
        e.params.table_grids = true;
        start(e, b"body");
        start(e, b"p");
        e.text(b"Table follows");
        e.end(b"p");
        start(e, b"table");
        start(e, b"tr");
        cell(e, b"th", StartAttrs::default(), b"Name");
        cell(e, b"th", StartAttrs::default(), b"Value");
        e.end(b"tr");
        start(e, b"tr");
        cell(e, b"td", StartAttrs::default(), b"A");
        cell(e, b"td", StartAttrs::default(), b"1");
        e.end(b"tr");
        e.end(b"table");
        assert!(e.finish());
    });
    assert_eq!(capture.pages.len(), 2);
    assert!(capture.pages[0].2.iter().all(|r| r.0 != b"Name"));
    assert_eq!(capture.pages[1].1, 13);
    assert_eq!(capture.pages[1].2.len(), 4);
}

#[test]
fn refused_probe_restores_the_element_stack_before_fallback() {
    let mut capture = Capture::default();
    fixture(&mut capture, 4096, |e| {
        e.params.table_grids = true;
        let spans = core::mem::take(&mut e.storage.spans);
        e.storage.spans = &mut spans[..96];
        start(e, b"body");
        e.start_tag(
            b"table",
            StartAttrs {
                inline: Some(b"font-style:italic"),
                ..StartAttrs::default()
            },
        );
        start(e, b"tr");
        e.start_tag(
            b"td",
            StartAttrs {
                inline: Some(b"font-variant:small-caps"),
                ..StartAttrs::default()
            },
        );
        for _ in 0..48 {
            start(e, b"b");
            start(e, b"br");
            e.end(b"br");
            e.end(b"b");
            start(e, b"br");
            e.end(b"br");
        }
        start(e, b"u");
        e.text(b"x");
        e.end(b"u");
        e.end(b"td");
        cell(e, b"td", StartAttrs::default(), b"Value");
        e.end(b"tr");
        e.end(b"table");
        cell(e, b"p", StartAttrs::default(), b"Plain");
        assert!(e.finish());
    });
    let plain = capture
        .pages
        .iter()
        .flat_map(|p| &p.2)
        .find(|r| r.0 == b"Plain")
        .unwrap();
    assert_eq!(plain.4, 0);
}

#[test]
fn a_crowded_page_is_emitted_before_grid_retries() {
    let mut capture = Capture::default();
    fixture(&mut capture, 4096, |e| {
        e.params.table_grids = true;
        e.params.width = 800;
        e.params.height = 240;
        start(e, b"body");
        start(e, b"p");
        for i in 0..125 {
            cell(
                e,
                if i % 2 == 0 { b"b" } else { b"i" },
                StartAttrs::default(),
                b"a",
            );
        }
        e.end(b"p");
        start(e, b"table");
        start(e, b"tr");
        for n in b"ABCDEFGH" {
            cell(e, b"td", StartAttrs::default(), &[*n]);
        }
        e.end(b"tr");
        e.end(b"table");
        assert!(e.finish());
    });
    assert_eq!(capture.pages.len(), 2);
    assert_eq!(capture.pages[0].2.len(), 125);
    assert_eq!(capture.pages[1].1, 125);
    let row = &capture.pages[1].2;
    assert_eq!(row.len(), 8);
    assert!(
        row.windows(2)
            .all(|pair| pair[0].1 < pair[1].1 && pair[0].2 == pair[1].2)
    );
}

#[test]
fn grid_caption_inherits_table_style_without_leaking_it() {
    for trailing in [false, true] {
        let mut capture = Capture::default();
        fixture(&mut capture, 2048, |e| {
            e.params.table_grids = true;
            start(e, b"body");
            e.start_tag(
                b"table",
                StartAttrs {
                    inline: Some(b"font-size: 50%; text-transform: uppercase; border: 1px solid"),
                    ..StartAttrs::default()
                },
            );
            if !trailing {
                cell(e, b"caption", StartAttrs::default(), b"Caption");
            }
            start(e, b"tr");
            cell(e, b"td", StartAttrs::default(), b"A");
            cell(e, b"td", StartAttrs::default(), b"B");
            e.end(b"tr");
            if trailing {
                cell(e, b"caption", StartAttrs::default(), b"Caption");
            }
            e.end(b"table");
            cell(e, b"p", StartAttrs::default(), b"After");
            assert!(e.finish());
        });
        let runs = || capture.pages.iter().flat_map(|page| &page.2);
        assert!(runs().any(|run| run.4 == RULE_VERTICAL));
        let caption = runs().find(|run| run.0 == b"CAPTION").unwrap();
        let after = runs().find(|run| run.0 == b"After").unwrap();
        assert_eq!(caption.3 * 2, after.3);
    }
}

#[test]
fn interleaved_caption_falls_back_in_source_order() {
    let mut capture = Capture::default();
    fixture(&mut capture, 2048, |e| {
        e.params.table_grids = true;
        start(e, b"body");
        start(e, b"table");
        start(e, b"tr");
        cell(e, b"td", StartAttrs::default(), b"A");
        cell(e, b"td", StartAttrs::default(), b"B");
        e.end(b"tr");
        cell(e, b"caption", StartAttrs::default(), b"C");
        start(e, b"tr");
        cell(e, b"td", StartAttrs::default(), b"D");
        cell(e, b"td", StartAttrs::default(), b"E");
        e.end(b"tr");
        e.end(b"table");
        assert!(e.finish());
    });
    let text: Vec<_> = capture
        .pages
        .iter()
        .flat_map(|p| &p.2)
        .flat_map(|r| r.0.iter().copied())
        .collect();
    assert_eq!(text, b"ABCDE");
}
