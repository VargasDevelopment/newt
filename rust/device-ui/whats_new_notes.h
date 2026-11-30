#pragma once

// What's new on About: the owner's update notes, newest first, in plain
// words. Edit before each owner update (docs/RELEASING.md). Keep the last few
// updates; drop the oldest when About no longer fits them. rust/device-ui/build.rs
// reads this file (one to six changes per date); tools/release_publish.py too.
// Keep each quoted date/change on its own line.
namespace newt {
inline constexpr WhatsNewUpdate kWhatsNew[] = {
    {"Nov 30, 2026",
     {"Books with one very long chapter that timed out can now open.",
      "A slow SD card no longer closes your book or locks Books.",
      "Back and Power no longer wait without limit on a slow card.",
      "Damaged chapter data is rebuilt instead of closing your book.",
      "After a book fails to open, Back and Power work again.",
      "Chapter names now match Contents when you turn back and forth."}},
    {"Nov 28, 2026",
     {"Page turns are fast again in books you started before updating.",
      "Jumping from Contents deep into a very long chapter no longer fails."}},
    {"Nov 27, 2026",
     {"Pictures Newt can't show now leave a note in their place.",
      "Small caps and all-caps styles now show in books.",
      "Very large books that wouldn't open now open, with covers.",
      "Faster page turns now work with every progress bar and refresh setting.",
      "Large, raised or lowered text is no longer cut off.",
      "Home shows your book's title and progress again after an update."}},
};
}  // namespace newt
