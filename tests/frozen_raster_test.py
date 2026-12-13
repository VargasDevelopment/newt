"""Render the frozen rasters and Stage Home on real and fixture screens, and
check Home's one-pass Direct planes against its two plane paints."""
import importlib.util
from pathlib import Path
import shutil
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location('raster_support', ROOT / 'rust/tests/inflate/run_support.py')
support = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = support
SPEC.loader.exec_module(support)
HOST = 'x86_64-unknown-linux-gnu'
DIRECT_PASS = 'DIRECT 0 of 27 one-pass Home paints differ'
CANVAS = 'stage-home/src/canvas.rs'
# Each control breaks the one-pass paint on a panel whose paper takes that path.
CONTROLS = (
    ((792, 528, None), 'native Lsb pixel takes the Msb bit',
     'portrait_native_bit(x as usize, y as usize), tone & 1 != 0)',
     'portrait_native_bit(x as usize, y as usize), tone & 2 != 0)'),
    ((768, 552, 'ButtonHints'), 'inset native paper keeps portrait order',
     '|x, y| portrait_native_bit(x as usize, y as usize))', '|x, y| (y * WIDTH + x) as usize)'),
    ((792, 528, None), 'Msb plane takes the Lsb tone bit',
     'HomePlane::Msb => tone & 2 != 0,', 'HomePlane::Msb => tone & 1 != 0,'),
)
sys.path.insert(0, str(ROOT / 'tools'))
from gate_tier import negative_controls  # noqa: E402


def panel_fixture(device, width, height, footer):
    """Rewrites the X3 device facts as a fixture panel."""
    text = device.read_text()
    anchor = 'native_width: 792, native_height: 528'
    support.require(text.count(anchor) == 1, 'one panel fixture anchor')
    text = text.replace(anchor, f'native_width: {width}, native_height: {height}')
    if footer:
        text = text.replace('safe: Insets::ZERO,', 'safe: Insets { top: 24, right: 24, bottom: 8, left: 24 },')
        text = text.replace('footer: FooterPolicy::ButtonHints,', f'footer: FooterPolicy::{footer},')
    # The wider fixture has the same chin buttons as X3 shifted
    # with its raster band. Its device facts must describe them.
    centres = (95, 201, 331, 437)
    left = (height - 528) // 2
    shifted = ', '.join(str(centre + left) for centre in centres)
    anchor = 'hints: HintPlacement::Rail { centres: [95, 201, 331, 437] },'
    support.require(text.count(anchor) == 1, 'one rail fixture anchor')
    hints = 'None' if footer == 'None' else f'Rail {{ centres: [{shifted}] }}'
    device.write_text(text.replace(anchor, f'hints: HintPlacement::{hints},'))


def render(tools, original, evidence, fixture, mutation=None):
    """The harness output on one panel fixture, or on the real A4 profile when
    `fixture` is None; `mutation` is (old, new) in the canvas."""
    with tempfile.TemporaryDirectory(prefix='panel-', dir=evidence) as name:
        case = Path(name)
        source = case / 'source'
        source.mkdir()
        workspace = source / 'rust'
        support.copy_workspace(ROOT / 'rust', workspace)
        if mutation:
            canvas = workspace / CANVAS
            text = canvas.read_text()
            support.require(text.count(mutation[0]) == 1, 'one control anchor')
            canvas.write_text(text.replace(*mutation))
        if fixture:
            panel_fixture(workspace / 'salamander/device/x3.rs', *fixture)
        harness = source / 'raster.rs'
        shutil.copyfile(ROOT / 'tests/frozen_raster.rs', harness)
        sealed = support.SourceSeal(source)
        output = case / 'output'
        output.mkdir()
        run = support.Run(output, tools, time.monotonic() + 180)
        try:
            with support.source_commands([original, sealed]):
                target = case / 'target'
                run.cargo(workspace, target, 'build', '--release', '--lib',
                          '-p', 'newt-system-ui', '-p', 'newt-stage-home', '--target', HOST,
                          *(() if fixture else ('--features', 'newt-core/a4')))
                deps = target / HOST / 'release/deps'
                libraries = {p.name[3:].split('-')[0]: p for p in deps.glob('libnewt_*.rlib')}
                binary = case / 'raster'
                command = [tools['rustc'], '--edition=2024', '-Dwarnings', '-Cpanic=abort',
                           '-Clto=fat', '-Ccodegen-units=1', '-Copt-level=s',
                           '-Clinker=' + str(tools['clang++']), '-Clink-arg=--no-default-config',
                           '-Clink-arg=--ld-path=' + str(tools['native-ld']),
                           '-L', 'dependency=' + str(deps)]
                for crate, path in libraries.items():
                    command += ['--extern', crate + '=' + str(path)]
                run.run([*command, harness, '-o', binary], workspace)
                return run.execute([binary], workspace)
        finally:
            sealed.close()


def main():
    support.install_signal_handlers()
    tools = support.verify_tools()
    evidence = ROOT / '.build/frozen-raster'
    evidence.mkdir(parents=True, exist_ok=True)
    original = support.SourceSeal(ROOT / 'rust')
    footer_reference = None
    try:
        for width, height, footer in ((792, 528, None), (768, 552, None), (800, 552, None),
                                      (768, 552, 'ButtonHints'), (768, 552, 'None')):
            lines = render(tools, original, evidence, (width, height, footer)).splitlines()
            support.require(DIRECT_PASS in lines, 'one-pass Home Direct planes equal the two plane paints')
            print(DIRECT_PASS, flush=True)
            rendered = '\n'.join(line for line in lines if not line.startswith('DIRECT '))
            if footer:
                expected = f'PASS inset Stage Home on {height}x{width} with {footer}'
                support.require(rendered.strip() == expected, 'inset Stage Home render and footer policy')
                print(rendered.strip(), flush=True)
                continue
            footers = [line for line in rendered.splitlines() if line.startswith('FOOTER ')]
            support.require(len(footers) == 3, 'three footer planes')
            if footer_reference is None:
                footer_reference = footers
            support.require(footers == footer_reference, 'translated footer equals the unchanged X3 cutout')
            print('\n'.join(line for line in rendered.splitlines()
                            if not line.startswith('FOOTER ')), flush=True)
        # The real A4 profile adds touch-first Home drawing the fixtures lack.
        support.require(DIRECT_PASS in render(tools, original, evidence, None).splitlines(),
                        'one-pass Home Direct planes equal the two plane paints on A4')
        print(f'{DIRECT_PASS} on the A4 profile', flush=True)
        if negative_controls(__file__):
            for fixture, label, old, new in CONTROLS:
                lines = render(tools, original, evidence, fixture, (old, new)).splitlines()
                support.require(DIRECT_PASS not in lines and any(line.startswith('DIRECT ') for line in lines),
                                f'negative control survived: {label}')
                print(f'PASS: negative control caught: {label}', flush=True)
    finally:
        original.close()
    support.require(tools == support.verify_tools(), 'pinned tools changed')


if __name__ == '__main__':
    main()
