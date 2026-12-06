#pragma once

// What's new on About: the owner's update notes, newest first, in plain
// words. Edit before each owner update (docs/RELEASING.md). Keep the last few
// updates; drop the oldest when About no longer fits them. rust/device-ui/build.rs
// reads this file (one to six changes per date); tools/release_publish.py too.
// Keep each quoted date/change on its own line.
namespace newt {
inline constexpr WhatsNewUpdate kWhatsNew[] = {
    {"Dec 6, 2026",
     {"EPUB tables now display in rows and columns, with headings repeated across pages.",
      "Newt now supports drop caps in both Fen and Axotl.",
      "Home appears sooner when you wake your Newt."}},
    {"Dec 5, 2026",
     {"Send EPUBs to Newt over Wi-Fi from a phone or computer. Open Books and choose Add books.",
      "New readers start in Portrait orientation; your saved choice is kept.",
      "Short notices while reading now clear on their own after a few seconds."}},
};
}  // namespace newt
