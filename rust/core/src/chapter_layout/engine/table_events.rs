// SPDX-License-Identifier: MIT
//! Compact SAX journal used only while probing a possible table.
use super::StartAttrs;

pub const BYTES: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Tag(u8);

const NAMES: &[&[u8]] = &[
    b"table", b"thead", b"tbody", b"tfoot", b"tr", b"td", b"th", b"caption", b"p", b"br", b"abbr",
    b"span", b"i", b"em", b"b", b"strong", b"small", b"big", b"sup", b"sub", b"u", b"ins", b"cite",
];

impl Tag {
    pub(super) const TABLE: Self = Self(1);
    pub(super) const THEAD: Self = Self(2);
    pub(super) const TBODY: Self = Self(3);
    pub(super) const TFOOT: Self = Self(4);
    pub(super) const TR: Self = Self(5);
    pub(super) const TD: Self = Self(6);
    pub(super) const TH: Self = Self(7);
    pub(super) const CAPTION: Self = Self(8);
    pub(super) const P: Self = Self(9);

    pub(super) fn of(name: &[u8]) -> Option<Self> {
        NAMES
            .iter()
            .position(|&n| n == name)
            .map(|n| Self(n as u8 + 1))
    }

    pub(super) fn name(self) -> &'static [u8] {
        NAMES[usize::from(self.0 - 1)]
    }

    pub(super) fn inline(self) -> bool {
        self.0 > Self::P.0
    }
}

#[repr(u8)]
#[derive(Clone, Copy)]
pub(super) enum Attribute {
    Class,
    Style,
    Scope,
    Colspan,
    Rowspan,
}

#[derive(Clone, Copy)]
pub(super) struct Attrs<'a> {
    mask: u8,
    bytes: &'a [u8],
}

impl<'a> Attrs<'a> {
    pub(super) fn get(self, field: Attribute) -> Option<&'a [u8]> {
        let bit = 1 << field as u8;
        if self.mask & bit == 0 {
            return None;
        }
        let mut bytes = self.bytes;
        for _ in 0..(self.mask & (bit - 1)).count_ones() {
            bytes = &bytes[1 + usize::from(bytes[0])..];
        }
        Some(&bytes[1..1 + usize::from(bytes[0])])
    }
}

pub(super) enum Event<'a> {
    Start(Tag, Attrs<'a>),
    End(Tag),
    Text(&'a [u8]),
}

pub(super) fn start(dst: &mut [u8], tag: Tag, attrs: StartAttrs<'_>) -> Option<usize> {
    if attrs.id.is_some() || attrs.href.is_some() || attrs.src.is_some() || attrs.alt.is_some() {
        return None;
    }
    let fields = [
        attrs.class,
        attrs.inline,
        attrs.scope,
        attrs.colspan,
        attrs.rowspan,
    ];
    let [kind, mask, rest @ ..] = dst else {
        return None;
    };
    *kind = tag.0;
    *mask = 0;
    let mut used = 0;
    for (index, field) in fields.into_iter().enumerate() {
        let Some(field) = field else { continue };
        let len = u8::try_from(field.len()).ok()?;
        *rest.get_mut(used)? = len;
        rest.get_mut(used + 1..used + 1 + field.len())?
            .copy_from_slice(field);
        used += 1 + field.len();
        *mask |= 1 << index;
    }
    Some(used + 2)
}

pub(super) fn end(dst: &mut [u8], tag: Tag) -> Option<usize> {
    *dst.first_mut()? = tag.0 | 0x80;
    Some(1)
}

pub(super) fn text(dst: &mut [u8], bytes: &[u8]) -> Option<usize> {
    // The paragraph engine collapses ASCII whitespace. Indentation costs one byte.
    if bytes
        .iter()
        .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    {
        *dst.first_mut()? = 0x80;
        return Some(1);
    }
    let len = u16::try_from(bytes.len()).ok()?;
    let [kind, lo, hi, rest @ ..] = dst else {
        return None;
    };
    *kind = 0;
    [*lo, *hi] = len.to_le_bytes();
    rest.get_mut(..bytes.len())?.copy_from_slice(bytes);
    Some(bytes.len() + 3)
}

/// Only successfully written packets enter the journal.
pub(super) fn next<'a>(src: &mut &'a [u8]) -> Option<Event<'a>> {
    let (&kind, rest) = src.split_first()?;
    *src = rest;
    match kind {
        0 => {
            let len = u16::from_le_bytes([rest[0], rest[1]]) as usize;
            let (text, tail) = rest[2..].split_at(len);
            *src = tail;
            Some(Event::Text(text))
        }
        0x80 => Some(Event::Text(b" ")),
        0x81.. => Some(Event::End(Tag(kind & 0x7f))),
        _ => {
            let mask = rest[0];
            let mut tail = &rest[1..];
            for _ in 0..mask.count_ones() {
                tail = &tail[1 + usize::from(tail[0])..];
            }
            *src = tail;
            Some(Event::Start(
                Tag(kind),
                Attrs {
                    mask,
                    bytes: &rest[1..rest.len() - tail.len()],
                },
            ))
        }
    }
}
