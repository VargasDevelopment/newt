use super::*;

pub(super) const ROWS: usize = 2;

#[derive(Clone, Copy)]
pub(super) struct Initial {
    pub body_start: usize,
    pub inset: i16,
    pen: i16,
    size: u16,
    baseline_offset: i16,
}

impl EngineState<'_> {
    #[inline(never)]
    pub(super) fn latch_initial(&mut self, class: Option<&[u8]>) {
        if self.linear_tables == 0 && !self.probing_row && !self.table_caption {
            self.paragraph.drop_cap = css::drop_cap_for(
                self.params.stylesheet.into_iter().chain(core::iter::once(self.chapter_css.finish())),
                class,
            );
        }
    }

    fn initial(&self, font: &mut dyn Font, size: u16, lh: i16) -> Option<Initial> {
        if self.continued || self.rtl || self.params.focus
            || !matches!(self.paragraph.align, TextAlign::Left | TextAlign::Justify)
            || i32::from(lh) * ROWS as i32 > i32::from(self.params.height)
                - i32::from(self.params.top) - i32::from(self.params.bottom)
        {
            return None;
        }
        let span = self.storage.spans[0];
        if span.flags != 0 || span.link != 0 || span.margin != 0 || span.size != self.paragraph.size {
            return None;
        }
        let text = &self.storage.text[..self.len];
        let (&letter, rest) = text.split_first()?;
        // Accept simple Latin word starts. Marks, punctuation and unsupported
        // scripts stay together in the ordinary shaping path.
        let body_start = 1 + usize::from(rest.first() == Some(&b' '));
        if !letter.is_ascii_uppercase() || !text.get(body_start).is_some_and(u8::is_ascii_alphabetic) {
            return None;
        }
        let (cap_height, _) = font.ink_extents(u32::from(b'A'), size, 0)?;
        let ascent = font.ascent(size);
        let target = lh.checked_add(cap_height)?;
        let glyph = font.drop_cap(letter, target)?;
        let inset = glyph.width.checked_add(i16::try_from(size / 4).ok()?.max(1))?;
        if self.initial_measure() - i32::from(inset) < 2 * i32::from(size) {
            return None;
        }
        let baseline_offset = ascent.checked_add(lh)?.checked_sub(glyph.below)?;
        if baseline_offset < glyph.above {
            return None;
        }
        Some(Initial { body_start, inset, size: glyph.size, pen: -glyph.left, baseline_offset })
    }

    fn initial_measure(&self) -> i32 {
        i32::from(self.params.width) - i32::from(self.params.left)
            - i32::from(self.params.right) - i32::from(self.paragraph.indent)
    }

    fn initial_lines_fit(&self, cap: Initial) -> bool {
        self.line_count >= ROWS && self.line_count < self.storage.lines.len()
            && self.storage.lines[..ROWS].iter().all(|line| {
                line.start < line.end && line.width > 0
                    && line.width <= self.initial_measure() - i32::from(cap.inset)
            })
    }

    #[inline(never)]
    pub(super) fn try_place_initial(
        &mut self, backend: &mut dyn Backend, size: u16, lh: i16,
    ) -> bool {
        let Some(cap) = self.initial(backend, size, lh) else { return false };
        self.wrap_lines(backend, false, Some(cap));
        if !self.initial_lines_fit(cap) {
            return false;
        }
        let take_rows = |engine: &Self| {
            let available = engine.page_space().max(0) as usize / lh as usize;
            engine.lines_to_take(available, engine.line_count)
        };
        let mut take = take_rows(self);
        if (take < ROWS || (take < self.line_count && take < usize::from(self.params.orphan)))
            && (self.run_count > 0 || self.image_count > 0)
        {
            self.emit_page(backend);
            if self.failed || self.stopped {
                // The sink stopped on the preceding page; no fallback wrap is needed.
                return true;
            }
            take = take_rows(self);
        }
        if take < ROWS || !self.place_initial(backend, cap, size, lh) {
            return false;
        }
        if self.line_count > ROWS && take == ROWS {
            self.emit_page(backend);
        }
        true
    }

    #[inline(never)]
    fn place_initial(
        &mut self, backend: &mut dyn Backend, cap: Initial, size: u16, lh: i16,
    ) -> bool {
        if self.run_count == self.storage.runs.len() {
            return false;
        }
        let start = (self.run_count, self.link_count, self.pool_len, self.y, self.page_chars);
        let Some(text) = copy_page_bytes(
            self.storage.page, &mut self.pool_len, &self.storage.text[..1],
        ) else {
            return false;
        };
        if self.run_count == 0 && !(self.params.picture_notes && self.image_count > 0) {
            self.page_chars = self.chars;
        }
        let indent = self.paragraph.indent;
        self.storage.runs[self.run_count] = Run {
            text,
            x: self.params.left + indent + cap.pen,
            baseline: self.y + cap.baseline_offset,
            size: cap.size,
            flags: DROP_CAP,
        };
        self.run_count += 1;
        self.paragraph.indent += cap.inset;
        // The speculative pair keeps a smaller segment bank than the
        // ordinary placement path to leave room for the rollback state.
        let mut segments = [Segment::default(); MAX_SEGMENTS / 2];
        let placed = (0..ROWS).all(|row| {
            let before = self.run_count;
            matches!(
                self.place_line_with(backend, self.storage.lines[row], size, lh, false, false, &mut segments),
                LinePlacement::Placed(None)
            ) && self.run_count > before
        });
        self.paragraph.indent = indent;
        // Neither row can be published without the other. Discard the
        // tentative cap, runs, links and bytes before wrapping in flow.
        if !placed {
            (self.run_count, self.link_count, self.pool_len, self.y, self.page_chars) = start;
        }
        placed
    }
}
