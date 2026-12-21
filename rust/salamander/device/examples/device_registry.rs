// SPDX-License-Identifier: MIT
//! From the repository root, run this example with --write to regenerate the device registry.
use salamander_device::{
    APP_MARK_FORMAT, ButtonSet, CATALOG_ORIGIN, Capability, PartitionLayout, RELEASE_SOURCE, TARGETS, Target, TargetProfile,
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

fn partitions_json(path: &str) -> Result<String, Box<dyn Error>> {
    let mut rows = Vec::new();
    for line in fs::read_to_string(path)?.lines() {
        let line = line.split_once('#').map_or(line, |(data, _)| data).trim();
        if line.is_empty() { continue; }
        let fields: Vec<_> = line.split(',').map(str::trim).collect();
        let [label, kind, subtype, offset, size, ""] = fields.as_slice() else {
            return Err(format!("Unsupported partition entry in {path}: {line}").into());
        };
        let (kind, subtype) = match (*kind, *subtype) {
            ("data", "ota") => (1, 0),
            ("data", "nvs") => (1, 2),
            ("data", "coredump") => (1, 3),
            ("data", "0x40") => (1, 0x40),
            ("data", "spiffs") => (1, 0x82),
            ("app", "ota_0") => (0, 0x10),
            ("app", "ota_1") => (0, 0x11),
            _ => return Err(format!("Unsupported partition type in {path}: {line}").into()),
        };
        let hex = |value: &str| {
            value.strip_prefix("0x").and_then(|digits| u32::from_str_radix(digits, 16).ok())
                .ok_or_else(|| format!("Expected hexadecimal partition geometry in {path}: {value}"))
        };
        rows.push(format!(
            "        {{\"type\": {kind}, \"subtype\": {subtype}, \"offset\": {}, \"size\": {}, \"label\": {}, \"flags\": 0}}",
            hex(offset)?, hex(size)?, quoted(label),
        ));
    }
    Ok(rows.join(",\n"))
}

fn layout_json(slots: &PartitionLayout, usable: Option<u32>) -> Result<String, Box<dyn Error>> {
    let reserve = usable.map_or_else(String::new, |bytes| format!(r#", "usableBytes": {bytes}"#));
    Ok(format!(r#"      "slots": {{"offsets": {offsets:?}, "bytes": {bytes}{reserve}, "otadata": {otadata}}},
      "partitions": [
{partitions}
      ],
      "partitionTableSha256": {table_sha256:?}"#,
        offsets = slots.offsets, bytes = slots.bytes, otadata = slots.otadata,
        partitions = partitions_json(slots.partition_csv)?,
        table_sha256 = slots.partition_table_sha256.map(|byte| format!("{byte:02x}")).concat(),
    ))
}

fn profile_json(profile: TargetProfile) -> Result<String, Box<dyn Error>> {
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
    let capabilities = Capability::ALL
        .map(|capability| format!("{}: {}", quoted(capability.key()), profile.has(capability)))
        .join(", ");
    let (primary, alternates) = profile.layouts.split_first().ok_or("Missing build layout")?;
    let alternates = alternates.iter().map(|layout| {
        let json = layout_json(layout, None)?;
        let nested = json.replace("\n", "\n    ");
        Ok(format!("\n        {{\n    {nested}\n        }}"))
    }).collect::<Result<Vec<_>, Box<dyn Error>>>()?.join(",");
    let alternates = if alternates.is_empty() { alternates } else { format!("{alternates}\n      ") };
    let mapped = profile.app_image.mapped_ranges.map(|range| [range.start, range.end]);
    Ok(format!(r#"    {{
      "id": {id},
      "name": {name},
      "shortName": {short_name},
      "soc": {soc},
      "chipId": {chip_id},
      "flashBytes": {flash_bytes},
      "appImage": {{"pageBytes": {page}, "mappedRanges": {mapped:?}}},
      "mark": {mark:?},
      "display": {{"nativeWidth": {native_width}, "nativeHeight": {native_height}, "width": {width}, "height": {height},
                  "safe": {{"top": {top}, "right": {right}, "bottom": {bottom}, "left": {left}}}}},
      "input": {{"buttons": {buttons:?}, "hintRail": {rail}, "homeKey": {home_key}, "touch": {touch}}},
      "capabilities": {{{capabilities}}},
{primary},
      "alternateLayouts": [{alternates}],
      "legacyReleaseAlias": {alias}
    }}"#,
        id = quoted(identity.id), name = quoted(identity.name), short_name = quoted(identity.short_name),
        soc = quoted(profile.soc), chip_id = identity.chip_id, mark = identity.mark,
        flash_bytes = profile.flash_bytes, page = profile.app_image.page_bytes,
        native_width = display.native_width, native_height = display.native_height,
        width = screen.width, height = screen.height,
        top = safe.top, right = safe.right, bottom = safe.bottom, left = safe.left,
        home_key = input.home_key,
        primary = layout_json(primary, Some(profile.usable_bytes))?,
        alias = profile.legacy_release_alias,
    ))
}

fn registry_json() -> Result<String, Box<dyn Error>> {
    let devices = TARGETS.into_iter().map(|target| profile_json(target.profile()))
        .collect::<Result<Vec<_>, _>>()?.join(",\n");
    Ok(format!(
        "{{\n  \"catalogOrigin\": {},\n  \"releaseSource\": {},\n  \"markFormat\": {APP_MARK_FORMAT},\n  \"markOffset\": {},\n  \"devices\": [\n{devices}\n  ]\n}}\n",
        quoted(CATALOG_ORIGIN), quoted(RELEASE_SOURCE),
        salamander_device::APP_MARK_OFFSET,
    ))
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
    let json = registry_json()?;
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
