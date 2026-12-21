// SPDX-License-Identifier: MIT
use newt_core::json::Json;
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
// A request may carry the one-choice and switch settings this device offers.
const fn on_wire(setting: &Setting) -> bool {
    matches!(setting.kind, Kind::One { .. } | Kind::Switches { .. }) && contract::supported_here(setting)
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
    let mut json = Json::new(core::str::from_utf8(bytes).ok()?.as_bytes());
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
