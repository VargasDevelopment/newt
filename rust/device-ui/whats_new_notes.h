#pragma once

// What's new on About: the owner's update notes, newest first, in plain
// words. Edit before each owner update (docs/RELEASING.md). Keep the last few
// updates; drop the oldest when About no longer fits them. rust/device-ui/build.rs
// reads this file (one to six changes per date); tools/release_publish.py too.
// Keep each quoted date/change on its own line. A change can end with
// `// target=eego-a4` or `// target=xteink-x3`; unmarked changes apply to both.
namespace newt {
inline constexpr WhatsNewUpdate kWhatsNew[] = {
    {"Dec 10, 2026",
     {"More reliable reading progress on Home.",
      "Improved the layout of the Other firmware hint in Settings."}},
    {"Dec 9, 2026",
     {"Install Newt directly from your SD card, even if your X3 can't connect over USB.", // target=xteink-x3
      "Clearer guidance when switching firmware or trying to install an older version of Newt."}},
};
}  // namespace newt
