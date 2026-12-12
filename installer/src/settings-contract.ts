// Generated from rust/core/src/settings_contract.rs. Don't edit it by hand:
// change the table there, then copy the text its newt_core test prints.
// Messages carry ids, never labels.

export const settings = [
  {
    id: "orientation",
    name: "Orientation",
    kind: "one",
    choices: [
      { id: "portrait", label: "Portrait", stored: 0 },
      { id: "landscape-ccw", label: "Landscape right", stored: 1 },
      { id: "landscape-cw", label: "Landscape left", stored: 2 },
    ],
    default: "portrait",
    requires: null,
  },
  {
    id: "text-size",
    name: "Text size",
    kind: "one",
    choices: [
      { id: "22", label: "Extra small", stored: 22 },
      { id: "24", label: "Small", stored: 24 },
      { id: "27", label: "Medium", stored: 27 },
      { id: "30", label: "Large", stored: 0 },
      { id: "34", label: "Extra large", stored: 34 },
    ],
    default: "30",
    requires: null,
  },
  {
    id: "font",
    name: "Font",
    kind: "one",
    choices: [
      { id: "lexend", label: "Fen", stored: 0 },
      { id: "serif", label: "Axotl", stored: 1 },
    ],
    default: "lexend",
    requires: null,
  },
  {
    id: "slim-progress-bar",
    name: "Slim progress bar",
    kind: "one",
    choices: [
      { id: "on", label: "On", stored: 1 },
      { id: "off", label: "Off", stored: 0 },
    ],
    default: "on",
    requires: null,
  },
  {
    id: "full-refresh",
    name: "Full refresh",
    kind: "one",
    choices: [
      { id: "1", label: "every 1 page", stored: 1 },
      { id: "5", label: "every 5 pages", stored: 5 },
      { id: "10", label: "every 10 pages", stored: 10 },
    ],
    default: "5",
    requires: null,
  },
  {
    id: "time-zone",
    name: "Time zone",
    kind: "one",
    choices: [
      { id: "utc", label: "UTC", stored: 0 },
      { id: "hawaii", label: "Hawaii", stored: 1 },
      { id: "alaska", label: "Alaska", stored: 2 },
      { id: "us-pacific", label: "US Pacific", stored: 3 },
      { id: "us-mountain", label: "US Mountain", stored: 4 },
      { id: "arizona", label: "Arizona", stored: 5 },
      { id: "us-central", label: "US Central", stored: 6 },
      { id: "us-eastern", label: "US Eastern", stored: 7 },
      { id: "uk-ireland", label: "UK/Ireland", stored: 8 },
      { id: "central-europe", label: "Central Europe", stored: 9 },
      { id: "eastern-europe", label: "Eastern Europe", stored: 10 },
      { id: "india", label: "India", stored: 11 },
      { id: "china-singapore", label: "China/Singapore", stored: 12 },
      { id: "japan-korea", label: "Japan/Korea", stored: 13 },
      { id: "australia-eastern", label: "Australia Eastern", stored: 14 },
    ],
    default: "utc",
    requires: null,
  },
  {
    id: "time-format",
    name: "Time format",
    kind: "one",
    choices: [
      { id: "12h", label: "12-hour", stored: 1 },
      { id: "24h", label: "24-hour", stored: 0 },
    ],
    default: "24h",
    requires: null,
  },
  {
    id: "wifi",
    name: "Wi-Fi",
    kind: "network",
    choices: [],
    requires: null,
  },
  {
    id: "sleep-screen",
    name: "Sleep screen",
    kind: "switches",
    choices: [
      { id: "book-progress", label: "Book progress", stored: 1 },
      { id: "last-7-days", label: "Last 7 days", stored: 2 },
      { id: "when-you-read", label: "When you read", stored: 4 },
    ],
    default: [],
    requires: null,
  },
  {
    id: "holiday-outfits",
    name: "Holiday outfits",
    kind: "switches",
    choices: [
      { id: "halloween", label: "Halloween", stored: 1 },
      { id: "thanksgiving", label: "Thanksgiving", stored: 2 },
      { id: "christmas", label: "Christmas", stored: 4 },
    ],
    default: [],
    requires: null,
  },
  {
    id: "frontlight",
    name: "Frontlight",
    kind: "frontlight",
    choices: [
      { id: "off", label: "Off", stored: 0 },
      { id: "on", label: "On", stored: 1 },
    ],
    default: { power: "off", brightness: 60, warmth: 40 },
    requires: "frontlight",
  },
] as const;

export type Setting = (typeof settings)[number];
export type SettingId = Setting["id"];
