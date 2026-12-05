// SPDX-License-Identifier: MIT
//! Small CSS subset used by table boxes. Selector context stays in the rule
//! so a table selector cannot change the legacy terminal-token cascade.
use super::{CssDecl, CssStylesheet, TextAlign, hash, is_space, simple_selector, trim};

pub const BORDER_TOP: u8 = 1;
pub const BORDER_RIGHT: u8 = 2;
pub const BORDER_BOTTOM: u8 = 4;
pub const BORDER_LEFT: u8 = 8;
const BORDER_ALL: u8 = 15;

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum TableRole {
    Table = 1,
    Group,
    Caption,
    Row,
    Cell,
    Other,
}

const ROW_HEADER: u8 = 1;
const IN_TABLE: u8 = 2;
const IN_SECTION_TABLE: u8 = 3;
const SECTION_TABLE: u8 = 4;
const SECTION_TABLE_CLASS: u8 = 5;

#[derive(Clone, Copy, Default)]
pub struct TableScope<'a> {
    pub ancestor: u32,
    pub table_classes: Option<&'a [u8]>,
    pub row_header: bool,
}

fn combine(a: u32, b: u32) -> u32 {
    a.rotate_left(13) ^ b
}

fn table_class(s: &[u8]) -> Option<u32> {
    let (_, class) = simple_selector(s.strip_prefix(b"table")?)?;
    (class != 0).then_some(class)
}

pub fn selector(text: &[u8]) -> Option<(u32, u32, u8)> {
    let mut parts = trim(text).split(|b| is_space(*b)).filter(|p| !p.is_empty());
    let first = parts.next()?;
    let second = parts.next();
    let third = parts.next();
    if parts.next().is_some() {
        return None;
    }
    if second.is_none()
        && matches!(
            first,
            b"th[scope=\"row\"]" | b"th[scope='row']" | b"th[scope=row]"
        )
    {
        return Some((hash(b"th"), 0, ROW_HEADER));
    }
    let second = second?;
    if let Some(id) = first
        .strip_prefix(b"#")
        .filter(|p| !p.is_empty() && !p.contains(&b'.'))
    {
        let class = table_class(second)?;
        return match third {
            None => Some((hash(b"table"), combine(hash(id), class), SECTION_TABLE)),
            Some(b"td") => Some((hash(b"td"), combine(hash(id), class), IN_SECTION_TABLE)),
            Some(t) => {
                let (elem, child_class) = simple_selector(t)?;
                if elem == hash(b"tr") && child_class != 0 {
                    Some((
                        elem,
                        combine(combine(hash(id), class), child_class),
                        SECTION_TABLE_CLASS,
                    ))
                } else {
                    None
                }
            }
        };
    }
    if third.is_none() && matches!(second, b"td" | b"th" | b"tr" | b"caption") {
        let class = if first == b"table" {
            0
        } else {
            table_class(first)?
        };
        return Some((hash(second), class, IN_TABLE));
    }
    None
}

pub(super) fn is_table_box(name: &[u8]) -> bool {
    matches!(
        name,
        b"table" | b"tr" | b"td" | b"th" | b"thead" | b"tbody" | b"tfoot" | b"caption"
    )
}

fn classes(bytes: Option<&[u8]>) -> impl Iterator<Item = u32> + '_ {
    bytes
        .into_iter()
        .flat_map(|v| v.split(|b| is_space(*b)))
        .filter(|v| !v.is_empty())
        .take(8)
        .map(hash)
}

pub fn cascade_table(
    sheet: &CssStylesheet<'_>,
    name: &[u8],
    class: Option<&[u8]>,
    scope: TableScope<'_>,
) -> CssDecl {
    let elem = hash(name);
    let mut out = CssDecl::default();
    for specificity in 0..5 {
        for rule in sheet.rules {
            if rule.elem_hash != 0 && rule.elem_hash != elem {
                continue;
            }
            let key = rule.class_hash;
            let (spec, applies) = match rule.table_scope {
                ROW_HEADER => (2, scope.row_header),
                IN_TABLE => {
                    if key == 0 {
                        (1, true)
                    } else {
                        (2, classes(scope.table_classes).any(|c| c == key))
                    }
                }
                IN_SECTION_TABLE | SECTION_TABLE => (
                    3,
                    classes(scope.table_classes).any(|c| combine(scope.ancestor, c) == key),
                ),
                SECTION_TABLE_CLASS => (
                    4,
                    classes(scope.table_classes).any(|c| {
                        classes(class).any(|own| combine(combine(scope.ancestor, c), own) == key)
                    }),
                ),
                _ if key != 0 => (
                    1 + u8::from(rule.elem_hash != 0),
                    classes(class).any(|c| c == key),
                ),
                _ => (0, true),
            };
            if spec == specificity && applies {
                let mut decl = rule.decl;
                decl.resolve_table_initial();
                out.apply_over(&decl);
            }
        }
    }
    out
}

pub(super) fn apply(d: &mut CssDecl, prop: &[u8], value: &[u8]) {
    let sides = match prop {
        b"border" => BORDER_ALL,
        b"border-top" => BORDER_TOP,
        b"border-right" => BORDER_RIGHT,
        b"border-bottom" => BORDER_BOTTOM,
        b"border-left" => BORDER_LEFT,
        _ => 0,
    };
    if sides != 0 {
        let mut tokens = value.split(|b| is_space(*b));
        let off = tokens
            .clone()
            .any(|v| matches!(v, b"none" | b"hidden" | b"0" | b"0px"));
        let on = tokens.any(|v| matches!(v, b"solid" | b"double" | b"dotted" | b"dashed"));
        if off || on {
            d.table_borders |= sides << 4;
            d.table_borders = (d.table_borders & !sides) | if on && !off { sides } else { 0 };
        }
        return;
    }
    match prop {
        b"width" => {
            // 0 leaves the cascade unchanged, 1 means auto. Input sizes are
            // advisory and resolved against the readable width.
            if value == b"auto" {
                d.table_width = 1;
            } else if let Ok(s) = core::str::from_utf8(value) {
                if let Some(n) = s.strip_suffix('%').and_then(|n| n.parse::<u16>().ok()) {
                    d.table_width = 0x8000 | n.min(100);
                } else if let Some(n) = s.strip_suffix("px").and_then(|n| n.parse::<u16>().ok()) {
                    d.table_width = 2 + n.min(0x7ffd);
                }
            }
        }
        b"text-align" => {
            if value == b"initial" {
                d.table_box |= 4;
            } else {
                d.table_box &= !4;
            }
        }
        b"font-weight" => {
            if value == b"initial" {
                d.table_box |= 8;
            } else {
                d.table_box &= !8;
            }
        }
        b"display" => {
            let role = match value {
                b"table" | b"inline-table" => Some(TableRole::Table),
                b"table-row-group" | b"table-header-group" | b"table-footer-group" => {
                    Some(TableRole::Group)
                }
                b"table-caption" => Some(TableRole::Caption),
                b"table-row" => Some(TableRole::Row),
                b"table-cell" => Some(TableRole::Cell),
                b"block" | b"inline" | b"inline-block" | b"flex" | b"grid" => {
                    Some(TableRole::Other)
                }
                _ => None,
            };
            if let Some(role) = role {
                d.table_box = (d.table_box & 15) | ((role as u8) << 4);
            }
        }
        _ => {}
    }
}

impl CssDecl {
    pub fn table_border(self) -> u8 {
        self.table_borders & BORDER_ALL
    }

    pub fn table_width_px(self, available: i16) -> i16 {
        if self.table_width & 0x8000 != 0 {
            (i32::from(available) * i32::from(self.table_width & 0x7fff) / 100) as i16
        } else {
            (self.table_width.saturating_sub(2) as i16).min(available)
        }
    }

    pub fn table_vertical(self) -> u8 {
        self.table_box & 3
    }

    pub fn accepts_table_role(self, role: TableRole) -> bool {
        self.table_box >> 4 == 0 || self.table_box >> 4 == role as u8
    }

    pub(super) fn apply_table_over(&mut self, over: &Self) {
        let sides = over.table_borders >> 4;
        self.table_borders = (self.table_borders & !sides) | over.table_borders;
        if over.table_width != 0 {
            self.table_width = over.table_width;
        }
        if over.table_box & 0xf0 != 0 {
            self.table_box = (self.table_box & 15) | (over.table_box & 0xf0);
        }
        if over.table_vertical() != 0 {
            self.table_box = (self.table_box & !3) | over.table_vertical();
        }
    }

    pub(crate) fn resolve_table_initial(&mut self) {
        if self.table_box & 4 != 0 {
            self.align = TextAlign::Left;
        }
        if self.table_box & 8 != 0 {
            self.weight_bold = 0;
        }
    }
}
