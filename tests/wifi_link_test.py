"""Fault controls for tools/verify-wifi-link.py (docs/UPDATES.md, "Wi-Fi memory"): a
small synthetic link in the reviewed shape passes, and each broken rule fails."""
import copy
import fnmatch
import importlib.util
from pathlib import Path
import re
import struct
import sys
import unittest
from types import SimpleNamespace
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import wifi_lent_heap  # noqa: E402
import wifi_link_image  # noqa: E402
from object_relocations import literal_string_ranges, member_text
spec = importlib.util.spec_from_file_location("wifi_link", ROOT / "tools/verify-wifi-link.py")
link = importlib.util.module_from_spec(spec)
spec.loader.exec_module(link)

LEND, SCAN_WIFI = "newt::firmware::lendWifiMemory()", "newt::firmware::scanWifiNetworks(newt::UpdateView&)"
CONSTRUCTORS = "newt::firmware::runWifiConstructors()"
JOIN_WIFI = link.JOIN
FORGET_WIFI = "newt::firmware::forgetWifiBeforeRestart()"
MAIN, WIFI, PHY = "main.cpp.o", "libesp_wifi.a(wifi_init.c.obj)", "libphy.a(phy.o)"
# A file both share: its DS lock is Wi-Fi's (WIFI_SECTIONS), its SHA lock is not.
LOCKS, HEAP = "libesp_security.a(esp_crypto_lock.c.obj)", "libheap.a(heap_caps.c.obj)"
# Update mode's save and the store's call into the cipher (update-mode code),
# and mbedTLS, shared with Wi-Fi: its allocator file is Wi-Fi's.
CHANGE, SAVE, RESTORE, GCM = "changeUpdateNetwork", "saveWifiNetwork", "restoreUpdateNetwork", "mbedtls_gcm_setkey"
LENT_AT, LENT_END = 0x3fc8f000, 0x3fc8f020
SECTIONS = {  # name: (ELF type, flags, address); 1 PROGBITS; flags 2 alloc, 4 exec
    ".iram0.text": (1, 6, 0x40380000), ".flash.text": (1, 6, 0x42000000),
    ".dram0.data": (1, 3, 0x3fc8d000), ".dram0.newt_wifi": (1, 3, LENT_AT), ".flash.rodata": (1, 2, 0x3c000000),
}
# Code: section -> [(function, file, instructions)]; "@name" is that function's address.
CODE = {
    ".iram0.text": [("uart_isr", "libesp_driver_uart.a(uart.c.obj)", ["ret"])],
    ".flash.text": [
        ("setup", MAIN, ["jal @esp_log_level_set", f"jal @{link.ENTER}", "ret"]),
        (link.ENTER, MAIN, [f"jal @{link.RUN}", f"j @{LEND}"]),
        (link.RUN, MAIN, [f"jal @{CONSTRUCTORS}", f"jal @{link.SCAN}", f"jal @{link.CONNECT}", f"jal @{link.CHECK}",
                          f"jal @{RESTORE}", f"jal @{CHANGE}", f"jal @{FORGET_WIFI}", "ret"]),
        # Update mode runs the Wi-Fi constructor boot skipped, from its own list.
        (CONSTRUCTORS, MAIN, ["lui a5,0x3c000", "lw a5,12(a5)", "ret"]),
        ("esp_ds_conn_lock", "libmbedcrypto.a(esp_ds_common.c.obj)", ["ret"]),
        (RESTORE, MAIN, [f"jal @{link.OPEN}", "ret"]),
        (link.OPEN, MAIN, [f"jal @{GCM}", "ret"]),
        (CHANGE, MAIN, [f"jal @{SAVE}", "ret"]),
        (SAVE, MAIN, [f"jal @{link.SEAL}", "ret"]),
        (link.SEAL, MAIN, [f"jal @{GCM}", "ret"]),
        (GCM, "libmbedcrypto.a(gcm.c.obj)", ["jal @mbedtls_calloc", "ret"]),
        ("mbedtls_calloc", "libmbedcrypto.a(platform.c.obj)", ["ret"]),
        ("ccmp_encrypt", "libwpa_supplicant.a(ccmp.c.obj)", [f"jal @{GCM}", "ret"]),
        (link.SCAN, MAIN, [f"jal @{SCAN_WIFI}", "ret"]),
        (SCAN_WIFI, MAIN, ["jal @esp_wifi_init", "ret"]),
        (link.CONNECT, MAIN, [f"jal @{JOIN_WIFI}", "ret"]),
        (JOIN_WIFI, MAIN, ["jal @esp_wifi_init", "ret"]),
        # The GitHub check passes its fetch to the join, which calls it once joined.
        (link.CHECK, MAIN, [f"jal @{link.FETCH}", f"jal @{JOIN_WIFI}", "ret"]),
        (link.FETCH, MAIN, ["ret"]),
        (FORGET_WIFI, MAIN, ["jal @esp_wifi_init", "ret"]),
        (LEND, MAIN, ["lui a0,0x3fc8f", "addi a0,a0,0", "jal @heap_caps_add_region_with_caps", "ret"]),
        ("heap_caps_add_region_with_caps", "libheap.a(heap_caps_init.c.obj)", ["ret"]),
        ("esp_log_level_set", "liblog.a(log_level.c.obj)", ["ret"]),
        ("esp_wifi_init", WIFI, ["lui a5,0x3fc8f", "lw a4,4(a5)", "jal @phy_wakeup", "jal @ccmp_encrypt"]),
        ("s_set_default_wifi_log_level", WIFI, ["jal @esp_log_level_set", "ret"]),
        ("phy_wakeup", PHY, ["jal @xRingbufferSend", "ret"]),
        ("xRingbufferSend", "libesp_ringbuf.a(ringbuf.c.obj)", ["ret"]),
        # A FLASH_FUNCTIONS function: flash code, called only from flash.
        ("heap_caps_malloc_prefer", HEAP, ["ret"]),
        ("readerTask", MAIN, ["ret"]),
    ],
}
# Data: (output section, input section, file, address, words). As in the
# real image, the lent range ends with a merged constant and padding, which
# are no node: +0x18 a libphy string, +0x1c..+0x20 zero padding.
DATA = [
    (".dram0.data", ".data.readerState", MAIN, 0x3fc8d000, [0, 0]),
    (".dram0.newt_wifi", ".bss.s_wifi_state", WIFI, LENT_AT, [0] * 4),
    (".dram0.newt_wifi", ".data.phy_param", PHY, LENT_AT + 0x10, [0]),
    (".flash.rodata", ".init_array", WIFI, 0x3c000000, ["@s_set_default_wifi_log_level"]),
    (".dram0.newt_wifi", ".rodata.get_phy_version_str.str1.4", PHY, LENT_AT + 0x18, [0]),
    (".dram0.newt_wifi", ".sbss.s_crypto_ds_lock", LOCKS, LENT_AT + 0x14, [0]),
    # A deferred constructor's list (tools/wifi-sections.py WIFI_CONSTRUCTORS): outside boot's.
    (".flash.rodata", ".init_array", "libmbedcrypto.a(esp_ds_common.c.obj)", 0x3c00000c, ["@esp_ds_conn_lock"]),
]
SYMBOLS = {
    "_newt_wifi_start": LENT_AT, "_newt_wifi_end": LENT_END, "__global_pointer$": 0x3fc8d800,
    "__init_array_start": 0x3c000000, "__init_array_end": 0x3c000004,
    "_esp_system_init_fn_array_start": 0x3c000004, "_esp_system_init_fn_array_end": 0x3c000004,
}


def elf(sections):
    """A little-endian ELF32 with only section headers and contents."""
    names, body, headers = bytearray(b"\0"), bytearray(52), [bytes(40)]
    for name, (kind, flags, address, content, *linked) in sections.items():
        link_to, info = linked or (0, 0)
        headers.append(struct.pack("<10I", len(names), kind, flags, address, len(body), len(content), link_to, info, 4, 0))
        names += name.encode() + b"\0"
        body += content
    headers.append(struct.pack("<10I", len(names), 3, 0, 0, len(body), len(names) + 10, 0, 0, 1, 0))
    names += b".shstrtab\0"
    body += names
    struct.pack_into("<4sBB", body, 0, b"\x7fELF", 1, 1)
    struct.pack_into("<I", body, 0x20, len(body))
    struct.pack_into("<HHH", body, 0x2e, 40, len(headers), len(headers) - 1)
    return bytes(body + b"".join(headers))


class Link:
    """The reviewed shape, to break one rule at a time."""

    def __init__(self):
        self.code, self.data, self.symbols = copy.deepcopy(CODE), copy.deepcopy(DATA), dict(SYMBOLS)
        self.relocations = None  # object path -> its `readelf -rW`, to read them as main does

    def function(self, name):
        return next(entry for entries in self.code.values() for entry in entries if entry[0] == name)

    def failures(self, entry_rules=link.ENTRIES):
        addresses = {name: SECTIONS[section][2] + 0x10 * index
                     for section, entries in self.code.items() for index, (name, _, _) in enumerate(entries)}

        def resolve(text):
            return f"{addresses[text[1:]]:x} <{text[1:]}>" if text.startswith("@") else text

        disassembly, link_map, nm = [], ["Linker script and memory map"], []
        contents = {name: bytearray() for name in SECTIONS}
        for section, entries in self.code.items():
            link_map.append(f"{section} 0x{SECTIONS[section][2]:08x} 0x{0x10 * len(entries):x}")
            contents[section] = bytearray(0x10 * len(entries))
            for name, file, instructions in entries:
                at = addresses[name]
                nm.append(f"{at:08x} T {name}")
                disassembly.append(f"{at:08x} <{name}>:")
                for offset, instruction in enumerate(instructions):
                    mnemonic, _, operands = instruction.partition(" ")
                    # A whole "@name" operand may hold commas (a demangled signature).
                    operands = resolve(operands) if operands.startswith("@") else \
                        ",".join(resolve(part) for part in operands.split(","))
                    disassembly.append(f"{at + 4 * offset:08x}:\t00000013          \t{mnemonic}\t{operands}")
                link_map += [f" .text.{len(nm)}", f"                0x{at:08x}       0x10 /x/{file}"]
        for section, name, file, address, words in self.data:
            link_map += [section, f" {name}", f"                0x{address:08x}       0x{4 * len(words):x} {Path('/x') / file}"]
            values = b"".join(struct.pack("<I", addresses[word[1:]] if isinstance(word, str) else word)
                              for word in words)
            offset = address - SECTIONS[section][2]
            contents[section][len(contents[section]):] = bytes(max(0, offset + len(values) - len(contents[section])))
            contents[section][offset:offset + len(values)] = values
        contents[".dram0.newt_wifi"] += bytes(LENT_END - LENT_AT - len(contents[".dram0.newt_wifi"]))
        nm += [f"{address:08x} D {name}" for name, address in self.symbols.items()]
        image = link.Image(elf({name: (*SECTIONS[name][:3], bytes(content)) for name, content in contents.items()}),
                           "\n".join(nm), "\n".join(disassembly), "\n".join(link_map))
        chance = frozenset() if self.relocations is None else link.chance_words(
            image, lambda path: self.relocations[path], ROOT)
        return link.analyse(image, chance, entries=entry_rules)["failures"]


class WifiLinkGate(unittest.TestCase):
    def fails(self, edit, message):
        broken = Link()
        edit(broken)
        failures = broken.failures()
        self.assertTrue(any(message in failure for failure in failures), failures)

    def test_reviewed_shape_passes(self):
        self.assertEqual(Link().failures(), [])

    def test_a_check_without_the_hub_fails_on_any_hub_symbol(self):
        for name in (*link.HUB_LEAVES, "nhub_anything_else"):
            self.fails(lambda link_: link_.code[".flash.text"].append((name, MAIN, ["ret"])),
                       f"unreviewed Hub symbol: {name}")
        self.fails(lambda link_: link_.symbols.update(nhub_session=0x3fc8d000), "unreviewed Hub symbol: nhub_session")

    def test_a_hub_check_requires_and_restricts_every_hub_leaf(self):
        plain, hub = link.rust_entries()[0], link.rust_entries(hub=True)[0]
        self.assertEqual(set(hub) - set(plain), set(link.HUB_LEAVES))
        entries = {**link.ENTRIES, **{name: hub[name] for name in link.HUB_LEAVES}}

        def analysed(edit=lambda link_: None):
            shape = Link()
            shape.code[".flash.text"] += [(name, MAIN, ["ret"]) for name in link.HUB_LEAVES]
            shape.function(link.RUN)[2][:0] = [f"jal @{name}" for name in link.HUB_LEAVES]
            edit(shape)
            return shape.failures(entries)
        self.assertEqual(analysed(), [])
        for name in link.HUB_LEAVES:
            def reading(link_):
                link_.function("readerTask")[2][:] = [f"jal @{name}", "ret"]

            def absent(link_):
                link_.code[".flash.text"].remove(link_.function(name))
                link_.function(link.RUN)[2].remove(f"jal @{name}")
            self.assertIn(f"{name} is reached from outside update mode: ['readerTask']", analysed(reading))
            self.assertIn(f"missing {name}", analysed(absent))

    def test_multi_wifi_leaves_are_required_and_update_only(self):
        plain = link.rust_entries()[0]
        multi = link.rust_entries(multi_wifi=True)[0]
        sta = link.rust_entries(multi_wifi=True, dev_add_books_sta=True)[0]
        self.assertNotIn("newt_add_net_open_sta", sta)
        self.assertEqual(set(sta) - set(multi), {"newt_add_net_listen_sta", "newt_add_net_end_sta"})
        self.assertEqual(set(multi) - set(plain), {
            "newt_wifi_scan_observe", "newt_wifi_scan_begin", "newt_wifi_scan_status",
            "newt_wifi_scan_stop", "newt_wifi_scan_unobserve",
        })
        for name in set(sta) - set(plain):
            shape = Link()
            entries = {**link.ENTRIES, name: sta[name]}
            self.assertIn(f"missing {name}", shape.failures(entries))
            shape.code[".flash.text"].append((name, MAIN, ["ret"]))
            shape.function(link.RUN)[2].insert(0, f"jal @{name}")
            self.assertEqual(shape.failures(entries), [])
            shape.function("readerTask")[2].insert(0, f"jal @{name}")
            self.assertIn(f"{name} is reached from outside update mode: ['readerTask']", shape.failures(entries))

    def test_lent_range_holds_only_reviewed_wifi_inputs(self):
        def foreign(link_):
            link_.data[2] = (".dram0.newt_wifi", ".data.readerCache", MAIN, LENT_AT + 0x10, [0] * 4)

        def wifi_code(link_):
            link_.data[2] = (".dram0.newt_wifi", ".text.ppTask", "libpp.a(pp.o)", LENT_AT + 0x10, [0] * 4)

        def merged(link_):
            link_.data[4] = (".dram0.newt_wifi", ".rodata.readerTitle.str1.4", MAIN, LENT_AT + 0x18, [0])

        def shared_file(link_):
            link_.data[5] = (".dram0.newt_wifi", ".sbss.s_crypto_sha_aes_lock", LOCKS, LENT_AT + 0x14, [0])
        self.fails(foreign, "holds .data.readerCache of main.cpp.o")
        self.fails(shared_file, f"holds .sbss.s_crypto_sha_aes_lock of {LOCKS}")
        self.fails(wifi_code, "holds .text.ppTask of libpp.a(pp.o)")
        self.fails(merged, "holds .rodata.readerTitle.str1.4 of main.cpp.o")

    def test_lent_range_is_exactly_the_section_and_out_of_gp_reach(self):
        self.fails(lambda link_: link_.symbols.update(_newt_wifi_end=LENT_END - 8), "is not exactly")
        self.fails(lambda link_: link_.symbols.update({"__global_pointer$": LENT_AT - 0x400}), "gp-relative")

    def test_reading_code_never_reaches_wifi(self):
        def call(link_):
            link_.function("readerTask")[2][:] = ["jal @esp_wifi_init", "ret"]

        def lent_data(link_):
            link_.function("readerTask")[2][:] = ["lui a5,0x3fc8f", "sw zero,16(a5)", "ret"]

        def pointer(link_):
            link_.data[0] = (".dram0.data", ".data.readerState", MAIN, 0x3fc8d000, ["@esp_wifi_init", 0])
        self.fails(call, "readerTask (main.cpp.o) refers to Wi-Fi: ['esp_wifi_init']")
        self.fails(lent_data, "readerTask (main.cpp.o) refers to Wi-Fi: ['.data.phy_param']")
        self.fails(pointer, ".data.readerState (main.cpp.o) refers to Wi-Fi")

    def test_reading_code_never_reaches_the_lent_range_by_address(self):
        # Padding and merged constants are no node: a reference counts by its
        # address alone (Astra's store into the last four lent bytes).
        def padding(link_):
            link_.function("readerTask")[2][:] = ["lui a5,0x3fc8f", "sw zero,28(a5)", "ret"]

        def padding_pointer(link_):
            link_.data[0] = (".dram0.data", ".data.readerState", MAIN, 0x3fc8d000, [LENT_AT + 0x1c, 0])

        def merged(link_):
            link_.function("readerTask")[2][:] = ["lui a0,0x3fc8f", "addi a0,a0,24", "ret"]

        def aligned(link_):
            # A 4 KiB-aligned address is a lui alone, then `mv` (addi rd,rs,0).
            link_.function("readerTask")[2][:] = ["lui a0,0x3fc8f", "mv a0,a0", "ret"]

        def wifi_constant(link_):
            # A Wi-Fi constant in flash that points into the range is Wi-Fi's.
            link_.data.append((".flash.rodata", ".rodata.phy_tables", PHY, 0x3c000008, [LENT_AT + 0x1c]))
            link_.function("readerTask")[2][:] = ["lui a5,0x3c000", "lw a0,8(a5)", "ret"]
        self.fails(padding, "readerTask (main.cpp.o) refers to Wi-Fi: ['lent range +0x1c']")
        self.fails(padding_pointer, ".data.readerState (main.cpp.o) refers to Wi-Fi: ['lent range +0x1c']")
        self.fails(merged, "readerTask (main.cpp.o) refers to Wi-Fi: ['lent range +0x18']")
        self.fails(aligned, "readerTask (main.cpp.o) refers to Wi-Fi")
        self.fails(wifi_constant, "readerTask (main.cpp.o) refers to Wi-Fi: ['.rodata.phy_tables']")

    def test_only_a_relocated_word_in_newts_own_objects_points(self):
        # A word in Newt's own data (a font's pixels) can equal a Wi-Fi function's start by chance.
        def word(file, offsets):
            def edit(link_):
                link_.data[0] = (".dram0.data", ".data.readerState", file, 0x3fc8d000, ["@esp_wifi_init", 0])
                link_.relocations = {f"/x/{file}": "Relocation section '.rela.data.readerState' at offset 0x0:\n"
                                     + "".join(f"{offset:08x}  00000a01 R_RISCV_32  00000000  x + 0\n"
                                               for offset in offsets)}
            return edit
        chance = Link()
        word(MAIN, [4])(chance)
        self.assertEqual(chance.failures(), [])
        self.fails(word(MAIN, [0, 4]), ".data.readerState (main.cpp.o) refers to Wi-Fi")
        # An archive member's words stay pointers: its object is never read.
        self.fails(word("libreader.a(state.o)", []), ".data.readerState (libreader.a(state.o)) refers to Wi-Fi")
        unreadable = Link()
        word(MAIN, [])(unreadable)
        unreadable.relocations = {}
        self.assertRaises(KeyError, unreadable.failures)

    def test_sdk_archive_inside_repository_still_exposes_stored_wifi_pointer(self):
        archive = str(ROOT / ".toolchain/sdk/libreader.a")
        path = archive + "(state.o)"
        fixture = Link()
        fixture.data[0] = (".dram0.data", ".data.readerState", path, 0x3fc8d000, ["@esp_wifi_init", 0])
        fixture.relocations = {path: f"File: {path}\n"}
        self.assertTrue(any(".data.readerState" in failure and "refers to Wi-Fi" in failure
                            for failure in fixture.failures()))

    def test_entries_are_reached_only_from_update_mode(self):
        for name in (SCAN_WIFI, link.SCAN, link.RUN, LEND, link.SEAL, link.OPEN, JOIN_WIFI, link.CONNECT, FORGET_WIFI,
                     CONSTRUCTORS):
            self.fails(lambda link_, name=name: link_.function("readerTask")[2].insert(0, f"jal @{name}"),
                       f"{name} is reached from outside update mode")

    def test_https_root_allocator_is_update_only(self):
        rust, _, _ = link.rust_entries()
        for name in ("nh_http_open", "nh_http_cleanup"):
            fixture = Link()
            entries = {**link.ENTRIES, name: rust[name]}
            fixture.code[".flash.text"].append((name, MAIN, [f"jal @{GCM}", "ret"]))
            fixture.function(link.FETCH)[2].insert(0, f"jal @{name}")
            self.assertEqual(fixture.failures(entries), [])
            fixture.function("readerTask")[2].insert(0, f"jal @{name}")
            self.assertIn(f"{name} is reached from outside update mode: ['readerTask']", fixture.failures(entries))

    def test_library_entry_callers_are_update_mode_code(self):
        # The cipher's caller, reached from a reading path too, is not update
        # mode's. A reading path into the library makes it no longer Wi-Fi's,
        # so its own reach into Wi-Fi's files fails.
        def shared_caller(link_):
            link_.function("readerTask")[2].insert(0, f"jal @{SAVE}")

        def library(link_):
            link_.function("readerTask")[2].insert(0, f"jal @{GCM}")
        self.fails(shared_caller, f"{link.SEAL} is reached from outside update mode: ['{SAVE}']")
        self.fails(library, f"{GCM} (libmbedcrypto.a(gcm.c.obj)) refers to Wi-Fi: ['mbedtls_calloc']")

    def test_lend_names_only_the_range_start(self):
        self.fails(lambda link_: link_.function(LEND)[2].insert(2, "lw a1,16(a0)"),
                   "may refer only to the lent range's start")

    def test_missing_lend_fails(self):
        def remove(link_):
            link_.code[".flash.text"].remove(link_.function(LEND))
            link_.function(link.ENTER)[2][:] = [f"jal @{link.RUN}", "ret"]
        self.fails(remove, f"missing {LEND}")

    def test_startup_roots_are_reviewed(self):
        def new_call(link_):
            link_.function("s_set_default_wifi_log_level")[2].insert(0, "jal @heap_caps_add_region_with_caps")

        def new_root(link_):
            link_.data[3] = (".flash.rodata", ".init_array", WIFI, 0x3c000000,
                             ["@s_set_default_wifi_log_level", "@esp_wifi_init"])
            link_.symbols["__init_array_end"] = link_.symbols["_esp_system_init_fn_array_start"] = \
                link_.symbols["_esp_system_init_fn_array_end"] = 0x3c000008
        def boot_runs_deferred(link_):
            # esp-tls's DS lock constructor back in a boot list: every boot would keep its mutex.
            link_.symbols.update(_esp_system_init_fn_array_start=0x3c00000c, _esp_system_init_fn_array_end=0x3c000010)
        self.fails(new_call, "now calls ['esp_log_level_set', 'heap_caps_add_region_with_caps']")
        self.fails(boot_runs_deferred, "unreviewed startup root into Wi-Fi code: esp_ds_conn_lock")
        self.fails(new_root, "unreviewed startup root into Wi-Fi code: esp_wifi_init")

    def test_iram_never_calls_flash_resident_code(self):
        def call(link_):
            link_.function("uart_isr")[2][:] = ["jal @xRingbufferSend", "ret"]

        def resident(link_):
            link_.code[".iram0.text"].append(("phy_get_romfuncs", PHY, ["ret"]))

        def moved_call(link_):
            link_.function("uart_isr")[2][:] = ["jal @heap_caps_malloc_prefer", "ret"]

        def moved_resident(link_):
            moved = link_.function("heap_caps_malloc_prefer")
            link_.code[".flash.text"].remove(moved)
            link_.code[".iram0.text"].append(moved)
        self.fails(call, "IRAM uart_isr calls flash code: ['xRingbufferSend']")
        self.fails(resident, "phy_get_romfuncs of libphy.a(phy.o) is still in IRAM")
        self.fails(moved_call, "IRAM uart_isr calls flash code: ['heap_caps_malloc_prefer']")
        self.fails(moved_resident, f"heap_caps_malloc_prefer of {HEAP} is still in IRAM")

    def test_flash_function_patterns_keep_the_files_other_iram_code(self):
        # ld matches input section names as fnmatch does.
        patterns = link.wifi_sections.all_iram_but(".iram1.4").split()
        names = [".iram1"] + [f".iram1.{index}" for index in range(60)]
        self.assertEqual([name for name in names if not any(fnmatch.fnmatchcase(name, p) for p in patterns)],
                         [".iram1.4"])


# readelf --debug-dump=info for another unit and IDF's vfs_fat.c, as the
# pinned toolchain prints them: the other unit's FIL is not the context's.
DWARF = """
  Compilation Unit @ offset 0x100:
 <0><10b>: Abbrev Number: 1 (DW_TAG_compile_unit)
    <10c>   DW_AT_name        : (indirect string, offset: 0x1): /x/fatfs/src/ff.c
 <1><120>: Abbrev Number: 4 (DW_TAG_typedef)
    <121>   DW_AT_name        : FIL
    <125>   DW_AT_type        : <0x130>
 <1><130>: Abbrev Number: 23 (DW_TAG_structure_type)
    <131>   DW_AT_byte_size   : 48
  Compilation Unit @ offset 0x200:
 <0><20b>: Abbrev Number: 1 (DW_TAG_compile_unit)
    <20c>   DW_AT_name        : (indirect string, offset: 0x2): /x/esp-idf/components/fatfs/vfs/vfs_fat.c
 <1><220>: Abbrev Number: 4 (DW_TAG_typedef)
    <221>   DW_AT_name        : FIL
    <225>   DW_AT_type        : <0x230>
 <1><230>: Abbrev Number: 23 (DW_TAG_structure_type)
    <231>   DW_AT_byte_size   : 4136
 <1><240>: Abbrev Number: 4 (DW_TAG_typedef)
    <241>   DW_AT_name        : (indirect string, offset: 0x3): vfs_fat_ctx_t
    <245>   DW_AT_type        : <0x250>
 <1><250>: Abbrev Number: 23 (DW_TAG_structure_type)
    <251>   DW_AT_byte_size   : 8832
"""
MOUNT = {"firmware/sd_library.cpp": "  mounted_ = SD.begin(board.sd.cs, SPI, spiHz, kSdMountPoint, 3, false);\n"}


TEXT = 0x42000000
NONE, CALL_PLT, PCREL_HI20, PCREL_LO12_I, PCREL_LO12_S, HI20, LO12_I, LO12_S, TPREL_LO12_I, RELAX = (
    0, 19, 23, 24, 25, 26, 27, 28, 30, 51)
GP_LO12_I, GP_LO12_S, GP = 70, 71, 0x3fc8d800


def firmware(code=bytes(24)):
    return elf({".flash.text": (1, 6, TEXT, code)})


def side(symbols, entries, code=bytes(24), extra=None):
    """firmware.relocs.elf: `code` at TEXT, a symbol table (index 0 is the null
    symbol) and the relocations (offset, type, symbol, addend) against it."""
    table = b"".join(struct.pack("<IIIBBH", 0, value, 0, 0, 0, 0) for value in [0, *symbols])
    rela = b"".join(struct.pack("<IIi", TEXT + offset, symbol << 8 | kind, addend)
                    for offset, kind, symbol, addend in entries)
    return elf({".flash.text": (1, 6, TEXT, code), ".symtab": (2, 0, 0, table),
                ".rela.flash.text": (4, 0x40, 0, rela, 2, 1), **(extra or {})})


def referred(listing, relocated=None, gp=None):
    """references() of one function given as `address: instruction  # note` lines."""
    text = "\n".join(["42000000 <f>:"] + [
        "{}:\t00000013          \t{}".format(*(part.strip() for part in line.split(":", 1))) for line in listing])
    return wifi_link_image.references(wifi_link_image.parse_functions(text)[0], gp, relocated or {})


CALLED = ([0x42000100], [(20, CALL_PLT, 1, 0)])  # one code relocation


class Relocations(unittest.TestCase):
    """The linker's relocations add to the addresses objdump resolves."""

    def test_each_instruction_gets_its_relocations_values(self):
        symbols = [0x3fc8f000, 0x3c230010, 0x3fc90000, TEXT + 12, 0x42000100]
        entries = [(0, HI20, 1, 4), (4, LO12_I, 1, 4), (4, RELAX, 0, 0), (8, LO12_S, 2, -2),
                   (12, PCREL_HI20, 3, 8), (16, PCREL_LO12_I, 4, 0), (20, CALL_PLT, 5, 0)]
        self.assertEqual(wifi_link_image.relocations(side(symbols, entries), firmware()), {
            TEXT: [(HI20, 0x3fc8f004)], TEXT + 4: [(LO12_I, 0x3fc8f004), (RELAX, 0)],
            TEXT + 8: [(LO12_S, 0x3c23000e)], TEXT + 12: [(PCREL_HI20, 0x3fc90008)],
            TEXT + 16: [(PCREL_LO12_I, 0x3fc90008)], TEXT + 20: [(CALL_PLT, 0x42000100)]})

    def test_pcrel_lo_addend_moves_its_auipcs_target(self):
        symbols = [0x3c230000, TEXT]
        entries = [(0, PCREL_HI20, 1, 0), (8, PCREL_LO12_I, 2, 4), (12, PCREL_LO12_S, 2, -4)]
        relocated = wifi_link_image.relocations(side(symbols, entries), firmware())
        self.assertEqual((relocated[TEXT + 8], relocated[TEXT + 12]),
                         ([(PCREL_LO12_I, 0x3c230004)], [(PCREL_LO12_S, 0x3c22fffc)]))
        # The call clears a3, so only the relocation names the load's target.
        listing = ["42000000: auipc a3,0xfa230", "42000004: jal 42000100 <leaf>", "42000008: lw a0,-28(a3)"]
        self.assertIn(0x3c230004, referred(listing, relocated))

    def test_pcrel_lo_without_its_pcrel_hi_stops(self):
        with self.assertRaisesRegex(RuntimeError, "pcrel_lo at 42000010 has no pcrel_hi at 4200000c"):
            wifi_link_image.relocations(side([TEXT + 12], [(16, PCREL_LO12_I, 1, 0)]), firmware())

    def test_side_elf_must_load_exactly_firmware_elfs_bytes(self):
        wifi_link_image.relocations(side(*CALLED), firmware())
        patched = bytearray(24)
        patched[5] = 1
        for broken, message in ((side(*CALLED, bytes(patched)), "relocation image's .flash.text differs"),
                                (side(*CALLED, bytes(28)), "relocation image's .flash.text differs"),
                                (side(*CALLED, extra={".flash.rodata": (1, 2, 0x3c000000, bytes(4))}),
                                 "loaded sections differ")):
            with self.subTest(message=message), self.assertRaisesRegex(RuntimeError, message):
                wifi_link_image.relocations(broken, firmware())

    def test_missing_side_elf_stops(self):
        with self.assertRaisesRegex(RuntimeError, "no firmware.relocs.elf beside firmware.elf"):
            link.relocation_image(ROOT / ".build/absent/firmware.relocs.elf", firmware())

    def test_side_elf_without_code_relocations_stops(self):
        # firmware.elf itself, or a stripped side ELF, would silently add nothing.
        for broken in (firmware(), side([], [])):
            with self.assertRaisesRegex(RuntimeError, "keeps no code relocations"):
                wifi_link_image.relocations(broken, firmware())

    def test_load_note_without_a_relocation_stays(self):
        # HI20 names the base object; the load reaches the next one at +4 with
        # no relocation of its own, across a call that may preserve a3.
        listing = ["42000000: lui a3,0x3c230", "42000004: jal 42000100 <leaf>", "42000008: lbu a0,4(a3) # 3c230004"]
        self.assertEqual(referred(listing, {TEXT: [(HI20, 0x3c230000)]}), {0x3c230000, 0x42000100, 0x3c230004})
        # A tail-called label's load, whose base comes from its caller.
        self.assertEqual(referred(["42000000: lbu a0,4(a3) # 3c230004"]), {0x3c230004})

    def test_relocations_add_to_load_store_and_addi_notes(self):
        listing = ["42000000: lbu a5,0(a3) # 3c230000", "42000004: sw a0,8(a4) # 3c230008",
                   "42000008: addi a0,a0,-336 # 3c230010", "4200000c: mv a1,a1"]
        relocated = {TEXT: [(LO12_I, 0x3fc8f004), (RELAX, 0)], TEXT + 4: [(LO12_S, 0x3fc8f008), (NONE, 0)],
                     TEXT + 8: [(LO12_I, 0x3fc8f010)], TEXT + 12: [(LO12_I, 0x3fc8f000)]}
        self.assertEqual(referred(listing, relocated), {0x3c230000, 0x3c230008, 0x3c230010, 0x3fc8f004,
                                                        0x3fc8f008, 0x3fc8f010, 0x3fc8f000})

    def test_pcrel_pair_and_lui_name_their_address(self):
        # Without notes, and with the call clearing a3, only relocations name these.
        listing = ["42000000: lui a3,0x3fc8f", "42000004: jal 42000100 <leaf>", "42000008: lbu a0,4(a3)",
                   "4200000c: auipc a5,0x0", "42000010: jal 42000100 <leaf>", "42000014: lw a0,8(a5)"]
        relocated = {TEXT: [(HI20, 0x3fc8f000)], TEXT + 12: [(PCREL_HI20, 0x3fc90008)],
                     TEXT + 20: [(PCREL_LO12_I, 0x3fc90008)]}
        self.assertEqual(referred(listing, relocated), {0x3fc8f000, 0x42000100, 0x3fc90008})

    def test_calls_jumps_and_branches_keep_their_notes(self):
        self.assertEqual(referred(["42000000: jalr ra,8(t1) # 42000040", "42000004: jr 12(t2) # 42000050",
                                   "42000008: beqz a0,42000010 <f+0x10>"]), {0x42000040, 0x42000050, 0x42000010})

    def test_gp_relaxed_lo12_reads_its_base_and_immediate(self):
        # ld relaxes a lo12 onto gp, or onto zero for an undefined weak symbol.
        listing = ["42000000: lw a0,112(gp) # 3fc8d870", "42000004: sw a1,-4(gp)", "42000008: mv a2,gp",
                   "4200000c: li a5,0"]
        relocated = {TEXT: [(GP_LO12_I, 112)], TEXT + 4: [(GP_LO12_S, 0xfffffffc)], TEXT + 8: [(GP_LO12_I, 0)],
                     TEXT + 12: [(GP_LO12_I, 0)]}
        self.assertEqual(referred(listing, relocated, GP), {GP + 112, GP - 4, GP, 0})
        for broken in ("lw a0,116(gp)", "lw a0,112(a5)"):
            with self.subTest(broken=broken), self.assertRaisesRegex(RuntimeError, "does not match its relaxed"):
                referred([f"42000000: {broken}"], {TEXT: [(GP_LO12_I, 112)]}, GP)

    def test_unread_relocation_type_at_a_load_stops(self):
        for instruction in ("lw a0,0(a0)", "mv a0,a1"):  # objdump's mv is addi rd,rs,0
            with self.subTest(instruction=instruction), self.assertRaisesRegex(
                    RuntimeError, f"{instruction[:2]} at 42000000 has relocation type 30"):
                referred([f"42000000: {instruction}"], {TEXT: [(TPREL_LO12_I, 0)]})
        self.assertEqual(referred(["42000000: jal 42000100 <leaf>"], {TEXT: [(CALL_PLT, 0x42000100)]}), {0x42000100})


class LentHeapGate(unittest.TestCase):
    """4. The lent range holds the SD card's FATFS context: 8,832 + 3 x 4,136
    = 21,240 B, a 21,504 B TLSF block, plus the lent heap's own overhead."""

    def test_range_that_holds_the_context_passes(self):
        failures, receipt = wifi_lent_heap.lent_heap(22528, DWARF, MOUNT)
        self.assertEqual(failures, [])
        self.assertEqual((receipt["request"], receipt["block"], receipt["needed"]), (21240, 21504, 22528))
        native = {"rust/salamander/board/native/board.cpp":
                  "return SD.begin(board.sd.cs, SPI, hz, kSdMountPoint, 3, false) ? NB_OK : NB_IO;"}
        self.assertEqual(wifi_lent_heap.lent_heap(22528, DWARF, native), (failures, receipt))

    def test_range_too_small_for_the_context_fails(self):
        self.assertIn("raise LENT_FLOOR", wifi_lent_heap.lent_heap(22527, DWARF, MOUNT)[0][0])
        more_files = {"firmware/sd_library.cpp": MOUNT["firmware/sd_library.cpp"].replace(", 3,", ", 4,")}
        self.assertIn("26624 B needed", wifi_lent_heap.lent_heap(22528, DWARF, more_files)[0][0])
        bigger = DWARF.replace("byte_size   : 8832", "byte_size   : 9832")
        self.assertIn("23552 B needed", wifi_lent_heap.lent_heap(22528, bigger, MOUNT)[0][0])

    def test_block_rounds_to_the_lent_heaps_classes(self):
        # 21,600 B: a 22,016 B block with 32 classes, but 22,528 B with the 16
        # that tlsf_create makes for a heap between 16 KiB and 256 KiB.
        context = DWARF.replace("byte_size   : 8832", "byte_size   : 9192")
        self.assertIn("23552 B needed", wifi_lent_heap.lent_heap(23040, context, MOUNT)[0][0])
        self.assertEqual([wifi_lent_heap.tlsf_block(21600, heap) for heap in (16384, 22528, 262145)],
                         [22528, 22528, 22016])

    def test_unreadable_context_size_fails(self):
        def fails(dwarf, sources, message):
            self.assertIn(message, wifi_lent_heap.lent_heap(22528, dwarf, sources)[0][0])
        fails(DWARF.replace("vfs_fat_ctx_t", "ctx"), MOUNT, "no typedef vfs_fat_ctx_t")
        fails(DWARF.replace("<221>   DW_AT_name        : FIL", "<221>   DW_AT_name        : FILE"), MOUNT,
              "no typedef FIL")
        fails(DWARF, {}, "found 0")
        fails(DWARF, {**MOUNT, "src/other.cpp": MOUNT["firmware/sd_library.cpp"]}, "found 2")
        fails(DWARF, {"firmware/sd_library.cpp": "SD.begin(cs, SPI, hz, kSdMountPoint);"}, "max_files as a literal")

class ObjectMetadata(unittest.TestCase):
    def test_archive_member_must_be_present_once(self):
        archive = "File: libapp.a(first.o)\nfirst\nFile: libapp.a(second.o)\nsecond\n"
        self.assertEqual(member_text(archive, "first.o"), "\nfirst\n")
        for text, member in ((archive, "missing.o"), (archive + archive, "first.o")):
            with self.assertRaisesRegex(RuntimeError, "Expected one relocation member"):
                member_text(text, member)

    def test_merged_literals_require_section_flags_no_relocations_and_bounded_placement(self):
        path = str(ROOT / ".build/rust-app/target/libapp.a") + "(app.o)"
        image = SimpleNamespace(inputs=[
            dict(name=".rodata.str1.1", address=0x1000, size=128, path=path),
            dict(name=".rodata.callbacks", address=0x1010, size=8, path=path)])
        header = "File: libapp.a(app.o)\n"
        section = "  [ 1] .rodata.str1.1 PROGBITS 00000000 000040 000080 01 AMS 0 0 1\n"
        self.assertEqual(literal_string_ranges(image, lambda _: header + section, ROOT), [(0x1000, 0x1010)])
        relocated = "Relocation section '.rela.rodata.str1.1' at offset 0x0:\n00000000 00000a01 R_RISCV_32 x + 0\n"
        for metadata in (section.replace("AMS", "AMSW"), section.replace("AMS", "AM"), section + relocated):
            self.assertEqual(literal_string_ranges(image, lambda _: header + metadata, ROOT), [])

    def test_project_archive_words_still_require_relocations_for_pointers(self):
        path = ".build/rust-app/target/libapp.a(app.o)"
        image = SimpleNamespace(nodes=[dict(kind="code", name="callback", address=0x42000000),
                                       dict(kind="data", name=".data.callbacks", address=0x1000)],
                                inputs=[dict(name=".data.callbacks", address=0x1000, path=path)],
                                words=lambda _: [(0x1000, 0x42000000)])
        header = "File: libapp.a(app.o)\n"
        self.assertEqual(link.chance_words(image, lambda _: header, ROOT), {0x1000})
        metadata = "Relocation section '.rela.data.callbacks' at offset 0x0:\n00000000 00000a01 R_RISCV_32 x + 0\n"
        self.assertEqual(link.chance_words(image, lambda _: header + metadata, ROOT), set())
        with self.assertRaisesRegex(RuntimeError, "Expected one relocation member"):
            link.chance_words(image, lambda _: "File: libapp.a(other.o)\n", ROOT)

    def test_atlas_address_literal_requires_read_only_section_and_no_relocation(self):
        for symbol in ("6native6NATIVE", "7curated18newt_reading_serif4data16BoldItalicGlyphs",
                       "7curated18newt_reading_serif6native18BoldItalic34Bitmap"):
            name = f".rodata._ZN17newt_reader_atlas{symbol}17hc3b6e16c49279703E"
            image = SimpleNamespace(nodes=[dict(kind="data", name=name, address=0x1000),
                                           dict(kind="data", name=".rodata.callbacks", address=0x3c100000)],
                                    inputs=[dict(name=name, address=0x1000, path=".build/libapp.a(app.o)")],
                                    node_at=lambda value: 1 if 0x3c100000 <= value < 0x3c100020 else None,
                                    words=lambda node: [(0x1004, 0x3fc91a00), (0x1008, 0x3c100008)]
                                    if node["address"] == 0x1000 else [])
            header = "File: libapp.a(app.o)\n"
            section = f"  [ 1] {name} PROGBITS 00000000 000040 000020 00 A 0 0 4\n"
            relocated = f"Relocation section '.rela{name}' at offset 0x0:\n00000004 00000a01 R_RISCV_32 x + 0\n"
            lent = range(0x3fc8ee78, 0x3fc94678)
            self.assertEqual(link.chance_words(image, lambda _: header + section, ROOT, lent=lent), {0x1004, 0x1008})
            for unverifiable in ("", section.replace(" A ", " WA ")):
                self.assertEqual(link.chance_words(image, lambda _: header + unverifiable, ROOT, lent=lent), set())
            for offset, retained in (("00000003", {0x1008}), ("00000004", {0x1008}), ("00000008", {0x1004})):
                proof = section + relocated.replace("00000004", offset)
                self.assertEqual(link.chance_words(image, lambda _: header + proof, ROOT, lent=lent), retained)
        other = ".rodata.other_descriptors"
        image.nodes[0]["name"] = image.inputs[0]["name"] = other
        self.assertEqual(link.chance_words(image, lambda _: header + section.replace(name, other), ROOT, lent=lent), set())

    def test_sdk_and_other_non_build_archives_stay_conservative(self):
        image = SimpleNamespace(nodes=[dict(kind="code", name="callback", address=0x42000000),
                                       dict(kind="data", name=".rodata.str1.1", address=0x1000)],
                                inputs=[], words=lambda _: [(0x1000, 0x42000000)])
        for archive in (".toolchain/sdk/libc.a", "libapp.a", ".build/../.toolchain/sdk/libc.a",
                        "/external/sdk/libc.a"):
            for path in (archive, str(ROOT / archive)):
                with self.subTest(path=path):
                    image.inputs = [dict(name=".rodata.str1.1", address=0x1000, size=4, path=path + "(app.o)")]
                    read = mock.Mock(side_effect=AssertionError("External archives must not be read"))
                    self.assertEqual(link.chance_words(image, read, ROOT), set())
                    self.assertEqual(literal_string_ranges(image, read, ROOT), [])
                    read.assert_not_called()


if __name__ == "__main__":
    unittest.main()
