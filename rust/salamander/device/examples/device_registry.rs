// SPDX-License-Identifier: MIT
//! From the repository root, run this example with --write to regenerate the device registry.
use salamander_device::{
    APP_MARK_FORMAT, ButtonSet, CATALOG_ORIGIN, RELEASE_SOURCE, TARGETS, Target, TargetProfile,
};
use std::{env, error::Error, ffi::CStr, fs, process::ExitCode};

fn quoted(text: &str) -> String {
    assert!(text.bytes().all(|byte| byte == b' ' || byte.is_ascii_graphic()));
    assert!(!text.contains(['"', '\\']));
    format!("{text:?}")
}

fn mark_text(mark: &[u8; 12]) -> Result<&str, Box<dyn Error>> {
    Ok(CStr::from_bytes_with_nul(mark)?.to_str()?)
}

fn profile_json(profile: TargetProfile) -> String {
    let identity = profile.target.identity();
    let display = profile.display;
    let screen = profile.screen;
    let safe = screen.safe;
    let input = profile.input;
    let buttons: Vec<_> = [
        (ButtonSet::PREVIOUS, "previous"), (ButtonSet::NEXT, "next"),
        (ButtonSet::ACTIVATE, "activate"), (ButtonSet::BACK, "back"),
        (ButtonSet::READ, "read"), (ButtonSet::SLEEP, "sleep"),
    ]
    .into_iter()
    .filter_map(|(button, label)| input.buttons.contains(button).then_some(label))
    .collect();
    let rail = input.rail_centres(screen).map_or_else(|| "null".into(), |centres| format!("{centres:?}"));
    let touch = input.touch.map_or_else(|| "null".into(), |touch| {
        format!("{{\"contacts\": {}, \"wake\": {}}}", touch.contacts, touch.wake)
    });
    let caps = profile.capabilities;
    let slots = profile.slots;
    format!(r#"    {{
      "id": {id},
      "name": {name},
      "shortName": {short_name},
      "soc": {soc},
      "chipId": {chip_id},
      "mark": {mark:?},
      "display": {{"nativeWidth": {native_width}, "nativeHeight": {native_height}, "width": {width}, "height": {height},
                  "safe": {{"top": {top}, "right": {right}, "bottom": {bottom}, "left": {left}}}}},
      "input": {{"buttons": {buttons:?}, "hintRail": {rail}, "homeKey": {home_key}, "touch": {touch}}},
      "capabilities": {{"touch": {has_touch}, "frontlight": {frontlight}, "rtc": {rtc}, "wifiUpdate": {wifi_update}, "ota": {ota}}},
      "slots": {{"offsets": {offsets:?}, "bytes": {bytes}, "usableBytes": {usable_bytes}, "otadata": {otadata}}},
      "legacyReleaseAlias": {alias}
    }}"#,
        id = quoted(identity.id), name = quoted(identity.name), short_name = quoted(identity.short_name),
        soc = quoted(profile.soc), chip_id = identity.chip_id, mark = identity.mark,
        native_width = display.native_width, native_height = display.native_height,
        width = screen.width, height = screen.height,
        top = safe.top, right = safe.right, bottom = safe.bottom, left = safe.left,
        home_key = input.home_key, has_touch = input.has_touch(),
        frontlight = caps.frontlight, rtc = caps.rtc, wifi_update = caps.wifi_update, ota = caps.ota,
        offsets = slots.offsets, bytes = slots.bytes, usable_bytes = slots.usable_bytes,
        otadata = slots.otadata, alias = profile.legacy_release_alias,
    )
}

fn registry_json() -> String {
    let devices = TARGETS.map(|target| profile_json(target.profile())).join(",\n");
    format!(
        "{{\n  \"catalogOrigin\": {},\n  \"releaseSource\": {},\n  \"markFormat\": {APP_MARK_FORMAT},\n  \"devices\": [\n{devices}\n  ]\n}}\n",
        quoted(CATALOG_ORIGIN), quoted(RELEASE_SOURCE),
    )
}

fn native_mark_header() -> Result<String, Box<dyn Error>> {
    Ok(format!(
        "// Generated from rust/salamander/device/registry.rs. Do not edit.\n#pragma once\n\n\
         #if FREEINK_DEVICE_EEGO_A4\n#define NEWT_APP_MARK {}\n\
         #else\n#define NEWT_APP_MARK {}\n#endif\n#define NEWT_APP_MARK_FORMAT {APP_MARK_FORMAT}\n",
        quoted(mark_text(&Target::A4.identity().mark)?), quoted(mark_text(&Target::X3.identity().mark)?),
    ))
}

fn main() -> Result<ExitCode, Box<dyn Error>> {
    let write = match env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [arg] if arg == "--write" => true,
        [arg] if arg == "--check" => false,
        [] => false,
        _ => {
            eprintln!("usage: device_registry [--check | --write]");
            return Ok(ExitCode::FAILURE);
        }
    };
    let json = registry_json();
    let ts = format!(
        "// Generated from rust/salamander/device/registry.rs. Do not edit.\n\n\
         export const deviceRegistry = {} as const;\n\n\
         export type TargetProfile = (typeof deviceRegistry.devices)[number];\n\
         export type TargetId = TargetProfile[\"id\"];\n",
        json.trim_end(),
    );
    let mut result = ExitCode::SUCCESS;
    for (path, expected) in [
        ("installer/src/device-registry.ts", ts),
        ("tools/devices.json", json),
        ("rust/salamander/device/native/device_mark.h", native_mark_header()?),
    ] {
        if write {
            fs::write(path, expected).map_err(|error| format!("{path}: {error}"))?;
        } else if fs::read_to_string(path).as_deref().ok() != Some(&expected) {
            eprintln!("{path} differs from the Rust device registry. The file should read:\n{expected}");
            result = ExitCode::FAILURE;
        }
    }
    Ok(result)
}
