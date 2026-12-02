#pragma once

// What's new on About: the owner's update notes, newest first, in plain
// words. Edit before each owner update (docs/RELEASING.md). Keep the last few
// updates; drop the oldest when About no longer fits them. rust/device-ui/build.rs
// reads this file (one to six changes per date); tools/release_publish.py too.
// Keep each quoted date/change on its own line.
namespace newt {
inline constexpr WhatsNewUpdate kWhatsNew[] = {
    {"Dec 2, 2026",
     {"Waking into your book shows your page sooner.",
      "Newt starts a little faster on X3s with the UC8279d display.",
      "Moving around Home leaves fewer traces of previous screens.",
      "Newt is better at protecting your saved book details when your SD card misbehaves.",
      "Books that previously refused to open due to damaged internal records can now recover automatically.",
      "Our wordmark has a full stop. A small detail, but we like it."}},
};
}  // namespace newt
