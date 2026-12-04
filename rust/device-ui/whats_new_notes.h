#pragma once

// What's new on About: the owner's update notes, newest first, in plain
// words. Edit before each owner update (docs/RELEASING.md). Keep the last few
// updates; drop the oldest when About no longer fits them. rust/device-ui/build.rs
// reads this file (one to six changes per date); tools/release_publish.py too.
// Keep each quoted date/change on its own line.
namespace newt {
inline constexpr WhatsNewUpdate kWhatsNew[] = {
    {"Dec 4, 2026",
     {"Meet Axotl, Newt's new serif typeface. Switch between Axotl and Fen in book settings.",
      "Newt saves your reading place sooner.",
      "More reliable reading progress when waking or reopening a book.",
      "If your exact place can't be restored, Newt finds the closest available spot."}},
};
}  // namespace newt
