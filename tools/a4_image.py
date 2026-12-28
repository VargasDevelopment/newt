"""Verify the ELF and flash artifacts of the EEGO A4 build."""

import hashlib
from pathlib import Path
import re
import struct
import subprocess

from device_profiles import A4, NEWT_MARK_AT
from wifi_link_image import elf_sections
from x3_slots import NEWT_IDENTITY_AT, NEWT_BUILD_BYTES, NEWT_VERSION_BYTES, require_flash_header

WIRE_SYMBOL = re.compile(
    r'\bTwoWire\b|\s(?:Wire\d*|i2c(?:Init|Deinit|Write|Read|WriteReadNonStop|BusHandle)'
    r'|i2c_driver_install)$'
)
# Standard S3 SDK ownership: never link X3's carved Wi-Fi DRAM lending symbols,
# deferred constructor table, X3 timer override, or single-core mbedTLS global
# allocator swap.
FORBIDDEN_S3_SYMBOLS = re.compile(
    r'\s(?:_newt_wifi_start|_newt_wifi_end|_newt_wifi_init_start|_newt_wifi_init_end'
    r'|newt_wifi_lend_memory|xTimerPendFunctionCallFromISR'
    r'|nh_tls_install|nh_tls_restore|mbedtls_platform_set_calloc_free)$'
)
WIFI_UPDATE_SYMBOLS = (
    '_binary_x509_crt_bundle_start',
    '_binary_x509_crt_bundle_end',
    'esp_wifi_init',
    'esp_http_client_init',
)
HUB_SYMBOLS = (
    'nhub_open', 'nhub_connect', 'nhub_close',
    'nb_hub_aes256_block', 'nb_hub_sha_init',
    'esp_aes_crypt_ecb', 'esp_aes_acquire_hardware',
    'mbedtls_sha256_update', 'esp_sha_acquire_hardware',
    'mbedtls_ecp_mul_restartable', 'mbedtls_mpi_mul_mpi',
    'esp_mpi_mul_mpi_hw_op',
    'nb_mlkem768_ek_from_seed', 'nb_mlkem768_check_pk',
    'nb_mlkem768_encaps_from_seed', 'nb_mlkem768_decaps_from_seed',
    'nb_fips202_shake256', 'nb_fips202_sha3_256',
)
PRIVATE_HUB_SYMBOL = re.compile(r'\s(?:nhub_\w+|nb_hub_\w+|nb_mlkem768_\w+|nb_fips202_\w+)$')
OFFLINE_FORBIDDEN_SYMBOLS = re.compile(r'\s(?:esp_wifi_init|esp_http_client_init)$')
STRONG_TIMER_TASK_SYMBOL = re.compile(r'^[0-9a-f]+\s+[Tt]\s+xTimerCreateTimerTask$', re.MULTILINE)
# The bench-only wake trace's C++ namespace, Rust module and Rust-to-C entry.
WAKE_TRACE_SYMBOL = re.compile(r'wake_trace::|\bnb_a4_wake_mark\b')
# The bench-only USB SD maintenance module and firmware lease/dispatch entries.
SD_MAINT_SYMBOL = re.compile(r'dev_sd_maint|sd_maint|sdmaint', re.IGNORECASE)


def require_wire_free(symbols: str) -> None:
    forbidden = [symbol for symbol in symbols.splitlines() if WIRE_SYMBOL.search(symbol)]
    if forbidden:
        raise ValueError('Arduino Wire symbols in A4 ELF:\n' + '\n'.join(forbidden))


def require_s3_link_boundaries(symbols: str, *, wifi_update: bool = False, hub: bool = False) -> None:
    forbidden = [line for line in symbols.splitlines() if FORBIDDEN_S3_SYMBOLS.search(line)]
    if forbidden:
        raise ValueError('Forbidden X3 Wi-Fi lending, timer-override, or allocator-swap symbols in A4 ELF:\n'
                         + '\n'.join(forbidden))
    defined = set(re.findall(r'^[0-9a-f]+\s+[ABDGNRSTVWabdgnrstvw]\s+(\S+)$', symbols, re.MULTILINE))
    if wifi_update or hub:
        missing = [name for name in WIFI_UPDATE_SYMBOLS if name not in defined]
        if missing:
            raise ValueError('A4 Wi-Fi/Update ELF is missing required defined symbols: ' + ', '.join(missing))
    else:
        if STRONG_TIMER_TASK_SYMBOL.search(symbols):
            raise ValueError('Offline A4 ELF unexpectedly links FreeRTOS timers.c (strong xTimerCreateTimerTask)')
        leaked = [line for line in symbols.splitlines() if OFFLINE_FORBIDDEN_SYMBOLS.search(line)]
        if leaked:
            raise ValueError('Offline A4 ELF unexpectedly links Wi-Fi/HTTPS symbols:\n' + '\n'.join(leaked))
    if hub:
        missing = [name for name in HUB_SYMBOLS if name not in defined]
        if missing:
            raise ValueError('A4 Founder ELF is missing required defined Hub symbols: ' + ', '.join(missing))
    else:
        leaked = [line for line in symbols.splitlines() if PRIVATE_HUB_SYMBOL.search(line)]
        if leaked:
            raise ValueError('Non-Founder A4 ELF unexpectedly links Hub symbols:\n' + '\n'.join(leaked))


def require_hub_marks(marks: bytes, *, hub: bool) -> None:
    expected = set(b'NCR' if hub else b'N')
    if set(marks) != expected:
        raise ValueError(f'Wrong native/Rust Hub build marks in A4 ELF: {marks!r}')


def require_wake_trace_boundary(symbols: str, *, wake_trace: bool) -> None:
    found = [line for line in symbols.splitlines() if WAKE_TRACE_SYMBOL.search(line)]
    if wake_trace and not found:
        raise ValueError('A4 wake-trace ELF has no wake-trace symbols')
    if found and not wake_trace:
        raise ValueError('A4 ELF links bench-only wake-trace symbols:\n' + '\n'.join(found))


def require_sd_maint_boundary(symbols: str, *, sd_maint: bool) -> None:
    found = [line for line in symbols.splitlines() if SD_MAINT_SYMBOL.search(line)]
    if sd_maint and not found:
        raise ValueError('A4 dev-usb-sd-maint ELF has no dev_sd_maint symbols')
    if found and not sd_maint:
        raise ValueError('A4 ELF links bench-only dev-usb-sd-maint symbols:\n' + '\n'.join(found))


EARLY_LATCH_CALLS = (
    'gpio_set_level',
    'gpio_set_direction',
    'gpio_hold_dis',
    'gpio_hold_en',
)
DIRECT_CALL_RE = re.compile(r'\bcall(?:0|4|8|12)\b.*<([^>+]+)>')
L32R_TARGET_RE = re.compile(r'\bl32r\s+(a\d+),.*\([0-9a-f]+\s+<([^>+]+)>\)')
INDIRECT_CALL_RE = re.compile(r'\bcallx(?:0|4|8|12)\s+(a\d+)\b')
RETURN_RE = re.compile(r'\bretw?(?:\.n)?\b')


def read_elf32_vaddr(elf_data: bytes, vaddr: int, size: int) -> bytes:
    """Read `size` bytes at `vaddr` from an ELF32 little-endian ALLOC section."""
    if len(elf_data) < 52 or elf_data[:5] != b'\x7fELF\x01':
        raise ValueError('Not an ELF32 file')
    shoff = struct.unpack_from('<I', elf_data, 32)[0]
    shentsize, shnum = struct.unpack_from('<HH', elf_data, 46)
    if shentsize < 40 or shoff + shentsize * shnum > len(elf_data):
        raise ValueError('Truncated ELF32 section table')
    for idx in range(shnum):
        off = shoff + idx * shentsize
        sh_type, sh_flags, sh_addr, sh_offset, sh_size = struct.unpack_from('<IIIII', elf_data, off + 4)
        # SHT_NOBITS == 8, SHF_ALLOC == 2
        if sh_type == 8 or (sh_flags & 2) == 0:
            continue
        if sh_addr <= vaddr and vaddr + size <= sh_addr + sh_size:
            file_off = sh_offset + (vaddr - sh_addr)
            if file_off + size <= len(elf_data):
                return elf_data[file_off:file_off + size]
    raise ValueError(f'ELF32 vaddr 0x{vaddr:08x}+{size} not found in any loaded section')


def _early_power_latch_symbols(symbols: str) -> dict[str, int]:
    wanted = {
        '_esp_system_init_fn_array_start': 'A',
        'esp_system_init_fn_newt_console_gate': 'DdRr',
        'esp_system_init_fn_newt_a4_power_latch': 'DdRr',
        '__esp_system_init_fn_newt_a4_power_latch()': 'Tt',
    }
    found: dict[str, int] = {}
    for line in symbols.splitlines():
        parts = line.split(None, 2)
        if len(parts) != 3 or parts[2] not in wanted or parts[1] not in wanted[parts[2]]:
            continue
        if parts[2] in found:
            raise ValueError(f'Duplicate early power-latch symbol: {parts[2]}')
        found[parts[2]] = int(parts[0], 16)
    missing = [name for name in wanted if name not in found]
    if missing:
        raise ValueError('A4 ELF is missing early power-latch init symbols: ' + ', '.join(missing))
    return found


def require_early_power_latch(symbols: str, record: bytes, disassembly: str) -> None:
    """Battery latch must run as CORE init slot 1 on CPU0 and drive+hold GPIO4."""
    found = _early_power_latch_symbols(symbols)
    array_start = found['_esp_system_init_fn_array_start']
    if found['esp_system_init_fn_newt_console_gate'] != array_start:
        raise ValueError('A4 ELF console gate is no longer init slot 0')
    if found['esp_system_init_fn_newt_a4_power_latch'] != array_start + 8:
        raise ValueError('A4 ELF early power latch is not init slot 1 (right after console gate)')
    if len(record) != 8:
        raise ValueError('A4 ELF early power-latch init record must be 8 bytes')
    fn_addr = found['__esp_system_init_fn_newt_a4_power_latch()']
    rec_fn, rec_cores, rec_stage = struct.unpack('<IHH', record)
    if (rec_fn, rec_cores, rec_stage) != (fn_addr, 1, 0):
        raise ValueError(
            f'A4 ELF early power-latch record (fn=0x{rec_fn:08x}, cores=0x{rec_cores:x}, '
            f'stage={rec_stage}) != expected (0x{fn_addr:08x}, 0x1, 0)'
        )
    calls: list[str] = []
    loaded: dict[str, str] = {}
    saw_return = False
    for line in disassembly.splitlines():
        if m := L32R_TARGET_RE.search(line):
            loaded[m.group(1)] = m.group(2)
        elif m := DIRECT_CALL_RE.search(line):
            calls.append(m.group(1))
        elif m := INDIRECT_CALL_RE.search(line):
            calls.append(loaded.get(m.group(1), '?'))
        if RETURN_RE.search(line):
            saw_return = True
            break
    if not saw_return or tuple(calls) != EARLY_LATCH_CALLS:
        raise ValueError(
            f'A4 ELF early power-latch calls {tuple(calls)} (ret={saw_return}) '
            f'!= expected {EARLY_LATCH_CALLS}'
        )


def parse_size_sections(output: str) -> dict[str, tuple[int, int]]:
    """Parse `size -A` rows into `{section_name: (size_bytes, vma_addr)}`."""
    sections: dict[str, tuple[int, int]] = {}
    for line in output.splitlines():
        parts = line.split()
        if len(parts) >= 3 and parts[0].startswith('.') and parts[1].isdigit() and parts[2].isdigit():
            sections[parts[0]] = (int(parts[1]), int(parts[2]))
    return sections


def elf_memory_usage_from_sections(sections: dict[str, tuple[int, int]]) -> dict[str, int]:
    """Compute occupied S3 internal DRAM, IRAM, and RTC spans from parsed `size -A` sections."""
    def sec_size(name: str) -> int:
        return sections.get(name, (0, 0))[0]

    dram_data = sec_size('.dram0.data')
    dram_noinit = sec_size('.noinit')
    dram_bss = sec_size('.dram0.bss')
    dram_payload = dram_data + dram_noinit + dram_bss
    if '.dram0.data' in sections and '.dram0.heap_start' in sections:
        dram_span = sections['.dram0.heap_start'][1] - sections['.dram0.data'][1]
        dram_occupied = max(dram_span, dram_payload)
    else:
        dram_occupied = dram_payload

    iram_vectors = sec_size('.iram0.vectors')
    iram_text = sec_size('.iram0.text')
    iram_reserved = sec_size('.iram0.text_end')
    iram_data = sec_size('.iram0.data')
    iram_bss = sec_size('.iram0.bss')
    iram_occupied = iram_vectors + iram_text + iram_reserved + iram_data + iram_bss

    rtc_total = sum(size for name, (size, _) in sections.items() if name.startswith('.rtc'))
    rtc_reserved = sec_size('.rtc_reserved')
    rtc_active = rtc_total - rtc_reserved
    return {
        'dram_bytes': dram_occupied,
        'dram_payload_bytes': dram_payload,
        'dram_data_bytes': dram_data,
        'dram_noinit_bytes': dram_noinit,
        'dram_bss_bytes': dram_bss,
        'iram_bytes': iram_occupied,
        'iram_payload_bytes': iram_vectors + iram_text,
        'iram_reserved_bytes': iram_reserved,
        'rtc_bytes': rtc_total,
        'rtc_active_bytes': rtc_active,
        'rtc_reserved_bytes': rtc_reserved,
        'wifi_lent_bytes': 0,
    }


def elf_memory_usage(elf: Path, size_tool: Path) -> dict[str, int]:
    """Measure linked S3 internal DRAM, IRAM, and RTC section bytes from the ELF."""
    output = subprocess.check_output([size_tool, '-A', elf], text=True)
    return elf_memory_usage_from_sections(parse_size_sections(output))


def require_s3_header(data: bytes) -> None:
    require_flash_header(data, A4)

def require_descriptor(data: bytes, version: str, build_id: str, elf_digest: bytes) -> None:
    if len(data) < 0x158 or data[0x20:0x24] != b'\x32\x54\xcd\xab':
        raise ValueError('Missing ESP-IDF app descriptor')
    if data[0x30:0x50] != version.encode().ljust(32, b'\0') or data[0x50:0x70] != b'Newt'.ljust(32, b'\0'):
        raise ValueError('A4 app project or version differs from source')
    if data[NEWT_MARK_AT:NEWT_IDENTITY_AT] != A4.mark:
        raise ValueError('Missing Newt A4 identity mark')
    identity = version.encode().ljust(NEWT_VERSION_BYTES, b'\0') + build_id.encode().ljust(NEWT_BUILD_BYTES, b'\0')
    if data[NEWT_IDENTITY_AT:NEWT_IDENTITY_AT + len(identity)] != identity:
        raise ValueError('A4 app identity differs from source')
    if data[0xb0:0xd0] != elf_digest:
        raise ValueError('A4 app image was generated from a different ELF')


def require_partitions(binary_table, expected, image_bytes):
    if binary_table != expected or binary_table != A4.partition_table:
        raise ValueError('Partition table differs from the A4 layout')
    if image_bytes > A4.usable_bytes:
        raise ValueError(f'A4 image does not fit the usable slot ({A4.usable_bytes} bytes)')


def verify(directory: Path, nm: Path, version: str, build_id: str,
           partition_table, partition_csv: Path, *, wifi_update: bool = False,
           wake_trace: bool = False, hub: bool = False, sd_maint: bool = False) -> None:
    from esptool.bin_image import LoadFirmwareImage

    elf = directory / 'firmware.elf'
    elf_data = elf.read_bytes()
    if elf_data[:6] != b'\x7fELF\x01\x01' or elf_data[18:20] != b'\x5e\x00':
        raise ValueError('Expected a 32-bit little-endian Xtensa ELF')
    symbols = subprocess.check_output([nm, '-aC', elf], text=True)
    require_wire_free(symbols)
    require_s3_link_boundaries(symbols, wifi_update=wifi_update, hub=hub)
    marker = elf_sections(elf_data).get('.newt.hub')
    if marker is None or marker['flags'] & 2:
        raise ValueError('A4 ELF must hold the Hub marks in a non-allocated section')
    start = marker['offset']
    require_hub_marks(elf_data[start:start + marker['size']], hub=hub)
    require_wake_trace_boundary(symbols, wake_trace=wake_trace)
    require_sd_maint_boundary(symbols, sd_maint=sd_maint)
    latch = _early_power_latch_symbols(symbols)
    latch_record = read_elf32_vaddr(elf_data, latch['esp_system_init_fn_newt_a4_power_latch'], 8)
    latch_fn = latch['__esp_system_init_fn_newt_a4_power_latch()']
    objdump = nm.with_name(nm.name.replace('-nm', '-objdump'))
    latch_disasm = subprocess.check_output(
        [objdump, '-d', '-C', f'--start-address=0x{latch_fn:x}',
         f'--stop-address=0x{latch_fn + 64:x}', elf],
        text=True,
    )
    require_early_power_latch(symbols, latch_record, latch_disasm)
    if not re.search(r'\bT newt_rust_app_run$', symbols, re.MULTILINE):
        raise ValueError('A4 ELF has no Newt Rust application entry')
    for name in ('bootloader.bin', 'firmware.bin'):
        data = (directory / name).read_bytes()
        require_s3_header(data)
        image = LoadFirmwareImage(A4.soc.replace('-', ''), data)
        if (image.calculate_checksum() != image.checksum or
                not image.append_digest or image.stored_digest != image.calc_digest):
            raise ValueError(f'Invalid checksum or digest in {name}')
    require_descriptor(data, version, build_id, hashlib.sha256(elf_data).digest())

    binary_table = (directory / 'partitions.bin').read_bytes()
    expected = partition_table.from_csv(partition_csv.read_text())
    expected.verify()
    expected.verify_size_fits(A4.flash_bytes)
    require_partitions(binary_table, expected.to_binary(), len(data))
