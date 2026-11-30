#pragma once

// What's new on About: the owner's update notes, newest first, in plain
// words. Edit before each owner update (docs/RELEASING.md). Keep the last few
// updates; drop the oldest when About no longer fits them. rust/device-ui/build.rs
// reads this file (one to six changes per date); tools/release_publish.py too.
// Keep each quoted date/change on its own line.
namespace newt {
inline constexpr WhatsNewUpdate kWhatsNew[] = {
    {"Nov 30, 2026",
     {"Better support for books with very long chapters.",
      "If Contents or Reading settings stall, Newt returns Home. Press Read to continue.",
      "Back and Power respond more reliably on slow SD cards.",
      "Improved recovery from chapter-loading errors.",
      "Back and Power now work when book preparation fails.",
      "More accurate chapter names when turning pages backward."}},
};
}  // namespace newt
