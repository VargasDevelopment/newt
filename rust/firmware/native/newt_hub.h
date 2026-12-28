// SPDX-License-Identifier: MIT
// The firmware build includes this first in every unit it compiles
// (platformio-rust-app.ini). It is the only reader of NEWT_HUB: Hub code tests
// NEWT_HUB_ENABLED, defined here exactly when NEWT_HUB is set and not 0, and
// then the unit's object carries the C Hub mark: a `C` in a section the
// image's loaded bytes never hold. tools/rust_app_link.py reads the marks.
// Poisoning NEWT_HUB makes any later read or definition an error.
#pragma once
#ifdef NEWT_HUB_ENABLED
#error "NEWT_HUB_ENABLED comes only from newt_hub.h"
#endif
#if NEWT_HUB
#define NEWT_HUB_ENABLED 1
#endif
#undef NEWT_HUB
#pragma GCC poison NEWT_HUB
#if defined(__ELF__) && defined(NEWT_HUB_ENABLED)
__asm__(".pushsection .newt.hub,\"\",@progbits\n.ascii \"C\"\n.popsection");
#endif
