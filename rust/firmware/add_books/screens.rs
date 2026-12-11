// SPDX-License-Identifier: MIT
use core::fmt::Write;
use newt_core::{add_books::{Outcome, SummaryGroup, summary_active, summary_overflow}, frame::Frame};
use newt_device_ui::{UiCanvas, device_copy::*};
use newt_system_ui::{SYSTEM_BODY_TOP, SYSTEM_CARD, SYSTEM_CONTENT_LEFT as LEFT, SYSTEM_CONTENT_WIDTH as WIDTH, SystemBar, SystemButtons, SystemPage};
use super::{Attempt, ORIGIN};
use newt_native_io::add_books_network::Join;

const CARD_BOTTOM: i32 = SYSTEM_CARD.y + SYSTEM_CARD.height;
const UNSURE: &[u8] = b"Couldn't confirm the save. You can retry.";

pub fn reason(outcome: Outcome) -> &'static [u8] {
    match outcome {
        Outcome::DifferentCopy => b"A different copy is already on your Newt. Rename it and send it again.",
        Outcome::Full => b"There isn't enough space to add this book.",
        Outcome::BadName => b"Newt can't use this file name.",
        Outcome::BadSize => b"This EPUB is empty or too large.",
        Outcome::InvalidEpub => b"Newt can't open this EPUB.",
        Outcome::Interrupted => b"This send didn't finish.",
        Outcome::NotConfirmed => UNSURE,
        _ => b"",
    }
}

fn title(attempt: &Attempt) -> &[u8] {
    let name = attempt.name();
    if attempt.outcome() == Some(Outcome::InvalidEpub) { return name; }
    name.strip_suffix(b".epub").or_else(|| name.strip_suffix(b".EPUB")).unwrap_or(name)
}

pub fn join(frame: &mut Frame, bar: &SystemBar, join: &Join, added: usize) {
    let buttons = SystemButtons::back_only(b"Done");
    let mut page = SystemPage::new(Some(frame), bar, buttons, Some(b"Add books"));
    let c = page.canvas();
    c.paragraph(LEFT, SYSTEM_BODY_TOP - 2, Some(b"On your phone or computer, join this Wi-Fi network:"), 21, WIDTH, SYSTEM_BODY_TOP + 65);
    c.text(LEFT, SYSTEM_BODY_TOP + 68, Some(&join.ssid), 32, true, WIDTH, true);

    // Nayuki packs modules in row order behind the size byte.
    for y in 0..33 {
        for x in 0..33 {
            let bit = y * 33 + x;
            if join.qr[1 + bit / 8] & (1 << (bit % 8)) != 0 {
                c.rect(LEFT + (x as i32 + 4) * 5, SYSTEM_BODY_TOP + 108 + (y as i32 + 4) * 5, 5, 5, true);
            }
        }
    }
    c.paragraph(LEFT + 215, SYSTEM_BODY_TOP + 150, Some(b"Scan it with your phone's camera to join."), 21, WIDTH - 215, SYSTEM_BODY_TOP + 246);
    c.paragraph(LEFT + 215, SYSTEM_BODY_TOP + 252, Some(b"One device at a time."), 18, WIDTH - 215, SYSTEM_BODY_TOP + 309);
    c.text(LEFT, SYSTEM_BODY_TOP + 321, Some(b"Or type this password:"), 21, false, WIDTH, true);
    c.text(LEFT, SYSTEM_BODY_TOP + 359, Some(&join.password), 32, true, WIDTH, true);
    c.text(LEFT, SYSTEM_BODY_TOP + 399, Some(b"Letters only, no spaces."), 21, false, WIDTH, true);
    c.text(LEFT, CARD_BOTTOM - 130, Some(b"Then open this in a browser:"), 21, false, WIDTH, true);
    c.text(LEFT, CARD_BOTTOM - 92, Some(ORIGIN), 28, true, WIDTH, true);
    if added == 0 {
        c.paragraph(LEFT, CARD_BOTTOM - 53, Some(b"Your phone may say this network has no internet. Stay on it."), 18, WIDTH, CARD_BOTTOM);
    } else {
        let mut bytes = [0; 24];
        let mut line = crate::serial_console::Row::new(&mut bytes);
        let _ = write!(line, "Added so far: {added}");
        c.text(LEFT, CARD_BOTTOM - 44, Some(&line.bytes[..line.length]), 21, true, WIDTH, true);
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Receiving { Book, ConfirmStop }

pub fn receiving(frame: &mut Frame, bar: &SystemBar, attempt: &Attempt,
    position: usize, total: usize, added: usize, state: Receiving,
) {
    let confirm = state == Receiving::ConfirmStop;
    let buttons = SystemButtons::back_confirm(
        if confirm { b"Back" } else { b"Stop" },
        confirm.then_some(b"Stop"),
    );
    let mut page = SystemPage::new(Some(frame), bar, buttons, Some(b"Add books"));
    let c = page.canvas();
    let name = title(attempt);
    let mut bytes = [0; 180];
    let mut line = crate::serial_console::Row::new(&mut bytes);
    if confirm {
        c.paragraph(LEFT, SYSTEM_BODY_TOP + 1, Some(b"Stop now? Books already added stay."), 28, WIDTH, SYSTEM_BODY_TOP + 154);
        let _ = write!(line, "Newt will show what happened to {}.", core::str::from_utf8(name).unwrap_or(""));
        c.paragraph(LEFT, SYSTEM_BODY_TOP + 178, Some(&line.bytes[..line.length]), 24, WIDTH, CARD_BOTTOM - 123);
    } else {
        let _ = write!(line, "Receiving {position} of {total}");
        c.text(LEFT, SYSTEM_BODY_TOP + 2, Some(&line.bytes[..line.length]), 28, true, WIDTH, true);
        c.outline(LEFT, SYSTEM_BODY_TOP + 61, WIDTH, 14);
        let finished = ((position - 1) * (WIDTH - 2) as usize / total) as i32;
        c.rect(LEFT + 1, SYSTEM_BODY_TOP + 62, finished, 12, true);
        c.paragraph(LEFT, SYSTEM_BODY_TOP + 111, Some(name), 26, WIDTH, SYSTEM_BODY_TOP + 237);
        line.length = 0;
        let _ = write!(line, "Added so far: {added}");
        c.text(LEFT, SYSTEM_BODY_TOP + 257, Some(&line.bytes[..line.length]), 21, true, WIDTH, true);
        keep_powered(c);
    }
}

fn keep_powered(c: &mut UiCanvas<'_>) {
    let line = named_copy!(KEEP_POWERED, DEVICE_SHORT_NAME).as_bytes();
    c.paragraph(LEFT, SYSTEM_BODY_TOP + 406, Some(line), 21, WIDTH, SYSTEM_BODY_TOP + 559);
}

pub fn finishing(frame: &mut Frame, bar: &SystemBar, attempt: &Attempt) {
    let mut page = SystemPage::new(Some(frame), bar, SystemButtons::none(), Some(b"Add books"));
    let c = page.canvas();
    let mut bytes = [0; 128];
    let mut line = crate::serial_console::Row::new(&mut bytes);
    let _ = write!(line, "Finishing {}…", core::str::from_utf8(title(attempt)).unwrap_or(""));
    c.paragraph(LEFT, SYSTEM_BODY_TOP + 2, Some(&line.bytes[..line.length]), 28, WIDTH, SYSTEM_BODY_TOP + 204);
    keep_powered(c);
}

pub fn results(frame: &mut Frame, bar: &SystemBar, attempts: &[Attempt], idle: bool, failed: bool) {
    let buttons = if failed { SystemButtons::none() } else { SystemButtons::confirm_only(b"Books") };
    let mut page = SystemPage::new(Some(frame), bar, buttons, Some(b"Add books"));
    let c = page.canvas();
    let mut y = SYSTEM_BODY_TOP + 2;
    let attempts = &attempts[..attempts.len().min(32)];
    let mut active = 0u32;
    let mut counts = [0usize; 4];
    let mut remaining_groups = 0usize;
    for (index, attempt) in attempts.iter().enumerate() {
        if summary_active(attempts, index, Attempt::name, Attempt::outcome) {
            if let Some(outcome) = attempt.outcome() {
                active |= 1 << index;
                let slot = &mut counts[SummaryGroup::of(outcome) as usize];
                if *slot == 0 { remaining_groups += 1; }
                *slot += 1;
            }
        }
    }
    if failed {
        c.text(LEFT, y, Some(b"Not started"), 28, true, WIDTH, true);
        c.paragraph(LEFT, y + 55, Some(b"Newt couldn't open its Wi-Fi network. Nothing changed."), 24, WIDTH, SYSTEM_BODY_TOP + 266);
    } else if remaining_groups == 0 {
        c.text(LEFT, y, Some(b"No books were added."), 28, true, WIDTH, true);
        if idle { c.paragraph(LEFT, y + 55, Some(b"Add books closed after 10 minutes with nothing sent."), 24, WIDTH, SYSTEM_BODY_TOP + 266); }
    } else {
        let mut bytes = [0; 200];
        for (slot, &heading) in ["Added", "Already on your Newt", "Not confirmed", "Not added"].iter().enumerate() {
            let count = counts[slot];
            if count == 0 { continue; }
            remaining_groups -= 1;
            let y_limit = CARD_BOTTOM - 58 - (remaining_groups as i32) * 110;
            let mut line = crate::serial_console::Row::new(&mut bytes);
            let _ = write!(line, "{heading} {count}");
            c.text(LEFT, y, Some(&line.bytes[..line.length]), 24, true, WIDTH, true);
            y += 35;
            let mut group_shown = 0;
            for (index, attempt) in attempts.iter().enumerate() {
                if group_shown >= 6 { break; }
                if active & (1 << index) == 0 { continue; }
                let Some(outcome) = attempt.outcome() else { continue; };
                if SummaryGroup::of(outcome) as usize != slot { continue; }
                let reserve_more = if group_shown + 1 < count { 26 } else { 0 };
                let name = title(attempt);
                let detail = reason(outcome);
                if detail.is_empty() {
                    if y + 30 + reserve_more > y_limit { break; }
                    c.text(LEFT, y, Some(name), 21, false, WIDTH, true);
                    y += 30;
                } else {
                    if y + 52 + reserve_more > y_limit { break; }
                    let mut line = crate::serial_console::Row::new(&mut bytes);
                    let _ = write!(line, "{}: {}", core::str::from_utf8(name).unwrap_or(""),
                        core::str::from_utf8(detail).unwrap_or(""));
                    let next_y = c.fixed_complete_paragraph(
                        LEFT, y, Some(&line.bytes[..line.length]), 18, WIDTH, y_limit - reserve_more,
                    );
                    if next_y < 0 { break; }
                    y = next_y + 4;
                }
                group_shown += 1;
            }
            let more = summary_overflow(count, group_shown);
            if more != 0 {
                let mut line = crate::serial_console::Row::new(&mut bytes);
                let _ = write!(line, "and {more} more");
                c.text(LEFT, y, Some(&line.bytes[..line.length]), 18, false, WIDTH, true);
                y += 26;
            }
            y += 12;
        }
    }
    let has_failures = counts[SummaryGroup::NotConfirmed as usize] != 0
        || counts[SummaryGroup::NotAdded as usize] != 0;
    if !has_failures {
        c.text(LEFT, CARD_BOTTOM - 43, Some(b"Newt restarts to Books."), 21, false, WIDTH, true);
    }
}
