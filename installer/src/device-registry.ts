// Generated from rust/salamander/device/registry.rs. Do not edit.

export const deviceRegistry = {
  "catalogOrigin": "https://readnewt.com",
  "releaseSource": "https://github.com/VargasDevelopment/newt/releases",
  "markFormat": 1,
  "devices": [
    {
      "id": "xteink-x3",
      "name": "Xteink X3",
      "shortName": "X3",
      "soc": "esp32-c3",
      "chipId": 5,
      "mark": [78, 69, 87, 84, 45, 88, 51, 45, 65, 80, 80, 0],
      "display": {"nativeWidth": 792, "nativeHeight": 528, "width": 528, "height": 792,
                  "safe": {"top": 0, "right": 0, "bottom": 0, "left": 0}},
      "input": {"buttons": ["previous", "next", "activate", "back", "read", "sleep"], "hintRail": [95, 201, 331, 437], "homeKey": false, "touch": null},
      "capabilities": {"touch": false, "frontlight": false, "rtc": true, "wifiUpdate": true, "ota": true},
      "slots": {"offsets": [65536, 7864320], "bytes": 7798784, "usableBytes": 7016448, "otadata": 57344},
      "legacyReleaseAlias": true
    },
    {
      "id": "eego-a4",
      "name": "EEGO A4",
      "shortName": "A4",
      "soc": "esp32-s3",
      "chipId": 9,
      "mark": [78, 69, 87, 84, 45, 65, 52, 45, 65, 80, 80, 0],
      "display": {"nativeWidth": 768, "nativeHeight": 552, "width": 552, "height": 768,
                  "safe": {"top": 24, "right": 24, "bottom": 8, "left": 24}},
      "input": {"buttons": ["previous", "next", "sleep"], "hintRail": null, "homeKey": true, "touch": {"contacts": 1, "wake": false}},
      "capabilities": {"touch": true, "frontlight": true, "rtc": false, "wifiUpdate": false, "ota": true},
      "slots": {"offsets": [65536, 7864320], "bytes": 7798784, "usableBytes": 7016448, "otadata": 57344},
      "legacyReleaseAlias": false
    }
  ]
} as const;

export type TargetProfile = (typeof deviceRegistry.devices)[number];
export type TargetId = TargetProfile["id"];
