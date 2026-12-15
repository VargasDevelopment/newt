// SPDX-License-Identifier: MIT
use newt_core::settings_contract::{self as contract, Kind, Setting};

#[derive(Clone, Copy)]
pub enum Target { Orientation, TextSize, Font, SlimBar, Refresh, Zone, Format, Sleep, Holiday }

pub struct WireSetting {
    pub target: Target,
    pub id: &'static str,
    pub name: &'static str,
    choices: &'static [WireChoice],
    switches: bool,
}

#[derive(Clone, Copy)]
struct WireChoice {
    id: &'static [u8],
    value: u8,
}

// Project out the labels and defaults; neither is needed to decode a choice.
const fn choices<const N: usize>(setting: Setting) -> [WireChoice; N] {
    assert!(setting.choices.len() == N);
    let mut out = [WireChoice { id: b"", value: 0 }; N];
    let mut index = 0;
    while index < N {
        let choice = setting.choices[index];
        out[index] = WireChoice { id: choice.id.as_bytes(), value: choice.stored };
        index += 1;
    }
    out
}
// A request may carry the one-choice and switch settings this device offers
// and a computer may set.
const fn on_wire(setting: &Setting) -> bool {
    matches!(setting.kind, Kind::One { .. } | Kind::Switches { .. })
        && contract::supported_here(setting) && contract::set_by_computer(setting)
}
macro_rules! setting {
    ($target:ident, $setting:ident) => {{
        assert!(on_wire(&contract::$setting));
        WireSetting {
            choices: &choices::<{ contract::$setting.choices.len() }>(contract::$setting),
            target: Target::$target,
            id: contract::$setting.id,
            name: contract::$setting.name,
            switches: matches!(contract::$setting.kind, Kind::Switches { .. }),
        }
    }};
}
pub const COUNT: usize = {
    let mut count = 0;
    let mut index = 0;
    while index < contract::SETTINGS.len() {
        if on_wire(&contract::SETTINGS[index]) {
            count += 1;
        }
        index += 1;
    }
    count
};
pub static SETTINGS: [WireSetting; COUNT] = [
    setting!(Orientation, ORIENTATION), setting!(TextSize, TEXT_SIZE), setting!(Font, FONT),
    setting!(SlimBar, SLIM_PROGRESS_BAR), setting!(Refresh, FULL_REFRESH),
    setting!(Zone, TIME_ZONE), setting!(Format, TIME_FORMAT), setting!(Sleep, SLEEP_SCREEN),
    setting!(Holiday, HOLIDAY_OUTFITS),
];
pub const ABSENT: u8 = u8::MAX;
pub const LIMIT: usize = 512;

pub fn decode(bytes: &[u8]) -> Option<[u8; COUNT]> {
    let mut json = Json(core::str::from_utf8(bytes).ok()?.as_bytes());
    let mut setup = false;
    let mut version = false;
    let mut choices = None;
    json.object(|json, key| {
        match key {
            b"newt" if !setup => setup = json.string()? == b"setup",
            b"version" if !version => {
                json.take(b'1')?;
                version = true;
            }
            b"choices" if choices.is_none() => choices = Some(read_choices(json)?),
            b"newt" | b"version" | b"choices" => return None,
            _ => json.skip(4)?,
        }
        if key == b"newt" && !setup { return None; }
        Some(())
    })?;
    (setup && version && json.space().is_empty()).then_some(choices).flatten()
}

fn read_choices(json: &mut Json<'_>) -> Option<[u8; COUNT]> {
    let mut values = [ABSENT; COUNT];
    json.object(|json, id| {
        if let Some(index) = SETTINGS.iter().position(|setting| setting.id.as_bytes() == id) {
            let setting = &SETTINGS[index];
            let value = if setting.switches {
                let mut bits = 0;
                let mut empty = true;
                let mut known = false;
                json.list(b'[', b']', |json| {
                    empty = false;
                    if let Some(bit) = stored(setting, json.string()?) {
                        bits |= bit;
                        known = true;
                    }
                    Some(())
                })?;
                (empty || known).then_some(bits)
            } else {
                stored(setting, json.string()?)
            };
            values[index] = value.unwrap_or(ABSENT);
        } else {
            json.skip(4)?;
        }
        Some(())
    })?;
    Some(values)
}

fn stored(setting: &WireSetting, id: &[u8]) -> Option<u8> {
    setting.choices.iter().find(|choice| choice.id == id).map(|choice| choice.value)
}

struct Json<'a>(&'a [u8]);

impl<'a> Json<'a> {
    fn space(&mut self) -> &'a [u8] {
        while matches!(self.0.first(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.0 = &self.0[1..];
        }
        self.0
    }

    fn take(&mut self, byte: u8) -> Option<()> {
        self.0 = self.space().strip_prefix(&[byte])?;
        Some(())
    }

    fn string(&mut self) -> Option<&'a [u8]> {
        self.take(b'"')?;
        let text = self.0;
        let mut index = 0;
        while let Some(&byte) = text.get(index) {
            match byte {
                b'"' => {
                    self.0 = &text[index + 1..];
                    return Some(&text[..index]);
                }
                0..=31 => return None,
                b'\\' => {
                    index += 1;
                    match *text.get(index)? {
                        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
                        b'u' => {
                            if !text.get(index + 1..index + 5)?.iter().all(u8::is_ascii_hexdigit) {
                                return None;
                            }
                            index += 4;
                        }
                        _ => return None,
                    }
                }
                _ => {}
            }
            index += 1;
        }
        None
    }

    fn object(&mut self, mut member: impl FnMut(&mut Self, &'a [u8]) -> Option<()>) -> Option<()> {
        self.list(b'{', b'}', |json| {
            let key = json.string()?;
            json.take(b':')?;
            member(json, key)
        })
    }

    fn list(&mut self, open: u8, end: u8, mut item: impl FnMut(&mut Self) -> Option<()>) -> Option<()> {
        self.take(open)?;
        if self.take(end).is_some() { return Some(()); }
        loop {
            item(self)?;
            if self.take(end).is_some() { return Some(()); }
            self.take(b',')?;
        }
    }

    // Unknown fields are ignored only when their values are well-formed.
    fn skip(&mut self, depth: u8) -> Option<()> {
        match *self.space().first()? {
            b'"' => { self.string()?; }
            b'{' if depth != 0 => self.object(|json, _| json.skip(depth - 1))?,
            b'[' if depth != 0 => self.list(b'[', b']', |json| json.skip(depth - 1))?,
            b't' => self.0 = self.0.strip_prefix(b"true")?,
            b'f' => self.0 = self.0.strip_prefix(b"false")?,
            b'n' => self.0 = self.0.strip_prefix(b"null")?,
            b'-' | b'0'..=b'9' => self.number()?,
            _ => return None,
        }
        Some(())
    }

    fn number(&mut self) -> Option<()> {
        self.0 = self.0.strip_prefix(b"-").unwrap_or(self.0);
        if let Some(rest) = self.0.strip_prefix(b"0") { self.0 = rest; }
        else { self.digits()?; }
        if let Some(rest) = self.0.strip_prefix(b".") {
            self.0 = rest;
            self.digits()?;
        }
        if matches!(self.0.first(), Some(b'e' | b'E')) {
            self.0 = &self.0[1..];
            if matches!(self.0.first(), Some(b'+' | b'-')) { self.0 = &self.0[1..]; }
            self.digits()?;
        }
        Some(())
    }

    fn digits(&mut self) -> Option<()> {
        let end = self.0.iter().take_while(|byte| byte.is_ascii_digit()).count();
        if end == 0 { return None; }
        self.0 = &self.0[end..];
        Some(())
    }
}
