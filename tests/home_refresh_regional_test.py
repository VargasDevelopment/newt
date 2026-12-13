"""Compile the patched facade and both X3 controllers with recording buses."""
import json
from pathlib import Path
import os
import shutil
import subprocess
import sys
import tempfile
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from host_common import COMPILER
from gate_tier import negative_controls
import preview_driver
import rust_preview

ROOT = Path(__file__).resolve().parents[1]
STUBS = ROOT / 'vendor/freeink-sdk/libs/display/FreeInkDisplay/test/host/pro_stubs'
BUILD_ROOT = ROOT / '.build'
SDK = LIB = BUILD = None


def compile_focus_table():
    """Link the native shim against the Rust data used by the actual preview build."""
    link = json.loads(rust_preview.LINK.read_text())
    command = link['command']
    crates = [next(arg for arg in command if arg.startswith(name + '='))
              for name in ('newt_c3_board', 'newt_stage_home')]
    dependencies = Path(crates[0].split('=', 1)[1]).parent / 'deps'
    obj = BUILD / 'stage-focus.o'
    rustc = [link['environment']['RUSTC'], '--edition=2024', '--crate-type=lib',
             '--crate-name=stage_focus_test', '-Cpanic=abort', '--emit=obj',
             '-L', f'dependency={dependencies}',
             *[word for crate in crates for word in ('--extern', crate)], '-o', str(obj), '-']
    prefix = '#![no_std]\nuse newt_stage_home::STAGE_FOCUS_REGIONS;\n'
    source = prefix + 'newt_c3_board::export_stage_focus_regions!(STAGE_FOCUS_REGIONS);\n'
    if negative_controls(__file__):
        rejected = {
            'unaligned column': ('regions[0].x += 1;', 'first.x % 8'),
            'unaligned width': ('regions[0].width += 1;', 'first.width % 8'),
            'empty region': ('regions[1].height = 0;', 'region.height'),
            'wrong strip': ('regions[1].x += 8;', 'region.x == first.x'),
            'overlap': ('regions[1].y = regions[0].y;', 'region.height'),
            'out of bounds': ('regions[0].x = u16::MAX - 7;', 'super::WIDTH'),
            'oversized strip': ('regions[0].width = 16; regions[1].width = 16; regions[2].width = 16;',
                                '<= 480'),
        }
        for name, (edit, reason) in rejected.items():
            invalid = prefix + f'''
const INVALID: [newt_c3_board::grayscale::NativeRegion; 3] = {{
    let mut regions = STAGE_FOCUS_REGIONS;
    {edit}
    regions
}};
newt_c3_board::export_stage_focus_regions!(INVALID);
'''
            result = subprocess.run(rustc, input=invalid, text=True, capture_output=True, cwd=ROOT)
            if result.returncode == 0 or 'error[E0080]' not in result.stderr or reason not in result.stderr:
                raise AssertionError(f'{name} must fail its Rust const check:\n{result.stderr}')
        print('PASS: the linked Rust focus export rejects invalid plans at compile time', flush=True)
    subprocess.run(rustc, input=source, text=True, check=True, cwd=ROOT)
    return obj


def run_suite():
    BUILD.mkdir(exist_ok=True)
    focus_table = compile_focus_table()
    for folder in ('src/driver', 'src/lut', 'src/bus', 'include', 'salamander'):
        (BUILD / folder).mkdir(parents=True, exist_ok=True)
    for name in ('board.h', 'grayscale.cpp'):
        shutil.copy2(ROOT / 'rust/salamander/board/native' / name, BUILD / 'salamander' / name)
    for name in ('FreeInkDisplay.h', 'GrayscaleCapabilities.h'):
        shutil.copy2(LIB / 'include' / name, BUILD / 'include' / name)
    facade = (LIB / 'src/FreeInkDisplay.cpp').read_text()
    # The host sdkconfig disables PM, making the facade's RAII guard trivial.
    (BUILD / 'src/FreeInkDisplay.cpp').write_text(
        facade.replace('DisplayPmLock pmLock;', '[[maybe_unused]] DisplayPmLock pmLock;'))
    for name in ('PanelDriver.h', 'Uc8253X3Driver.h', 'Uc8253X3Driver.cpp', 'Uc8279Driver.h', 'Uc8279Driver.cpp'):
        shutil.copy2(LIB / 'src/driver' / name, BUILD / 'src/driver' / name)
    # Read the hardware receipts alongside the bus trace in the conditioning test.
    driver_header = BUILD / 'src/driver/Uc8279Driver.h'
    driver_header.write_text(driver_header.read_text().replace(' private:', ' public:'))
    for name in ('Uc8253X3Luts.h', 'UltraChipDirectGrayLuts.h', 'Uc8279X3Luts.h'):
        shutil.copy2(LIB / 'src/lut' / name, BUILD / 'src/lut' / name)
    for name in ('Arduino.h', 'SPI.h', 'sdkconfig.h'):
        shutil.copy2(STUBS / name, BUILD / name)
    arduino = BUILD / 'Arduino.h'
    arduino.write_text(arduino.read_text().split('inline unsigned long millis()')[0] + """
#define LOW 0
inline unsigned long clockTicks, busyStart, busyEnd;
inline unsigned long millis() { return clockTicks++; }
inline void delay(unsigned long ms) { clockTicks += ms; }
inline int digitalRead(int) { return clockTicks >= busyStart && clockTicks < busyEnd ? LOW : HIGH; }
struct SerialRecorder {
  explicit operator bool() const { return true; }
  const char* lastWait = "";
  void printf(const char*, unsigned long, const char* tag, unsigned long) { lastWait = tag; }
};
inline SerialRecorder Serial;
""")
    board = (STUBS / 'BoardConfig.h').read_text()
    board = board.replace('displayWidth=800, displayHeight=480', 'displayWidth=792, displayHeight=528')
    board = board.replace('MAX_FRAMEBUFFER_BYTES=48000', 'MAX_FRAMEBUFFER_BYTES=52272')
    board += '\n#define FREEINK_DRIVER_UC8253_X3 1\n#define FREEINK_DRIVER_UC8279 1\n#define FREEINK_FB_PSRAM 0\n'
    board = board.replace('inline bool isX4Classic', 'inline bool isPicco() { return false; }\ninline bool isX4Classic')
    (BUILD / 'BoardConfig.h').write_text(board)
    bus = (LIB / 'test/host/pro_stubs/EpdBus.h').read_text()
    bus = bus.replace('namespace freeink {', '#include "Arduino.h"\nnamespace freeink {')
    bus = bus.replace('  bool waitX3Complete(const char*, bool = false) { ++waits; return true; }', """
  enum Pulse { Normal, MissingLow, StuckLow };
  Pulse nextRefresh = Normal;
  EpdPins _pins{};
  static constexpr unsigned long BUSY_WAIT_HOOK_THRESHOLD_MS = 20;
  void (*_busyWaitBeginHook)() = nullptr;
  void (*_busyWaitEndHook)() = nullptr;
  void busyIdle(bool, uint8_t, uint8_t ms) { delay(ms); }
  bool waitBusyImpl(BusyPolarity, const char*, bool, bool);
  bool waitX3Complete(const char*, bool = false);
""")
    bus = bus.replace('void cmd(uint8_t c) { assert(!transaction); writes.push_back({c,{}}); }', """
  void cmd(uint8_t c) {
    assert(!transaction);
#if defined(TEST_UC8279) && TEST_UC8279
    assert(!isBusy());
    if (c == 0x12 || c == 0x04 || c == 0x02) {
      const auto pulse = c == 0x12 ? std::exchange(nextRefresh, Normal) : Normal;
      busyStart = clockTicks + 2;
      busyEnd = pulse == MissingLow ? busyStart :
                pulse == StuckLow ? clockTicks + 100000 : clockTicks + 16;
    }
#endif
    writes.push_back({c,{}});
  }
""")
    bus = bus.replace('#include <vector>', '#include <vector>\n#include <utility>')
    bus = bus.replace('bool isBusy() const { return false; }',
                      'bool isBusy() const { return digitalRead(_pins.busy) == LOW; }')
    bus = bus.replace('void reset(uint16_t=0) {}',
                      'std::vector<uint16_t> resets;\n  void reset(uint16_t ms=0) { busyStart = busyEnd = 0; resets.push_back(ms); }')
    bus = bus.replace('class EpdBus {\n public:', '''class EpdBus {
 public:
  inline static EpdBus* recording = nullptr;
  EpdBus() { recording = this; }
  void sendPlaneFlipped(uint8_t c, const uint8_t* p, uint16_t h, uint16_t wb) {
    cmd(c);
    auto txn = beginTxn();
    for (int y = h - 1; y >= 0; --y) txn.writeBytes(p + y * wb, wb);
  }
  void sendPlaneFlippedInverted(uint8_t c, const uint8_t* p, uint16_t h, uint16_t wb) {
    cmd(c);
    auto txn = beginTxn();
    for (int y = h - 1; y >= 0; --y) for (unsigned x = 0; x < wb; ++x) {
      const uint8_t value = static_cast<uint8_t>(~p[y * wb + x]);
      txn.writeBytes(&value, 1);
    }
  }''')
    (BUILD / 'src/bus/EpdBus.h').write_text(bus)
    # Exercise the production BUSY algorithm with GPIO and clock fakes.
    bus_source = (LIB / 'src/bus/EpdBus.cpp').read_text()
    busy_code = bus_source.split('bool EpdBus::waitX3Complete', 1)[1].split(
        'void EpdBus::waitRefreshComplete', 1)[0]
    busy = BUILD / 'src/bus/checked_busy.cpp'
    busy.write_text('#include "EpdBus.h"\nnamespace freeink {\nbool EpdBus::waitX3Complete'
                    + busy_code + '}\n')
    # Compile the production B/W publication path over the recording controller.
    native = (ROOT / 'rust/salamander/board/native/board.cpp').read_text()
    update = BUILD / 'salamander/update.cpp'
    update.write_text(
        '#include "board.h"\n#include "FreeInkDisplay.h"\n'
        'using Display = freeink::FreeInkDisplay;\n'
        'int32_t nb_frame(void*, struct nb_frame*) { return NB_OK; }\n'
        + native[native.index('int32_t nb_update('):native.index('int32_t nb_panel_sleep(')])
    api_flags = [COMPILER, '-std=c++17', '-Wall', '-Wextra', '-Werror', '-pedantic',
                 '-fsyntax-only', '-DARDUINO=1', '-I' + str(BUILD),
                 '-I' + str(BUILD / 'include'), '-I' + str(BUILD / 'src'), '-x', 'c++', '-']
    api_prefix = '''
#include "FreeInkDisplay.h"
using freeink::BinaryGrayRegion;
using freeink::BinaryGrayRegionPlan;
using freeink::FreeInkDisplay;
using freeink::GrayscaleMode;
'''
    positive = subprocess.run(api_flags, input=api_prefix + '''
constexpr BinaryGrayRegion regions[]={{568,374,8,108}};
void use(FreeInkDisplay& display,const unsigned char* plane) {
  display.displayGrayscaleBaseWithBinaryRegions<regions,1>(GrayscaleMode::Direct);
  display.displayGrayscaleBaseWithBinaryRegions<regions,1>(GrayscaleMode::Overlay);
  display.displayBinaryGrayRegions<regions,1>(plane,1);
  display.displayGrayscaleBaseWithBinaryRegions<regions,1,true>(GrayscaleMode::Direct);
  display.displayGrayscaleBaseWithBinaryRegions<regions,1,true>(GrayscaleMode::Overlay);
  display.displayBinaryGrayRegions<regions,1,true>(plane,1);
}
''', text=True, capture_output=True, cwd=ROOT)
    if positive.returncode:
        raise AssertionError('static binary-region binding must compile:\n' + positive.stderr)
    rejected = {
        'automatic regions': '''
void use(FreeInkDisplay& display) {
  constexpr BinaryGrayRegion regions[]={{568,374,8,108}};
  display.displayGrayscaleBaseWithBinaryRegions<regions,1>(GrayscaleMode::Direct);
}
''',
        'automatic plan': '''
void use(FreeInkDisplay& display) {
  constexpr BinaryGrayRegion regions[]={{568,374,8,108}};
  const BinaryGrayRegionPlan plan{regions,1};
  display.displayGrayscaleBaseWithBinaryRegions(GrayscaleMode::Direct,plan);
}
''',
        'temporary plan': '''
constexpr BinaryGrayRegion regions[]={{568,374,8,108}};
void use(FreeInkDisplay& display) {
  display.displayGrayscaleBaseWithBinaryRegions(
      GrayscaleMode::Direct,BinaryGrayRegionPlan{regions,1});
}
''',
        'mutable static regions': '''
BinaryGrayRegion regions[]={{568,374,8,108}};
void use(FreeInkDisplay& display) {
  display.displayGrayscaleBaseWithBinaryRegions<regions,1>(GrayscaleMode::Direct);
}
''',
        'neutral gaps with different X': '''
constexpr BinaryGrayRegion regions[]={{568,374,8,1},{576,376,8,1}};
void use(FreeInkDisplay& display) {
  display.displayGrayscaleBaseWithBinaryRegions<regions,2,true>(GrayscaleMode::Direct);
}
''',
        'neutral gaps exceeding strip checkpoint': '''
constexpr BinaryGrayRegion regions[]={{568,0,8,1},{568,527,8,1}};
void use(FreeInkDisplay& display) {
  display.displayGrayscaleBaseWithBinaryRegions<regions,2,true>(GrayscaleMode::Direct);
}
''',
    }
    for name, source in rejected.items():
        result = subprocess.run(api_flags, input=api_prefix + source, text=True,
                                capture_output=True, cwd=ROOT)
        if result.returncode == 0:
            raise AssertionError(f'{name} unexpectedly satisfies static binary-region binding')
    for uc8279 in (False, True):
        for enabled in (False, True):
            for single in (False, True):
                binary = BUILD / f'regional-uc8279-{int(uc8279)}-{int(enabled)}-single-{int(single)}'
                command = [COMPILER, '-std=c++17', '-O1', '-g', '-Wall', '-Wextra', '-Werror',
                           '-Wno-unused-parameter', '-Wno-unused-function', '-pedantic',
                           '-fsanitize=address,undefined', '-fno-omit-frame-pointer', '-DARDUINO=1', '-DNEWT_DEV_USB=1',
                           '-I' + str(BUILD), '-I' + str(BUILD / 'include'), '-I' + str(BUILD / 'src')]
                if enabled:
                    command += ['-DFREEINK_EXPERIMENTAL_REGIONAL_GRAY=1']
                if uc8279:
                    command += ['-DTEST_UC8279=1']
                if single:
                    command += ['-DEINK_DISPLAY_SINGLE_BUFFER_MODE=1']
                command += [str(ROOT / 'tests/home_refresh_regional_test.cpp'),
                            str(ROOT / 'tests/home_refresh_regional_conditioning.cpp'),
                            str(ROOT / 'tests/home_refresh_regional_ledger.cpp'), str(update),
                            str(BUILD / 'salamander/grayscale.cpp'), str(focus_table), str(busy),
                            str(BUILD / 'src/FreeInkDisplay.cpp'), str(BUILD / 'src/driver/Uc8253X3Driver.cpp'),
                            str(BUILD / 'src/driver/Uc8279Driver.cpp'),
                            '-o', str(binary)]
                subprocess.run(command, check=True, cwd=ROOT)
                subprocess.run([str(binary)], check=True, cwd=ROOT)
                if not uc8279 and enabled and single and negative_controls(__file__):
                    reject_mutation(update,
                                    'turn_off != 0 ||\n'
                                    '        BoardConfig::ACTIVE.displayController == BoardConfig::DisplayController::UC8279',
                                    'true', 'UC8253 preserves caller turn_off=0',
                                    command, binary)
                if uc8279 and enabled and single and negative_controls(__file__):
                    driver = BUILD / 'src/driver/Uc8279Driver.cpp'
                    driver_controls = [
                        ('if (!reuseProbeReset) bus.reset(50);', '(void)reuseProbeReset;',
                         'begin without a probe resets the panel'),
                        ('if (_ioFailed || !setPower(bus, false)) return;', 'if (_ioFailed) return;',
                         'an awake panel powers off before deep sleep'),
                        ('if (!refreshFocus(bus, &kUc8279X3_BwDu[4][1])) return false;',
                         'if (!refreshFocus(bus)) return false;',
                         'spanning DU uses the unchanged-pixel waveform for WW'),
                        ('for (int clearPass = 1; clearPass >= 0; --clearPass)',
                         'for (int clearPass = 0; clearPass >= 0; --clearPass)',
                         'separate regions clear first and keep each pass in its proven rectangle'),
                        ('if (!_conditionDirect) return true;', 'if (_conditionDirect) return true;',
                         'Direct finishes powered off after XTH4'),
                        ('if (!lsb || !prepareGrayUpload(bus)) { invalidateBinaryIsland(); return; }',
                         'if (lsb && _conditionDirect) writePlane(bus, CMD_DTM1, lsb);\n'
                         '  if (!lsb || !prepareGrayUpload(bus)) { invalidateBinaryIsland(); return; }',
                         'balanced white GC precedes every LSB write'),
                        ('stageMono(bus, nullptr, kUc8279X3_BwGc);',
                         'stageMono(bus, nullptr, kUc8279X3_BwDu);', 'Direct finishes powered off after XTH4'),
                        ('bus.fillPlane(CMD_DTM1, 0xFF, _h, _wb);\n'
                         '  bus.cmd(CMD_DATA_STOP);\n'
                         '  stageMono(bus, nullptr, kUc8279X3_BwGc);',
                         'stageMono(bus, nullptr, kUc8279X3_BwGc);',
                         'cursor moves do not accumulate DC on stationary black'),
                        ('if (_pendingOldSynced) writePlane(bus, CMD_DTM1, fb);',
                         'if (unknownOld) { bus.fillPlane(CMD_DTM1, 0xff, _h, _wb); bus.cmd(CMD_DATA_STOP); }',
                         'cold B/W GC balances an unknown old plane'),
                        ('if (!_pendingOldSynced) writePlane(bus, CMD_DTM1, fb);',
                         'writePlane(bus, CMD_DTM1, fb);',
                         'leaving Home uploads the destination OLD plane exactly once'),
                        ('_pendingOldSynced = unknownOld;', '_pendingOldSynced = useGc;',
                         'a binary refresh syncs OLD to its frame, after the DRF once OLD is known'),
                        ('_pendingOldSynced = unknownOld;', '_pendingOldSynced = unknownOld && mode != RefreshMode::Fast;',
                         'a binary refresh syncs OLD to its frame, after the DRF once OLD is known'),
                        ('_pendingOldSynced = unknownOld;', '_pendingOldSynced = unknownOld && !turnOff;',
                         'cold B/W GC balances an unknown old plane'),
                        ('_pendingOldSynced = unknownOld;', '_pendingOldSynced = unknownOld || _forceFullSyncNext;',
                         'a binary refresh syncs OLD to its frame, after the DRF once OLD is known'),
                        ('_pendingOldSynced = unknownOld;', '_pendingOldSynced = unknownOld || _initialFullsRemaining > 0;',
                         'a binary refresh syncs OLD to its frame, after the DRF once OLD is known'),
                        ('const bool unknownOld = _directGrayOnPanel || !_oldPlaneValid;',
                         'const bool unknownOld = !_directGrayOnPanel && !_oldPlaneValid;',
                         'B/W over Direct is DC-neutral'),
                        ('_oldPlaneValid = false;\n  if (!_conditionDirect) return true;',
                         'if (!_conditionDirect) return true;',
                         'legacy gray LSB invalidates binary OLD across resync'),
                        ('_oldPlaneValid = _oldPlaneSynthetic = true;',
                         '_opticalState = OpticalState::MonoGC;\n  _oldPlaneValid = _oldPlaneSynthetic = true;',
                         'RAM cleanup cannot certify optical GC'),
                        ('_oldPlaneSynthetic = true;\n  _oldPlaneValid = true;',
                         '_opticalState = OpticalState::MonoGC;\n  _oldPlaneSynthetic = true;\n  _oldPlaneValid = true;',
                         'no-paint resume cannot certify optical GC'),
                        ('_regionalGrayBaseline = false;\n    return !turnOff || setPower(bus, false);',
                         '_regionalGrayBaseline = _binaryIslandBaseline = false;\n'
                         '    return !turnOff || setPower(bus, false);',
                         'valid neutral-gap subset accepts one bounded DU'),
                    ]
                    for before, after, failure in driver_controls:
                        reject_mutation(driver, before, after, failure, command, binary)
                    reject_mutation(update,
                                    'turn_off != 0 ||\n'
                                    '        BoardConfig::ACTIVE.displayController == BoardConfig::DisplayController::UC8279',
                                    'turn_off != 0', 'published B/W refresh powers off at idle',
                                    command, binary)
                    reject_mutation(
                        BUILD / 'salamander/grayscale.cpp',
                        'constexpr bool kStageFocusNeutralGaps = true;',
                        'constexpr bool kStageFocusNeutralGaps = false;',
                        'Salamander focus must stage both bars and use exactly one PTL and DRF',
                        command, binary)
                    reject_mutation(
                        busy, 'if (p == BusyPolarity::X3TwoPhase && !x3SawLow) return false;',
                        'if (p == BusyPolarity::X3TwoPhase && !x3SawLow && !checked) return false;',
                        'ambiguous BUSY must reject conditioned LSB', command, binary)

    # Existing upstream real-driver tests exercise the unchanged default-off
    # behavior. Keep their temporary compilation directories project-local.
    environment = dict(os.environ, TMPDIR=str(BUILD.parent))
    for runner in ('run_uc8253_power.py', 'run_uc8279.py', 'run_pro.py'):
        subprocess.run(['python3', str(LIB / 'test/host' / runner)], check=True, cwd=ROOT, env=environment)


def reject_mutation(path, before, after, failure, command, binary):
    original = path.read_text()
    assert original.count(before) == 1, before
    try:
        path.write_text(original.replace(before, after))
        subprocess.run(command, check=True, cwd=ROOT)
        result = subprocess.run([str(binary)], capture_output=True, text=True, cwd=ROOT)
        assert result.returncode == 1 and f'FAIL: {failure}' in result.stderr, result.stderr
        print(f'PASS: negative control caught by "{failure}"', flush=True)
    finally:
        path.write_text(original)


def run_caller_recovery_case(binary, scratch, fail_mode, expected_home, expected_sleep):
    expected_op = {'copy-lsb': 'gray-copy-lsb', 'copy-msb': 'gray-copy-msb', 'display': 'gray-display'}[fail_mode]
    for route, keys, expected in (('home', (), expected_home), ('sleep', (6,), expected_sleep)):
        directory = scratch / f'direct-fail-{fail_mode}-{route}'
        (directory / 'card/Newt/State').mkdir(parents=True, exist_ok=True)
        preview_driver.write_conf(directory, {
            'gray.direct.fail': fail_mode,
            'card.trace': 'panel',
            'card.trace.panel': '1',
        })
        frames, log = rust_preview.run(binary, directory, keys)
        if not frames:
            raise AssertionError(f'{fail_mode}/{route}: firmware aborted without fallback frame\n{log}')
        if frames[-1] != expected:
            raise AssertionError(f'{fail_mode}/{route}: fallback frame differs from monochrome baseline')
        trace = [line.split()[0] for line in (directory / 'card-trace.txt').read_text().splitlines() if line.strip()]
        need = 2 if route == 'sleep' else 1
        if trace.count('gray-base') < need or trace.count(expected_op) < need or trace.count('refresh') < need:
            raise AssertionError(f'{fail_mode}/{route}: expected {need} Direct attempt(s) and B/W refresh ({trace})')


def check_caller_recovery(binary):
    with tempfile.TemporaryDirectory(prefix='newt-gray-io-recovery-') as temporary:
        scratch = Path(temporary)
        home_dir, sleep_dir = scratch / 'baseline-home', scratch / 'baseline-sleep'
        (home_dir / 'card/Newt/State').mkdir(parents=True)
        (sleep_dir / 'card/Newt/State').mkdir(parents=True)
        home_frames, _ = rust_preview.run(binary, home_dir, ())
        sleep_frames, _ = rust_preview.run(binary, sleep_dir, (6,))
        assert home_frames and sleep_frames, 'baseline preview must produce Home and Sleep frames'
        expected_home, expected_sleep = home_frames[-1], sleep_frames[-1]
        for fail_mode in ('copy-lsb', 'copy-msb', 'display'):
            run_caller_recovery_case(binary, scratch, fail_mode, expected_home, expected_sleep)
            print(f'PASS: caller recovers to B/W fallback on Direct {fail_mode} NB_IO', flush=True)
        if negative_controls(__file__):
            control = rust_preview.control(
                [('app_runtime/display.rs', 'Err(Error::Io) => Ok(false),', 'Err(Error::Io) => Err(Error::Io),')],
                optimize=False,
            )
            failed = False
            try:
                run_caller_recovery_case(control, scratch / 'neg', 'copy-lsb', expected_home, expected_sleep)
            except (AssertionError, RuntimeError, subprocess.CalledProcessError):
                failed = True
            assert failed, 'negative control must fail when allow_gray_io propagates Error::Io'
            print('PASS: negative control caught by caller NB_IO fallback check', flush=True)


def main():
    global SDK, LIB, BUILD
    # Use the exact Rust dependencies of the shared real-firmware preview.
    preview = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    BUILD_ROOT.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='freeink-regional-', dir=BUILD_ROOT) as temporary:
        work = Path(temporary)
        SDK = work / 'sdk'
        SDK.mkdir()
        archive = work / 'sdk.tar'
        subprocess.run(['git', '-C', str(ROOT / 'vendor/freeink-sdk'), 'archive',
                        '--format=tar', '-o', str(archive), 'HEAD'], check=True)
        subprocess.run(['tar', '-xf', str(archive), '-C', str(SDK)], check=True)
        subprocess.run(['patch', '--batch', '--forward', '-p1',
                        '-i', str(ROOT / 'patches/freeink-regional-gray.patch')],
                       check=True, cwd=SDK)
        LIB = SDK / 'libs/display/FreeInkDisplay'
        BUILD = work / 'build'
        run_suite()
    check_caller_recovery(preview)


if __name__ == '__main__':
    main()
