"""Link the Rust app archive into the bench image's existing native SDK build."""
from pathlib import Path
import re
import struct
import sys


Import('env')
root = Path(env.subst('$PROJECT_DIR'))
rust_lane = ('rust-app-sd-maint'
             if 'regional-dev-usb-sd-maint' in Path(env.subst('$BUILD_DIR')).parts
             else 'rust-app')
linker = root / '.build' / rust_lane / 'ld/rust_cfi.ld'
linker.parent.mkdir(parents=True, exist_ok=True)
# Rust aborts across the SDK boundary; keep its unwind rules offline in the ELF.
linker.write_text('''SECTIONS {
  .debug_frame 0 : {
    __newt_rust_debug_cfi_start = .;
    *libnewt_app_image.a:newt_app_image-*.rcgu.o(.debug_frame)
    __newt_rust_debug_cfi_end = .;
    *(.debug_frame)
  }
  /DISCARD/ : { *libnewt_app_image.a:newt_app_image-*.rcgu.o(.eh_frame) }
  .newt.hub 0 : { *(.newt.hub) }
}
INSERT BEFORE .flash.rodata;
ASSERT(__newt_rust_debug_cfi_end > __newt_rust_debug_cfi_start,
       "Rust debugger CFI missing; rebuild Rust before linking")
''')
env.Append(LIBS=[env.File(f'$PROJECT_DIR/.build/{rust_lane}/target/riscv32imc-unknown-none-elf/release/libnewt_app_image.a')],
           LINKFLAGS=['-Wl,-T,' + str(linker)])


# Hub code is in an image exactly when its build has the one switch,
# -DNEWT_HUB or -DNEWT_HUB=1 (tools/daily_firmware.py, which also builds the
# Rust archive with `hub`). Each unit compiled with Hub on marks the
# .newt.hub section of its object: every C/C++ unit with a `C` through
# rust/firmware/native/newt_hub.h, force-included and the only reader of
# NEWT_HUB, and the Rust archive with an `R` through each crate's `hub`
# feature (rust/hub-mark), which every other Hub feature, such as
# newt-reader-ui's `hub-demo`, turns on. rust/firmware/lib.rs puts one `N` in every image,
# so a lost or discarded section can't pass for a Hub-off image. The section
# is not allocated (the script above places it, so the SDK's orphan warnings
# stay quiet): it is in the ELF but never in firmware.bin, and the linker
# keeps a unit's mark whenever it keeps any of that unit's code. So a Hub-off
# image holds only the `N`, and a Hub-on image needs both a `C` and an `R`.
# Threat model: honest mistakes and ordinary build changes. A compromised
# toolchain, hand-edited outputs or a header that lies are out of scope.


def hub_marks(image: Path) -> bytes:
    """The .newt.hub section of a little-endian ELF32 image: empty if it has none."""
    data = image.read_bytes()
    table, = struct.unpack_from('<I', data, 0x20)
    size, count, names = struct.unpack_from('<HHH', data, 0x2e)
    headers = [struct.unpack_from('<6I', data, table + index * size) for index in range(count)]
    for name, _, _, _, offset, length in headers:
        start = headers[names][4] + name
        if data[start:data.index(b'\0', start)] == b'.newt.hub':
            return data[offset:offset + length]
    return b''


def check_hub_marks(target, source, env) -> int:
    """After a link: stop, and leave no image, unless its marks match the switch."""
    image = Path(str(target[0]))
    try:
        marks = hub_marks(image)
    except (OSError, ValueError, struct.error):
        marks = b''
    if set(marks) == set(b'NCR' if hub else b'N'):
        return 0
    # One write: both links run their checks in parallel threads.
    sys.stdout.write(f"Hub mismatch: {image} has the Hub marks {marks!r}, but this build is Hub-{'on' if hub else 'off'}\n")
    image.unlink(missing_ok=True)
    return 1


# tools/verify-wifi-link.py reads code's addresses from the linker's
# relocations. A second link of the same inputs keeps them, in
# firmware.relocs.elf with its own map, so firmware.elf, firmware.map and
# firmware.bin stay exactly as they are. The verifier stops unless both
# ELFs load the same bytes. firmware.bin waits for it, so SCons relinks it
# whenever it is missing or out of date. `-t nobuild` makes
# no program to link, so there is no side link either.
if env.get('PIOMAINPROG'):
    hub = re.search(r'(?<!\S)-DNEWT_HUB(=1)?(?!\S)', env.subst('$_CPPDEFFLAGS')) is not None
    side = env.Clone(PROGNAME=env['PROGNAME'] + '.relocs')
    side.Append(LINKFLAGS=['-Wl,--emit-relocs'])
    programs = [env['PIOMAINPROG'], side.Program(side.subst('$PROGPATH'), env['PIOBUILDFILES'])]
    env.Depends(env.subst('$BUILD_DIR/${PROGNAME}.bin'), programs[1])
    for program in programs:
        env.AddPostAction(program, env.Action(check_hub_marks, 'Checking Hub marks in $$TARGET'))
