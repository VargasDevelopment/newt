// SPDX-License-Identifier: MIT
use super::{
    table_events::{Attribute, Attrs, Event, Tag, next},
    *,
};

const COLS: usize = 8;
const ROWS: usize = 64;
const CELL_BYTES: usize = 512;
const X_PAD: i16 = 3;
const Y_PAD: i16 = 2;

#[derive(Clone, Copy)]
struct Item<'a> {
    tag: Tag,
    attrs: Attrs<'a>,
    body: &'a [u8],
}

fn item<'a>(events: &mut &'a [u8]) -> Result<Option<Item<'a>>, ()> {
    let (tag, attrs) = loop {
        match next(events) {
            Some(Event::Text(t)) if t.iter().all(|&b| css::is_space(b)) => {}
            Some(Event::Start(tag, attrs)) => break (tag, attrs),
            None => return Ok(None),
            _ => return Err(()),
        }
    };
    let start = *events;
    let mut depth = 0usize;
    loop {
        let end = events.len();
        match next(events).ok_or(())? {
            Event::Start(..) => depth += 1,
            Event::End(close) if depth == 0 => {
                if close != tag {
                    return Err(());
                }
                return Ok(Some(Item {
                    tag,
                    attrs,
                    body: &start[..start.len() - end],
                }));
            }
            Event::End(_) => depth -= 1,
            Event::Text(_) => {}
        }
    }
}

#[derive(Clone, Copy)]
struct Row<'a> {
    item: Item<'a>,
    group: Option<Item<'a>>,
}

impl Row<'_> {
    fn heading(self) -> bool {
        if self.group.is_some_and(|group| group.tag == Tag::THEAD) {
            return true;
        }
        let mut body = self.item.body;
        let mut heading = false;
        while let Ok(Some(cell)) = item(&mut body) {
            if cell.tag != Tag::TH || cell.attrs.get(Attribute::Scope) == Some(b"row") {
                return false;
            }
            heading = true;
        }
        heading
    }
}

struct Rows<'a> {
    outside: &'a [u8],
    group: Option<Item<'a>>,
    inside: &'a [u8],
}

impl<'a> Rows<'a> {
    fn new(outside: &'a [u8]) -> Self {
        Self {
            outside,
            group: None,
            inside: &[],
        }
    }

    fn next(&mut self) -> Result<Option<Row<'a>>, ()> {
        loop {
            if let Some(row) = item(&mut self.inside)? {
                if row.tag != Tag::TR {
                    return Err(());
                }
                return Ok(Some(Row {
                    item: row,
                    group: self.group,
                }));
            }
            let Some(child) = item(&mut self.outside)? else {
                return Ok(None);
            };
            match child.tag {
                Tag::CAPTION => {}
                Tag::TR => {
                    return Ok(Some(Row {
                        item: child,
                        group: None,
                    }));
                }
                Tag::THEAD | Tag::TBODY | Tag::TFOOT => {
                    self.group = Some(child);
                    self.inside = child.body;
                }
                _ => return Err(()),
            }
        }
    }
}

fn span(cell: Item<'_>) -> Result<usize, ()> {
    if !matches!(cell.tag, Tag::TD | Tag::TH)
        || !matches!(cell.attrs.get(Attribute::Rowspan), None | Some(b"1"))
    {
        return Err(());
    }
    match cell.attrs.get(Attribute::Colspan) {
        None => Ok(1),
        Some([n @ b'1'..=b'8']) => Ok(usize::from(n - b'0')),
        _ => Err(()),
    }
}

#[derive(Clone, Copy)]
struct PageCursor {
    y: i16,
    runs: usize,
    bytes: usize,
    chars: u32,
    page_chars: u32,
}

impl PageCursor {
    fn save(e: &EngineState<'_>) -> Self {
        Self {
            y: e.y,
            runs: e.run_count,
            bytes: e.pool_len,
            chars: e.chars,
            page_chars: e.page_chars,
        }
    }
    fn restore(self, e: &mut EngineState<'_>) {
        e.y = self.y;
        e.run_count = self.runs;
        e.pool_len = self.bytes;
        e.chars = self.chars;
        e.page_chars = self.page_chars;
        e.failed = false;
    }
}

struct Grid<'a> {
    table: Attrs<'a>,
    decl: CssDecl,
    left: i16,
    widths: [i16; COLS],
    font_size: u16,
    padding: i16,
}

#[derive(Clone, Copy, Default)]
struct CellPlacement {
    x: i16,
    width: i16,
    end_y: i16,
    first_run: usize,
    border: u8,
    align: u8,
}

impl EngineState<'_> {
    pub(super) fn capture_table(&mut self, write: impl FnOnce(&mut [u8]) -> Option<usize>) -> bool {
        let capacity = table_events::BYTES.min(self.storage.style_text.len());
        let Some(n) = write(&mut self.storage.style_text[self.table_bytes..capacity]) else {
            return false;
        };
        self.table_bytes += n;
        true
    }

    #[inline(never)]
    pub(super) fn finish_table(&mut self, backend: &mut dyn Backend, complete: bool) {
        if self.table_bytes == 0 {
            return;
        }
        // Neither grid replay nor the accepted journal tags can stage a style
        // block. The existing style loan is free between stylesheet callbacks.
        let scratch = core::mem::take(&mut self.storage.style_text);
        let events = &scratch[..core::mem::take(&mut self.table_bytes)];
        if complete {
            self.flush(backend);
        }
        if !self.failed
            && !self.stopped
            && (!complete || self.layout_table(backend, events).is_err())
        {
            self.replay(backend, events);
            if complete {
                self.end_linear(backend, b"table");
            }
        }
        self.storage.style_text = scratch;
    }

    fn replay(&mut self, backend: &mut dyn Backend, mut events: &[u8]) {
        while let Some(event) = next(&mut events) {
            match event {
                Event::Start(tag, attrs) => self.start_tag_linear(
                    backend,
                    tag.name(),
                    StartAttrs {
                        class: attrs.get(Attribute::Class),
                        inline: attrs.get(Attribute::Style),
                        ..StartAttrs::default()
                    },
                ),
                Event::End(tag) => self.end_linear(backend, tag.name()),
                Event::Text(t) => self.text_linear(backend, t),
            }
        }
    }

    fn table_decl(&self, tag: Tag, attrs: Attrs<'_>, table: Attrs<'_>) -> CssDecl {
        let scope = css::TableScope {
            ancestor: self.state().id,
            table_classes: table.get(Attribute::Class),
            row_header: attrs.get(Attribute::Scope) == Some(b"row"),
        };
        let name = tag.name();
        let mut d = style::defaults(name);
        if tag == Tag::TH {
            d.weight_bold = i8::from(!scope.row_header);
            d.align = if scope.row_header {
                TextAlign::Left
            } else {
                TextAlign::Center
            };
            if !scope.row_header {
                d.table_box = 2;
            }
        }
        if tag == Tag::CAPTION {
            d.style_italic = 1;
            d.align = TextAlign::Left;
        }
        if let Some(sheet) = self.params.stylesheet {
            d.apply_over(&css::cascade_table(
                &sheet,
                name,
                attrs.get(Attribute::Class),
                scope,
            ));
        }
        d.apply_over(&css::cascade_table(
            &self.chapter_css.finish(),
            name,
            attrs.get(Attribute::Class),
            scope,
        ));
        let mut inline = css::parse_inline_style(attrs.get(Attribute::Style));
        inline.resolve_table_initial();
        d.apply_over(&inline);
        d
    }

    fn push_row(&mut self, grid: &Grid<'_>, row: Row<'_>) -> CssDecl {
        self.push(grid.decl);
        if let Some(group) = row.group {
            let decl = self.table_decl(group.tag, group.attrs, grid.table);
            self.push(decl);
        }
        let decl = self.table_decl(Tag::TR, row.item.attrs, grid.table);
        self.push(decl);
        decl
    }

    fn pop_row(&mut self, row: Row<'_>) {
        self.pop();
        if row.group.is_some() {
            self.pop();
        }
        self.pop();
    }

    fn cell_text(
        &mut self,
        backend: &mut dyn Backend,
        grid: &Grid<'_>,
        cell: Item<'_>,
    ) -> Result<CssDecl, ()> {
        let decl = self.table_decl(cell.tag, cell.attrs, grid.table);
        self.push(decl);
        self.latch(cell.tag.name(), decl, true);
        // Append can refuse a cell midway through an inline element. Every
        // caller still owns exactly the cell frame it pushed, even then.
        let position = (self.top, self.overflow, self.depth);
        self.replay(backend, cell.body);
        (self.top, self.overflow, self.depth) = position;
        if self.failed || !decl.accepts_table_role(css::TableRole::Cell) {
            return Err(());
        }
        Ok(decl)
    }

    fn check_cell(cell: Item<'_>) -> Result<(), ()> {
        if cell.body.len() > CELL_BYTES {
            return Err(());
        }
        let mut body = cell.body;
        while let Some(event) = next(&mut body) {
            match event {
                Event::Start(tag, _) | Event::End(tag) if !tag.inline() => return Err(()),
                _ => {}
            }
        }
        Ok(())
    }

    // Minima are the widest unbreakable words; preferred widths keep each
    // authored line intact where the measure permits. Use the same advances
    // and style spans as the paragraph engine.
    fn cell_widths(&mut self, backend: &mut dyn Backend) -> (i16, i16) {
        self.storage.levels[..self.len].fill(0);
        if self.par_case {
            case::mark_word_starts(
                &self.storage.text[..self.len],
                &mut self.storage.levels[..self.len],
                case::WS_SEP,
            );
        }
        let mut minimum = 0;
        let mut preferred = 0;
        let mut word_start = 0;
        let mut line = 0i32;
        for i in 0..=self.len {
            let b = self.storage.text[..self.len]
                .get(i)
                .copied()
                .unwrap_or(b'\n');
            if b != b' ' && b != b'\n' {
                continue;
            }
            let width = if self.par_case {
                self.measure_case(
                    backend,
                    word_start,
                    i,
                    &mut StepState::reset(self.span_index(word_start)),
                )
            } else {
                self.measure_plain(backend, word_start, i)
            };
            minimum = minimum.max(width);
            line = line.saturating_add(width);
            if b == b'\n' {
                preferred = preferred.max(line);
                line = 0;
            } else {
                line = line.saturating_add(i32::from(backend.advance(
                    32,
                    self.size(self.paragraph.size),
                    self.paragraph.flags & STYLE_MASK,
                )));
            }
            word_start = i + 1;
        }
        let padded = |v: i32| v.clamp(0, i32::from(i16::MAX - 2 * X_PAD)) as i16 + 2 * X_PAD;
        (padded(minimum), padded(preferred))
    }

    #[inline(never)]
    fn size_grid(
        &mut self,
        backend: &mut dyn Backend,
        grid: &mut Grid<'_>,
        body: &[u8],
        available: i16,
    ) -> Result<(), ()> {
        let mut minimum = [0; COLS];
        let mut preferred = [0; COLS];
        let mut span_min = [[0i16; COLS]; COLS];
        let mut rows = Rows::new(body);
        let mut columns = 0;
        let mut row_count = 0;
        while let Some(row) = rows.next()? {
            row_count += 1;
            if row_count > ROWS {
                return Err(());
            }
            if row.group.is_some_and(|group| {
                !self
                    .table_decl(group.tag, group.attrs, grid.table)
                    .accepts_table_role(css::TableRole::Group)
            }) {
                return Err(());
            }
            let mut events = row.item.body;
            let mut col = 0;
            self.push_row(grid, row);
            let result = (|| {
                while let Some(cell) = item(&mut events)? {
                    let n = span(cell)?;
                    if col + n > COLS {
                        return Err(());
                    }
                    Self::check_cell(cell)?;
                    let decl = self.cell_text(backend, grid, cell);
                    let dims = decl.map(|d| {
                        let (min, pref) = self.cell_widths(backend);
                        (min, pref.max(d.table_width_px(available)))
                    });
                    self.pop();
                    self.reset_par();
                    let (min, pref) = dims?;
                    if n == 1 {
                        minimum[col] = minimum[col].max(min);
                        preferred[col] = preferred[col].max(pref);
                    } else {
                        span_min[col][n - 1] = span_min[col][n - 1].max(min);
                    }
                    col += n;
                }
                Ok(())
            })();
            self.pop_row(row);
            result?;
            if col == 0 || (columns != 0 && columns != col) {
                return Err(());
            }
            columns = col;
        }
        if columns < 2 {
            return Err(());
        }
        for n in 2..=columns {
            for col in 0..=columns - n {
                let widths = &mut minimum[col..col + n];
                let sum: i32 = widths.iter().map(|&w| i32::from(w)).sum();
                let extra = i32::from(span_min[col][n - 1]) - sum;
                if extra > 0 {
                    for (i, w) in widths.iter_mut().enumerate() {
                        *w += (extra / n as i32 + i32::from(i < extra as usize % n)) as i16;
                    }
                }
            }
        }
        let mins: i32 = minimum.iter().map(|&w| i32::from(w)).sum();
        grid.padding = if columns == 2 && mins + 16 <= i32::from(available) {
            X_PAD + 4
        } else {
            X_PAD
        };
        if grid.padding > X_PAD {
            for col in 0..columns {
                minimum[col] = minimum[col].saturating_add(8);
                preferred[col] = preferred[col].saturating_add(8);
            }
        }
        let mins = mins + i32::from(grid.padding - X_PAD) * 2 * columns as i32;
        if mins > i32::from(available) {
            return Err(());
        }
        let want: i32 = preferred
            .iter()
            .zip(minimum)
            .map(|(&p, m)| i32::from((p - m).max(0)))
            .sum();
        let requested = grid.decl.table_width_px(available).max(0);
        let room = i32::from(available) - mins;
        let supply = want.min(room);
        let mut used = 0;
        let mut desired = 0;
        for col in 0..columns {
            desired += i32::from((preferred[col] - minimum[col]).max(0));
            let distributed =
                (i64::from(supply) * i64::from(desired) / i64::from(want.max(1))) as i32;
            grid.widths[col] = minimum[col] + (distributed - used) as i16;
            used = distributed;
        }
        let width = mins as i16 + supply as i16;
        let extra = (requested - width).max(0);
        for (col, w) in grid.widths[..columns].iter_mut().enumerate() {
            *w += extra / columns as i16 + i16::from(col < extra as usize % columns);
        }
        grid.left = self.params.left + (available - width - extra) / 2;
        Ok(())
    }

    #[inline(never)]
    fn layout_table(&mut self, backend: &mut dyn Backend, mut events: &[u8]) -> Result<(), ()> {
        let Some(Event::Start(Tag::TABLE, table)) = next(&mut events) else {
            return Err(());
        };
        let mut decl = self.table_decl(Tag::TABLE, table, table);
        if decl.align == TextAlign::Inherit {
            decl.align = TextAlign::Left;
        }
        if decl.display_none == 1
            || !decl.accepts_table_role(css::TableRole::Table)
            || self.overflow != 0
        {
            return Err(());
        }
        let available = self.params.width - self.params.left - self.params.right;
        if available < X_PAD * 4 {
            return Err(());
        }
        let mut caption = None;
        let mut after_rows = false;
        let mut outer = events;
        while let Some(child) = item(&mut outer)? {
            if child.tag == Tag::CAPTION {
                if caption.replace((child, after_rows)).is_some()
                    || !self
                        .table_decl(child.tag, child.attrs, table)
                        .accepts_table_role(css::TableRole::Caption)
                {
                    return Err(());
                }
                let mut body = child.body;
                while let Some(event) = next(&mut body) {
                    match event {
                        Event::Start(t, _) | Event::End(t) if t != Tag::P && !t.inline() => {
                            return Err(());
                        }
                        _ => {}
                    }
                }
            } else {
                if caption.is_some_and(|(_, trailing)| trailing) {
                    return Err(());
                }
                after_rows = true;
            }
        }

        let cursor = PageCursor::save(self);
        let base_size = self.params.base_size;
        let mut grid = Grid {
            table,
            decl,
            left: 0,
            widths: [0; COLS],
            font_size: base_size,
            padding: X_PAD,
        };
        self.probing_row = true;
        let mut sized = self.size_grid(backend, &mut grid, events, available);
        // Try the reader's text size first. The dense table sizes preserve a
        // 20 px floor and keep numerical cells on a single line.
        for size in [
            base_size.saturating_mul(4) / 5,
            base_size.saturating_mul(2) / 3,
        ] {
            if sized.is_ok() || self.failed || size < 20 || size >= grid.font_size {
                break;
            }
            grid.font_size = size;
            self.params.base_size = size;
            sized = self.size_grid(backend, &mut grid, events, available);
        }
        self.params.base_size = base_size;
        self.probing_row = false;
        cursor.restore(self);
        self.latch(b"", CssDecl::default(), true);
        sized?;

        // Trial output writes only into spare slots. If those are occupied
        // by preceding content, publish that page before retrying the table.
        if self.rows_fit(backend, &grid, events).is_err() {
            if self.run_count == 0 && self.image_count == 0 {
                return Err(());
            }
            self.emit_page(backend);
            if self.stopped {
                return Ok(());
            }
            self.rows_fit(backend, &grid, events)?;
        }

        if let Some((caption, false)) = caption {
            self.draw_caption(backend, &grid, caption);
        }
        self.advance_y(Y_PAD * 2);
        let mut rows = Rows::new(events);
        let mut header = None;
        let mut first = true;
        let mut next_row = rows.next()?;
        while let Some(row) = next_row {
            next_row = rows.next()?;
            let last = next_row.is_none();
            if self.stopped || self.failed {
                break;
            }
            let before = PageCursor::save(self);
            let starts_header = first && row.heading();
            let mut fits = self.draw_row(backend, &grid, row, first, last).is_ok();
            if fits && starts_header && (before.runs != 0 || self.image_count != 0) {
                if let Some(body) = next_row {
                    let heading = PageCursor::save(self);
                    fits = self.draw_row(backend, &grid, body, false, true).is_ok();
                    heading.restore(self);
                }
            }
            if !fits {
                before.restore(self);
                if self.run_count > 0 || self.image_count > 0 {
                    self.emit_page(backend);
                } else {
                    self.y = self.params.top;
                }
                if self.stopped {
                    break;
                }
                let empty = PageCursor::save(self);
                if let Some(heading) = header {
                    let repeated = self.draw_row(backend, &grid, heading, true, false).is_ok();
                    self.chars = empty.chars;
                    self.page_chars = empty.chars;
                    if !repeated || self.draw_row(backend, &grid, row, false, last).is_err() {
                        empty.restore(self);
                        if self.draw_row(backend, &grid, row, true, last).is_err() {
                            self.failed = true;
                            break;
                        }
                    }
                } else if self.draw_row(backend, &grid, row, true, last).is_err() {
                    self.failed = true;
                    break;
                }
            }
            if starts_header && self.chars != before.chars {
                header = Some(row);
            }
            first = false;
        }
        if !self.stopped && !self.failed {
            if let Some((caption, true)) = caption {
                self.draw_caption(backend, &grid, caption);
            }
        }
        self.advance_y(Y_PAD * 2);
        self.latch(b"", CssDecl::default(), true);
        Ok(())
    }

    #[inline(never)]
    fn rows_fit(
        &mut self,
        backend: &mut dyn Backend,
        grid: &Grid<'_>,
        events: &[u8],
    ) -> Result<(), ()> {
        let page = PageCursor::save(self);
        let mut rows = Rows::new(events);
        while let Some(row) = rows.next()? {
            self.y = self.params.top;
            let result = self.draw_row(backend, grid, row, true, true);
            page.restore(self);
            result?;
        }
        Ok(())
    }

    fn draw_caption(&mut self, backend: &mut dyn Backend, grid: &Grid<'_>, caption: Item<'_>) {
        let decl = self.table_decl(Tag::CAPTION, caption.attrs, grid.table);
        self.push(decl);
        self.latch(b"caption", decl, false);
        self.table_caption = true;
        self.replay(backend, caption.body);
        self.flush(backend);
        self.table_caption = false;
        self.pop();
    }

    #[inline(never)]
    fn draw_row(
        &mut self,
        backend: &mut dyn Backend,
        grid: &Grid<'_>,
        row: Row<'_>,
        top: bool,
        last: bool,
    ) -> Result<(), ()> {
        let params = self.params;
        self.params.base_size = grid.font_size;
        let y = self.y;
        let start_chars = self.chars;
        let mut x = grid.left;
        let mut bottom = y;
        let mut col = 0;
        let mut used = 0;
        let mut placements = [CellPlacement::default(); COLS];
        let mut events = row.item.body;
        self.probing_row = true;
        let row_decl = self.push_row(grid, row);
        let result = (|| {
            while let Some(cell) = item(&mut events)? {
                let n = span(cell)?;
                let width = grid.widths[col..col + n].iter().sum::<i16>();
                self.params.left = x + grid.padding;
                self.params.right = params.width - x - width + grid.padding;
                self.y = y.saturating_add(Y_PAD);
                let first_run = self.run_count;
                let decl = self.cell_text(backend, grid, cell);
                if decl.is_ok() {
                    self.flush(backend);
                }
                self.pop();
                let decl = decl?;
                if self.failed {
                    return Err(());
                }
                bottom = bottom.max(self.y);
                placements[used] = CellPlacement {
                    x,
                    width,
                    end_y: self.y,
                    first_run,
                    border: decl.table_border(),
                    align: decl.table_vertical(),
                };
                x += width;
                used += 1;
                col += n;
            }
            if self.chars == start_chars {
                self.y = y;
                return Ok(());
            }
            let bottom = bottom.saturating_add(Y_PAD);
            if bottom >= params.height - params.bottom
                || !row_decl.accepts_table_role(css::TableRole::Row)
            {
                return Err(());
            }
            let outer = grid.decl.table_border();
            let mut end = self.run_count;
            for (i, cell) in placements[..used].iter().enumerate().rev() {
                let free = bottom - Y_PAD - cell.end_y;
                let dy = match cell.align {
                    2 => free / 2,
                    3 => free,
                    _ => 0,
                };
                for run in &mut self.storage.runs[cell.first_run..end] {
                    run.baseline += dy;
                }
                end = cell.first_run;
                let mut border = cell.border;
                if i == 0 {
                    border |= outer & css::BORDER_LEFT;
                } else if placements[i - 1].border & css::BORDER_RIGHT != 0 {
                    border &= !css::BORDER_LEFT;
                }
                if i + 1 == used {
                    border |= outer & css::BORDER_RIGHT;
                }
                self.borders(border, cell.x, y, cell.width, bottom - y)?;
            }
            let edges = if top { outer & css::BORDER_TOP } else { 0 }
                | if last { outer & css::BORDER_BOTTOM } else { 0 };
            self.borders(
                edges | row_decl.table_border(),
                grid.left,
                y,
                x - grid.left,
                bottom - y,
            )?;
            self.y = bottom;
            Ok(())
        })();
        self.pop_row(row);
        self.params = params;
        self.probing_row = false;
        self.latch(b"", CssDecl::default(), true);
        result
    }

    fn borders(&mut self, mask: u8, x: i16, y: i16, w: i16, h: i16) -> Result<(), ()> {
        for (side, x, y, len, flags) in [
            (css::BORDER_TOP, x, y, w + 1, RULE_HORIZONTAL),
            (css::BORDER_BOTTOM, x, y + h, w + 1, RULE_HORIZONTAL),
            (css::BORDER_LEFT, x, y, h + 1, RULE_VERTICAL),
            (css::BORDER_RIGHT, x + w, y, h + 1, RULE_VERTICAL),
        ] {
            if mask & side != 0 {
                *self.storage.runs.get_mut(self.run_count).ok_or(())? = Run {
                    text: Bytes::default(),
                    x,
                    baseline: y,
                    size: len as u16,
                    flags,
                };
                self.run_count += 1;
            }
        }
        Ok(())
    }
}
