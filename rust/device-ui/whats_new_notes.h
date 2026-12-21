#pragma once

// What's new on About: the owner's update notes, newest first, in plain
// words. Edit before each owner update (docs/RELEASING.md). Keep the last few
// updates; drop the oldest when About no longer fits them. rust/device-ui/build.rs
// reads this file (one to six changes per date); tools/release_publish.py too.
// Keep each quoted date/change on its own line. A change can end with
// `// target=eego-a4` or `// target=xteink-x3`; unmarked changes apply to both.
namespace newt {
inline constexpr WhatsNewUpdate kWhatsNew[] = {
    {"Dec 21, 2026",
     {"Install and update Newt on an EEGO A4 coming from CrossPoint 2.1."}}, // target=eego-a4
    {"Dec 21, 2026",
     {"Stats has moved to Home. See when you read and look back at a month or a year of reading.", // target=xteink-x3
      "Stats remembers a book's title and author even after you remove the book.", // target=xteink-x3
      "Looking for Apps? They're in Settings.", // target=xteink-x3
      "Welcome to Newt on the EEGO A4!", // target=eego-a4
      "Open Stats from Home to see when you read and look back at your month or year.", // target=eego-a4
      "Swipe down from the top edge to adjust the frontlight. One more chapter?"}}, // target=eego-a4
    {"Dec 10, 2026",
     {"More reliable reading progress on Home.", // target=xteink-x3
      "Improved the layout of the Other firmware hint in Settings."}}, // target=xteink-x3
    {"Dec 9, 2026",
     {"Install Newt directly from your SD card, even if your X3 can't connect over USB.", // target=xteink-x3
      "Clearer guidance when switching firmware or trying to install an older version of Newt."}}, // target=xteink-x3
};
}  // namespace newt
