// Generated from rust/salamander/device/registry.rs. Do not edit.

export const deviceRegistry = {
  "catalogOrigin": "https://readnewt.com",
  "releaseSource": "https://github.com/VargasDevelopment/newt/releases",
  "markFormat": 1,
  "markOffset": 288,
  "devices": [
    {
      "id": "xteink-x3",
      "name": "Xteink X3",
      "shortName": "X3",
      "soc": "esp32-c3",
      "chipId": 5,
      "flashBytes": 16777216,
      "appImage": {"pageBytes": 65536, "mappedRanges": [[1006632960, 1015021568], [1107296256, 1115684864]]},
      "mark": [78, 69, 87, 84, 45, 88, 51, 45, 65, 80, 80, 0],
      "display": {"nativeWidth": 792, "nativeHeight": 528, "width": 528, "height": 792,
                  "safe": {"top": 0, "right": 0, "bottom": 0, "left": 0}},
      "input": {"buttons": ["previous", "next", "activate", "back", "read", "sleep"], "hintRail": [95, 201, 331, 437], "homeKey": false, "touch": null},
      "capabilities": {"touch": false, "frontlight": false, "rtc": true, "wifiUpdate": true, "ota": true},
      "slots": {"offsets": [65536, 7864320], "bytes": 7798784, "usableBytes": 7016448, "otadata": 57344},
      "partitions": [
        {"type": 1, "subtype": 2, "offset": 36864, "size": 20480, "label": "nvs", "flags": 0},
        {"type": 1, "subtype": 0, "offset": 57344, "size": 8192, "label": "otadata", "flags": 0},
        {"type": 0, "subtype": 16, "offset": 65536, "size": 7798784, "label": "app0", "flags": 0},
        {"type": 0, "subtype": 17, "offset": 7864320, "size": 7798784, "label": "app1", "flags": 0},
        {"type": 1, "subtype": 130, "offset": 15663104, "size": 1048576, "label": "spiffs", "flags": 0},
        {"type": 1, "subtype": 3, "offset": 16711680, "size": 65536, "label": "coredump", "flags": 0}
      ],
      "partitionTableSha256": "334c9553e2799107ed33eb9057f8661c6dd757c662a661edac6c73bb99ae7d5e",
      "alternateLayouts": [],
      "legacyReleaseAlias": true
    },
    {
      "id": "eego-a4",
      "name": "EEGO A4",
      "shortName": "A4",
      "soc": "esp32-s3",
      "chipId": 9,
      "flashBytes": 16777216,
      "appImage": {"pageBytes": 65536, "mappedRanges": [[1006632960, 1040187392], [1107296256, 1140850688]]},
      "mark": [78, 69, 87, 84, 45, 65, 52, 45, 65, 80, 80, 0],
      "display": {"nativeWidth": 768, "nativeHeight": 552, "width": 552, "height": 768,
                  "safe": {"top": 24, "right": 24, "bottom": 8, "left": 24}},
      "input": {"buttons": ["previous", "next", "sleep"], "hintRail": null, "homeKey": true, "touch": {"contacts": 1, "wake": false}},
      "capabilities": {"touch": true, "frontlight": true, "rtc": false, "wifiUpdate": true, "ota": true},
      "slots": {"offsets": [65536, 5308416], "bytes": 5242880, "usableBytes": 4718592, "otadata": 57344},
      "partitions": [
        {"type": 1, "subtype": 2, "offset": 36864, "size": 20480, "label": "nvs", "flags": 0},
        {"type": 1, "subtype": 0, "offset": 57344, "size": 8192, "label": "otadata", "flags": 0},
        {"type": 0, "subtype": 16, "offset": 65536, "size": 5242880, "label": "app0", "flags": 0},
        {"type": 0, "subtype": 17, "offset": 5308416, "size": 5242880, "label": "app1", "flags": 0},
        {"type": 1, "subtype": 64, "offset": 10551296, "size": 5111808, "label": "fonts", "flags": 0},
        {"type": 1, "subtype": 130, "offset": 15663104, "size": 1048576, "label": "spiffs", "flags": 0},
        {"type": 1, "subtype": 3, "offset": 16711680, "size": 65536, "label": "coredump", "flags": 0}
      ],
      "partitionTableSha256": "71f9ca09809477ffaf57c3b51cc2ddce1f0c1e0091988832383da868a3bcf994",
      "alternateLayouts": [
        {
          "slots": {"offsets": [65536, 6619136], "bytes": 6553600, "otadata": 57344},
          "partitions": [
            {"type": 1, "subtype": 2, "offset": 36864, "size": 20480, "label": "nvs", "flags": 0},
            {"type": 1, "subtype": 0, "offset": 57344, "size": 8192, "label": "otadata", "flags": 0},
            {"type": 0, "subtype": 16, "offset": 65536, "size": 6553600, "label": "app0", "flags": 0},
            {"type": 0, "subtype": 17, "offset": 6619136, "size": 6553600, "label": "app1", "flags": 0},
            {"type": 1, "subtype": 130, "offset": 13172736, "size": 3538944, "label": "spiffs", "flags": 0},
            {"type": 1, "subtype": 3, "offset": 16711680, "size": 65536, "label": "coredump", "flags": 0}
          ],
          "partitionTableSha256": "bd0f7954aca2ef7d925ee21aaa1f3dc8822d1d6ce5cbbd26a135e5886bfff6ce"
        }
      ],
      "legacyReleaseAlias": false
    }
  ]
} as const;

export type TargetProfile = (typeof deviceRegistry.devices)[number];
export type TargetId = TargetProfile["id"];
