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

#[derive(Clone, Copy)]
pub(super) enum Event<'a> {
    Start(Tag, StartAttrs<'a>),
    End(Tag),
    Text(&'a [u8]),
}

impl Event<'_> {
    pub(super) fn write(self, dst: &mut [u8]) -> Option<usize> {
        match self {
            Self::Start(tag, attrs) => {
                if attrs.id.is_some()
                    || attrs.href.is_some()
                    || attrs.src.is_some()
                    || attrs.alt.is_some()
                {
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
            Self::End(tag) => {
                *dst.first_mut()? = tag.0 | 0x80;
                Some(1)
            }
            Self::Text(bytes) => {
                // Any run of ASCII whitespace has the same effect in the
                // paragraph engine. In particular indentation costs one byte.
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
        }
    }
}

/// All packets are written atomically by advancing the journal length only
/// after write succeeds. These slices originate exclusively from that journal.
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
            *src = &rest[1..];
            let mut field = |index: u8| {
                if mask & (1u8 << index) == 0u8 {
                    return None;
                }
                let (head, rest) = src[1..].split_at(usize::from(src[0]));
                *src = rest;
                Some(head)
            };
            Some(Event::Start(
                Tag(kind),
                StartAttrs {
                    class: field(0),
                    inline: field(1),
                    scope: field(2),
                    colspan: field(3),
                    rowspan: field(4),
                    ..StartAttrs::default()
                },
            ))
        }
    }
}
