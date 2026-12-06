use super::{class_hashes, simple_selector, trim, CssRule, CssStylesheet, FirstLetter};

pub fn first_letter_selector(selector: &[u8]) -> Option<(u32, u32)> {
    let base = trim(selector).strip_suffix(b"::first-letter")?;
    if base != b"p" {
        let class = base.strip_prefix(b"p.")?;
        let first = class.strip_prefix(b"-").unwrap_or(class).first()?;
        if !(first.is_ascii_alphabetic() || matches!(first, b'-' | b'_'))
            || !class.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return None;
        }
    }
    simple_selector(base)
}

pub(super) fn rule(selector: &[u8], declarations: &[u8]) -> Option<CssRule> {
    let (elem_hash, class_hash) = first_letter_selector(selector)?;
    let mut first_letter = FirstLetter::InFlow;
    for part in declarations.split(|&b| b == b';').map(trim).filter(|p| !p.is_empty()) {
        let Some(colon) = part.iter().position(|&b| b == b':') else {
            first_letter = FirstLetter::InFlow;
            break;
        };
        if !trim(&part[..colon]).eq_ignore_ascii_case(b"initial-letter") {
            first_letter = FirstLetter::InFlow;
            break;
        }
        first_letter = if trim(&part[colon + 1..]) == b"2" {
            FirstLetter::TwoLines
        } else {
            FirstLetter::InFlow
        };
    }
    Some(CssRule { elem_hash, class_hash, first_letter, ..CssRule::default() })
}

pub(crate) fn drop_cap_for<'a>(
    sheets: impl IntoIterator<Item = CssStylesheet<'a>>,
    classes: Option<&[u8]>,
) -> bool {
    let mut hashes = [0; 8];
    let count = class_hashes(classes, &mut hashes);
    let mut best = (false, FirstLetter::None);
    for sheet in sheets {
        for rule in sheet.rules {
            if rule.first_letter == FirstLetter::None {
                continue;
            }
            let specific = rule.class_hash != 0;
            if (!best.0 || specific) && (!specific || hashes[..count].contains(&rule.class_hash)) {
                best = (specific, rule.first_letter);
            }
        }
    }
    best.1 == FirstLetter::TwoLines
}
