"""Verify the ELF and flash artifacts of the EEGO A4 build."""

import hashlib
from pathlib import Path
import re
import subprocess

from device_profiles import A4, NEWT_MARK_AT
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
OFFLINE_FORBIDDEN_SYMBOLS = re.compile(r'\s(?:esp_wifi_init|esp_http_client_init)$')
STRONG_TIMER_TASK_SYMBOL = re.compile(r'^[0-9a-f]+\s+[Tt]\s+xTimerCreateTimerTask$', re.MULTILINE)
# The bench-only wake trace's C++ namespace, Rust module and Rust-to-C entry.
WAKE_TRACE_SYMBOL = re.compile(r'wake_trace::|\bnb_a4_wake_mark\b')


def require_wire_free(symbols: str) -> None:
    forbidden = [symbol for symbol in symbols.splitlines() if WIRE_SYMBOL.search(symbol)]
    if forbidden:
        raise ValueError('Arduino Wire symbols in A4 ELF:\n' + '\n'.join(forbidden))


def require_s3_link_boundaries(symbols: str, *, wifi_update: bool = False) -> None:
    forbidden = [line for line in symbols.splitlines() if FORBIDDEN_S3_SYMBOLS.search(line)]
    if forbidden:
        raise ValueError('Forbidden X3 Wi-Fi lending, timer-override, or allocator-swap symbols in A4 ELF:\n'
                         + '\n'.join(forbidden))
    if wifi_update:
        missing = [name for name in WIFI_UPDATE_SYMBOLS
                   if not re.search(rf'^[0-9a-f]+\s+[ABDGNRSTVWabdgnrstvw]\s+{re.escape(name)}$',
                                    symbols, re.MULTILINE)]
        if missing:
            raise ValueError('A4 Wi-Fi/Update ELF is missing required defined symbols: ' + ', '.join(missing))
    else:
        if STRONG_TIMER_TASK_SYMBOL.search(symbols):
            raise ValueError('Offline A4 ELF unexpectedly links FreeRTOS timers.c (strong xTimerCreateTimerTask)')
        leaked = [line for line in symbols.splitlines() if OFFLINE_FORBIDDEN_SYMBOLS.search(line)]
        if leaked:
            raise ValueError('Offline A4 ELF unexpectedly links Wi-Fi/HTTPS symbols:\n' + '\n'.join(leaked))


def require_wake_trace_boundary(symbols: str, *, wake_trace: bool) -> None:
    found = [line for line in symbols.splitlines() if WAKE_TRACE_SYMBOL.search(line)]
    if wake_trace and not found:
        raise ValueError('A4 wake-trace ELF has no wake-trace symbols')
    if found and not wake_trace:
        raise ValueError('A4 ELF links bench-only wake-trace symbols:\n' + '\n'.join(found))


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
           wake_trace: bool = False) -> None:
    from esptool.bin_image import LoadFirmwareImage

    elf = directory / 'firmware.elf'
    elf_data = elf.read_bytes()
    if elf_data[:6] != b'\x7fELF\x01\x01' or elf_data[18:20] != b'\x5e\x00':
        raise ValueError('Expected a 32-bit little-endian Xtensa ELF')
    symbols = subprocess.check_output([nm, '-aC', elf], text=True)
    require_wire_free(symbols)
    require_s3_link_boundaries(symbols, wifi_update=wifi_update)
    require_wake_trace_boundary(symbols, wake_trace=wake_trace)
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
