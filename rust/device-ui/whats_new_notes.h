#pragma once

// What's new on About: the owner's update notes, newest first, in plain
// words. Edit before each owner update (docs/RELEASING.md). Keep the last few
// updates; drop the oldest when About no longer fits them. rust/device-ui/build.rs
// reads this file (one to six changes per date); tools/release_publish.py too.
// Keep each quoted date/change on its own line.
namespace newt {
inline constexpr WhatsNewUpdate kWhatsNew[] = {
    {"Dec 7, 2026",
     {"Personalize your Newt on readnewt.com and send your settings over USB with Quick start.",
      "Enjoy smoother Home navigation and a cleaner background when returning to Home.",
      "Get back to your book faster and reliably pick up where you left off.",
      "Wireless book transfers are more resilient to interruptions and easier to retry."}},
};
}  // namespace newt
