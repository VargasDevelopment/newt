"""Link the selected A4 Rust archive into the pinned S3 SDK image."""
import os
from pathlib import Path

Import('env')

archive = os.environ.get('NEWT_A4_ARCHIVE')
if not archive:
    raise RuntimeError('NEWT_A4_ARCHIVE must name the exact built A4 Rust archive')
archive_path = Path(archive)
if not archive_path.is_file():
    raise RuntimeError(f'Missing A4 Rust archive: {archive_path}')
linker = Path(env.subst('$BUILD_DIR')) / 'newt_a4_hub_marks.ld'
linker.parent.mkdir(parents=True, exist_ok=True)
linker.write_text('SECTIONS { .newt.hub 0 : { *(.newt.hub) } }\nINSERT BEFORE .flash.rodata;\n')
env.Append(LIBS=[env.File(str(archive_path))],
           LINKFLAGS=["-Wl,-u,newt_a4_image_descriptor", "-Wl,-T," + str(linker)])
