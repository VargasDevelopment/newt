"""Verify the ELF and flash artifacts of the offline EEGO A4 build."""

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


def require_wire_free(symbols: str) -> None:
    forbidden = [symbol for symbol in symbols.splitlines() if WIRE_SYMBOL.search(symbol)]
    if forbidden:
        raise ValueError('Arduino Wire symbols in A4 ELF:\n' + '\n'.join(forbidden))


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
    if binary_table != expected.to_binary():
        raise ValueError('Partition table differs from the A4 layout')
    app = next((part for part in expected if (part.type, part.subtype) == (0, 0x10)), None)
    if app is None or app.offset != A4.slots[0] or image_bytes > app.size:
        raise ValueError(f'A4 image does not fit the boot app partition at {A4.slots[0]:#x}')


def verify(directory: Path, nm: Path, version: str, build_id: str,
           partition_table, partition_csv: Path) -> None:
    from esptool.bin_image import LoadFirmwareImage

    elf = directory / 'firmware.elf'
    elf_data = elf.read_bytes()
    if elf_data[:6] != b'\x7fELF\x01\x01' or elf_data[18:20] != b'\x5e\x00':
        raise ValueError('Expected a 32-bit little-endian Xtensa ELF')
    symbols = subprocess.check_output([nm, '-aC', elf], text=True)
    require_wire_free(symbols)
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
    require_partitions(binary_table, expected, len(data))
