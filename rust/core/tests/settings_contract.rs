//! The installer's copy of the settings contract matches the firmware's table.
use newt_core::settings_contract::{Choice, FRONTLIGHT, Kind, SETTINGS, Setting, set_by_computer, supported};
use salamander_device::Target;
use std::fmt::Write;

const INSTALLER_COPY: &str = include_str!("../../../installer/src/settings-contract.ts");

/// A TypeScript string literal. The table is plain ASCII with nothing to
/// escape; anything else fails here rather than render wrongly.
fn quoted(text: &str) -> String {
    assert!(
        text.bytes().all(|b| b == b' ' || b.is_ascii_graphic()) && !text.contains(['"', '\\']),
        "{text:?} needs escaping"
    );
    format!("\"{text}\"")
}

fn id_of(setting: &Setting, stored: u8) -> &'static str {
    setting.choice(stored).unwrap_or_else(|| panic!("{}: no choice stored as {stored}", setting.id)).id
}

fn choice(out: &mut String, choice: &Choice) {
    let (id, label) = (quoted(choice.id), quoted(choice.label));
    writeln!(out, "      {{ id: {id}, label: {label}, stored: {} }},", choice.stored).unwrap();
}

fn render() -> String {
    let mut out = String::from(
        "// Generated from rust/core/src/settings_contract.rs. Don't edit it by hand:\n\
         // change the table there, then copy the text its newt_core test prints.\n\
         // Messages carry ids, never labels.\n\n\
         export const settings = [\n",
    );
    for setting in SETTINGS {
        out.push_str("  {\n");
        writeln!(out, "    id: {},", quoted(setting.id)).unwrap();
        writeln!(out, "    name: {},", quoted(setting.name)).unwrap();
        let kind = match setting.kind {
            Kind::One { .. } => "one",
            Kind::Switches { .. } => "switches",
            Kind::Network => "network",
            Kind::Frontlight { .. } => "frontlight",
        };
        writeln!(out, "    kind: {},", quoted(kind)).unwrap();
        if setting.choices.is_empty() {
            out.push_str("    choices: [],\n");
        } else {
            out.push_str("    choices: [\n");
            setting.choices.iter().for_each(|c| choice(&mut out, c));
            out.push_str("    ],\n");
        }
        match setting.kind {
            Kind::One { default } => writeln!(out, "    default: {},", quoted(id_of(&setting, default))).unwrap(),
            Kind::Switches { default } => {
                let on: Vec<_> =
                    setting.choices.iter().filter(|c| default & c.stored != 0).map(|c| quoted(c.id)).collect();
                writeln!(out, "    default: [{}],", on.join(", ")).unwrap();
            }
            Kind::Network => {}
            Kind::Frontlight { default } => {
                let toggle = quoted(id_of(&setting, u8::from(default.enabled())));
                writeln!(out, "    default: {{ power: {toggle}, brightness: {}, warmth: {} }},",
                    default.brightness(), default.warmth()).unwrap();
            }
        }
        let requires = setting.requires.map_or_else(|| "null".into(), |capability| quoted(capability.key()));
        writeln!(out, "    requires: {requires},").unwrap();
        writeln!(out, "    computer: {},", set_by_computer(&setting)).unwrap();
        out.push_str("  },\n");
    }
    out.push_str(
        "] as const;\n\n\
         export type Setting = (typeof settings)[number];\n\
         export type SettingId = Setting[\"id\"];\n",
    );
    out
}

#[test]
fn installer_copy_matches_the_table() {
    let expected = render();
    assert!(
        INSTALLER_COPY == expected,
        "installer/src/settings-contract.ts differs from rust/core/src/settings_contract.rs. \
         Change them together, on purpose. The file should read:\n{expected}"
    );
}

#[test]
fn a_setting_is_offered_only_on_devices_with_what_it_requires() {
    let (x3, a4) = (Target::X3.profile(), Target::A4.profile());
    assert!(!supported(&FRONTLIGHT, &x3) && supported(&FRONTLIGHT, &a4));
    for setting in SETTINGS.iter().filter(|setting| setting.requires.is_none()) {
        assert!(supported(setting, &x3) && supported(setting, &a4), "{}", setting.id);
    }
}
