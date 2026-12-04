// SPDX-License-Identifier: MIT
use core::fmt::Write;
use newt_core::{add_books::Outcome, frame::Frame};
use newt_system_ui::{SystemBar, SystemButtons, SystemPage};
use super::{Attempt, ORIGIN};
use newt_native_io::add_books_network::Join;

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
    let buttons = SystemButtons { back: Some(b"Done"), ..SystemButtons::default() };
    let mut page = SystemPage::new(Some(frame), bar, buttons, Some(b"Add books"));
    let c = page.canvas();
    c.paragraph(50, 144, Some(b"On your phone or computer, join this Wi-Fi network:"), 21, 428, 211);
    c.text(50, 214, Some(&join.ssid), 32, true, 428, true);

    // Nayuki packs modules in row order behind the size byte.
    for y in 0..33 {
        for x in 0..33 {
            let bit = y * 33 + x;
            if join.qr[1 + bit / 8] & (1 << (bit % 8)) != 0 {
                c.rect(50 + (x as i32 + 4) * 5, 254 + (y as i32 + 4) * 5, 5, 5, true);
            }
        }
    }
    c.paragraph(265, 296, Some(b"Scan it with your phone's camera to join."), 21, 213, 445);
    c.text(50, 467, Some(b"Or type this password:"), 21, false, 428, true);
    c.text(50, 505, Some(&join.password), 32, true, 428, true);
    c.text(50, 545, Some(b"Letters only, no spaces."), 21, false, 428, true);
    c.text(50, 588, Some(b"Then open this in a browser:"), 21, false, 428, true);
    c.text(50, 626, Some(ORIGIN), 28, true, 428, true);
    if added == 0 {
        c.paragraph(50, 665, Some(b"Your phone may say this network has no internet. Stay on it."), 18, 428, 718);
    } else {
        let mut bytes = [0; 24];
        let mut line = crate::serial_console::Row::new(&mut bytes);
        let _ = write!(line, "Added so far: {added}");
        c.text(50, 674, Some(&line.bytes[..line.length]), 21, true, 428, true);
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Receiving { Book, ConfirmStop }

pub fn receiving(frame: &mut Frame, bar: &SystemBar, attempt: &Attempt,
    position: usize, total: usize, added: usize, state: Receiving,
) {
    let confirm = state == Receiving::ConfirmStop;
    let buttons = SystemButtons {
        back: Some(if confirm { b"Back" } else { b"Stop" }),
        confirm: confirm.then_some(b"Stop"),
        ..SystemButtons::default()
    };
    let mut page = SystemPage::new(Some(frame), bar, buttons, Some(b"Add books"));
    let c = page.canvas();
    let name = title(attempt);
    let mut bytes = [0; 180];
    let mut line = crate::serial_console::Row::new(&mut bytes);
    if confirm {
        c.paragraph(50, 147, Some(b"Stop now? Books already added stay."), 28, 428, 300);
        let _ = write!(line, "Newt will show what happened to {}.", core::str::from_utf8(name).unwrap_or(""));
        c.paragraph(50, 324, Some(&line.bytes[..line.length]), 24, 428, 595);
    } else {
        let _ = write!(line, "Receiving {position} of {total}");
        c.text(50, 148, Some(&line.bytes[..line.length]), 28, true, 428, true);
        c.outline(50, 207, 428, 14);
        let finished = ((position - 1) * 426 / total) as i32;
        c.rect(51, 208, finished, 12, true);
        c.paragraph(50, 257, Some(name), 26, 428, 383);
        line.length = 0;
        let _ = write!(line, "Added so far: {added}");
        c.text(50, 403, Some(&line.bytes[..line.length]), 21, true, 428, true);
        c.paragraph(50, 552, Some(b"Do not turn off the X3 or remove the card."), 21, 428, 705);
    }
}

pub fn finishing(frame: &mut Frame, bar: &SystemBar, attempt: &Attempt) {
    let mut page = SystemPage::new(Some(frame), bar, SystemButtons::default(), Some(b"Add books"));
    let c = page.canvas();
    let mut bytes = [0; 128];
    let mut line = crate::serial_console::Row::new(&mut bytes);
    let _ = write!(line, "Finishing {}…", core::str::from_utf8(title(attempt)).unwrap_or(""));
    c.paragraph(50, 148, Some(&line.bytes[..line.length]), 28, 428, 350);
    c.paragraph(50, 552, Some(b"Do not turn off the X3 or remove the card."), 21, 428, 705);
}

pub fn results(frame: &mut Frame, bar: &SystemBar, attempts: &[Attempt], idle: bool, failed: bool) {
    let buttons = SystemButtons { confirm: Some(b"Books"), ..SystemButtons::default() };
    let mut page = SystemPage::new(Some(frame), bar, buttons, Some(b"Add books"));
    let c = page.canvas();
    let mut y = 148;
    if failed {
        c.text(50, y, Some(b"Not started"), 28, true, 428, true);
        c.paragraph(50, y + 55, Some(b"Newt couldn't open its Wi-Fi network. Nothing changed."), 24, 428, 412);
    } else if attempts.iter().all(|attempt| attempt.result.is_none()) {
        c.text(50, y, Some(b"No books were added."), 28, true, 428, true);
        if idle { c.paragraph(50, y + 55, Some(b"Add books closed after 10 minutes with nothing sent."), 24, 428, 412); }
    } else {
        let mut left = 6;
        let mut shown = 0;
        let mut bytes = [0; 200];
        for (group, heading) in [
            (Outcome::Added, "Added"),
            (Outcome::AlreadyOnNewt, "Already on your Newt"),
            (Outcome::NotConfirmed, "Not confirmed"),
            (Outcome::InvalidEpub, "Not added"),
        ] {
            let matches = |attempt: &&Attempt| attempt.outcome().is_some_and(|result|
                result == group || group == Outcome::InvalidEpub
                    && !matches!(result, Outcome::Added | Outcome::AlreadyOnNewt | Outcome::NotConfirmed));
            let count = attempts.iter().filter(matches).count();
            if count == 0 || left == 0 || y > 560 { continue; }
            let mut line = crate::serial_console::Row::new(&mut bytes);
            let _ = write!(line, "{heading} {count}");
            c.text(50, y, Some(&line.bytes[..line.length]), 24, true, 428, true);
            y += 35;
            for attempt in attempts.iter().filter(matches).take(left) {
                if y > 583 { break; }
                let Some(outcome) = attempt.outcome() else { continue; };
                let name = title(attempt);
                let detail = reason(outcome);
                if detail.is_empty() {
                    c.text(50, y, Some(name), 21, false, 428, true);
                    y += 30;
                } else {
                    let mut line = crate::serial_console::Row::new(&mut bytes);
                    let _ = write!(line, "{}: {}", core::str::from_utf8(name).unwrap_or(""),
                        core::str::from_utf8(detail).unwrap_or(""));
                    y = c.fixed_complete_paragraph(50, y, Some(&line.bytes[..line.length]), 18, 428, 613).max(y + 25) + 8;
                }
                shown += 1;
                left -= 1;
            }
            y += 14;
        }
        let more = attempts.iter().filter(|attempt| attempt.result.is_some()).count() - shown;
        if more != 0 {
            let mut line = crate::serial_console::Row::new(&mut bytes);
            let _ = write!(line, "and {more} more");
            c.text(50, y.min(630), Some(&line.bytes[..line.length]), 18, false, 428, true);
        }
    }
    let has_failures = attempts.iter().any(|attempt| attempt.outcome().is_some_and(|outcome|
        !matches!(outcome, Outcome::Added | Outcome::AlreadyOnNewt)));
    if !has_failures {
        c.text(50, 675, Some(b"Newt restarts to Books."), 21, false, 428, true);
    }
}
