#pragma once

// What's new on About: the owner's update notes, newest first, in plain
// words. Edit before each owner update (docs/RELEASING.md). Keep the last few
// updates; drop the oldest when About no longer fits them. rust/device-ui/build.rs
// reads this file (one to six changes per date); tools/release_publish.py too.
// Keep each quoted date/change on its own line.
namespace newt {
inline constexpr WhatsNewUpdate kWhatsNew[] = {
    {"Dec 9, 2026",
     {"Install Newt directly from your SD card, even if your X3 can't connect over USB.",
      "Clearer guidance when switching firmware or trying to install an older version of Newt."}},
    {"Dec 8, 2026",
     {"Cleaner, sharper screens with less ghosting, even after repeated navigation.",
      "Leave and reopen your book faster.",
      "Faster screen rendering in Portrait.",
      "Easier-to-read tables at the largest text size.",
      "Add books starts faster and restarts cleanly when you're done."}},
};
}  // namespace newt
